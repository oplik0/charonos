//! Phone companion BLE RPC handlers and phone bond storage.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use badge_ble::proto::companion::{
    self, AlarmSpec, BadgeInfo, Op, PROTO_VERSION, QrSlot, ReceivedCardItem, ReplyStatus, ScheduleMeta,
    ScheduleUploadReply, SetAlarmEnabledReq, SetStarReq, SetTimeReq, WifiReq, Writer, encode_qr_slots,
    encode_received_cards,
};
use badge_ble::proto::{Addr, vcard};
use badge_ble::trouble_host::prelude::{
    BondInformation, Identity, IdentityResolvingKey, LongTermKey, SecurityLevel,
};
use badge_ble::{CompanionRequest, MAX_PHONE_BONDS, from_addr, to_addr};
use badge_core::alarm::{Error as AlarmError, Repeat};
use badge_core::mine::favs::FavSet;
use badge_core::schedule::store as schedule_store;
use badge_core::settings::Settings;
use badge_core::tz::Zone;

use super::App;
use crate::board::charger::{self, Charge};
use crate::board::panel::Refresh;
use crate::store::key;
use crate::{clock, radio};

/// Phone bond record layout:
/// addr(6) + random(1) + ltk(16) + has_irk(1) + irk(16) + age(4) = 44 bytes.
const PHONE_BOND_LEN: usize = 6 + 1 + 16 + 1 + 16 + 4;

impl App {
    pub(super) fn load_phone_bonds(&self) {
        let mut bonds: Vec<_> = self
            .store
            .range(key::PHONES, MAX_PHONE_BONDS)
            .filter_map(|(_, record)| decode_phone_bond(record))
            .collect();
        bonds.sort_by_key(|(age, _)| *age);
        let bonds = bonds.into_iter().map(|(_, bond)| bond).collect();
        radio::PHONE_BONDS.lock(|b| b.replace(bonds));
    }

    fn phone_slot_of(&self, identity: &Identity) -> Option<u16> {
        self.store
            .range(key::PHONES, MAX_PHONE_BONDS)
            .find(|(_, record)| {
                decode_phone_bond(record).is_some_and(|(_, b)| b.identity.match_identity(identity))
            })
            .map(|(k, _)| k)
    }

    pub(super) async fn remember_phone(&mut self, bond: &BondInformation) {
        let records: Vec<_> = self
            .store
            .range(key::PHONES, MAX_PHONE_BONDS)
            .filter_map(|(k, record)| Some((decode_phone_bond(record)?.0, k)))
            .collect();
        let age = records.iter().map(|(age, _)| age + 1).max().unwrap_or(0);
        let free = (key::PHONES..).take(MAX_PHONE_BONDS).find(|k| records.iter().all(|(_, r)| r != k));
        let oldest = records.iter().min().map(|(_, k)| *k);
        let Some(slot) = self.phone_slot_of(&bond.identity).or(free).or(oldest) else {
            return;
        };

        let addr = to_addr(bond.identity.addr);
        let mut record = vec![0u8; PHONE_BOND_LEN];
        record[..6].copy_from_slice(&addr.bytes);
        record[6] = addr.random.into();
        record[7..23].copy_from_slice(&bond.ltk.to_le_bytes());
        if let Some(irk) = bond.identity.irk {
            record[23] = 1;
            record[24..40].copy_from_slice(&irk.to_le_bytes());
        }
        record[40..44].copy_from_slice(&age.to_le_bytes());

        let result = self.store.set(slot, &record).await;
        self.stored(result);
        self.load_phone_bonds();
    }

    pub(super) async fn forget_phone(&mut self, identity: Identity) {
        if let Some(slot) = self.phone_slot_of(&identity) {
            let result = self.store.remove(slot).await;
            self.stored(result);
            self.load_phone_bonds();
        }
    }

    /// Paired phones, newest first, with a short human-readable address label.
    pub(super) fn phones(&self) -> Vec<(Identity, String)> {
        radio::PHONE_BONDS.lock(|bonds| {
            bonds
                .borrow()
                .iter()
                .rev()
                .enumerate()
                .map(|(i, bond)| {
                    let b = bond.identity.addr.addr.raw();
                    let label = format!("Phone {} ({:02X}:{:02X})", i + 1, b[1], b[0]);
                    (bond.identity, label)
                })
                .collect()
        })
    }

    pub(super) async fn on_companion(&mut self, req: CompanionRequest) {
        self.wake();
        let (status, payload) = match Op::from_wire(req.op) {
            Some(op) => self.handle_companion_op(op, &req.payload).await,
            None => (ReplyStatus::UnknownOp, Vec::new()),
        };
        radio::NODE.reply_companion(req.seq, status, payload).await;
        self.dirty = true;
    }

    async fn handle_companion_op(&mut self, op: Op, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        match op {
            Op::GetInfo => (ReplyStatus::Ok, self.companion_info().encode()),
            Op::SetTime => self.companion_set_time(data).await,
            Op::GetSettings => (ReplyStatus::Ok, self.settings.encode()),
            Op::SetSettings => self.companion_set_settings(data).await,
            Op::SetWifi => self.companion_set_wifi(data).await,
            Op::SetSource => self.companion_set_source(data).await,
            Op::GetOwnCard => (ReplyStatus::Ok, self.card.as_bytes().to_vec()),
            Op::SetOwnCard => self.companion_set_own_card(data).await,
            Op::GetQrSlots => (ReplyStatus::Ok, self.companion_get_qr_slots()),
            Op::SetQrSlot => self.companion_set_qr_slot(data).await,
            Op::ListReceivedCards => (ReplyStatus::Ok, self.companion_list_received_cards()),
            Op::DeleteReceivedCard => self.companion_delete_received_card(data).await,
            Op::AddReceivedCard => self.companion_add_received_card(data).await,
            Op::PutSchedule => self.companion_put_schedule(data).await,
            Op::GetScheduleMeta => (ReplyStatus::Ok, self.companion_schedule_meta().encode()),
            Op::GetSchedule => {
                let blob = self.schedule.as_ref().map(schedule_store::encode).unwrap_or_default();
                (ReplyStatus::Ok, blob)
            }
            Op::GetAlarms => {
                self.alarms.tick(clock::now());
                (ReplyStatus::Ok, self.alarms.to_blob())
            }
            Op::AddAlarm => self.companion_add_alarm(data).await,
            Op::EditAlarm => self.companion_edit_alarm(data).await,
            Op::SetAlarmEnabled => self.companion_set_alarm_enabled(data).await,
            Op::DeleteAlarm => self.companion_delete_alarm(data).await,
            Op::ClearAlarms => {
                let removed = self.alarms.clear() as u16;
                self.save_alarms().await;
                (ReplyStatus::Ok, removed.to_le_bytes().to_vec())
            }
            Op::GetStars => (ReplyStatus::Ok, self.stars.to_blob()),
            Op::SetStar => self.companion_set_star(data).await,
            Op::SetStarsBulk => self.companion_set_stars_bulk(data).await,
        }
    }

    fn companion_info(&self) -> BadgeInfo {
        let power = charger::power();
        let charge_state = match power.charge {
            Charge::Idle => 0,
            Charge::Charging => 1,
            Charge::Full => 2,
            Charge::Fault => 3,
        };
        let (talk_count, schedule_year) =
            self.schedule.as_ref().map_or((0, 0), |s| (s.events.len() as u16, s.year));
        BadgeInfo {
            proto_version: PROTO_VERSION,
            firmware_version: crate::VERSION.into(),
            battery_mv: power.battery_mv,
            battery_percent: self.reading.map_or(100, |r| r.percent),
            charge_state,
            usb_connected: power.usb,
            unix_time: clock::now(),
            uptime_secs: embassy_time::Instant::now().as_secs() as u32,
            talk_count,
            schedule_year,
            star_count: self.stars.keys().len() as u16,
            alarm_count: self.alarms.entries().len() as u8,
            received_cards_count: self.received().len() as u16,
            wifi_ssid: self.network().map(|(ssid, _)| ssid).unwrap_or_default(),
            source_url: self.source().into(),
        }
    }

    async fn companion_set_time(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let Some(req) = SetTimeReq::decode(data) else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        if req.unix_time <= 1_500_000_000 {
            return (ReplyStatus::InvalidData, Vec::new());
        }
        clock::set(req.unix_time);
        clock::save();
        if let Some(code) = req.zone {
            let Some(zone) = Zone::decode(code) else {
                return (ReplyStatus::InvalidData, Vec::new());
            };
            if self.settings.zone != zone {
                self.settings.zone = zone;
                self.save_settings().await;
            }
        }
        self.say("Time synced");
        (ReplyStatus::Ok, Vec::new())
    }

    async fn companion_set_settings(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let Some(next) = Settings::try_decode(data) else {
            return (ReplyStatus::InvalidData, Vec::new());
        };
        let ground_changed = self.settings.black_ground != next.black_ground;
        let light_changed = self.settings.light != next.light;
        self.settings = next;
        if ground_changed {
            self.refresh = Refresh::Full;
        }
        if light_changed {
            if self.settings.light == 0 {
                self.light.set(0);
                self.light_until = None;
            } else {
                self.wake();
            }
        }
        self.save_settings().await;
        (ReplyStatus::Ok, Vec::new())
    }

    async fn companion_set_wifi(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let Some(req) = WifiReq::decode(data) else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        let result = if req.ssid.is_empty() {
            self.store.remove(key::WIFI).await
        } else if req.ssid.len() <= 32 {
            self.store.set(key::WIFI, format!("{}\n{}", req.ssid, req.password).as_bytes()).await
        } else {
            return (ReplyStatus::InvalidData, Vec::new());
        };
        match result {
            Ok(()) => (ReplyStatus::Ok, Vec::new()),
            Err(_) => (ReplyStatus::StorageError, Vec::new()),
        }
    }

    async fn companion_set_source(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let mut r = companion::Reader(data);
        let Some(url) = r.str16() else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        let result = if url.is_empty() {
            self.store.remove(key::SOURCE).await
        } else {
            if badge_net::http::Url::parse(&url.replace("{year}", "")).is_err() {
                return (ReplyStatus::InvalidData, Vec::new());
            }
            self.store.set(key::SOURCE, url.as_bytes()).await
        };
        match result {
            Ok(()) => {
                let mut w = Writer::new();
                w.str16(self.source());
                (ReplyStatus::Ok, w.out)
            }
            Err(_) => (ReplyStatus::StorageError, Vec::new()),
        }
    }

    async fn companion_set_own_card(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        if data.is_empty() {
            self.card.clear();
            self.card_changed();
            return match self.store.remove(key::CARD).await {
                Ok(()) => (ReplyStatus::Ok, Vec::new()),
                Err(_) => (ReplyStatus::StorageError, Vec::new()),
            };
        }
        let Ok(card) = vcard::to_stored(data) else {
            return (ReplyStatus::InvalidData, Vec::new());
        };
        match self.store.set(key::CARD, card.as_bytes()).await {
            Ok(()) => {
                self.card = card;
                self.card_changed();
                self.say("Card synced");
                (ReplyStatus::Ok, Vec::new())
            }
            Err(_) => (ReplyStatus::StorageError, Vec::new()),
        }
    }

    fn companion_get_qr_slots(&self) -> Vec<u8> {
        let mut slots = Vec::new();
        for n in 4u8..=9 {
            if let Some(record) = self.store.get(key::QR + u16::from(n))
                && let Ok(text) = core::str::from_utf8(record)
                && let Some((label, payload)) = text.split_once('\n')
            {
                slots.push(QrSlot { slot: n, label: label.into(), text: payload.into() });
            }
        }
        encode_qr_slots(&slots)
    }

    async fn companion_set_qr_slot(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let Some(slot) = QrSlot::decode(data) else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        if !(4..=9).contains(&slot.slot) {
            return (ReplyStatus::InvalidData, Vec::new());
        }
        let k = key::QR + u16::from(slot.slot);
        let result = if slot.label.trim().is_empty() && slot.text.trim().is_empty() {
            self.store.remove(k).await
        } else {
            let record = format!("{}\n{}", slot.label.trim(), slot.text.trim());
            self.store.set(k, record.as_bytes()).await
        };
        match result {
            Ok(()) => (ReplyStatus::Ok, Vec::new()),
            Err(_) => (ReplyStatus::StorageError, Vec::new()),
        }
    }

    fn companion_list_received_cards(&self) -> Vec<u8> {
        let items: Vec<_> = self
            .received()
            .into_iter()
            .map(|c| ReceivedCardItem { slot: c.slot, received_at: c.at, text: c.text.into() })
            .collect();
        encode_received_cards(&items)
    }

    async fn companion_delete_received_card(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let mut r = companion::Reader(data);
        let Some(slot) = r.u16() else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        if !self.received().iter().any(|c| c.slot == slot) {
            return (ReplyStatus::NotFound, Vec::new());
        }
        match self.delete_card(slot).await {
            Ok(()) => (ReplyStatus::Ok, Vec::new()),
            Err(_) => (ReplyStatus::StorageError, Vec::new()),
        }
    }

    async fn companion_add_received_card(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        match self.add_card(data).await {
            Ok(slot) => (ReplyStatus::Ok, slot.to_le_bytes().to_vec()),
            Err(_) => (ReplyStatus::InvalidData, Vec::new()),
        }
    }

    async fn companion_put_schedule(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        match self.load_schedule(data).await {
            Ok(talks) => {
                let changes =
                    self.changes.iter().map(|(title, kind)| ((*kind).into(), title.clone())).collect();
                let reply = ScheduleUploadReply { talk_count: talks as u16, changes };
                self.say(format!("{talks} talks"));
                (ReplyStatus::Ok, reply.encode())
            }
            Err(_) => (ReplyStatus::InvalidData, Vec::new()),
        }
    }

    fn companion_schedule_meta(&self) -> ScheduleMeta {
        match &self.schedule {
            Some(s) => ScheduleMeta {
                present: true,
                year: s.year,
                src_hash: s.src_hash,
                event_count: s.events.len() as u16,
                dropped: s.dropped,
            },
            None => ScheduleMeta { present: false, year: 0, src_hash: 0, event_count: 0, dropped: 0 },
        }
    }

    async fn companion_add_alarm(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let Some(spec) = AlarmSpec::decode_add(data) else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        let Some(days) = Repeat::from_mask(spec.repeat_mask) else {
            return (ReplyStatus::InvalidData, Vec::new());
        };
        self.alarms.tick(clock::now());
        match self.alarms.add(spec.hour, spec.minute, days, &spec.label) {
            Ok(id) => {
                self.save_alarms().await;
                (ReplyStatus::Ok, id.to_le_bytes().to_vec())
            }
            Err(e) => (map_alarm_error(e), Vec::new()),
        }
    }

    async fn companion_edit_alarm(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let Some(spec) = AlarmSpec::decode_edit(data) else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        let Some(id) = spec.id else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        let Some(days) = Repeat::from_mask(spec.repeat_mask) else {
            return (ReplyStatus::InvalidData, Vec::new());
        };
        self.alarms.tick(clock::now());
        match self.alarms.edit(id, spec.hour, spec.minute, days, &spec.label) {
            Ok(()) => {
                self.save_alarms().await;
                (ReplyStatus::Ok, Vec::new())
            }
            Err(e) => (map_alarm_error(e), Vec::new()),
        }
    }

    async fn companion_set_alarm_enabled(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let Some(req) = SetAlarmEnabledReq::decode(data) else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        self.alarms.tick(clock::now());
        match self.alarms.set_enabled(req.id, req.enabled) {
            Ok(()) => {
                self.save_alarms().await;
                (ReplyStatus::Ok, Vec::new())
            }
            Err(e) => (map_alarm_error(e), Vec::new()),
        }
    }

    async fn companion_delete_alarm(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let mut r = companion::Reader(data);
        let Some(id) = r.u32() else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        match self.alarms.remove(id) {
            Ok(()) => {
                self.save_alarms().await;
                (ReplyStatus::Ok, Vec::new())
            }
            Err(e) => (map_alarm_error(e), Vec::new()),
        }
    }

    async fn companion_set_star(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let Some(req) = SetStarReq::decode(data) else {
            return (ReplyStatus::BadPayload, Vec::new());
        };
        self.alarms.tick(clock::now());
        let index = self.schedule.as_ref().and_then(|s| s.events.iter().position(|e| e.key == req.event_key));
        if req.starred {
            if !self.stars.contains(req.event_key) && !self.stars.insert(req.event_key) {
                return (ReplyStatus::Full, Vec::new());
            }
            if let Some(index) = index {
                if let (Some(lead), Some(s)) = (req.lead_min, &self.schedule) {
                    let _ = self.alarms.set_talk(s, index, lead);
                } else if let Some(id) = self.alarms.talk(req.event_key).map(|a| a.id) {
                    let _ = self.alarms.remove(id);
                }
            }
        } else {
            if self.stars.contains(req.event_key) {
                self.stars.toggle(req.event_key);
            }
            if let Some(id) = self.alarms.talk(req.event_key).map(|a| a.id) {
                let _ = self.alarms.remove(id);
            }
        }
        self.save_stars().await;
        (ReplyStatus::Ok, Vec::new())
    }

    async fn companion_set_stars_bulk(&mut self, data: &[u8]) -> (ReplyStatus, Vec<u8>) {
        let Some(favs) = FavSet::from_blob(data) else {
            return (ReplyStatus::InvalidData, Vec::new());
        };
        self.stars = favs;
        self.save_stars().await;
        (ReplyStatus::Ok, Vec::new())
    }
}

fn map_alarm_error(err: AlarmError) -> ReplyStatus {
    match err {
        AlarmError::ClockUnset => ReplyStatus::ClockUnset,
        AlarmError::Full => ReplyStatus::Full,
        AlarmError::TooLate => ReplyStatus::TooLate,
        AlarmError::NotFound => ReplyStatus::NotFound,
        _ => ReplyStatus::InvalidData,
    }
}

fn decode_phone_bond(record: &[u8]) -> Option<(u32, BondInformation)> {
    if record.len() != PHONE_BOND_LEN {
        return None;
    }
    let addr = Addr { bytes: record[..6].try_into().ok()?, random: record[6] != 0 };
    let ltk = LongTermKey::from_le_bytes(record[7..23].try_into().ok()?);
    let irk = if record[23] != 0 {
        IdentityResolvingKey::new(u128::from_le_bytes(record[24..40].try_into().ok()?))
    } else {
        None
    };
    let age = u32::from_le_bytes(record[40..44].try_into().ok()?);
    let bond = BondInformation {
        ltk,
        identity: Identity { addr: from_addr(addr), irk },
        security_level: SecurityLevel::EncryptedAuthenticated,
        is_bonded: true,
    };
    Some((age, bond))
}
