//! Own card, received cards and transfers with other badges.

use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};
use core::sync::atomic::Ordering;

use badge_ble::proto::vcard::{self, Contact, Field};
use badge_ble::proto::{Addr, Name, Reason};
use badge_ble::trouble_host::prelude::{BondInformation, Identity, LongTermKey, SecurityLevel};
use badge_ble::{MAX_BONDS, from_addr, to_addr};
use badge_core::friends::book::Friend;
use badge_core::friends::payload::{self, FavPayload};
use badge_core::settings::CardFields;
use embassy_time::{Duration, Instant};

use super::{App, Dialog, RESULT, Screen, Share, move_in};
use crate::board::keypad::Key;
use crate::store::{Error, key};
use crate::{card, clock, radio};

pub const SCAN: Duration = Duration::from_secs(60);
/// The most that fits in the largest QR code the screen can show.
const QR_MAX: usize = 271;
/// Up to here each module is three pixels wide instead of two.
const QR_SHARP: usize = 106;
/// The name other badges see before there is an own card.
const NO_NAME: &str = "Charon";
/// Address, its kind, key and age, followed by the name.
const BOND_LEN: usize = 6 + 1 + 16 + 4;

/// A code the number keys choose, with its label.
pub struct Code {
    pub label: String,
    pub text: String,
}

/// The card without the fields that `mask` leaves out.
fn with_fields(card: &str, mask: CardFields) -> String {
    if mask == CardFields::ALL {
        return card.into();
    }
    let mut contact = Contact::parse(card);
    let label = contact.label();
    for field in Field::ALL {
        if mask.0 & 1 << field as u16 == 0 {
            contact[field].clear();
        }
    }
    contact[Field::DisplayName] = label;
    contact.edit(card)
}

/// A card that fits in a QR code. The least important fields go first.
pub fn for_qr(card: &str, mask: CardFields) -> String {
    // Phones read either line end, and the short one saves space.
    let short = |card: &str| card.trim_end().replace("\r\n", "\n");
    let filtered = with_fields(card, mask);
    if filtered.len() <= QR_MAX && mask == CardFields::ALL {
        return short(&filtered);
    }
    // Only the known fields, without the lines other software added.
    let mut contact = Contact::parse(&filtered);
    let mut text = short(&contact.to_card());
    if text.len() > QR_SHARP {
        // The display name is enough for a vCard 4.0.
        let mut named = contact.clone();
        named[Field::DisplayName] = named.label();
        named.given_name.clear();
        named.family_name.clear();
        let bare = short(&named.to_card());
        if bare.len() <= QR_SHARP {
            return bare;
        }
    }
    for field in Field::ALL.into_iter().skip(1).rev() {
        if text.len() <= QR_MAX {
            break;
        }
        contact[field].clear();
        text = short(&contact.to_card());
    }
    text
}

pub fn short_url(url: &str) -> &str {
    let url = url.strip_prefix("https://").or(url.strip_prefix("http://")).unwrap_or(url);
    url.strip_suffix('/').unwrap_or(url)
}

/// A received card with the time it came.
pub struct Received<'a> {
    pub slot: u16,
    pub at: i64,
    pub text: &'a str,
}

impl App {
    /// The received cards, newest first.
    pub(super) fn received(&self) -> Vec<Received<'_>> {
        let mut cards: Vec<_> = self
            .store
            .range(key::CARDS, vcard::MAX_CARDS)
            .filter_map(|(k, v)| {
                let (at, text) = v.split_first_chunk::<8>()?;
                let text = core::str::from_utf8(text).ok()?;
                Some(Received { slot: k - key::CARDS, at: i64::from_le_bytes(*at), text })
            })
            .collect();
        cards.sort_by_key(|c| core::cmp::Reverse(c.at));
        cards
    }

    pub(super) fn count_cards(&self) {
        let fits = self.store.range(key::CARDS, vcard::MAX_CARDS).count() < vcard::MAX_CARDS;
        radio::CARD_FITS.store(fits, Ordering::Relaxed);
    }

    pub(super) async fn put_card(&mut self, slot: u16, text: &str) -> Result<(), Error> {
        // Cards from before the clock was set still need an order.
        let newest = self.received().first().map_or(0, |c| c.at);
        let at = clock::now().unwrap_or(0).max(newest + 1);
        let mut record = at.to_le_bytes().to_vec();
        record.extend_from_slice(text.as_bytes());
        let result = self.store.set(key::CARDS + slot, &record).await;
        self.count_cards();
        result
    }

    /// Stores a received card, once. Returns its slot.
    pub(super) async fn add_card(&mut self, data: &[u8]) -> Result<u16, String> {
        let text = vcard::to_stored(data).map_err(|e| format!("{e}"))?;
        let cards = self.received();
        if let Some(same) = cards.iter().find(|c| c.text == text) {
            return Ok(same.slot);
        }
        let free = (0..vcard::MAX_CARDS as u16)
            .find(|slot| cards.iter().all(|c| c.slot != *slot))
            .ok_or("Card list full")?;
        self.put_card(free, &text).await.map_err(|e| format!("{e}"))?;
        Ok(free)
    }

    pub(super) async fn delete_card(&mut self, slot: u16) -> Result<(), Error> {
        let result = self.store.remove(key::CARDS + slot).await;
        self.count_cards();
        result
    }

    /// Follows a new own card.
    pub(super) fn card_changed(&mut self) {
        let label = Contact::parse(&self.card).label();
        radio::NODE.set_name(if label.is_empty() { NO_NAME } else { &label });
        self.dirty = true;
    }

    /// The code behind a number key. The first is the contact itself.
    pub(super) fn code(&self, number: u8) -> Option<Code> {
        let own = |label: &str, text: String| (!text.is_empty()).then(|| Code { label: label.into(), text });
        let mut contact = Contact::parse(&self.card);
        let mut take = |field: Field| core::mem::take(&mut contact[field]);
        match number {
            2 => own("Website", take(Field::Url)),
            3 => {
                let handle = take(Field::Signal);
                // Signal opens chats from numbers only through this address.
                let link =
                    if handle.starts_with('+') { format!("https://signal.me/#p/{handle}") } else { handle };
                own("Signal", link)
            }
            _ => {
                let record = self.store.get(key::QR + u16::from(number))?;
                let (label, text) = core::str::from_utf8(record).ok()?.split_once('\n')?;
                own(label, text.into())
            }
        }
    }

    pub(super) fn on_card_key(&mut self, code: u8, key: Key) {
        match key {
            Key::Digit(0 | 1) => self.go(Screen::Card { code: 0 }),
            Key::Digit(number) => {
                if self.code(number).is_some() {
                    self.go(Screen::Card { code: number });
                } else {
                    self.say(format!("No code on {number}"));
                }
            }
            Key::Yes => self.open(Screen::Peers { share: Share::Card, selected: 0 }),
            Key::No if code != 0 => self.go(Screen::Card { code: 0 }),
            Key::No => self.close(),
        }
    }

    pub(super) fn on_received_key(&mut self, selected: usize, key: Key) {
        let cards = self.received();
        if let Some(selected) = move_in(cards.len(), selected, key) {
            return self.go(Screen::Received { selected });
        }
        match key {
            Key::Yes => {
                if let Some(slot) = cards.get(selected).map(|c| c.slot) {
                    self.open(Screen::ReceivedCard { slot });
                }
            }
            Key::No => self.close(),
            Key::Digit(_) => {}
        }
    }

    pub(super) fn on_peer_key(&mut self, share: Share, selected: usize, key: Key) {
        let peers = radio::NODE.peers();
        if let Some(selected) = move_in(peers.len(), selected, key) {
            return self.go(Screen::Peers { share, selected });
        }
        match key {
            Key::Yes => {}
            Key::No => return self.close(),
            Key::Digit(_) => return,
        }
        let Some(peer) = peers.get(selected) else {
            return radio::NODE.scan(SCAN);
        };
        let (mime, bytes) = match share {
            Share::Card if self.card.is_empty() => return self.say("Load your card over USB first"),
            Share::Card => {
                let card = with_fields(&self.card, self.settings.bluetooth_fields);
                (vcard::MIME, card.into_bytes())
            }
            Share::Stars => {
                let Some(schedule) = &self.schedule else {
                    return self.say("No schedule loaded");
                };
                let nick = Contact::parse(&self.card).label();
                let nick = if nick.is_empty() { NO_NAME.into() } else { nick };
                let keys = self.stars.keys().to_vec();
                (payload::MIME, payload::encode(&FavPayload { year: schedule.year, nick, keys }))
            }
        };
        if radio::NODE.send(peer.addr, mime, &bytes) {
            self.partner = peer.name.as_str().into();
            self.dialog = Some(Dialog::Running { sending: true });
        } else {
            self.say("Still sending");
        }
    }

    pub(super) fn on_dialog_key(&mut self, key: Key) {
        let node = &radio::NODE;
        match (&self.dialog, key) {
            (Some(Dialog::Offer), Key::Yes | Key::No) => {
                node.respond(key == Key::Yes);
                self.dialog = (key == Key::Yes).then_some(Dialog::Running { sending: false });
            }
            (Some(Dialog::Code(_)), Key::Yes | Key::No) => {
                node.confirm_code(key == Key::Yes);
                self.dialog = Some(Dialog::Running { sending: node.sending().is_some() });
            }
            (Some(Dialog::Running { sending: true }), Key::No) => node.cancel_send(),
            (Some(Dialog::Ended { .. }), _) => self.dialog = None,
            (Some(Dialog::Card { asks: true, .. }), Key::Yes | Key::No) => {
                card::ANSWER.signal(key == Key::Yes);
                self.dialog = None;
            }
            _ => {}
        }
    }

    pub(super) fn on_transfer_ended(&mut self, sending: bool, result: Result<(), Reason>) {
        let shown = self.dialog.take().is_some();
        // Declined or cancelled here, so the user knows.
        if result.is_err() && !shown || result == Err(Reason::Cancelled) && sending {
            return;
        }
        let title = match (&result, sending) {
            (Err(_), _) => "Failed",
            (Ok(()), true) => "Sent",
            (Ok(()), false) => "Saved",
        };
        let error = result.err().map(describe);
        self.dialog = Some(Dialog::Ended { title, error, until: Instant::now() + RESULT });
    }

    /// Stores what another badge sent.
    pub(super) async fn receive(&mut self, mime: &str, bytes: &[u8]) -> bool {
        let result = if mime == vcard::MIME {
            self.add_card(bytes).await.map(|_| ())
        } else {
            self.add_friend(bytes).await
        };
        let from = &self.partner;
        match &result {
            Ok(()) => log::info!("[app] stored {mime} from {from}"),
            Err(e) => log::warn!("[app] {mime} from {from}: {e}"),
        }
        result.is_ok()
    }

    async fn add_friend(&mut self, bytes: &[u8]) -> Result<(), String> {
        let schedule = self.schedule.as_ref().ok_or("No schedule loaded")?;
        let sent = payload::decode_for(bytes, schedule.year).map_err(|e| format!("{e:?}"))?;
        let received_at = clock::now().unwrap_or(0);
        self.friends
            .upsert(Friend { nick: sent.nick, received_at, keys: sent.keys })
            .map_err(|_| "Friend list full")?;
        let blob = self.friends.to_blob();
        self.store.set_long(key::FRIENDS, &blob).await.map_err(|e| format!("{e}"))
    }

    pub(super) fn load_bonds(&self) {
        let mut bonds: Vec<_> =
            self.store.range(key::BONDS, MAX_BONDS).filter_map(|(_, record)| decode_bond(record)).collect();
        bonds.sort_by_key(|(age, ..)| *age);
        let bonds = bonds.into_iter().map(|(_, bond, name)| (bond, name)).collect();
        radio::BONDS.lock(|b| b.replace(bonds));
    }

    /// Record number and age of a stored bond.
    fn bond_of(&self, addr: Addr) -> Option<u16> {
        self.store
            .range(key::BONDS, MAX_BONDS)
            .find(|(_, record)| decode_bond(record).is_some_and(|(_, b, _)| to_addr(b.identity.addr) == addr))
            .map(|(k, _)| k)
    }

    pub(super) async fn remember(&mut self, bond: &BondInformation, name: &Name) {
        let addr = to_addr(bond.identity.addr);
        let records: Vec<_> = self
            .store
            .range(key::BONDS, MAX_BONDS)
            .filter_map(|(k, record)| Some((decode_bond(record)?.0, k)))
            .collect();
        let age = records.iter().map(|(age, _)| age + 1).max().unwrap_or(0);
        let free = (key::BONDS..).take(MAX_BONDS).find(|k| records.iter().all(|(_, r)| r != k));
        let oldest = records.iter().min().map(|(_, k)| *k);
        let Some(slot) = self.bond_of(addr).or(free).or(oldest) else { return };
        let mut record = vec![0; BOND_LEN];
        record[..6].copy_from_slice(&addr.bytes);
        record[6] = addr.random.into();
        record[7..23].copy_from_slice(&bond.ltk.to_le_bytes());
        record[23..].copy_from_slice(&age.to_le_bytes());
        record.extend_from_slice(name.as_bytes());
        let result = self.store.set(slot, &record).await;
        self.stored(result);
        self.load_bonds();
    }

    pub(super) async fn forget(&mut self, addr: Addr) {
        if let Some(slot) = self.bond_of(addr) {
            let result = self.store.remove(slot).await;
            self.stored(result);
            self.load_bonds();
        }
    }
}

fn decode_bond(record: &[u8]) -> Option<(u32, BondInformation, Name)> {
    let (fixed, name) = record.split_at_checked(BOND_LEN)?;
    let addr = Addr { bytes: fixed[..6].try_into().ok()?, random: fixed[6] != 0 };
    let bond = BondInformation {
        ltk: LongTermKey::from_le_bytes(fixed[7..23].try_into().ok()?),
        identity: Identity { addr: from_addr(addr), irk: None },
        // Only bonds whose code the user compared are ever stored.
        security_level: SecurityLevel::EncryptedAuthenticated,
        is_bonded: true,
    };
    let name = Name::try_from(core::str::from_utf8(name).ok()?).ok()?;
    Some((u32::from_le_bytes(fixed[23..].try_into().ok()?), bond, name))
}

fn describe(reason: Reason) -> &'static str {
    match reason {
        Reason::None => "No reason given",
        Reason::NoHandler => "Not supported there",
        Reason::UserDeclined => "Declined",
        Reason::TooLarge => "Too large",
        Reason::Busy => "The other badge is busy",
        Reason::Timeout => "No answer",
        Reason::BadFrame | Reason::CrcMismatch => "Damaged on the way",
        Reason::Disconnected => "Connection lost",
        Reason::PairFailed => "Pairing failed, try again",
        Reason::Refused => "Not accepted",
        Reason::Unconfirmed => "May not have arrived",
        Reason::Cancelled => "Cancelled",
        Reason::PeerSending => "The other badge is sending",
    }
}
