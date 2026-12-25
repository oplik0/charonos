//! Diff by event key, never by row or interned room number.

use crate::alarm::AlarmService;
use crate::mine::favs::FavSet;
use crate::schedule::model::Schedule;
use alloc::{string::String, vec::Vec};

/// The current schedule holds the new values. Retain the old values needed
/// for display, including titles for talks that disappeared entirely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Moved { key: u64, old_start: i64, old_end: i64 },
    RoomChanged { key: u64, old_room: String },
    Renamed { key: u64, old_title: String },
    Removed { key: u64, title: String, had_alarm: bool },
    Added { key: u64 },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub changes: Vec<Change>,
    pub overlaps: Vec<(u64, u64)>,
}

/// A favourite remains keyed even across a temporary disappearance. Its
/// alarm, unlike the star, must not survive the removal.
pub fn apply(
    current: &mut Schedule,
    replacement: Schedule,
    stars: &FavSet,
    alarms: &mut AlarmService,
) -> Report {
    let mut old = core::mem::replace(current, replacement);
    let mut index: Vec<_> = (0..old.events.len()).collect();
    index.sort_unstable_by_key(|&i| old.events[i].key);
    let mut matched = alloc::vec![false; old.events.len()];
    let mut changes = Vec::new();
    for (i, event) in current.events.iter().enumerate() {
        let key = event.key;
        let Ok(found) = index.binary_search_by_key(&key, |&i| old.events[i].key) else {
            changes.push(Change::Added { key });
            continue;
        };
        let j = index[found];
        matched[j] = true;
        let before = &mut old.events[j];
        let moved = before.start != event.start || before.end != event.end;
        let room = old.rooms.get(usize::from(before.room));
        let changed_room = room != current.rooms.get(usize::from(event.room));
        let renamed = before.title != event.title;
        if moved {
            changes.push(Change::Moved { key, old_start: before.start, old_end: before.end });
        }
        if changed_room {
            changes.push(Change::RoomChanged { key, old_room: room.cloned().unwrap_or_default() });
        }
        if renamed {
            changes.push(Change::Renamed { key, old_title: core::mem::take(&mut before.title) });
        }
        if moved || changed_room || renamed {
            alarms.refresh_talk(current, i);
        }
    }
    for (e, found) in old.events.into_iter().zip(matched) {
        if found {
            continue;
        }
        let key = e.key;
        let id = alarms.talk(key).map(|a| a.id);
        if let Some(id) = id {
            alarms.remove(id).unwrap();
        }
        changes.push(Change::Removed { key, title: e.title, had_alarm: id.is_some() });
    }
    Report { changes, overlaps: overlaps(current, stars) }
}

/// Half-open intervals: back-to-back talks do not conflict. Walk forward
/// only while the sorted starts can still intersect this talk.
pub fn overlaps(s: &Schedule, stars: &FavSet) -> Vec<(u64, u64)> {
    let mut pairs = Vec::new();
    for (i, a) in s.events.iter().enumerate() {
        if !stars.contains(a.key) {
            continue;
        }
        for b in &s.events[i + 1..] {
            if b.start >= a.end {
                break;
            }
            if b.start < b.end && stars.contains(b.key) {
                pairs.push((a.key, b.key));
            }
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::ical::IcalEvent;
    use crate::schedule::model::ScheduleBuilder;
    use crate::tz::Zone;

    fn schedule(rows: &[(&str, i64, &str, &str)]) -> Schedule {
        let mut b = ScheduleBuilder::new(2026);
        for &(uid, start, title, room) in rows {
            b.add(
                IcalEvent {
                    uid: uid.into(),
                    start,
                    end: start + 900,
                    summary: title.into(),
                    location: room.into(),
                    ..Default::default()
                },
                0,
            );
        }
        b.finish(0)
    }

    #[test]
    fn moves_alarms_and_reports_all_changes_and_overlaps() {
        let mut old = schedule(&[("a", 3600, "A", "Hall"), ("b", 7200, "B", "Fork"), ("c", 8800, "C", "C")]);
        let mut alarms = AlarmService::new(Zone::Utc);
        alarms.tick(Some(0));
        let id = alarms.set_talk(&old, 0, 10).unwrap();
        alarms.set_talk(&old, 2, 5).unwrap();
        let mut favs = FavSet::default();
        for e in &old.events {
            favs.insert(e.key);
        }
        let a = old.events[0].key;
        let b = old.events[1].key;
        let c = old.events[2].key;
        let new = schedule(&[("b", 7200, "B", "Fork"), ("a", 7500, "A+", "Site"), ("d", 8400, "D", "C")]);
        let d = new.events[2].key;
        favs.insert(d);
        let report = apply(&mut old, new, &favs, &mut alarms);
        assert_eq!(report.overlaps, [(b, a)]);
        assert_eq!(
            report.changes,
            [
                Change::Moved { key: a, old_start: 3600, old_end: 4500 },
                Change::RoomChanged { key: a, old_room: "Hall".into() },
                Change::Renamed { key: a, old_title: "A".into() },
                Change::Added { key: d },
                Change::Removed { key: c, title: "C".into(), had_alarm: true },
            ]
        );
        assert!(alarms.talk(c).is_none());
        assert!(favs.contains(old.events[1].key));
        assert_eq!(alarms.next_wake(0), Some(6900));
        alarms.tick(Some(6900));
        assert_eq!(alarms.ringing().unwrap().id, id);
        assert_eq!(alarms.ringing().unwrap().label, "Site 02:05 A+");
    }

    #[test]
    fn unchanged_keeps_snooze_and_move_into_past_cancels() {
        let mut old = schedule(&[("a", 3600, "A", "Hall")]);
        let mut alarms = AlarmService::new(Zone::Utc);
        alarms.tick(Some(0));
        alarms.set_talk(&old, 0, 10).unwrap();
        alarms.tick(Some(3000));
        alarms.snooze().unwrap();
        let same = old.clone();
        assert_eq!(apply(&mut old, same, &FavSet::default(), &mut alarms), Report::default());
        assert_eq!(alarms.next_wake(3000), Some(3300));
        let past = schedule(&[("a", 2900, "A", "Hall")]);
        apply(&mut old, past, &FavSet::default(), &mut alarms);
        assert!(alarms.entries().is_empty());
    }
}
