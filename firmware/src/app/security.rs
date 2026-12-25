//! The PIN and the smartcard. Nothing else on the badge asks for a PIN.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use badge_ble::proto::vcard::Contact;
use badge_piv::{Key, Request, pin};

use super::menu::{Choice, Entry};
use super::{App, Dialog, Screen};
use crate::card::{self, Digits, Event, Job};

fn attempts() -> Option<u8> {
    card::state().attempts
}

fn key_name(key: Key) -> &'static str {
    match key {
        Key::Authentication => "Login key",
        Key::Signature => "Signing key",
        Key::KeyManagement => "Mail key",
    }
}

fn digits(typed: &str) -> Digits {
    Digits::new(typed.as_bytes().to_vec())
}

impl App {
    pub(super) fn security_rows(&self) -> Vec<(String, String)> {
        let state = match attempts() {
            None => "Not set".into(),
            Some(0) => "Used up".into(),
            Some(1) => "1 try left".into(),
            Some(left) => format!("{left} tries left"),
        };
        let mut rows = vec![("PIN".into(), state)];
        if attempts().is_some() {
            for (key, exists) in Key::ALL.into_iter().zip(card::state().keys) {
                rows.push((key_name(key).into(), if exists { "Set" } else { "None" }.into()));
            }
            rows.push(("Erase the smartcard".into(), String::new()));
        }
        rows
    }

    pub(super) fn pick_security(&mut self, selected: usize) {
        let typed = String::new();
        match (selected, attempts()) {
            (0, None) => self.open(Screen::Entry { of: Entry::PinNew { old: None }, typed }),
            (0, Some(0)) => self.say("Erase the smartcard first"),
            (0, Some(_)) => self.open(Screen::Entry { of: Entry::PinOld, typed }),
            (row @ 1..=3, _) => {
                let key = Key::ALL[row - 1];
                if card::state().keys[row - 1] {
                    self.choose(Choice::ReplaceKey(key));
                } else {
                    self.open(Screen::Entry { of: Entry::PinForKey(key), typed });
                }
            }
            _ => self.choose(Choice::EraseCard),
        }
    }

    /// The next step after a typed PIN.
    pub(super) fn enter_pin(&mut self, of: Entry, typed: &str) {
        if typed.len() < pin::MIN {
            return self.say(format!("At least {} digits", pin::MIN));
        }
        let next = match of {
            Entry::PinForKey(key) => {
                self.close();
                let label = Contact::parse(&self.card).label();
                let name = if label.is_empty() { "Charon".into() } else { label };
                return self.card_job(Job::CreateKey { key, name, pin: digits(typed) });
            }
            Entry::PinOld => Entry::PinNew { old: Some(typed.into()) },
            Entry::PinNew { old } => Entry::PinRepeat { old, new: typed.into() },
            Entry::PinRepeat { old, new } if new == typed => {
                self.close();
                return self.card_job(match old {
                    None => Job::SetPin(digits(typed)),
                    Some(old) => Job::ChangePin(digits(&old), digits(typed)),
                });
            }
            Entry::PinRepeat { old, .. } => {
                self.say("Not the same, once more");
                Entry::PinNew { old }
            }
            _ => return,
        };
        self.go(Screen::Entry { of: next, typed: String::new() });
    }

    pub(super) fn card_job(&mut self, job: Job) {
        if card::JOBS.try_send(job).is_err() {
            return self.say("The smartcard is busy");
        }
        self.dialog =
            Some(Dialog::Card { title: "One moment", detail: "Talking to the secure element", asks: false });
        self.dirty = true;
    }

    pub(super) fn on_card(&mut self, event: Event) {
        self.dirty = true;
        match event {
            Event::Ask(request) => {
                self.wake();
                let (title, detail) = match request {
                    Request::Sign => ("Sign?", "The computer wants a signature"),
                    Request::CreateKey(Key::Authentication) => ("New login key?", "Replaces the old one"),
                    Request::CreateKey(Key::Signature) => ("New sign key?", "Replaces the old one"),
                    Request::CreateKey(Key::KeyManagement) => {
                        ("New mail key?", "Old messages can no longer be read")
                    }
                    Request::StoreData => ("Store data?", "The computer changes a certificate"),
                };
                self.dialog = Some(Dialog::Card { title, detail, asks: true });
            }
            Event::Withdraw => self.dialog = None,
            Event::Done(result) => {
                self.dialog = None;
                match result {
                    Ok(()) if attempts().is_none() => self.say("Smartcard erased"),
                    Ok(()) if card::state().usb => self.say("Done"),
                    // USB gets the reader only when the badge starts.
                    Ok(()) => self.say("Done. Restart for USB"),
                    Err(pin::Error::Wrong(left)) => self.say(format!("Wrong PIN, {left} left")),
                    Err(pin::Error::Blocked) => self.say("Wrong PIN, no tries left"),
                    Err(e) => {
                        log::error!("[card] {e:?}");
                        self.say("The secure element failed");
                    }
                }
            }
            #[cfg(feature = "debug-console")]
            Event::Answer(answer) => {
                let hex: String = answer.iter().map(|b| format!("{b:02x}")).collect();
                crate::reply!("APDU {hex}");
            }
        }
    }
}
