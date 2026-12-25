//! Feed `tick` the RTC reading before commands and at each deadline.
//! `None` represents loss of time, not the Unix epoch.

use crate::civil::SECS_PER_DAY;
use crate::consts::TRAVEL_MAX_MIN;
use crate::mine::alarms::{Talk, label, ring_time};
use crate::schedule::model::Schedule;
use crate::settings::Settings;
use crate::tz::Zone;
use alloc::{string::String, vec::Vec};

pub mod serial;
mod storage;

pub const MAX_ALARMS: usize = 64;
pub const LABEL_MAX: usize = 32;
const LATE: i64 = 10 * 60;
const TIMEOUT: i64 = 5 * 60;
const TALK_PERIOD: i64 = 120;
// Leave a quiet interval between reminders, also allowing other alarms to ring.
const TALK_PULSE: i64 = 30;

/// Sunday is bit 0 as on cdc-badge-os. Zero means once, not every day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repeat(u8);

impl Repeat {
    pub const ONCE: Self = Self(0);
    pub const DAILY: Self = Self(0x7f);
    pub const WEEKDAYS: Self = Self(0x3e);
    pub const WEEKEND: Self = Self(0x41);

    pub fn from_mask(mask: u8) -> Option<Self> {
        (mask <= Self::DAILY.0).then_some(Self(mask))
    }

    pub fn mask(self) -> u8 {
        self.0
    }

    /// Advance the local date, never add 86400 to a UTC occurrence.
    fn next(self, zone: Zone, now: i64, hour: u8, minute: u8) -> i64 {
        let days = if self == Self::ONCE { Self::DAILY } else { self };
        let today = (now + i64::from(zone.offset_at(now))).div_euclid(SECS_PER_DAY);
        for day in today..=today + 7 {
            if days.0 & (1 << (day + 4).rem_euclid(7)) != 0 {
                let at = zone.at_day(day, hour, minute);
                if at > now {
                    return at;
                }
            }
        }
        unreachable!("a nonempty weekday mask has an occurrence in the next week")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Once { at: i64 },
    Repeating { hour: u8, minute: u8, days: Repeat },
    Talk(Talk),
}

impl Kind {
    fn next(self, zone: Zone, now: i64) -> i64 {
        match self {
            Self::Once { at } => at,
            Self::Repeating { hour, minute, days } => days.next(zone, now, hour, minute),
            Self::Talk(talk) => talk.ring(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alarm {
    pub id: u32,
    pub label: String,
    pub kind: Kind,
    /// A snooze replaces the pending occurrence but not the original time.
    pub next: Option<i64>,
}

impl Alarm {
    pub fn enabled(&self) -> bool {
        self.next.is_some()
    }

    pub fn local_time(&self, zone: Zone) -> (u8, u8, Repeat) {
        if let Kind::Repeating { hour, minute, days } = self.kind {
            return (hour, minute, days);
        }
        let local = zone.to_local(self.kind.next(zone, 0));
        (local.hour, local.minute, Repeat::ONCE)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    ClockUnset,
    Full,
    TooLate,
    NotFound,
    NotRinging,
    BadTime,
    LabelTooLong,
    TravelRange,
    TalkNotEditable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ring {
    id: u32,
    until: i64,
}

#[derive(Debug, Clone)]
pub struct AlarmService {
    zone: Zone,
    lead_minutes: u16,
    snooze_minutes: u8,
    now: Option<i64>,
    entries: Vec<Alarm>,
    last_id: u32,
    active: Option<Ring>,
}

impl Default for AlarmService {
    fn default() -> Self {
        Self::new(Settings::default().zone)
    }
}

impl AlarmService {
    pub fn new(zone: Zone) -> Self {
        let defaults = Settings::default();
        Self {
            zone,
            lead_minutes: defaults.lead_minutes,
            snooze_minutes: defaults.snooze_minutes,
            now: None,
            entries: Vec::new(),
            last_id: 0,
            active: None,
        }
    }

    pub fn zone(&self) -> Zone {
        self.zone
    }
    pub fn entries(&self) -> &[Alarm] {
        &self.entries
    }
    pub fn clock(&self) -> Option<i64> {
        self.now
    }

    pub fn configure(&mut self, settings: &Settings, schedule: Option<&Schedule>) {
        self.lead_minutes = settings.lead_minutes;
        self.snooze_minutes = settings.snooze_minutes;
        if self.zone == settings.zone {
            return;
        }
        self.zone = settings.zone;
        for alarm in &mut self.entries {
            match alarm.kind {
                Kind::Repeating { .. }
                    if alarm.enabled() && !self.active.is_some_and(|r| r.id == alarm.id) =>
                {
                    if let Some(now) = self.now {
                        alarm.next = Some(alarm.kind.next(self.zone, now));
                    }
                }
                Kind::Talk(talk) => {
                    if let Some(s) = schedule
                        && let Some(i) = s.events.iter().position(|e| e.key == talk.key)
                    {
                        alarm.label = label(s, i, self.zone);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn ringing(&self) -> Option<&Alarm> {
        let id = self.active?.id;
        self.entries.iter().find(|a| a.id == id)
    }

    pub fn talk(&self, key: u64) -> Option<&Alarm> {
        self.entries.iter().find(|a| matches!(a.kind, Kind::Talk(t) if t.key == key))
    }

    fn position(&self, id: u32) -> Result<usize, Error> {
        self.entries.iter().position(|a| a.id == id).ok_or(Error::NotFound)
    }

    fn cancel_ring(&mut self, id: u32) {
        if self.active.is_some_and(|r| r.id == id) {
            self.active = None;
        }
    }

    fn put(&mut self, id: Option<u32>, kind: Kind, label: String, next: i64) -> Result<u32, Error> {
        let next = Some(next);
        if let Some(id) = id {
            let i = self.position(id)?;
            self.cancel_ring(id);
            self.entries[i] = Alarm { id, kind, label, next };
            return Ok(id);
        }
        if self.entries.len() >= MAX_ALARMS {
            return Err(Error::Full);
        }
        loop {
            self.last_id = self.last_id % i32::MAX as u32 + 1;
            if self.position(self.last_id).is_err() {
                break;
            }
        }
        let id = self.last_id;
        self.entries.push(Alarm { id, kind, label, next });
        Ok(id)
    }

    pub fn add(&mut self, hour: u8, minute: u8, days: Repeat, label: &str) -> Result<u32, Error> {
        self.save_ordinary(None, hour, minute, days, label)
    }

    pub fn edit(&mut self, id: u32, hour: u8, minute: u8, days: Repeat, label: &str) -> Result<(), Error> {
        if matches!(self.entries[self.position(id)?].kind, Kind::Talk(_)) {
            return Err(Error::TalkNotEditable);
        }
        self.save_ordinary(Some(id), hour, minute, days, label).map(|_| ())
    }

    fn save_ordinary(
        &mut self,
        id: Option<u32>,
        hour: u8,
        minute: u8,
        days: Repeat,
        label: &str,
    ) -> Result<u32, Error> {
        let now = self.now.ok_or(Error::ClockUnset)?;
        if hour > 23 || minute > 59 {
            return Err(Error::BadTime);
        }
        if label.chars().count() > LABEL_MAX {
            return Err(Error::LabelTooLong);
        }
        let next = days.next(self.zone, now, hour, minute);
        let kind = if days == Repeat::ONCE {
            Kind::Once { at: next }
        } else {
            Kind::Repeating { hour, minute, days }
        };
        self.put(id, kind, label.chars().filter(|c| !c.is_control()).collect(), next)
    }

    pub fn set_default_talk(&mut self, s: &Schedule, index: usize) -> Result<u32, Error> {
        self.set_talk(s, index, self.lead_minutes)
    }

    pub fn set_talk(&mut self, s: &Schedule, index: usize, travel_min: u16) -> Result<u32, Error> {
        let now = self.now.ok_or(Error::ClockUnset)?;
        if travel_min > TRAVEL_MAX_MIN {
            return Err(Error::TravelRange);
        }
        let e = s.events.get(index).ok_or(Error::NotFound)?;
        let ring = ring_time(e.start, travel_min);
        if ring <= now {
            return Err(Error::TooLate);
        }
        let id = self.talk(e.key).map(|a| a.id);
        let talk = Talk { key: e.key, start: e.start, travel_min };
        self.put(id, Kind::Talk(talk), label(s, index, self.zone), ring)
    }

    /// Reconcile just the matching conference. Preserve a snooze or an
    /// active pulse if the start did not change.
    pub(crate) fn refresh_talk(&mut self, s: &Schedule, index: usize) {
        let event = &s.events[index];
        let Some(alarm) =
            self.entries.iter_mut().find(|a| matches!(a.kind, Kind::Talk(t) if t.key == event.key))
        else {
            return;
        };
        let Kind::Talk(talk) = &mut alarm.kind else { unreachable!() };
        alarm.label = label(s, index, self.zone);
        if talk.start == event.start {
            return;
        }
        talk.start = event.start;
        if alarm.next.is_some() {
            alarm.next = Some(talk.ring());
        }
        let id = alarm.id;
        if self.now.is_some_and(|now| talk.expired(now)) {
            self.remove(id).unwrap();
        } else {
            self.cancel_ring(id);
        }
    }

    pub fn remove(&mut self, id: u32) -> Result<(), Error> {
        let i = self.position(id)?;
        self.cancel_ring(id);
        self.entries.remove(i);
        Ok(())
    }

    pub fn clear(&mut self) -> usize {
        self.active = None;
        let count = self.entries.len();
        self.entries.clear();
        count
    }

    pub fn set_enabled(&mut self, id: u32, enabled: bool) -> Result<(), Error> {
        let i = self.position(id)?;
        if !enabled {
            self.cancel_ring(id);
            self.entries[i].next = None;
        } else {
            let now = self.now.ok_or(Error::ClockUnset)?;
            let alarm = &mut self.entries[i];
            let next = alarm.kind.next(self.zone, now);
            if next <= now {
                return Err(Error::TooLate);
            }
            if !alarm.enabled() {
                alarm.next = Some(next);
            }
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), Error> {
        let ring = self.active.take().ok_or(Error::NotRinging)?;
        let i = self.position(ring.id)?;
        let alarm = &mut self.entries[i];
        match alarm.kind {
            Kind::Talk(_) => {
                self.entries.remove(i);
            }
            Kind::Once { .. } => alarm.next = None,
            Kind::Repeating { .. } => alarm.next = Some(alarm.kind.next(self.zone, self.now.unwrap())),
        }
        Ok(())
    }

    pub fn snooze(&mut self) -> Result<(), Error> {
        let ring = self.active.ok_or(Error::NotRinging)?;
        let i = self.position(ring.id)?;
        let when = self.now.unwrap() + i64::from(self.snooze_minutes) * 60;
        if matches!(self.entries[i].kind, Kind::Talk(t) if when >= t.start) {
            return self.stop();
        }
        self.entries[i].next = Some(when);
        self.active = None;
        Ok(())
    }

    /// The next state transition. While ringing the board must stay awake.
    pub fn next_wake(&self, now: i64) -> Option<i64> {
        self.now?;
        if let Some(active) = self.active {
            return Some(active.until.max(now));
        }
        self.entries.iter().filter_map(|a| a.next).min().map(|t| t.max(now))
    }

    pub fn tick(&mut self, now: Option<i64>) {
        self.now = now;
        let Some(now) = now else {
            self.active = None;
            return;
        };
        if let Some(active) = self.active {
            if active.until > now {
                return;
            }
            let i = self.position(active.id).unwrap();
            if let Kind::Talk(talk) = self.entries[i].kind {
                self.active = None;
                if now >= talk.start {
                    self.entries.remove(i);
                } else {
                    let next = self.entries[i].next.unwrap() + TALK_PERIOD;
                    // Wake at the start to retire the final reminder.
                    self.entries[i].next = Some(next.min(talk.start));
                }
            } else {
                self.stop().unwrap();
            }
        }
        self.entries.retain(|a| !matches!(a.kind, Kind::Talk(t) if a.enabled() && t.expired(now)));
        for alarm in &mut self.entries {
            let Some(mut at) = alarm.next else {
                continue;
            };
            if at > now {
                continue;
            }
            match alarm.kind {
                Kind::Talk(t) if t.travel_min != 0 => {
                    // Coalesce missed pulses instead of replaying them all.
                    at += (now - at) / TALK_PERIOD * TALK_PERIOD;
                    alarm.next = Some(at);
                }
                Kind::Repeating { .. } if now - at > LATE => {
                    at = alarm.kind.next(self.zone, now - LATE - 1);
                    alarm.next = Some(at);
                    if at > now {
                        continue;
                    }
                }
                Kind::Once { .. } if now - at > LATE => {
                    alarm.next = None;
                    continue;
                }
                _ => {}
            }
            if self.active.is_none() {
                let until = match alarm.kind {
                    Kind::Talk(t) if t.travel_min > 0 => (now + TALK_PULSE).min(t.start),
                    Kind::Talk(_) => now + TALK_PULSE,
                    _ => now + TIMEOUT,
                };
                self.active = Some(Ring { id: alarm.id, until });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_cutoff_and_unanswered_timeout_are_independent() {
        let mut a = AlarmService::new(Zone::Utc);
        a.tick(Some(0));
        let id = a.add(1, 0, Repeat::ONCE, "late").unwrap();
        let mut missed = a.clone();
        missed.tick(Some(4201));
        assert!(missed.ringing().is_none());
        assert!(!missed.entries()[0].enabled());
        a.tick(Some(4200));
        assert_eq!(a.ringing().unwrap().id, id);
        a.tick(Some(4499));
        assert_eq!(a.ringing().unwrap().id, id);
        a.tick(Some(4500));
        assert!(a.ringing().is_none());
        assert_eq!(a.set_enabled(id, true), Err(Error::TooLate));
        a.edit(id, 1, 0, Repeat::ONCE, "tomorrow").unwrap();
        assert_eq!(a.next_wake(4500), Some(90000));
    }

    #[test]
    fn snooze_is_five_minutes_from_the_key_press() {
        let mut a = AlarmService::new(Zone::Utc);
        a.tick(Some(0));
        let id = a.add(1, 0, Repeat::ONCE, "").unwrap();
        a.tick(Some(4180));
        a.tick(Some(4212));
        a.snooze().unwrap();
        assert_eq!(a.next_wake(4212), Some(4512));
        a.tick(Some(4511));
        assert!(a.ringing().is_none());
        a.tick(Some(4512));
        assert_eq!(a.ringing().unwrap().id, id);
        a.set_enabled(id, false).unwrap();
        assert!(a.ringing().is_none());
        assert_eq!(a.next_wake(4512), None);
    }

    #[test]
    fn unset_rtc_and_missed_days() {
        let mut a = AlarmService::new(Zone::Utc);
        a.tick(Some(0));
        let id = a.add(2, 0, Repeat::DAILY, "").unwrap();
        a.tick(None);
        assert_eq!(a.next_wake(0), None);
        assert_eq!(a.edit(id, 3, 0, Repeat::DAILY, ""), Err(Error::ClockUnset));
        assert_eq!(a.set_enabled(id, true), Err(Error::ClockUnset));
        let now = 9 * SECS_PER_DAY + 7200;
        a.tick(Some(now + 12));
        assert_eq!(a.ringing().unwrap().id, id);
        a.stop().unwrap();
        assert_eq!(a.next_wake(now), Some(now + SECS_PER_DAY));
    }

    #[test]
    fn weekend_alarm_follows_gap_and_fires_only_once_in_overlap() {
        let zone = Zone::Warsaw;
        let mut a = AlarmService::new(zone);
        a.tick(Some(zone.local_to_utc(2026, 3, 28, 12, 0)));
        let id = a.add(2, 30, Repeat::WEEKEND, "").unwrap();
        let spring = Zone::Utc.local_to_utc(2026, 3, 29, 1, 30);
        assert_eq!(a.next_wake(0), Some(spring));
        a.tick(Some(spring));
        a.stop().unwrap();
        assert_eq!(a.next_wake(spring), Some(zone.local_to_utc(2026, 4, 4, 2, 30)));
        let autumn = Zone::Utc.local_to_utc(2026, 10, 25, 0, 30);
        a.tick(Some(autumn));
        assert_eq!(a.ringing().unwrap().id, id);
        a.stop().unwrap();
        a.tick(Some(autumn + 3600));
        assert!(a.ringing().is_none());
    }
}
