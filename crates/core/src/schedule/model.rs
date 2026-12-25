//! Schedule model and its builder from parsed iCal events.

use alloc::string::String;
use alloc::vec::Vec;

use super::ical::IcalEvent;
use crate::bytes::{printable, truncate_utf8};
use crate::consts::{
    BUILDER_SLACK, CAT_NOT_RECORDED, CAT_OFFICIAL, DESC_MAX, EVENT_DURATION_MAX_S, EVENTS_MAX, IDX_NONE,
    NAME_MAX, TITLE_MAX, UID_MAX,
};
use crate::hash::{FNV_SEED, fnv1a64};

pub const F_OFFICIAL: u8 = 1;
pub const F_NOT_RECORDED: u8 = 2;
pub const F_PERSONAL: u8 = 4;
pub const F_HUB_FAV: u8 = 8;

const TABLE_MAX: usize = IDX_NONE as usize - 1;

/// One schedule entry; `room`/`track` index the schedule tables, `IDX_NONE` means unset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub key: u64,
    pub start: i64,
    pub end: i64,
    pub room: u8,
    pub track: u8,
    pub flags: u8,
    pub title: String,
    pub description: String,
    pub uid: String,
}

/// Entries in start time, room and insertion order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Schedule {
    pub year: i32,
    pub src_hash: u64,
    pub dropped: u16,
    pub rooms: Vec<String>,
    pub tracks: Vec<String>,
    pub events: Vec<Event>,
}

fn clean(mut text: String, max: usize, newlines: bool) -> String {
    // Do not retain an entire unfolded iCal line for a shortened title.
    if text.len() > max {
        text.truncate(text.floor_char_boundary(max));
        text.shrink_to_fit();
    }
    if text.chars().any(|c| c.is_control() && !(newlines && c == '\n')) {
        text = printable(&text, newlines);
    }
    text
}

fn intern(table: &mut Vec<String>, name: &str) -> u8 {
    let name = printable(name, false);
    let name = truncate_utf8(name.trim(), NAME_MAX);
    if name.is_empty() {
        return IDX_NONE;
    }
    if let Some(i) = table.iter().position(|t| t == name) {
        return i as u8;
    }
    if table.len() >= TABLE_MAX {
        return IDX_NONE;
    }
    table.push(String::from(name));
    (table.len() - 1) as u8
}

/// Event key: hash of the full UID, or of summary plus start without UID.
pub fn event_key(uid: &str, summary: &str, start: i64) -> u64 {
    if uid.is_empty() {
        fnv1a64(fnv1a64(FNV_SEED, summary.as_bytes()), &start.to_le_bytes())
    } else {
        fnv1a64(FNV_SEED, uid.as_bytes())
    }
}

/// Collects events, interns rooms and tracks, then sorts and limits the result.
///
/// It holds at most `EVENTS_MAX + BUILDER_SLACK` events: on reaching that it keeps the first `EVENTS_MAX` in
/// schedule order, so feeds of any length build in bounded memory.
pub struct ScheduleBuilder {
    year: i32,
    rooms: Vec<String>,
    tracks: Vec<String>,
    entries: Vec<Event>,
    /// Events dropped so far, and how many of them were personal.
    dropped: usize,
    dropped_personal: usize,
}

impl ScheduleBuilder {
    pub fn new(year: i32) -> Self {
        Self {
            year,
            rooms: Vec::new(),
            tracks: Vec::new(),
            entries: Vec::new(),
            dropped: 0,
            dropped_personal: 0,
        }
    }

    /// Add one parsed event; `extra_flags` are ORed into the category-derived flags. Text is made
    /// printable and cut to its limit, the end is kept within `EVENT_DURATION_MAX_S` after the start.
    pub fn add(&mut self, ev: IcalEvent, extra_flags: u8) {
        let mut flags = extra_flags;
        let mut track = IDX_NONE;
        for c in &ev.categories {
            if c.eq_ignore_ascii_case(CAT_OFFICIAL) {
                flags |= F_OFFICIAL;
            } else if c.eq_ignore_ascii_case(CAT_NOT_RECORDED) {
                flags |= F_NOT_RECORDED;
            } else if track == IDX_NONE {
                track = intern(&mut self.tracks, c);
            }
        }
        let room = intern(&mut self.rooms, &ev.location);
        let key = event_key(&ev.uid, &ev.summary, ev.start);
        let end_max = ev.start.saturating_add(EVENT_DURATION_MAX_S);
        self.entries.push(Event {
            key,
            start: ev.start,
            end: ev.end.clamp(ev.start, end_max),
            room,
            track,
            flags,
            title: clean(ev.summary, TITLE_MAX, false),
            uid: if ev.uid.len() <= UID_MAX { ev.uid } else { String::new() },
            description: clean(ev.description, DESC_MAX, true),
        });
        if self.entries.len() >= EVENTS_MAX + BUILDER_SLACK {
            self.prune();
        }
    }

    /// Keep the first `EVENTS_MAX` entries in schedule order; equal keys keep the order of adding.
    fn prune(&mut self) {
        self.entries.sort_by_key(|e| (e.start, e.room));
        let cut = self.entries.get(EVENTS_MAX..).unwrap_or_default();
        self.dropped += cut.len();
        self.dropped_personal += cut.iter().filter(|e| e.flags & F_PERSONAL != 0).count();
        self.entries.truncate(EVENTS_MAX);
    }

    /// Events without `F_PERSONAL` dropped so far.
    pub fn dropped_public(&self) -> usize {
        self.dropped - self.dropped_personal
    }

    /// Remove the personal events, for an optional feed that is skipped after it was read in part.
    pub fn discard_personal(&mut self) {
        self.entries.retain(|e| e.flags & F_PERSONAL == 0);
        self.dropped -= self.dropped_personal;
        self.dropped_personal = 0;
    }

    /// Set `F_HUB_FAV` on every event whose key is in `keys`.
    pub fn mark_hub_favorites(&mut self, keys: &[u64]) {
        for e in &mut self.entries {
            if keys.contains(&e.key) {
                e.flags |= F_HUB_FAV;
            }
        }
    }

    pub fn finish(mut self, src_hash: u64) -> Schedule {
        self.prune();
        Schedule {
            year: self.year,
            src_hash,
            rooms: self.rooms,
            tracks: self.tracks,
            events: self.entries,
            dropped: self.dropped.min(u16::MAX as usize) as u16,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(n: i64, flags_hint: &str) -> IcalEvent {
        IcalEvent {
            uid: alloc::format!("u{n}{flags_hint}"),
            summary: alloc::format!("t{n}"),
            start: n,
            end: n + 1,
            ..IcalEvent::default()
        }
    }

    #[test]
    fn long_feeds_keep_the_earliest_events_in_bounded_memory() {
        let mut b = ScheduleBuilder::new(2026);
        let n = 4 * EVENTS_MAX as i64;
        for i in (0..n).rev() {
            b.add(ev(i, ""), 0);
            assert!(b.entries.len() < EVENTS_MAX + BUILDER_SLACK);
        }
        let s = b.finish(0);
        assert_eq!(s.events.len(), EVENTS_MAX);
        assert_eq!(usize::from(s.dropped), n as usize - EVENTS_MAX);
        assert!(s.events.iter().enumerate().all(|(i, e)| e.start == i as i64));
    }

    #[test]
    fn discarded_personal_events_are_not_counted() {
        let mut b = ScheduleBuilder::new(2026);
        for i in 0..EVENTS_MAX as i64 {
            b.add(ev(i + 1, "p"), 0);
        }
        b.add(ev(0, "x"), F_PERSONAL);
        for i in 0..2 * EVENTS_MAX as i64 {
            b.add(ev(EVENTS_MAX as i64 + i, "x"), F_PERSONAL);
        }
        assert_eq!(b.dropped_public(), 1);
        b.discard_personal();
        assert_eq!(b.dropped_public(), 1);
        let s = b.finish(0);
        assert_eq!((s.events.len(), s.dropped), (EVENTS_MAX - 1, 1));
        assert!(s.events.iter().all(|e| e.flags & F_PERSONAL == 0));
    }

    #[test]
    fn text_is_printable_and_spans_are_bounded() {
        let mut b = ScheduleBuilder::new(2026);
        b.add(
            IcalEvent {
                summary: "a\nb\u{1b}c".into(),
                location: "Hall\r1".into(),
                categories: alloc::vec!["x\ty".into()],
                description: "d\ne\u{7}".into(),
                start: 100,
                end: i64::MAX,
                ..IcalEvent::default()
            },
            0,
        );
        b.add(IcalEvent { summary: "back".into(), start: 200, end: 50, ..IcalEvent::default() }, 0);
        let s = b.finish(0);
        let e = &s.events[0];
        assert_eq!(e.title, "a b c");
        assert_eq!(s.rooms[0], "Hall 1");
        assert_eq!(s.tracks[0], "x y");
        assert_eq!(e.description, "d\ne ");
        assert_eq!(e.end, 100 + EVENT_DURATION_MAX_S);
        assert_eq!(s.events[1].end, 200);
    }
}
