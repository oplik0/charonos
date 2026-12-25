//! Settings, alarms and every list to pick from.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use alloc::{format, vec};

use badge_ble::proto::Addr;
use badge_ble::proto::vcard::Field;
use badge_ble::trouble_host::prelude::Identity;
use badge_core::alarm::{Error, Kind, Repeat};
use badge_core::civil::{civil_from_days, days_from_civil};
use badge_core::settings::{Bluetooth, IdleScreen};
use badge_core::tz::Zone;
use badge_piv::Key as CardKey;

use super::{App, Screen, move_in, talks::LEADS};
use crate::board::charger::{self, Charge};
use crate::board::keypad::Key;
use crate::board::light::MAX_LEVEL;
use crate::board::panel::Refresh;
use crate::card::Job;
use crate::{boot, clock, radio};

#[derive(Clone, Copy, PartialEq)]
pub enum Item {
    Light,
    LightTime,
    Bluetooth,
    Lead,
    Snooze,
    Blink,
    Zone,
    Hours,
    Time,
    Idle,
    IdleTime,
    Ground,
    Clean,
    Fields,
    Badges,
    Phone,
    Sync,
    Security,
    System,
}

const ITEMS: [(Item, &str); 19] = [
    (Item::Light, "Light"),
    (Item::LightTime, "Light stays on"),
    (Item::Bluetooth, "Bluetooth"),
    (Item::Lead, "Talk alarm"),
    (Item::Snooze, "Snooze"),
    (Item::Blink, "Alarm light"),
    (Item::Zone, "Time zone"),
    (Item::Hours, "Hours"),
    (Item::Time, "Set the time"),
    (Item::Idle, "When idle"),
    (Item::IdleTime, "Idle after"),
    (Item::Ground, "Ground"),
    (Item::Clean, "Clean the screen"),
    (Item::Fields, "Card fields"),
    (Item::Badges, "Known badges"),
    (Item::Phone, "Phone"),
    (Item::Sync, "Wi-Fi"),
    (Item::Security, "Security"),
    (Item::System, "System"),
];

const LIGHT_TIMES: [u16; 6] = [5, 10, 20, 30, 60, 300];
const SNOOZES: [u8; 5] = [1, 3, 5, 10, 15];
const IDLE_TIMES: [u16; 6] = [15, 30, 60, 120, 300, 600];
const REPEATS: [(Repeat, &str); 4] = [
    (Repeat::ONCE, "Once"),
    (Repeat::DAILY, "Every day"),
    (Repeat::WEEKDAYS, "Weekdays"),
    (Repeat::WEEKEND, "Weekends"),
];

/// A question with a list of answers.
#[derive(Clone, PartialEq)]
pub enum Choice {
    Item(Item),
    /// What to do about a talk.
    Star(usize),
    Received(u16),
    Alarm(u32),
    /// The last step of a new or changed alarm.
    Repeat {
        id: Option<u32>,
        hour: u8,
        minute: u8,
    },
    Forget(Addr),
    ForgetPhone(Identity),
    PowerOff,
    Sync,
    EraseCard,
    ReplaceKey(CardKey),
}

/// A number to type.
#[derive(Clone, PartialEq)]
pub enum Entry {
    AlarmTime(Option<u32>),
    Date,
    Time { days: i64 },
    PinOld,
    PinForKey(CardKey),
    PinNew { old: Option<String> },
    PinRepeat { old: Option<String>, new: String },
}

impl Entry {
    pub fn label(&self) -> &'static str {
        match self {
            Self::AlarmTime(_) => "Alarm at",
            Self::Date => "Date",
            Self::Time { .. } => "Time",
            Self::PinOld => "PIN so far",
            Self::PinForKey(_) => "PIN",
            Self::PinNew { .. } => "New PIN",
            Self::PinRepeat { .. } => "Repeat the PIN",
        }
    }

    pub fn unit(&self) -> &'static str {
        match self {
            Self::Date => "Year, month, day",
            _ if self.is_pin() => "6 to 8 digits",
            _ => "24 hours",
        }
    }

    fn is_pin(&self) -> bool {
        matches!(self, Self::PinOld | Self::PinForKey(_) | Self::PinNew { .. } | Self::PinRepeat { .. })
    }

    fn len(&self) -> usize {
        if *self == Self::Date || self.is_pin() { 8 } else { 4 }
    }

    /// The digits with their separators, or a dot for each digit of a PIN.
    pub fn shown(&self, typed: &str) -> String {
        if self.is_pin() {
            return typed.chars().map(|_| '•').collect();
        }
        let (separator, at): (char, &[usize]) = match self {
            Self::Date => ('-', &[4, 6]),
            _ => (':', &[2]),
        };
        let mut out = String::new();
        for (i, digit) in typed.chars().enumerate() {
            if at.contains(&i) {
                out.push(separator);
            }
            out.push(digit);
        }
        out
    }
}

pub struct Options {
    pub title: String,
    pub names: Vec<String>,
    /// The saved answer, past the end if there is none.
    pub current: usize,
}

/// Hour and minute from four digits.
fn parse_time(typed: &str) -> Option<(u8, u8)> {
    let (hour, minute) = (typed.get(..2)?.parse().ok()?, typed.get(2..)?.parse().ok()?);
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// Days since 1970 from eight digits, if that date exists.
fn parse_date(typed: &str) -> Option<i64> {
    let year = typed.get(..4)?.parse().ok()?;
    let (month, day) = (typed.get(4..6)?.parse().ok()?, typed.get(6..)?.parse().ok()?);
    if !(2020..2100).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    (civil_from_days(days) == (year, month, day)).then_some(days)
}

fn duration(seconds: u16) -> String {
    if seconds < 60 { format!("{seconds} s") } else { format!("{} min", seconds / 60) }
}

fn lead_name(minutes: u16) -> String {
    if minutes == 0 { "At the start".into() } else { format!("{minutes} min before") }
}

fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

fn position<T: PartialEq>(list: &[T], value: &T) -> usize {
    list.iter().position(|v| v == value).unwrap_or(list.len())
}

fn field_name(field: Field) -> &'static str {
    match field {
        Field::DisplayName => "Name",
        Field::Organization => "Organisation",
        Field::Title => "Title",
        Field::Email => "Email",
        Field::Mobile => "Mobile",
        Field::HomePhone => "Home phone",
        Field::WorkPhone => "Work phone",
        Field::Url => "Website",
        Field::Telegram => "Telegram",
        Field::Signal => "Signal",
        Field::Matrix => "Matrix",
        Field::Threema => "Threema",
        Field::Social => "Social",
        Field::Note => "Note",
    }
}

/// Everything after the name, which every card needs.
const FIELDS: &[Field] = {
    let (_, rest) = Field::ALL.split_at(1);
    rest
};

impl App {
    pub(super) fn choose(&mut self, of: Choice) {
        let options = self.options(&of);
        let current = options.current;
        let selected = if current < options.names.len() { current } else { 0 };
        self.open(Screen::Choice { of, selected });
    }

    pub(super) fn options(&self, of: &Choice) -> Options {
        let s = &self.settings;
        let list = |title: &str, names: &[&str], current| Options {
            title: title.into(),
            names: names.iter().map(|n| (*n).into()).collect(),
            current,
        };
        let many = |title: &str, names: Vec<String>, current| Options { title: title.into(), names, current };
        match of {
            Choice::Item(item) => {
                let title = ITEMS.iter().find(|(i, _)| i == item).map_or("", |(_, name)| name);
                match item {
                    Item::Light => {
                        let names =
                            (0..=MAX_LEVEL).map(|l| if l == 0 { "Off".into() } else { l.to_string() });
                        many(title, names.collect(), s.light.into())
                    }
                    Item::LightTime => {
                        let names = LIGHT_TIMES.map(duration).into();
                        many(title, names, position(&LIGHT_TIMES, &s.light_seconds))
                    }
                    Item::Bluetooth => {
                        list(title, &["Off", "Card screens", "While awake"], s.bluetooth as usize)
                    }
                    Item::Lead => many(title, LEADS.map(lead_name).into(), position(&LEADS, &s.lead_minutes)),
                    Item::Snooze => {
                        let names = SNOOZES.map(|m| format!("{m} min")).into();
                        many(title, names, position(&SNOOZES, &s.snooze_minutes))
                    }
                    Item::Blink => {
                        let names = (1..=MAX_LEVEL).map(|l| l.to_string()).collect();
                        many(title, names, usize::from(s.blink) - 1)
                    }
                    Item::Zone => list(title, &Zone::ALL.map(Zone::name), position(&Zone::ALL, &s.zone)),
                    Item::Hours => list(title, &["24 hours", "12 hours"], usize::from(!s.use_24h)),
                    Item::Idle => list(title, &["Name", "Clock", "Card"], s.idle as usize),
                    Item::IdleTime => {
                        let names = IDLE_TIMES.map(duration).into();
                        many(title, names, position(&IDLE_TIMES, &s.idle_seconds))
                    }
                    Item::Ground => list(title, &["Black", "White"], usize::from(!s.black_ground)),
                    // These open screens of their own.
                    Item::Time
                    | Item::Clean
                    | Item::Fields
                    | Item::Badges
                    | Item::Phone
                    | Item::Sync
                    | Item::Security
                    | Item::System => list(title, &[], 0),
                }
            }
            Choice::Star(index) => {
                let mut names = vec!["No alarm".into()];
                names.extend(LEADS.map(lead_name));
                let key = self.schedule.as_ref().and_then(|s| s.events.get(*index)).map(|e| e.key);
                let starred = key.is_some_and(|key| self.stars.contains(key));
                if !starred {
                    // Not saved yet, so the usual lead time is only suggested.
                    let suggested = 1 + position(&LEADS, &s.lead_minutes);
                    return many("Star and remind", names, suggested);
                }
                names.push("Remove the star".into());
                let current = self.lead_of(*index).map_or(0, |lead| 1 + position(&LEADS, &lead));
                many("Alarm", names, current)
            }
            Choice::Received(slot) => {
                let name =
                    self.received().iter().find(|c| c.slot == *slot).map(|c| super::view::card_name(c.text));
                list(&name.unwrap_or_default(), &["Keep", "Delete"], usize::MAX)
            }
            Choice::Alarm(id) => {
                let alarm = self.alarms.entries().iter().find(|a| a.id == *id);
                let toggle = if alarm.is_some_and(|a| a.enabled()) { "Turn off" } else { "Turn on" };
                let title = alarm.map_or("", |a| a.label.as_str());
                if matches!(alarm.map(|a| a.kind), Some(Kind::Talk(_))) {
                    // Its time follows the talk.
                    list(title, &[toggle, "Delete"], usize::MAX)
                } else {
                    list(title, &[toggle, "Delete", "Change"], usize::MAX)
                }
            }
            Choice::Repeat { id, hour, minute } => {
                let old = id.and_then(|id| self.alarms.entries().iter().find(|a| a.id == id));
                let current = old.map_or(usize::MAX, |a| {
                    let days = a.local_time(s.zone).2;
                    REPEATS.iter().position(|(r, _)| *r == days).unwrap_or(usize::MAX)
                });
                list(&format!("{hour:02}:{minute:02}"), &REPEATS.map(|(_, name)| name), current)
            }
            Choice::Forget(addr) => {
                let name = self.badges().into_iter().find(|(a, _)| a == addr).map(|(_, n)| n);
                list(&name.unwrap_or_default(), &["Keep", "Forget"], usize::MAX)
            }
            Choice::ForgetPhone(identity) => {
                let name =
                    self.phones().into_iter().find(|(id, _)| id.match_identity(identity)).map(|(_, n)| n);
                list(&name.unwrap_or_else(|| "Phone".into()), &["Keep", "Forget"], usize::MAX)
            }
            Choice::Sync => {
                let network = self.network().map(|(ssid, _)| ssid).unwrap_or_default();
                list(&network, &["Set the time", "Update the schedule"], usize::MAX)
            }
            Choice::ReplaceKey(_) => list("Replace the key?", &["Keep", "Replace"], usize::MAX),
            Choice::EraseCard => list("Erase PIN and keys?", &["Keep", "Erase"], usize::MAX),
            Choice::PowerOff => list("Power off?", &["Stay on", "Power off"], usize::MAX),
        }
    }

    async fn apply(&mut self, of: Choice, selected: usize) {
        match of {
            Choice::Item(item) => {
                self.close();
                self.set_item(item, selected);
                self.save_settings().await;
            }
            Choice::Star(index) => {
                self.close();
                match selected {
                    0 => self.star(index, None).await,
                    n if n <= LEADS.len() => self.star(index, Some(LEADS[n - 1])).await,
                    _ => self.unstar(index).await,
                }
            }
            Choice::Received(slot) => {
                self.close();
                if selected == 1 {
                    let result = self.delete_card(slot).await;
                    if self.stored(result) {
                        self.close();
                    }
                }
            }
            Choice::Alarm(id) => {
                let alarm = self.alarms.entries().iter().find(|a| a.id == id);
                let enabled = alarm.is_some_and(|a| a.enabled());
                let result = match selected {
                    0 => self.alarms.set_enabled(id, !enabled),
                    1 => self.alarms.remove(id),
                    _ => {
                        let of = Entry::AlarmTime(Some(id));
                        return self.go(Screen::Entry { of, typed: String::new() });
                    }
                };
                self.close();
                self.explain(result);
                self.save_alarms().await;
            }
            Choice::Repeat { id, hour, minute } => {
                self.close();
                let days = REPEATS[selected.min(REPEATS.len() - 1)].0;
                let result = match id {
                    Some(id) => {
                        let old = self.alarms.entries().iter().find(|a| a.id == id);
                        let label = old.map_or_else(String::new, |a| a.label.clone());
                        self.alarms.edit(id, hour, minute, days, &label)
                    }
                    None => self.alarms.add(hour, minute, days, "Alarm").map(|_| ()),
                };
                self.explain(result);
                self.save_alarms().await;
            }
            Choice::Forget(addr) => {
                self.close();
                if selected == 1 {
                    self.forget(addr).await;
                    // A running stack still holds the key.
                    radio::reload();
                }
            }
            Choice::ForgetPhone(identity) => {
                self.close();
                if selected == 1 {
                    self.forget_phone(identity).await;
                    radio::reload();
                }
            }
            Choice::Sync => {
                self.close();
                self.start_sync(selected == 1).await;
            }
            Choice::ReplaceKey(key) => {
                self.close();
                if selected == 1 {
                    self.open(Screen::Entry { of: Entry::PinForKey(key), typed: String::new() });
                }
            }
            Choice::EraseCard => {
                self.close();
                if selected == 1 {
                    self.card_job(Job::Erase);
                }
            }
            Choice::PowerOff => {
                self.close();
                if selected != 1 {
                    return;
                }
                if charger::power().usb {
                    self.say("Unplug USB first");
                } else {
                    clock::save();
                    self.home();
                    self.light.set(0);
                    self.light_until = None;
                    charger::ship_mode();
                }
            }
        }
    }

    fn explain(&mut self, result: Result<(), Error>) {
        let text = match result {
            Ok(()) => return,
            Err(Error::ClockUnset) => "Set the time first",
            Err(Error::Full) => "Too many alarms",
            Err(Error::TooLate) => "That time has passed",
            Err(e) => {
                log::error!("[alarm] {e:?}");
                return;
            }
        };
        self.say(text);
    }

    fn set_item(&mut self, item: Item, n: usize) {
        let s = &mut self.settings;
        match item {
            Item::Light => {
                s.light = n as u8;
                if n == 0 {
                    self.light.set(0);
                    self.light_until = None;
                } else {
                    self.wake();
                }
            }
            Item::LightTime => s.light_seconds = LIGHT_TIMES[n],
            Item::Bluetooth => {
                s.bluetooth = [Bluetooth::Off, Bluetooth::CardScreen, Bluetooth::Awake][n];
            }
            Item::Lead => s.lead_minutes = LEADS[n],
            Item::Snooze => s.snooze_minutes = SNOOZES[n],
            Item::Blink => s.blink = n as u8 + 1,
            Item::Zone => s.zone = Zone::ALL[n],
            Item::Hours => s.use_24h = n == 0,
            Item::Idle => s.idle = [IdleScreen::Name, IdleScreen::Clock, IdleScreen::Card][n],
            Item::IdleTime => s.idle_seconds = IDLE_TIMES[n],
            Item::Ground => {
                s.black_ground = n == 0;
                // Every pixel changes.
                self.refresh = Refresh::Full;
            }
            Item::Time
            | Item::Clean
            | Item::Fields
            | Item::Badges
            | Item::Phone
            | Item::Sync
            | Item::Security
            | Item::System => {}
        }
    }

    /// The rows of the list on screen: label and value.
    pub(super) fn rows(&self) -> Vec<(String, String)> {
        let row = |label: &str, value: &str| (label.into(), value.into());
        match &self.screen {
            Screen::Settings { .. } => ITEMS
                .iter()
                .map(|(item, name)| {
                    let mut options = self.options(&Choice::Item(*item));
                    let value = match item {
                        Item::Badges => self.badges().len().to_string(),
                        Item::Phone => {
                            if radio::NODE.companion_connected() {
                                "Connected".into()
                            } else {
                                let count = self.phones().len();
                                if count == 0 { "Pair".into() } else { count.to_string() }
                            }
                        }
                        Item::Sync => self.network().map(|(ssid, _)| ssid).unwrap_or_default(),
                        _ if options.current < options.names.len() => {
                            options.names.swap_remove(options.current)
                        }
                        _ => String::new(),
                    };
                    ((*name).into(), value)
                })
                .collect(),
            Screen::Alarms { .. } => {
                let alarms = self.alarms.entries().iter().map(|a| {
                    let (hour, minute, days) = a.local_time(self.settings.zone);
                    let time = self.time_text(hour, minute);
                    let state = match REPEATS.iter().find(|(r, _)| *r == days) {
                        _ if !a.enabled() => "Off",
                        Some((_, name)) => name,
                        None => "Some days",
                    };
                    (format!("{time}  {}", a.label), state.into())
                });
                alarms.chain([row("New alarm", "")]).collect()
            }
            Screen::Fields { .. } => FIELDS
                .iter()
                .map(|field| {
                    let (qr, bluetooth) = self.field_use(*field);
                    let value = match (qr, bluetooth) {
                        (true, true) => "Everywhere",
                        (true, false) => "QR code",
                        (false, true) => "Bluetooth",
                        (false, false) => "Hidden",
                    };
                    row(field_name(*field), value)
                })
                .collect(),
            Screen::Badges { .. } => {
                let mut rows: Vec<_> =
                    self.badges().into_iter().map(|(_, name)| (name, String::new())).collect();
                if rows.is_empty() {
                    rows.push(row("None yet", ""));
                }
                rows
            }
            Screen::Phone { .. } => {
                let state = if radio::NODE.companion_connected() {
                    "Connected"
                } else if radio::NODE.is_phone_pairing() {
                    "Waiting..."
                } else {
                    ""
                };
                let mut rows = vec![row("Pair new phone", state)];
                for (_, label) in self.phones() {
                    rows.push(row(&label, "Paired"));
                }
                rows
            }
            Screen::Security { .. } => self.security_rows(),
            Screen::System { .. } => {
                let power = charger::power();
                let state = match power.charge {
                    Charge::Charging => "Charging",
                    Charge::Full => "Full",
                    Charge::Fault => "Charger fault",
                    Charge::Idle if power.usb => "On USB",
                    Charge::Idle => "On battery",
                };
                vec![
                    row("Version", crate::VERSION),
                    row(
                        "Battery",
                        &format!("{}.{:02} V", power.battery_mv / 1000, power.battery_mv / 10 % 100),
                    ),
                    row("Power", state),
                    row("Bluetooth now", on_off(radio::is_on())),
                    row("Restart", ""),
                    row("Bootloader", ""),
                    row("Power off", ""),
                ]
            }
            _ => Vec::new(),
        }
    }

    fn field_use(&self, field: Field) -> (bool, bool) {
        let bit = 1 << field as u16;
        (self.settings.qr_fields.0 & bit != 0, self.settings.bluetooth_fields.0 & bit != 0)
    }

    /// Known badges, the latest first.
    fn badges(&self) -> Vec<(Addr, String)> {
        radio::BONDS.lock(|bonds| {
            let bonds = bonds.borrow();
            let named = bonds.iter().rev().map(|(bond, name)| {
                let name = if name.is_empty() { "No name" } else { name.as_str() };
                (badge_ble::to_addr(bond.identity.addr), name.into())
            });
            named.collect()
        })
    }

    pub(super) async fn on_menu_key(&mut self, key: Key) {
        match self.screen.clone() {
            Screen::Choice { of, selected } => {
                let len = self.options(&of).names.len();
                if let Some(selected) = move_in(len, selected, key) {
                    self.go(Screen::Choice { of, selected });
                } else if key == Key::Yes {
                    self.apply(of, selected).await;
                } else if key == Key::No {
                    self.close();
                }
            }
            Screen::Entry { of, mut typed } => match key {
                Key::Digit(digit) if typed.len() < of.len() => {
                    typed.push(char::from(b'0' + digit));
                    self.go(Screen::Entry { of, typed });
                }
                Key::Digit(_) => {}
                Key::No if typed.pop().is_some() => self.go(Screen::Entry { of, typed }),
                Key::No => self.close(),
                Key::Yes => self.enter(of, &typed),
            },
            screen => {
                let (Screen::Settings { selected }
                | Screen::Alarms { selected }
                | Screen::Fields { selected }
                | Screen::Badges { selected }
                | Screen::Phone { selected }
                | Screen::Security { selected }
                | Screen::System { selected }) = screen
                else {
                    return;
                };
                if let Some(moved) = move_in(self.rows().len(), selected, key) {
                    self.select(moved);
                } else if key == Key::Yes {
                    self.pick(selected).await;
                } else if key == Key::No {
                    self.close();
                }
            }
        }
    }

    fn select(&mut self, to: usize) {
        if let Screen::Settings { selected }
        | Screen::Alarms { selected }
        | Screen::Fields { selected }
        | Screen::Badges { selected }
        | Screen::Phone { selected }
        | Screen::Security { selected }
        | Screen::System { selected } = &mut self.screen
        {
            *selected = to;
        }
    }

    async fn pick(&mut self, selected: usize) {
        match &self.screen {
            Screen::Settings { .. } => match ITEMS[selected].0 {
                Item::Time => self.open(Screen::Entry { of: Entry::Date, typed: String::new() }),
                Item::Clean => self.refresh = Refresh::Full,
                Item::Fields => self.open(Screen::Fields { selected: 0 }),
                Item::Badges => self.open(Screen::Badges { selected: 0 }),
                Item::Phone => self.open(Screen::Phone { selected: 0 }),
                Item::Sync if self.network().is_none() => self.say("Set a network over USB first"),
                Item::Sync => self.choose(Choice::Sync),
                Item::Security => self.open(Screen::Security { selected: 0 }),
                Item::System => self.open(Screen::System { selected: 0 }),
                item => self.choose(Choice::Item(item)),
            },
            Screen::Alarms { .. } => match self.alarms.entries().get(selected).map(|a| a.id) {
                Some(id) => self.choose(Choice::Alarm(id)),
                None if clock::now().is_none() => self.say("Set the time first"),
                None => self.open(Screen::Entry { of: Entry::AlarmTime(None), typed: String::new() }),
            },
            Screen::Fields { .. } => {
                let field = FIELDS[selected];
                let bit = 1 << field as u16;
                let (qr, bluetooth) = match self.field_use(field) {
                    (true, true) => (true, false),
                    (true, false) => (false, true),
                    (false, true) => (false, false),
                    (false, false) => (true, true),
                };
                let set = |mask: &mut u16, on| *mask = if on { *mask | bit } else { *mask & !bit };
                set(&mut self.settings.qr_fields.0, qr);
                set(&mut self.settings.bluetooth_fields.0, bluetooth);
                self.save_settings().await;
            }
            Screen::Badges { .. } => {
                if let Some((addr, _)) = self.badges().get(selected) {
                    self.choose(Choice::Forget(*addr));
                }
            }
            Screen::Phone { .. } => {
                if selected == 0 {
                    let next = !radio::NODE.is_phone_pairing();
                    radio::NODE.set_phone_pairing(next);
                    self.say(if next { "Ready to pair phone" } else { "Pairing stopped" });
                } else if let Some((id, _)) = self.phones().get(selected - 1) {
                    self.choose(Choice::ForgetPhone(*id));
                }
            }
            Screen::Security { .. } => self.pick_security(selected),
            Screen::System { .. } => match selected {
                4 => {
                    clock::save();
                    boot::restart()
                }
                5 => {
                    clock::save();
                    boot::enter_download_mode()
                }
                6 => self.choose(Choice::PowerOff),
                _ => {}
            },
            _ => {}
        }
    }

    fn enter(&mut self, of: Entry, typed: &str) {
        match of {
            Entry::PinOld | Entry::PinForKey(_) | Entry::PinNew { .. } | Entry::PinRepeat { .. } => {
                return self.enter_pin(of, typed);
            }
            Entry::AlarmTime(id) => {
                if let Some((hour, minute)) = parse_time(typed) {
                    return self.go(Screen::Choice { of: Choice::Repeat { id, hour, minute }, selected: 0 });
                }
            }
            Entry::Date => {
                if let Some(days) = parse_date(typed) {
                    return self.go(Screen::Entry { of: Entry::Time { days }, typed: String::new() });
                }
            }
            Entry::Time { days } => {
                if let Some((hour, minute)) = parse_time(typed) {
                    let (year, month, day) = civil_from_days(days);
                    clock::set(self.settings.zone.local_to_utc(year, month, day, hour, minute));
                    return self.close();
                }
            }
        }
        self.say("Not a valid time");
    }

    pub(super) fn time_text(&self, hour: u8, minute: u8) -> String {
        if self.settings.use_24h {
            format!("{hour:02}:{minute:02}")
        } else {
            let half = if hour < 12 { "am" } else { "pm" };
            format!("{}:{minute:02} {half}", (hour + 11) % 12 + 1)
        }
    }
}
