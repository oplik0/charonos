//! Talk-specific planning. The alarm service is the single source of truth.

use crate::alarm::LABEL_MAX;
use crate::civil::SECS_PER_MIN;
use crate::schedule::model::Schedule;
use crate::tz::Zone;
use alloc::{format, string::String};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Talk {
    pub key: u64,
    pub start: i64,
    pub travel_min: u16,
}

impl Talk {
    pub fn ring(self) -> i64 {
        ring_time(self.start, self.travel_min)
    }

    pub(crate) fn expired(self, now: i64) -> bool {
        // A requested zero-minute lead is one alert at the start itself.
        if self.travel_min == 0 { now > self.start + 600 } else { now >= self.start }
    }
}

pub fn ring_time(start: i64, travel_min: u16) -> i64 {
    start.saturating_sub(i64::from(travel_min) * SECS_PER_MIN)
}

pub fn label(s: &Schedule, index: usize, zone: Zone) -> String {
    let Some(event) = s.events.get(index) else {
        return String::new();
    };
    let t = zone.to_local(event.start);
    let room = s.rooms.get(usize::from(event.room)).map_or("", String::as_str);
    let sep = if room.is_empty() { "" } else { " " };
    let mut label = format!("{room}{sep}{:02}:{:02} {}", t.hour, t.minute, event.title);
    label.retain(|c| !c.is_control());
    if let Some((end, _)) = label.char_indices().nth(LABEL_MAX) {
        label.truncate(end);
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alarm::{AlarmService, Error};
    use crate::schedule::ical::IcalEvent;
    use crate::schedule::model::ScheduleBuilder;
    use crate::tz::Zone;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    const OFF: Zone = Zone::Berlin;

    fn at(h: u8, m: u8) -> i64 {
        OFF.local_to_utc(2026, 12, 28, h, m)
    }

    fn ev(uid: &str, title: &str, room: &str, start: i64) -> IcalEvent {
        IcalEvent {
            uid: String::from(uid),
            summary: String::from(title),
            start,
            end: start + 3600,
            location: String::from(room),
            categories: Vec::new(),
            description: String::new(),
        }
    }

    fn sched(evs: Vec<IcalEvent>) -> Schedule {
        let mut b = ScheduleBuilder::new(2026);
        for e in evs {
            b.add(e, 0);
        }
        b.finish(0)
    }

    fn fixture() -> Schedule {
        sched(vec![ev("a", "Talk A", "fork", at(14, 0)), ev("b", "Talk B", "fork", at(15, 0))])
    }

    fn idx_of(s: &Schedule, title: &str) -> usize {
        s.events.iter().position(|e| e.title == title).unwrap()
    }

    #[test]
    fn ring_with_travel() {
        assert_eq!(ring_time(1_000_000, 15), 1_000_000 - 900);
    }

    #[test]
    fn label_format_and_cut() {
        let s = fixture();
        assert_eq!(label(&s, idx_of(&s, "Talk B"), OFF), "fork 15:00 Talk B");
        let long = sched(vec![ev("x", &"T".repeat(100), "fork", at(9, 0))]);
        assert_eq!(label(&long, 0, OFF).chars().count(), LABEL_MAX);
        let multi = sched(vec![ev("x", &"ä".repeat(100), "fork", at(9, 0))]);
        assert_eq!(label(&multi, 0, OFF).chars().count(), LABEL_MAX);
    }

    #[test]
    fn label_drops_nul_characters() {
        let s = sched(vec![ev("x", "A\0B", "fo\0rk", at(9, 0))]);
        let l = label(&s, 0, OFF);
        assert!(!l.contains('\0'));
        assert_eq!(l, "fo rk 09:00 A B");
    }

    #[test]
    fn label_without_room_has_no_leading_space() {
        let s = sched(vec![ev("x", "Solo", "", at(9, 5))]);
        assert_eq!(label(&s, 0, OFF), "09:05 Solo");
    }

    #[test]
    fn label_values_are_not_substituted_again() {
        let s = sched(vec![ev("x", "{time} {room}", "{title}", at(9, 5))]);
        assert_eq!(label(&s, 0, OFF), "{title} 09:05 {time} {room}");
    }

    #[test]
    fn replace_same_key_only_after_validation() {
        let s = fixture();
        let mut service = AlarmService::new(OFF);
        assert_eq!(service.set_talk(&s, 0, 10), Err(Error::ClockUnset));
        service.tick(Some(at(13, 30)));
        let id = service.set_talk(&s, 0, 10).unwrap();
        assert_eq!(service.set_talk(&s, 0, 60), Err(Error::TooLate));
        assert_eq!(service.talk(s.events[0].key).unwrap().next, Some(at(13, 50)));
        assert_eq!(service.set_talk(&s, 0, 5), Ok(id));
        assert_eq!(service.entries().len(), 1);
        service.remove(id).unwrap();
        assert!(service.talk(s.events[0].key).is_none());
    }

    #[test]
    fn two_minute_pulses_until_acknowledged_or_started() {
        let s = fixture();
        let mut service = AlarmService::new(OFF);
        service.tick(Some(at(13, 0)));
        let id = service.set_default_talk(&s, 0).unwrap();
        for minute in [50, 52, 54, 56, 58] {
            let now = at(13, minute);
            assert_eq!(service.next_wake(now - 1), Some(now));
            service.tick(Some(now));
            assert_eq!(service.ringing().unwrap().id, id);
            service.tick(Some(now + 60));
            assert!(service.ringing().is_none());
        }
        service.tick(Some(at(14, 0)));
        assert!(service.entries().is_empty());
        service.set_talk(&s, 1, 10).unwrap();
        service.tick(Some(at(14, 50)));
        service.stop().unwrap();
        service.tick(Some(at(14, 52)));
        assert!(service.ringing().is_none());
        assert!(service.entries().is_empty());
    }

    #[test]
    fn zero_lead_rings_once_at_start() {
        let s = fixture();
        let mut service = AlarmService::new(OFF);
        service.tick(Some(at(13, 0)));
        let id = service.set_talk(&s, 0, 0).unwrap();
        service.tick(Some(at(14, 0)));
        assert_eq!(service.ringing().unwrap().id, id);
        service.tick(Some(at(14, 1)));
        assert!(service.entries().is_empty());
    }
}
