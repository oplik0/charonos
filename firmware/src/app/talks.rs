//! The conference schedule, stars and talk alarms.

use alloc::string::String;
use alloc::vec::Vec;

use badge_core::alarm::{Error, Kind};
use badge_core::refresh::{Change, Report, apply};
use badge_core::schedule::model::Schedule;
use badge_core::schedule::{query, store as schedule_store};

use super::{App, Screen, Share, menu, move_in};
use crate::board::keypad::Key;
use crate::clock;
use crate::store::key;

/// Lead times to pick from when starring a talk, in minutes.
pub const LEADS: [u16; 6] = [0, 5, 10, 15, 20, 30];

impl App {
    pub(super) fn update_days(&mut self) {
        let zone = self.settings.zone;
        self.days = self.schedule.as_ref().map_or_else(Vec::new, |s| query::days(s, zone));
    }

    /// Indices of the talks on one screen, in order of time.
    pub(super) fn talks(&self, day: usize, mine: bool) -> Vec<usize> {
        let (Some(s), Some(day)) = (&self.schedule, self.days.get(day)) else {
            return Vec::new();
        };
        if mine {
            query::my_day(s, (&self.stars, &self.alarms), day, self.settings.zone)
        } else {
            query::day_events(s, day, false, self.settings.zone)
        }
    }

    /// The schedule at the first talk that has not ended.
    pub(super) fn today(&self, mine: bool) -> Screen {
        let Some(now) = clock::now() else {
            return Screen::Talks { day: 0, mine, selected: 0 };
        };
        let today = query::day_of(now, self.settings.zone);
        let mut day = self.days.iter().position(|d| *d >= today).unwrap_or(0);
        if mine {
            // Rather the next day with stars than an empty one.
            day = (day..self.days.len()).find(|d| !self.talks(*d, true).is_empty()).unwrap_or(day);
        }
        let ahead = |i: &usize| self.schedule.as_ref().is_some_and(|s| s.events[*i].end > now);
        let selected = self.talks(day, mine).iter().position(ahead).unwrap_or(0);
        Screen::Talks { day, mine, selected }
    }

    /// The next talks for the clock: starred ones, or any if none is starred.
    pub(super) fn upcoming(&self, now: i64) -> Vec<usize> {
        let Some(s) = &self.schedule else { return Vec::new() };
        // The clock shows no date, so a talk further away would mislead.
        let soon = now + 1..now + 24 * 3600;
        let ahead = |mine: bool| {
            (0..s.events.len())
                .filter(|i| soon.contains(&s.events[*i].start))
                .filter(|i| !mine || query::is_mine(s, &self.stars, *i))
                .take(2)
                .collect::<Vec<_>>()
        };
        let starred = ahead(true);
        if starred.is_empty() { ahead(false) } else { starred }
    }

    pub(super) async fn on_talks_key(&mut self, day: usize, mine: bool, selected: usize, key: Key) {
        let talks = self.talks(day, mine);
        if let Some(selected) = move_in(talks.len(), selected, key) {
            return self.go(Screen::Talks { day, mine, selected });
        }
        match key {
            Key::Digit(4) if day > 0 => self.go(Screen::Talks { day: day - 1, mine, selected: 0 }),
            Key::Digit(6) if day + 1 < self.days.len() => {
                self.go(Screen::Talks { day: day + 1, mine, selected: 0 });
            }
            Key::Digit(5) => {
                if let Some(&index) = talks.get(selected) {
                    self.toggle_star(index).await;
                }
            }
            Key::Digit(9) => self.go(self.today(!mine)),
            Key::Digit(7) => self.open(Screen::Peers { share: Share::Stars, selected: 0 }),
            Key::Yes => {
                if let Some(&index) = talks.get(selected) {
                    self.open(Screen::Talk { index });
                }
            }
            Key::No => self.close(),
            Key::Digit(_) => {}
        }
    }

    pub(super) fn on_talk_key(&mut self, index: usize, key: Key) {
        let last = self.schedule.as_ref().map_or(0, |s| s.events.len().saturating_sub(1));
        match key {
            Key::Digit(2 | 4) => self.go(Screen::Talk { index: index.saturating_sub(1) }),
            Key::Digit(6 | 8) => self.go(Screen::Talk { index: (index + 1).min(last) }),
            Key::Yes => self.choose(menu::Choice::Star(index)),
            Key::No => self.close(),
            Key::Digit(_) => {}
        }
    }

    fn event_key(&self, index: usize) -> Option<u64> {
        self.schedule.as_ref()?.events.get(index).map(|e| e.key)
    }

    /// The lead time of a talk's alarm.
    pub(super) fn lead_of(&self, index: usize) -> Option<u16> {
        match self.alarms.talk(self.event_key(index)?)?.kind {
            Kind::Talk(talk) => Some(talk.travel_min),
            _ => None,
        }
    }

    async fn toggle_star(&mut self, index: usize) {
        let Some(key) = self.event_key(index) else { return };
        if self.stars.contains(key) {
            self.unstar(index).await;
        } else {
            self.star(index, Some(self.settings.lead_minutes)).await;
        }
    }

    /// Stars a talk, with an alarm that many minutes before it.
    pub(super) async fn star(&mut self, index: usize, lead: Option<u16>) {
        let Some(key) = self.event_key(index) else { return };
        if !self.stars.contains(key) && !self.stars.insert(key) {
            return self.say("Too many stars");
        }
        let result = match (lead, &self.schedule) {
            (Some(lead), Some(s)) => self.alarms.set_talk(s, index, lead).map(|_| ()),
            _ => {
                self.remove_talk_alarm(key);
                Ok(())
            }
        };
        match result {
            Ok(()) => self.warn_about_overlap(index),
            Err(Error::ClockUnset) => self.say("Starred. Set the time for alarms"),
            Err(Error::TooLate) => self.say("Starred, too late for an alarm"),
            Err(Error::Full) => self.say("Starred, too many alarms"),
            Err(e) => log::error!("[alarm] {e:?}"),
        }
        self.save_stars().await;
    }

    fn warn_about_overlap(&mut self, index: usize) {
        // The talk's own screen shows this already.
        let Some(s) = self.schedule.as_ref().filter(|_| !matches!(self.screen, Screen::Talk { .. })) else {
            return;
        };
        let others = query::conflicts(s, (&self.stars, &self.alarms), index);
        if let Some(&other) = others.first() {
            self.say(alloc::format!("Overlaps {}", s.events[other].title));
        }
    }

    pub(super) async fn unstar(&mut self, index: usize) {
        let Some(key) = self.event_key(index) else { return };
        if self.stars.contains(key) {
            self.stars.toggle(key);
        }
        self.remove_talk_alarm(key);
        self.save_stars().await;
    }

    fn remove_talk_alarm(&mut self, key: u64) {
        if let Some(id) = self.alarms.talk(key).map(|a| a.id)
            && let Err(e) = self.alarms.remove(id)
        {
            log::error!("[alarm] {e:?}");
        }
    }

    pub(super) async fn save_stars(&mut self) {
        let blob = self.stars.to_blob();
        let result = self.store.set_long(key::STARS, &blob).await;
        self.stored(result);
        self.save_alarms().await;
        self.dirty = true;
    }

    /// Replaces the schedule. Stars and alarms follow talks that moved.
    pub(super) async fn load_schedule(&mut self, blob: &[u8]) -> Result<usize, String> {
        let new = schedule_store::decode(blob).map_err(|e| alloc::format!("{e:?}"))?;
        self.schedules.save(blob).await.map_err(|e| alloc::format!("{e}"))?;
        let count = new.events.len();
        self.changes = match &mut self.schedule {
            Some(current) if current.year == new.year => {
                let report = apply(current, new, &self.stars, &mut self.alarms);
                list_changes(current, report)
            }
            other => {
                // Another year has other talks, so nothing carries over.
                *other = Some(new);
                Vec::new()
            }
        };
        self.update_days();
        self.save_alarms().await;
        // Screens refer to talks by their place in the old list.
        self.back.clear();
        let selected = 0;
        self.go(if self.changes.is_empty() { self.today(false) } else { Screen::Changes { selected } });
        Ok(count)
    }
}

/// What to show after an update, the starred overlaps first.
fn list_changes(s: &Schedule, report: Report) -> Vec<(String, &'static str)> {
    let title = |key: u64| {
        let event = s.events.iter().find(|e| e.key == key);
        event.map_or_else(String::new, |e| e.title.clone())
    };
    let overlaps = report.overlaps.iter().map(|(a, _)| (title(*a), "Overlap"));
    let changes = report.changes.into_iter().map(|change| match change {
        Change::Moved { key, .. } => (title(key), "Moved"),
        Change::RoomChanged { key, .. } => (title(key), "Other room"),
        Change::Renamed { key, .. } => (title(key), "Renamed"),
        Change::Added { key } => (title(key), "New"),
        Change::Removed { title, .. } => (title, "Gone"),
    });
    overlaps.chain(changes).collect()
}
