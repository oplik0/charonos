//! Turns the state of the app into one picture.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use badge_ble::proto::vcard::{self, Contact, Field};
use badge_core::alarm::Kind;
use badge_core::schedule::model::Event;
use badge_core::schedule::query;
use badge_core::settings::{CardFields, IdleScreen};
use badge_ui as ui;

use super::cards::{self, short_url};
use super::{ALARM_FLIP_S, App, Dialog, Screen, Share};
use crate::board::charger::{self, Charge};
use crate::{clock, radio};

/// Keep the contact and the last alternate code separately so NO can restore
/// the contact without encoding it again. Never cache help or toast overlays.
#[derive(Default)]
pub(super) struct QrCache {
    card: Option<CachedCard>,
    code: Option<CachedCode>,
}

struct CachedCard {
    text: String,
    fields: CardFields,
    white_ground: bool,
    image: Box<ui::Frame>,
}

struct CachedCode {
    code: cards::Code,
    white_ground: bool,
    image: Box<ui::Frame>,
}

/// The name to list a card under.
pub fn card_name(text: &str) -> String {
    let label = Contact::parse(text).label();
    if label.is_empty() { "No name".into() } else { label }
}

impl App {
    pub(super) fn draw(&self, frame: &mut ui::Frame, qr: &mut QrCache) {
        let codes = self.draw_screen(frame, qr);
        if self.help {
            let keys = self.keys();
            let keys: Vec<_> = keys.iter().map(|&(key, action)| ui::KeyBinding { key, action }).collect();
            ui::key_help(frame, &ui::KeyHelp { keys: &keys });
        }
        if let Some((message, _)) = &self.toast
            && !self.help
        {
            ui::toast(frame, &ui::Toast { message });
        }
        // A QR code has to stay dark on white, so those screens do it themselves.
        if !self.settings.black_ground && !codes {
            frame.invert();
        }
    }

    /// Returns whether the screen took care of the ground colour itself.
    fn draw_screen(&self, frame: &mut ui::Frame, qr: &mut QrCache) -> bool {
        if self.ring.is_some() {
            self.draw_alarm(frame);
            return false;
        }
        if let Some(dialog) = &self.dialog {
            self.draw_dialog(frame, dialog);
            return false;
        }
        if let Some(sync) = &self.sync {
            ui::transfer(
                frame,
                &ui::Transfer {
                    title: if sync.schedule { "Schedule" } else { "Time" },
                    name: sync.doing,
                    status: ui::TransferStatus::Progress(sync.percent),
                },
            );
            return false;
        }
        match &self.screen {
            Screen::Home(IdleScreen::Name) => {
                let contact = Contact::parse(&self.card);
                let name = contact.label();
                ui::worn_name(
                    frame,
                    &ui::WornName {
                        name: &name,
                        url: short_url(&contact[Field::Url]),
                        battery: self.percent(),
                    },
                );
            }
            Screen::Home(IdleScreen::Clock) => self.draw_clock(frame),
            Screen::Light => {
                let charging = matches!(charger::power().charge, Charge::Charging);
                let level = self.settings.light;
                ui::light(frame, &ui::Light { level, battery: self.percent(), charging });
            }
            Screen::Home(IdleScreen::Card) | Screen::Card { code: 0 } => {
                let browsing = matches!(self.screen, Screen::Card { .. });
                if self.card.is_empty() {
                    let title = if browsing { "QR codes" } else { "My card" };
                    ui::question(frame, &ui::Question { title, detail: "Load it over USB" });
                    return false;
                }
                qr.draw_card(frame, &self.card, self.settings.qr_fields, !self.settings.black_ground);
                if browsing {
                    // Distinguish the code browser from the same contact at home.
                    ui::Font::REGULAR_14
                        .at(103, 79, 60)
                        .ink(self.settings.black_ground)
                        .draw(frame, "QR codes");
                }
                return true;
            }
            Screen::Card { code } => {
                let Some(code) = self.code(*code) else {
                    ui::question(frame, &ui::Question { title: "QR codes", detail: "Load it over USB" });
                    return false;
                };
                qr.draw_code(frame, code, !self.settings.black_ground);
                return true;
            }
            Screen::ReceivedCard { slot } => {
                if let Some(card) = self.received().iter().find(|c| c.slot == *slot) {
                    qr.draw_card(frame, card.text, CardFields::ALL, !self.settings.black_ground);
                    return true;
                }
                ui::question(frame, &ui::Question { title: "Card deleted", detail: "" });
            }
            Screen::Received { selected } => {
                let names: Vec<_> = self.received().iter().map(|c| card_name(c.text)).collect();
                let names: Vec<_> = names.iter().map(String::as_str).collect();
                ui::received_cards(frame, &ui::ReceivedCards { names: &names, selected: *selected });
            }
            Screen::Peers { share, selected } => {
                let title = match share {
                    Share::Card => "Send card to",
                    Share::Stars => "Send stars to",
                };
                let peers = radio::NODE.peers();
                let badges: Vec<_> = peers
                    .iter()
                    .map(|p| ui::Badge {
                        name: if p.name.is_empty() { "No name" } else { &p.name },
                        rssi: p.rssi,
                    })
                    .collect();
                // Badges come and go while the list is open.
                let selected = (*selected).min(badges.len().saturating_sub(1));
                ui::badge_picker(frame, &ui::BadgePicker { title, badges: &badges, selected });
            }
            Screen::Talks { day, mine, selected } => {
                let talks = self.talks(*day, *mine);
                let events: Vec<_> = talks.iter().filter_map(|i| self.event(*i)).collect();
                let times: Vec<_> = events.iter().map(|e| self.start_text(e)).collect();
                let talks: Vec<_> = events.iter().zip(&times).map(|(e, time)| self.talk(e, time)).collect();
                let day = *day as u8 + 1;
                ui::schedule(frame, &ui::Schedule { day, talks: &talks, selected: *selected });
            }
            Screen::Talk { index } => self.draw_talk(frame, *index),
            Screen::Changes { selected } => {
                let items: Vec<_> =
                    self.changes.iter().map(|(label, value)| ui::Setting { label, value }).collect();
                ui::settings(frame, &ui::Settings { items: &items, selected: *selected });
            }
            Screen::Alarms { selected }
            | Screen::Settings { selected }
            | Screen::Fields { selected }
            | Screen::Badges { selected }
            | Screen::Phone { selected }
            | Screen::Security { selected }
            | Screen::System { selected } => {
                let rows = self.rows();
                let items: Vec<_> = rows.iter().map(|(label, value)| ui::Setting { label, value }).collect();
                ui::settings(frame, &ui::Settings { items: &items, selected: *selected });
            }
            Screen::Choice { of, selected } => {
                let options = self.options(of);
                let names: Vec<_> = options.names.iter().map(String::as_str).collect();
                ui::value_picker(
                    frame,
                    &ui::ValuePicker {
                        label: &options.title,
                        options: &names,
                        selected: *selected,
                        current: options.current,
                    },
                );
            }
            Screen::Entry { of, typed } => {
                ui::entry(
                    frame,
                    &ui::Entry {
                        label: of.label(),
                        value: &of.shown(typed),
                        cursor: usize::MAX,
                        kind: ui::EntryKind::Number,
                        unit: of.unit(),
                    },
                );
            }
        }
        false
    }

    fn percent(&self) -> u8 {
        // Full until the first measurement, so that no warning flashes up.
        self.reading.map_or(100, |r| r.percent)
    }

    fn event(&self, index: usize) -> Option<&Event> {
        self.schedule.as_ref()?.events.get(index)
    }

    /// Always 24 hours, as in the printed programme.
    fn start_text(&self, event: &Event) -> String {
        let local = self.settings.zone.to_local(event.start);
        format!("{:02}:{:02}", local.hour, local.minute)
    }

    fn talk<'a>(&'a self, event: &'a Event, time: &'a str) -> ui::Talk<'a> {
        let room = self.schedule.as_ref().and_then(|s| s.rooms.get(usize::from(event.room)));
        ui::Talk {
            time,
            title: &event.title,
            room: room.map_or("", String::as_str),
            starred: self.stars.contains(event.key),
        }
    }

    fn draw_clock(&self, frame: &mut ui::Frame) {
        let now = clock::now();
        let events: Vec<_> = now
            .map(|now| self.upcoming(now))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|i| self.event(i))
            .collect();
        let times: Vec<_> = events.iter().map(|e| self.start_text(e)).collect();
        let upcoming: Vec<_> = events.iter().zip(&times).map(|(e, time)| self.talk(e, time)).collect();
        let time = now.map(|now| {
            let local = self.settings.zone.to_local(now);
            let twelve_hour = !self.settings.use_24h;
            ui::ClockTime { hour: local.hour, minute: local.minute, twelve_hour }
        });
        ui::clock(frame, &ui::Clock { time, upcoming: &upcoming, battery: self.percent() });
    }

    fn draw_talk(&self, frame: &mut ui::Frame, index: usize) {
        let (Some(schedule), Some(event)) = (&self.schedule, self.event(index)) else {
            return frame.clear(false);
        };
        let time = self.start_text(event);
        let starred = self.stars.contains(event.key);
        let others =
            if starred { query::conflicts(schedule, (&self.stars, &self.alarms), index) } else { Vec::new() };
        let conflicts: Vec<_> = others.iter().map(|i| schedule.events[*i].title.as_str()).collect();
        let friends = self.friends.nicks_for(event.key);
        let with = if friends.is_empty() { String::new() } else { format!("With {}", friends.join(", ")) };
        ui::talk_detail(
            frame,
            &ui::TalkDetail {
                talk: self.talk(event, &time),
                speakers: &with,
                description: &event.description,
                alarm_minutes: self.lead_of(index),
                conflicts: &conflicts,
            },
        );
    }

    fn draw_alarm(&self, frame: &mut ui::Frame) {
        let (Some(ring), Some(alarm)) = (&self.ring, self.alarms.ringing()) else {
            return;
        };
        let seconds = ring.since.elapsed().as_secs();
        // The disc rises in three refreshes, then the screen turns over.
        let rise = [34, 67, 100][seconds.min(2) as usize];
        let inverted = (seconds / ALARM_FLIP_S) % 2 == 1;
        if let Kind::Talk(talk) = alarm.kind {
            let left = (talk.start - clock::now().unwrap_or(talk.start)).max(0);
            let event = self.schedule.as_ref().and_then(|s| s.events.iter().find(|e| e.key == talk.key));
            let view = event.map(|e| self.talk(e, ""));
            ui::talk_alarm(
                frame,
                &ui::TalkAlarm {
                    title: view.as_ref().map_or(&alarm.label, |t| t.title),
                    minutes: (left + 59) as u16 / 60,
                    room: view.as_ref().map_or("", |t| t.room),
                    rise,
                    inverted,
                },
            );
        } else {
            let (hour, minute, _) = alarm.local_time(self.settings.zone);
            let time = self.time_text(hour, minute);
            ui::alarm(frame, &ui::Alarm { label: &alarm.label, time: &time, rise, inverted });
        }
    }

    fn draw_dialog(&self, frame: &mut ui::Frame, dialog: &Dialog) {
        match dialog {
            Dialog::Offer => {
                let Some(offer) = radio::NODE.pending() else {
                    return frame.clear(false);
                };
                let known = offer.known_name();
                let name = known.unwrap_or(&offer.offered_name);
                ui::incoming_card(
                    frame,
                    &ui::IncomingCard {
                        title: if offer.mime == vcard::MIME { "Accept card?" } else { "Accept stars?" },
                        name: if name.is_empty() { "No name" } else { name },
                        known: known.is_some(),
                        bytes: offer.total_len as u32,
                    },
                );
            }
            Dialog::Card { title, detail, .. } => ui::question(frame, &ui::Question { title, detail }),
            Dialog::Code(code) => ui::pairing(frame, &ui::Pairing { code: *code }),
            Dialog::Running { sending } => ui::transfer(
                frame,
                &ui::Transfer {
                    title: if *sending { "Sending" } else { "Receiving" },
                    name: &self.partner,
                    status: ui::TransferStatus::Progress(radio::NODE.progress(*sending)),
                },
            ),
            Dialog::Ended { title, error, .. } => ui::transfer(
                frame,
                &ui::Transfer {
                    title,
                    name: &self.partner,
                    status: error.map_or(ui::TransferStatus::Done, ui::TransferStatus::Failed),
                },
            ),
        }
    }

    /// What the keys do now, for the overlay that holding 3 opens.
    fn keys(&self) -> Vec<(&'static str, &'static str)> {
        let list = [("2 8", "Move"), ("YES", "Open"), ("NO", "Back")];
        let specific: &[_] = match (&self.dialog, &self.screen) {
            (Some(Dialog::Offer), _) => &[("YES", "Accept"), ("NO", "Decline")],
            (Some(Dialog::Code(_)), _) => &[("YES", "Same code"), ("NO", "Different")],
            (Some(Dialog::Running { sending: true }), _) => &[("NO", "Cancel")],
            (Some(Dialog::Card { asks: true, .. }), _) => &[("YES", "Allow"), ("NO", "Refuse")],
            (Some(_), _) => &[],
            (None, Screen::Home(_)) => &[
                ("1", "Name"),
                ("2", "Clock"),
                ("3", "Schedule"),
                ("4", "My card"),
                ("5", "Send card"),
                ("6", "Cards"),
                ("7", "Alarms"),
                ("8", "Settings"),
                ("9", "My talks"),
                ("hold 0", "Light"),
                ("YES", "My card"),
                ("NO", "Name"),
            ],
            (None, Screen::Light) => &[("4 6", "Darker, brighter"), ("NO", "Back")],
            (None, Screen::Card { .. }) => &[
                ("1", "Contact"),
                ("2", "Website"),
                ("3", "Signal"),
                ("4-9", "Your codes"),
                ("YES", "Send card"),
                ("NO", "Back"),
            ],
            (None, Screen::Peers { .. }) => &[("2 8", "Move"), ("YES", "Send"), ("NO", "Back")],
            (None, Screen::ReceivedCard { .. }) => &[("YES", "Delete"), ("NO", "Back")],
            (None, Screen::Talks { .. }) => &[
                ("2 8", "Move"),
                ("4 6", "Day"),
                ("5", "Star"),
                ("9", "Mine or all"),
                ("7", "Send stars"),
                ("YES", "Open"),
                ("NO", "Back"),
            ],
            (None, Screen::Talk { .. }) => &[("4 6", "Other talks"), ("YES", "Star, alarm"), ("NO", "Back")],
            (None, Screen::Choice { .. }) => &[("2 8", "Move"), ("YES", "Choose"), ("NO", "Back")],
            (None, Screen::Entry { .. }) => &[("0-9", "Type"), ("YES", "Done"), ("NO", "Delete, back")],
            (None, _) => &list,
        };
        specific.to_vec()
    }
}

impl QrCache {
    fn draw_card(&mut self, frame: &mut ui::Frame, text: &str, fields: CardFields, white_ground: bool) {
        if let Some(c) = &self.card
            && c.text == text
            && c.fields == fields
            && c.white_ground == white_ground
        {
            return frame.clone_from(&c.image);
        }
        let mut image = self.card.take().map(|c| c.image).unwrap_or_default();
        let contact = Contact::parse(text);
        let name = contact.label();
        ui::vcard(
            &mut image,
            &ui::VCard {
                name: if name.is_empty() { "No name" } else { &name },
                url: short_url(&contact[Field::Url]),
                payload: &cards::for_qr(text, fields),
                white_ground,
            },
        );
        frame.clone_from(&image);
        self.card = Some(CachedCard { text: text.into(), fields, white_ground, image });
    }

    fn draw_code(&mut self, frame: &mut ui::Frame, code: cards::Code, white_ground: bool) {
        if let Some(c) = &self.code
            && c.code.text == code.text
            && c.code.label == code.label
            && c.white_ground == white_ground
        {
            return frame.clone_from(&c.image);
        }
        let mut image = self.code.take().map(|c| c.image).unwrap_or_default();
        ui::qr(&mut image, &ui::Qr { label: &code.label, payload: &code.text, white_ground });
        frame.clone_from(&image);
        self.code = Some(CachedCode { code, white_ground, image });
    }
}
