//! One sealed conference blob. Each index entry is followed by its UID
//! and description, so a single forward pass recovers the schedule.

use alloc::string::String;
use alloc::vec::Vec;

use super::model::{Event, Schedule, event_key};
use crate::bytes::{self, Reader, TRAILER_LEN, seal};
use crate::consts::{DESC_MAX, EVENT_DURATION_MAX_S, EVENTS_MAX, IDX_NONE, NAME_MAX, TITLE_MAX, UID_MAX};

const MAGIC: &[u8; 4] = b"CHSC";
const VERSION: u8 = 1;
const HEADER_LEN: usize = 4 + 1 + 4 + 8 + 2;
// Key, UTC start, duration, room, track, flags, title length, UID tag, description length.
const RECORD_FIXED_LEN: usize = 8 + 8 + 4 + 3 + 1 + 1 + 2;

const UUID_TEXT_LEN: usize = 36;
const UUID_BYTES: usize = 16;
const UUID_DASHES: [usize; 4] = [8, 13, 18, 23];
const TAG_UUID: u8 = 0xff;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    BadMagic,
    BadVersion,
    Truncated,
    Checksum,
    Invalid,
}

fn table_len(t: &[String]) -> usize {
    1 + t.iter().map(|s| 1 + s.len()).sum::<usize>()
}

pub fn encoded_len(s: &Schedule) -> usize {
    let records = s
        .events
        .iter()
        .map(|e| {
            let uid = if uuid_to_bytes(&e.uid).is_some() { UUID_BYTES } else { e.uid.len() };
            RECORD_FIXED_LEN + e.title.len() + uid + e.description.len()
        })
        .sum::<usize>();
    HEADER_LEN + table_len(&s.rooms) + table_len(&s.tracks) + 2 + records + TRAILER_LEN
}

fn push_str8(out: &mut Vec<u8>, s: &str) {
    out.push(s.len() as u8);
    out.extend_from_slice(s.as_bytes());
}

/// Encode a schedule produced by the bounded builder.
pub fn encode(s: &Schedule) -> Vec<u8> {
    let mut out = Vec::with_capacity(encoded_len(s));
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&s.year.to_le_bytes());
    out.extend_from_slice(&s.src_hash.to_le_bytes());
    out.extend_from_slice(&s.dropped.to_le_bytes());
    for table in [&s.rooms, &s.tracks] {
        out.push(table.len() as u8);
        for name in table {
            push_str8(&mut out, name);
        }
    }
    out.extend_from_slice(&(s.events.len() as u16).to_le_bytes());
    for e in &s.events {
        out.extend_from_slice(&e.key.to_le_bytes());
        out.extend_from_slice(&e.start.to_le_bytes());
        out.extend_from_slice(&((e.end - e.start) as u32).to_le_bytes());
        out.extend_from_slice(&[e.room, e.track, e.flags]);
        push_str8(&mut out, &e.title);
        if let Some(uuid) = uuid_to_bytes(&e.uid) {
            out.push(TAG_UUID);
            out.extend_from_slice(&uuid);
        } else {
            push_str8(&mut out, &e.uid);
        }
        out.extend_from_slice(&(e.description.len() as u16).to_le_bytes());
        out.extend_from_slice(e.description.as_bytes());
    }
    seal(out)
}

fn truncated<T>(v: Option<T>) -> Result<T, StoreError> {
    v.ok_or(StoreError::Truncated)
}

fn string(r: &mut Reader, len: usize, max: usize) -> Result<String, StoreError> {
    if len > max {
        return Err(StoreError::Invalid);
    }
    let bytes = truncated(r.take(len))?;
    core::str::from_utf8(bytes).map(String::from).map_err(|_| StoreError::Invalid)
}

fn table(r: &mut Reader) -> Result<Vec<String>, StoreError> {
    let count = truncated(r.u8())?;
    (0..count)
        .map(|_| {
            let len = truncated(r.u8())?;
            string(r, usize::from(len), NAME_MAX)
        })
        .collect()
}

pub fn decode(b: &[u8]) -> Result<Schedule, StoreError> {
    if truncated(b.get(..MAGIC.len()))? != MAGIC {
        return Err(StoreError::BadMagic);
    }
    if *truncated(b.get(MAGIC.len()))? != VERSION {
        return Err(StoreError::BadVersion);
    }
    if b.len() < HEADER_LEN + TRAILER_LEN {
        return Err(StoreError::Truncated);
    }
    let body = bytes::unseal(b).ok_or(StoreError::Checksum)?;
    let mut r = Reader(&body[MAGIC.len() + 1..]);
    let year = i32::from_le_bytes(truncated(r.arr())?);
    let src_hash = truncated(r.u64())?;
    let dropped = truncated(r.u16())?;
    let rooms = table(&mut r)?;
    let tracks = table(&mut r)?;
    let count = usize::from(truncated(r.u16())?);
    if count > r.remaining() / RECORD_FIXED_LEN {
        return Err(StoreError::Truncated);
    }
    if count > EVENTS_MAX {
        return Err(StoreError::Invalid);
    }
    let mut events = Vec::with_capacity(count);
    for _ in 0..count {
        let key = truncated(r.u64())?;
        let start = truncated(r.i64())?;
        let duration = i64::from(u32::from_le_bytes(truncated(r.arr())?));
        let end = start.checked_add(duration).ok_or(StoreError::Invalid)?;
        let [room, track, flags, n] = truncated(r.arr())?;
        if duration > EVENT_DURATION_MAX_S
            || (room != IDX_NONE && usize::from(room) >= rooms.len())
            || (track != IDX_NONE && usize::from(track) >= tracks.len())
            || events.last().is_some_and(|e: &Event| e.start > start)
        {
            return Err(StoreError::Invalid);
        }
        let title = string(&mut r, usize::from(n), TITLE_MAX)?;
        let uid = match truncated(r.u8())? {
            TAG_UUID => uuid_to_string(truncated(r.take(UUID_BYTES))?),
            len => string(&mut r, usize::from(len), UID_MAX)?,
        };
        if !uid.is_empty() && key != event_key(&uid, "", 0) {
            return Err(StoreError::Invalid);
        }
        let len = truncated(r.u16())?;
        let description = string(&mut r, usize::from(len), DESC_MAX)?;
        events.push(Event { key, start, end, room, track, flags, title, uid, description });
    }
    if r.remaining() != 0 {
        return Err(StoreError::Invalid);
    }
    Ok(Schedule { year, src_hash, dropped, rooms, tracks, events })
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

/// Binary form of a lowercase canonical UUID, `None` for any other text.
fn uuid_to_bytes(s: &str) -> Option<[u8; UUID_BYTES]> {
    let b = s.as_bytes();
    if b.len() != UUID_TEXT_LEN {
        return None;
    }
    let mut digits = b.iter().enumerate().filter_map(|(i, &c)| match (UUID_DASHES.contains(&i), c) {
        (true, b'-') => None,
        (true, _) => Some(None),
        (false, c) => Some(hex_val(c)),
    });
    let mut out = [0u8; UUID_BYTES];
    for o in &mut out {
        *o = digits.next()??.checked_shl(4)? | digits.next()??;
    }
    Some(out)
}

fn uuid_to_string(b: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(UUID_TEXT_LEN);
    for (i, &x) in b.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            s.push('-');
        }
        s.push(char::from(HEX[usize::from(x >> 4)]));
        s.push(char::from(HEX[usize::from(x & 15)]));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytes::seal;
    use crate::hash::{FNV_SEED, fnv1a64};
    use crate::schedule::ical::IcalEvent;
    use crate::schedule::model::{F_OFFICIAL, ScheduleBuilder};
    use alloc::{format, vec};

    const UUID0: &str = "67fc59ed-a487-5e7c-97bf-1a508a460e10";

    fn ev(uid: &str, start: i64) -> IcalEvent {
        IcalEvent {
            uid: uid.into(),
            summary: "Talk".into(),
            start,
            end: start + 3600,
            location: "Saal 1".into(),
            categories: vec!["official".into(), "Ethics, Society and Politics".into()],
            description: "This talk".into(),
        }
    }

    fn build(evs: Vec<IcalEvent>) -> Schedule {
        let mut b = ScheduleBuilder::new(2026);
        for e in evs {
            b.add(e, 0);
        }
        b.finish(7)
    }

    fn sample() -> Vec<IcalEvent> {
        let mut late = ev("other", 2000);
        late.location = "Saal 2".into();
        late.categories.clear();
        vec![late, ev(UUID0, 1000)]
    }

    fn with_uid(uid: &str) -> Vec<IcalEvent> {
        vec![ev(uid, 1000)]
    }

    fn many(n: usize) -> Vec<IcalEvent> {
        (0..n).map(|i| ev(&format!("u{i}"), i as i64)).collect()
    }

    #[test]
    fn roundtrip() {
        let s = build(sample());
        assert_eq!(decode(&encode(&s)).unwrap(), s);
    }

    #[test]
    fn corrupt_detected() {
        let mut b = encode(&build(sample()));
        let n = b.len();
        b[n / 2] ^= 1;
        assert_eq!(decode(&b), Err(StoreError::Checksum));
    }

    #[test]
    fn bad_header() {
        let b = encode(&build(sample()));
        assert_eq!(decode(b"XXXX1"), Err(StoreError::BadMagic));
        let mut v = b.clone();
        v[4] = 9;
        assert_eq!(decode(&v), Err(StoreError::BadVersion));
        assert_eq!(decode(&b[..6]), Err(StoreError::Truncated));
    }

    #[test]
    fn track_and_flags() {
        let s = build(sample());
        assert_eq!(s.tracks[s.events[0].track as usize], "Ethics, Society and Politics");
        assert!(s.events[0].flags & F_OFFICIAL != 0);
    }

    #[test]
    fn overflow_is_reported() {
        let s = build(many(EVENTS_MAX + 50));
        assert_eq!(s.events.len(), EVENTS_MAX);
        assert_eq!(s.dropped, 50);
        assert_eq!(decode(&encode(&s)).unwrap(), s);
    }

    #[test]
    fn full_titles_do_not_drop_events() {
        let evs = (0..EVENTS_MAX)
            .map(|i| IcalEvent { summary: "x".repeat(120), ..ev(&format!("u{i}"), i as i64) })
            .collect();
        let s = build(evs);
        assert_eq!(s.events.len(), EVENTS_MAX);
        assert_eq!(usize::from(s.dropped), EVENTS_MAX - s.events.len());
        assert_eq!(decode(&encode(&s)).unwrap(), s);
        assert_eq!(s.events.last().unwrap().start, s.events.len() as i64 - 1);
    }

    #[test]
    fn uids_roundtrip() {
        let s = build(sample());
        assert_eq!(decode(&encode(&s)).unwrap().events[0].uid, UUID0);
    }

    #[test]
    fn non_uuid_uid_kept() {
        let s = build(with_uid("shift-4711@engel.example"));
        let u = decode(&encode(&s)).unwrap();
        assert_eq!(u.events[0].uid, "shift-4711@engel.example");
    }

    #[test]
    fn uppercase_uuid_kept_verbatim() {
        let up = UUID0.to_uppercase();
        let s = build(with_uid(&up));
        assert_eq!(decode(&encode(&s)).unwrap().events[0].uid, up);
    }

    #[test]
    fn desc_lookup() {
        let s = build(sample());
        assert_eq!(decode(&encode(&s)).unwrap().events[0].description, "This talk");
    }

    #[test]
    fn key_uses_full_uid_and_long_uid_is_not_stored() {
        let long = "a".repeat(100);
        let s = build(with_uid(&long));
        assert_eq!(s.events[0].uid, "");
        assert_eq!(decode(&encode(&s)).unwrap(), s);
        assert_eq!(s.events[0].key, fnv1a64(FNV_SEED, long.as_bytes()));
    }

    #[test]
    fn truncation_sweep_is_err() {
        let b = encode(&build(sample()));
        for k in 0..b.len() {
            assert!(decode(&b[..k]).is_err(), "k {k}");
        }
        assert!(decode(&b).is_ok());
    }

    #[test]
    fn huge_event_count_is_truncated_not_allocated() {
        let mut o = Vec::new();
        o.extend_from_slice(MAGIC);
        o.push(VERSION);
        o.extend_from_slice(&[0; 4 + 8 + 2]);
        o.extend_from_slice(&[0, 0]);
        o.extend_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(decode(&seal(o)), Err(StoreError::Truncated));
    }

    #[test]
    fn encoded_len_matches_encoding() {
        for evs in [Vec::new(), sample(), many(50)] {
            let s = build(evs);
            assert_eq!(encoded_len(&s), encode(&s).len());
        }
    }

    #[test]
    fn room_and_track_names_capped() {
        let mut e = ev("a", 1);
        e.location = "r".repeat(200);
        e.categories = vec!["t".repeat(200)];
        let s = build(vec![e]);
        assert_eq!(s.rooms[0].len(), NAME_MAX);
        assert_eq!(s.tracks[0].len(), NAME_MAX);
    }

    #[test]
    fn table_indices_do_not_wrap() {
        let evs = (0..300)
            .map(|i| IcalEvent {
                location: format!("{i}{}", "r".repeat(100)),
                categories: vec![format!("{i}{}", "t".repeat(100))],
                ..ev(&format!("u{i}"), i)
            })
            .collect();
        let s = build(evs);
        assert!(s.rooms.len() < usize::from(IDX_NONE));
        assert_eq!(decode(&encode(&s)).unwrap().rooms, s.rooms);
    }

    #[test]
    fn same_start_orders_by_room_then_insertion() {
        let at = |uid: &str, room: &str| IcalEvent { location: room.into(), ..ev(uid, 500) };
        let s = build(vec![at("b1", "B"), at("a1", "A"), at("b2", "B"), at("a2", "A")]);
        // Rooms are interned in insertion order: B = 0, A = 1.
        assert_eq!(s.events.iter().map(|e| e.uid.as_str()).collect::<Vec<_>>(), ["b1", "b2", "a1", "a2"]);
    }

    #[test]
    fn empty_description_roundtrip() {
        let mut e = ev("a", 1);
        e.description.clear();
        let s = build(vec![e]);
        assert_eq!(decode(&encode(&s)).unwrap().events[0].description, "");
    }

    #[test]
    fn bad_description_length_even_with_valid_checksum() {
        let mut b = encode(&build(sample()));
        b.truncate(b.len() - TRAILER_LEN - 1);
        assert_eq!(decode(&seal(b)), Err(StoreError::Truncated));
    }

    #[test]
    fn empty_uid_key_from_summary_and_start() {
        let s = build(with_uid(""));
        let k = fnv1a64(fnv1a64(FNV_SEED, b"Talk"), &1000i64.to_le_bytes());
        assert_eq!(s.events[0].key, k);
    }
}
