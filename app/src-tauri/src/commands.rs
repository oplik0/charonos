//! Tauri commands bridging the frontend UI, BLE companion transport, and shared
//! `badge-core` / `badge-proto` crates.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use badge_core::alarm::{AlarmService, Kind, Repeat};
use badge_core::mine::favs::FavSet;
use badge_core::schedule::model::Schedule;
use badge_core::settings::{Bluetooth, CardFields, IdleScreen, Settings};
use badge_core::tz::Zone;
use badge_proto::companion::{
    self, AlarmSpec, BadgeInfo, Op, QrSlot, ScheduleUploadReply, SetAlarmEnabledReq, SetStarReq, SetTimeReq,
    WifiReq, Writer, decode_qr_slots, decode_received_cards,
};
use badge_proto::vcard::{self, Contact, Field};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tokio::sync::Mutex;

use crate::ble::{CompanionBle, ConnectionSnapshot, ScannedBadge};
use crate::schedule::{self, ScheduleView};

/// Shared app state managed by Tauri.
#[derive(Default)]
pub struct AppState {
    pub ble: CompanionBle,
    pub cached_schedule: Arc<Mutex<Option<Schedule>>>,
}

// ---------------------------------------------------------------------------
// JSON DTOs exchanged with the frontend
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BadgeInfoDto {
    pub proto_version: u8,
    pub firmware_version: String,
    pub battery_mv: u16,
    pub battery_percent: u8,
    pub charge_state: String,
    pub usb_connected: bool,
    pub unix_time: Option<i64>,
    pub uptime_secs: u32,
    pub talk_count: u16,
    pub schedule_year: i32,
    pub star_count: u16,
    pub alarm_count: u8,
    pub received_cards_count: u16,
    pub wifi_ssid: String,
    pub source_url: String,
}

impl From<BadgeInfo> for BadgeInfoDto {
    fn from(info: BadgeInfo) -> Self {
        let charge_state = match info.charge_state {
            1 => "Charging",
            2 => "Full",
            3 => "Fault",
            _ if info.usb_connected => "On USB",
            _ => "On battery",
        }
        .to_string();
        Self {
            proto_version: info.proto_version,
            firmware_version: info.firmware_version,
            battery_mv: info.battery_mv,
            battery_percent: info.battery_percent,
            charge_state,
            usb_connected: info.usb_connected,
            unix_time: info.unix_time,
            uptime_secs: info.uptime_secs,
            talk_count: info.talk_count,
            schedule_year: info.schedule_year,
            star_count: info.star_count,
            alarm_count: info.alarm_count,
            received_cards_count: info.received_cards_count,
            wifi_ssid: info.wifi_ssid,
            source_url: info.source_url,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsDto {
    pub light: u8,
    pub light_seconds: u16,
    /// 0 = Off, 1 = CardScreen, 2 = Awake
    pub bluetooth: u8,
    pub lead_minutes: u16,
    pub snooze_minutes: u8,
    pub blink: u8,
    pub zone: u8,
    pub use_24h: bool,
    /// 0 = Name, 1 = Clock, 2 = Card
    pub idle: u8,
    pub idle_seconds: u16,
    pub black_ground: bool,
    pub qr_fields: u16,
    pub bluetooth_fields: u16,
}

impl From<Settings> for SettingsDto {
    fn from(s: Settings) -> Self {
        Self {
            light: s.light,
            light_seconds: s.light_seconds,
            bluetooth: s.bluetooth as u8,
            lead_minutes: s.lead_minutes,
            snooze_minutes: s.snooze_minutes,
            blink: s.blink,
            zone: s.zone.encode(),
            use_24h: s.use_24h,
            idle: s.idle as u8,
            idle_seconds: s.idle_seconds,
            black_ground: s.black_ground,
            qr_fields: s.qr_fields.0,
            bluetooth_fields: s.bluetooth_fields.0,
        }
    }
}

impl TryFrom<SettingsDto> for Settings {
    type Error = String;

    fn try_from(d: SettingsDto) -> Result<Self, Self::Error> {
        let bluetooth = match d.bluetooth {
            0 => Bluetooth::Off,
            1 => Bluetooth::CardScreen,
            2 => Bluetooth::Awake,
            _ => return Err("Invalid Bluetooth mode".into()),
        };
        let idle = match d.idle {
            0 => IdleScreen::Name,
            1 => IdleScreen::Clock,
            2 => IdleScreen::Card,
            _ => return Err("Invalid idle screen".into()),
        };
        let zone = Zone::decode(d.zone).ok_or_else(|| "Invalid timezone".to_string())?;
        Ok(Settings {
            light: d.light.min(10),
            light_seconds: d.light_seconds,
            bluetooth,
            lead_minutes: d.lead_minutes,
            snooze_minutes: d.snooze_minutes.max(1),
            blink: d.blink.clamp(1, 10),
            zone,
            use_24h: d.use_24h,
            idle,
            idle_seconds: d.idle_seconds,
            black_ground: d.black_ground,
            qr_fields: CardFields(d.qr_fields | CardFields::NAME),
            bluetooth_fields: CardFields(d.bluetooth_fields | CardFields::NAME),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactDto {
    pub family_name: String,
    pub given_name: String,
    pub display_name: String,
    pub organization: String,
    pub title: String,
    pub email: String,
    pub mobile: String,
    pub home_phone: String,
    pub work_phone: String,
    pub url: String,
    pub telegram: String,
    pub signal: String,
    pub matrix: String,
    pub threema: String,
    pub social: String,
    pub note: String,
    pub raw: String,
    pub byte_len: usize,
    pub max_len: usize,
}

impl ContactDto {
    fn from_raw(raw: &str) -> Self {
        let c = Contact::parse(raw);
        Self {
            family_name: c.family_name.clone(),
            given_name: c.given_name.clone(),
            display_name: c[Field::DisplayName].clone(),
            organization: c[Field::Organization].clone(),
            title: c[Field::Title].clone(),
            email: c[Field::Email].clone(),
            mobile: c[Field::Mobile].clone(),
            home_phone: c[Field::HomePhone].clone(),
            work_phone: c[Field::WorkPhone].clone(),
            url: c[Field::Url].clone(),
            telegram: c[Field::Telegram].clone(),
            signal: c[Field::Signal].clone(),
            matrix: c[Field::Matrix].clone(),
            threema: c[Field::Threema].clone(),
            social: c[Field::Social].clone(),
            note: c[Field::Note].clone(),
            raw: raw.to_string(),
            byte_len: raw.len(),
            max_len: vcard::MAX_LEN,
        }
    }

    fn to_contact(&self) -> Contact {
        let mut c = Contact::default();
        c.family_name = self.family_name.trim().into();
        c.given_name = self.given_name.trim().into();
        c[Field::DisplayName] = self.display_name.trim().into();
        c[Field::Organization] = self.organization.trim().into();
        c[Field::Title] = self.title.trim().into();
        c[Field::Email] = self.email.trim().into();
        c[Field::Mobile] = self.mobile.trim().into();
        c[Field::HomePhone] = self.home_phone.trim().into();
        c[Field::WorkPhone] = self.work_phone.trim().into();
        c[Field::Url] = self.url.trim().into();
        c[Field::Telegram] = self.telegram.trim().into();
        c[Field::Signal] = self.signal.trim().into();
        c[Field::Matrix] = self.matrix.trim().into();
        c[Field::Threema] = self.threema.trim().into();
        c[Field::Social] = self.social.trim().into();
        c[Field::Note] = self.note.trim().into();
        c
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrSlotDto {
    pub slot: u8,
    pub label: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedCardDto {
    pub slot: u16,
    pub received_at: i64,
    pub label: String,
    pub contact: ContactDto,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleUploadResultDto {
    pub talk_count: u16,
    pub dropped: u16,
    pub blob_bytes: usize,
    pub changes: Vec<ScheduleChangeDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleChangeDto {
    pub kind: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlarmDto {
    pub id: u32,
    pub label: String,
    pub hour: u8,
    pub minute: u8,
    pub repeat_mask: u8,
    pub repeat_label: String,
    pub enabled: bool,
    pub is_talk: bool,
    pub talk_key: Option<String>,
    pub travel_min: Option<u16>,
    pub next_unix: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneOptionDto {
    pub code: u8,
    pub name: String,
}

// ---------------------------------------------------------------------------
// BLE Discovery & Connection Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn ble_status(state: State<'_, AppState>) -> Result<ConnectionSnapshot, String> {
    Ok(state.ble.status().await)
}

#[tauri::command]
pub async fn ble_scan(
    app: AppHandle,
    state: State<'_, AppState>,
    duration_ms: Option<u64>,
) -> Result<Vec<ScannedBadge>, String> {
    state.ble.scan(app, duration_ms.unwrap_or(6000)).await
}

#[tauri::command]
pub async fn ble_stop_scan(state: State<'_, AppState>) -> Result<(), String> {
    state.ble.stop_scan().await
}

#[tauri::command]
pub async fn ble_connect(
    app: AppHandle,
    state: State<'_, AppState>,
    address: String,
    name: Option<String>,
) -> Result<ConnectionSnapshot, String> {
    let connection = state.ble.connect(app, address, name).await?;
    *state.cached_schedule.lock().await = None;
    Ok(connection)
}

#[tauri::command]
pub async fn ble_disconnect(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    state.ble.disconnect(app).await
}

// ---------------------------------------------------------------------------
// Badge Info, Time & Settings Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn list_zones() -> Vec<ZoneOptionDto> {
    Zone::ALL.into_iter().map(|z| ZoneOptionDto { code: z.encode(), name: z.name().to_string() }).collect()
}

#[tauri::command]
pub async fn get_badge_info(state: State<'_, AppState>) -> Result<BadgeInfoDto, String> {
    let bytes = state.ble.call(None, None, Op::GetInfo, &[]).await?;
    let info = BadgeInfo::decode(&bytes).ok_or_else(|| "Malformed badge info reply".to_string())?;
    Ok(info.into())
}

#[tauri::command]
pub async fn sync_time(
    state: State<'_, AppState>,
    unix_time: Option<i64>,
    zone: Option<u8>,
) -> Result<i64, String> {
    let now = match unix_time {
        Some(t) => t,
        None => SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs() as i64,
    };
    let req = SetTimeReq { unix_time: now, zone };
    state.ble.call(None, None, Op::SetTime, &req.encode()).await?;
    Ok(now)
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<SettingsDto, String> {
    let bytes = state.ble.call(None, None, Op::GetSettings, &[]).await?;
    let settings =
        Settings::try_decode(&bytes).ok_or_else(|| "Badge returned unreadable settings".to_string())?;
    Ok(settings.into())
}

#[tauri::command]
pub async fn save_settings(state: State<'_, AppState>, settings: SettingsDto) -> Result<SettingsDto, String> {
    let model = Settings::try_from(settings)?;
    state.ble.call(None, None, Op::SetSettings, &model.encode()).await?;
    Ok(model.into())
}

#[tauri::command]
pub async fn set_wifi(state: State<'_, AppState>, ssid: String, password: String) -> Result<(), String> {
    let req = WifiReq { ssid, password };
    state.ble.call(None, None, Op::SetWifi, &req.encode()).await?;
    Ok(())
}

#[tauri::command]
pub async fn set_source_url(state: State<'_, AppState>, url: String) -> Result<String, String> {
    let mut w = Writer::new();
    w.str16(url.trim());
    let reply = state.ble.call(None, None, Op::SetSource, &w.out).await?;
    let mut r = companion::Reader(&reply);
    r.str16().ok_or_else(|| "Malformed source reply".to_string())
}

// ---------------------------------------------------------------------------
// Own vCard, QR Slots & Received vCards
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn preview_vcard(contact: ContactDto, preserve_raw: Option<String>) -> Result<ContactDto, String> {
    let c = contact.to_contact();
    let vcf = match preserve_raw.as_deref() {
        Some(orig) if !orig.trim().is_empty() => c.edit(orig),
        _ => c.to_card(),
    };
    let stored = vcard::to_stored(vcf.as_bytes()).map_err(|e| format!("{e}"))?;
    Ok(ContactDto::from_raw(&stored))
}

#[tauri::command]
pub fn parse_raw_vcard(raw: String) -> Result<ContactDto, String> {
    let stored = vcard::to_stored(raw.as_bytes()).map_err(|e| format!("{e}"))?;
    Ok(ContactDto::from_raw(&stored))
}

#[tauri::command]
pub async fn get_own_card(state: State<'_, AppState>) -> Result<ContactDto, String> {
    let bytes = state.ble.call(None, None, Op::GetOwnCard, &[]).await?;
    let raw = String::from_utf8(bytes).map_err(|_| "Badge card is not valid UTF-8".to_string())?;
    Ok(ContactDto::from_raw(&raw))
}

#[tauri::command]
pub async fn set_own_card(
    state: State<'_, AppState>,
    contact: Option<ContactDto>,
    raw_override: Option<String>,
) -> Result<ContactDto, String> {
    let stored = if let Some(raw) = raw_override {
        if raw.trim().is_empty() {
            String::new()
        } else {
            vcard::to_stored(raw.as_bytes()).map_err(|e| format!("{e}"))?
        }
    } else if let Some(dto) = contact {
        let c = dto.to_contact();
        let vcf = if dto.raw.trim().is_empty() { c.to_card() } else { c.edit(&dto.raw) };
        vcard::to_stored(vcf.as_bytes()).map_err(|e| format!("{e}"))?
    } else {
        String::new()
    };

    state.ble.call(None, None, Op::SetOwnCard, stored.as_bytes()).await?;
    Ok(ContactDto::from_raw(&stored))
}

#[tauri::command]
pub async fn get_qr_slots(state: State<'_, AppState>) -> Result<Vec<QrSlotDto>, String> {
    let bytes = state.ble.call(None, None, Op::GetQrSlots, &[]).await?;
    let slots = decode_qr_slots(&bytes).ok_or_else(|| "Malformed QR slots reply".to_string())?;
    Ok(slots.into_iter().map(|s| QrSlotDto { slot: s.slot, label: s.label, text: s.text }).collect())
}

#[tauri::command]
pub async fn set_qr_slot(
    state: State<'_, AppState>,
    slot: u8,
    label: String,
    text: String,
) -> Result<(), String> {
    let req = QrSlot { slot, label, text };
    state.ble.call(None, None, Op::SetQrSlot, &req.encode()).await?;
    Ok(())
}

#[tauri::command]
pub async fn list_received_cards(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ReceivedCardDto>, String> {
    let bytes =
        state.ble.call(Some(&app), Some("Loading received cards"), Op::ListReceivedCards, &[]).await?;
    let items = decode_received_cards(&bytes).ok_or_else(|| "Malformed received cards reply".to_string())?;
    Ok(items
        .into_iter()
        .map(|item| {
            let contact = ContactDto::from_raw(&item.text);
            let label = Contact::parse(&item.text).label();
            ReceivedCardDto {
                slot: item.slot,
                received_at: item.received_at,
                label: if label.is_empty() { "No name".into() } else { label },
                contact,
            }
        })
        .collect())
}

#[tauri::command]
pub async fn delete_received_card(state: State<'_, AppState>, slot: u16) -> Result<(), String> {
    state.ble.call(None, None, Op::DeleteReceivedCard, &slot.to_le_bytes()).await?;
    Ok(())
}

#[tauri::command]
pub async fn add_received_card(state: State<'_, AppState>, raw_vcard: String) -> Result<u16, String> {
    let stored = vcard::to_stored(raw_vcard.as_bytes()).map_err(|e| format!("{e}"))?;
    let reply = state.ble.call(None, None, Op::AddReceivedCard, stored.as_bytes()).await?;
    let slot = u16::from_le_bytes(reply.try_into().map_err(|_| "Malformed add card reply".to_string())?);
    Ok(slot)
}

// ---------------------------------------------------------------------------
// Schedule & Starred Talks
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn upload_schedule_from_url(
    app: AppHandle,
    state: State<'_, AppState>,
    url: String,
) -> Result<ScheduleUploadResultDto, String> {
    let raw = schedule::fetch_url(url.trim()).await?;
    upload_schedule_bytes(app, &state, &raw).await
}

#[tauri::command]
pub async fn upload_schedule_from_text(
    app: AppHandle,
    state: State<'_, AppState>,
    content: String,
) -> Result<ScheduleUploadResultDto, String> {
    upload_schedule_bytes(app, &state, content.as_bytes()).await
}

async fn upload_schedule_bytes(
    app: AppHandle,
    state: &AppState,
    raw: &[u8],
) -> Result<ScheduleUploadResultDto, String> {
    let parsed = schedule::parse_schedule(raw)?;
    let dropped = parsed.dropped;
    let blob = schedule::encode_schedule(&parsed);
    let mut cached = state.cached_schedule.lock().await;
    let reply_bytes = state.ble.call(Some(&app), Some("Uploading schedule"), Op::PutSchedule, &blob).await?;
    let reply = ScheduleUploadReply::decode(&reply_bytes)
        .ok_or_else(|| "Malformed schedule upload reply".to_string())?;
    *cached = Some(parsed);
    Ok(ScheduleUploadResultDto {
        talk_count: reply.talk_count,
        dropped,
        blob_bytes: blob.len(),
        changes: reply.changes.into_iter().map(|(kind, title)| ScheduleChangeDto { kind, title }).collect(),
    })
}

#[tauri::command]
pub async fn load_badge_schedule(
    app: AppHandle,
    state: State<'_, AppState>,
    force_pull: Option<bool>,
) -> Result<Option<ScheduleView>, String> {
    let settings_bytes = state.ble.call(None, None, Op::GetSettings, &[]).await?;
    let zone = Settings::try_decode(&settings_bytes).map(|s| s.zone).unwrap_or_default();

    let mut cached = state.cached_schedule.lock().await;
    if force_pull.unwrap_or(false) || cached.is_none() {
        let blob =
            state.ble.call(Some(&app), Some("Reading schedule from badge"), Op::GetSchedule, &[]).await?;
        *cached = if blob.is_empty() { None } else { Some(schedule::decode_schedule(&blob)?) };
    }

    let Some(sched) = cached.as_ref() else {
        return Ok(None);
    };

    let favs = read_stars(&state).await?;
    let alarms_bytes = state.ble.call(None, None, Op::GetAlarms, &[]).await?;
    let alarms = AlarmService::from_blob(&alarms_bytes, zone).unwrap_or_else(|| AlarmService::new(zone));

    Ok(Some(schedule::build_schedule_view(sched, &favs, &alarms, zone)))
}

async fn read_stars(state: &AppState) -> Result<FavSet, String> {
    let bytes = state.ble.call(None, None, Op::GetStars, &[]).await?;
    FavSet::from_blob(&bytes).ok_or_else(|| "Badge returned unreadable stars".into())
}

#[tauri::command]
pub async fn sync_my_schedule(
    state: State<'_, AppState>,
    keys: Vec<String>,
    replace: bool,
) -> Result<usize, String> {
    // Serialize the read/modify/write with individual stars and timetable uploads.
    let cached = state.cached_schedule.lock().await;
    let sched = cached.as_ref().ok_or("Pull the badge schedule before importing favorites.")?;
    let current = read_stars(&state).await?;
    let next = schedule::import_stars(sched, &current, &keys, replace)?;
    if next == current {
        return Ok(next.keys().len());
    }

    // SetStarsBulk changes only stars. Match single-talk unstar semantics without
    // resetting the alarm lead time on any talk that stays in the export.
    let removed = if replace && current.keys().iter().any(|&key| !next.contains(key)) {
        let bytes = state.ble.call(None, None, Op::GetAlarms, &[]).await?;
        let alarms = AlarmService::from_blob(&bytes, Zone::Utc).ok_or("Badge returned unreadable alarms")?;
        schedule::removed_talk_alarms(&alarms, &current, &next)
    } else {
        Vec::new()
    };

    state.ble.call(None, None, Op::SetStarsBulk, &next.to_blob()).await?;
    for id in removed {
        state.ble.call(None, None, Op::DeleteAlarm, &id.to_le_bytes()).await.map_err(|e| {
            format!("Favorites replaced, but some old talk alarms may remain. Check Alarms: {e}")
        })?;
    }
    Ok(next.keys().len())
}

#[tauri::command]
pub async fn set_talk_star(
    state: State<'_, AppState>,
    event_key: String,
    starred: bool,
    lead_min: Option<u16>,
) -> Result<(), String> {
    let key: u64 = event_key.parse().map_err(|_| "Invalid talk key".to_string())?;
    let req = SetStarReq { event_key: key, starred, lead_min };
    let _guard = state.cached_schedule.lock().await;
    state.ble.call(None, None, Op::SetStar, &req.encode()).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Alarms
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_alarms(state: State<'_, AppState>) -> Result<Vec<AlarmDto>, String> {
    let settings_bytes = state.ble.call(None, None, Op::GetSettings, &[]).await?;
    let zone = Settings::try_decode(&settings_bytes).map(|s| s.zone).unwrap_or_default();
    let blob = state.ble.call(None, None, Op::GetAlarms, &[]).await?;
    let service =
        AlarmService::from_blob(&blob, zone).ok_or_else(|| "Badge returned unreadable alarms".to_string())?;

    Ok(service
        .entries()
        .iter()
        .map(|a| {
            let (hour, minute, days) = a.local_time(zone);
            let (is_talk, talk_key, travel_min) = match a.kind {
                Kind::Talk(t) => (true, Some(t.key.to_string()), Some(t.travel_min)),
                _ => (false, None, None),
            };
            AlarmDto {
                id: a.id,
                label: a.label.clone(),
                hour,
                minute,
                repeat_mask: days.mask(),
                repeat_label: days.to_string(),
                enabled: a.enabled(),
                is_talk,
                talk_key,
                travel_min,
                next_unix: a.next,
            }
        })
        .collect())
}

#[tauri::command]
pub async fn add_alarm(
    state: State<'_, AppState>,
    hour: u8,
    minute: u8,
    repeat_mask: u8,
    label: String,
) -> Result<u32, String> {
    if Repeat::from_mask(repeat_mask).is_none() {
        return Err("Invalid repeat mask".into());
    }
    let spec = AlarmSpec { id: None, hour, minute, repeat_mask, label };
    let reply = state.ble.call(None, None, Op::AddAlarm, &spec.encode_add()).await?;
    let id = u32::from_le_bytes(reply.try_into().map_err(|_| "Malformed add alarm reply".to_string())?);
    Ok(id)
}

#[tauri::command]
pub async fn edit_alarm(
    state: State<'_, AppState>,
    id: u32,
    hour: u8,
    minute: u8,
    repeat_mask: u8,
    label: String,
) -> Result<(), String> {
    let spec = AlarmSpec { id: Some(id), hour, minute, repeat_mask, label };
    let encoded = spec.encode_edit().ok_or_else(|| "Missing alarm id".to_string())?;
    state.ble.call(None, None, Op::EditAlarm, &encoded).await?;
    Ok(())
}

#[tauri::command]
pub async fn set_alarm_enabled(state: State<'_, AppState>, id: u32, enabled: bool) -> Result<(), String> {
    let req = SetAlarmEnabledReq { id, enabled };
    state.ble.call(None, None, Op::SetAlarmEnabled, &req.encode()).await?;
    Ok(())
}

#[tauri::command]
pub async fn delete_alarm(state: State<'_, AppState>, id: u32) -> Result<(), String> {
    state.ble.call(None, None, Op::DeleteAlarm, &id.to_le_bytes()).await?;
    Ok(())
}

#[tauri::command]
pub async fn clear_alarms(state: State<'_, AppState>) -> Result<u16, String> {
    let reply = state.ble.call(None, None, Op::ClearAlarms, &[]).await?;
    let count = u16::from_le_bytes(reply.try_into().map_err(|_| "Malformed clear alarms reply".to_string())?);
    Ok(count)
}
