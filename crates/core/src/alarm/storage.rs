//! Save the pending occurrence, including snoozes. The RTC and the ringing
//! display are transient: a restored service cannot ring until its first tick.

use super::*;
use crate::bytes::{Reader, TRAILER_LEN, seal, unseal};

const MAGIC: &[u8; 3] = b"CA\x01";
const DISABLED: i64 = i64::MIN;
const HEADER: usize = MAGIC.len() + 4 + 1;
const FIXED: usize = 4 + 8 + 1 + 1;

impl AlarmService {
    pub fn to_blob(&self) -> Vec<u8> {
        let len = self
            .entries
            .iter()
            .map(|a| {
                let payload = match a.kind {
                    Kind::Once { .. } => 8,
                    Kind::Repeating { .. } => 3,
                    Kind::Talk(_) => 18,
                };
                FIXED + payload + a.label.len()
            })
            .sum::<usize>();
        let mut out = Vec::with_capacity(HEADER + len + TRAILER_LEN);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.last_id.to_le_bytes());
        out.push(self.entries.len() as u8);
        for a in &self.entries {
            out.extend_from_slice(&a.id.to_le_bytes());
            out.extend_from_slice(&a.next.unwrap_or(DISABLED).to_le_bytes());
            out.push(a.label.len() as u8);
            out.extend_from_slice(a.label.as_bytes());
            match a.kind {
                Kind::Once { at } => {
                    out.push(0);
                    out.extend_from_slice(&at.to_le_bytes());
                }
                Kind::Repeating { hour, minute, days } => {
                    out.extend_from_slice(&[1, hour, minute, days.mask()]);
                }
                Kind::Talk(t) => {
                    out.push(2);
                    out.extend_from_slice(&t.key.to_le_bytes());
                    out.extend_from_slice(&t.start.to_le_bytes());
                    out.extend_from_slice(&t.travel_min.to_le_bytes());
                }
            }
        }
        seal(out)
    }

    pub fn from_blob(blob: &[u8], zone: Zone) -> Option<Self> {
        let mut service = Self::new(zone);
        if blob.is_empty() {
            return Some(service);
        }
        let mut r = Reader(unseal(blob)?);
        if r.take(MAGIC.len())? != MAGIC {
            return None;
        }
        service.last_id = u32::from_le_bytes(r.arr()?);
        let count = usize::from(r.u8()?);
        if count > MAX_ALARMS {
            return None;
        }
        service.entries.reserve_exact(count);
        for _ in 0..count {
            let id = u32::from_le_bytes(r.arr()?);
            if id == 0 || service.position(id).is_ok() {
                return None;
            }
            let next = r.i64()?;
            let next = (next != DISABLED).then_some(next);
            let len = usize::from(r.u8()?);
            let label = r.text(len, LABEL_MAX * 4)?;
            if label.chars().count() > LABEL_MAX || label.contains(char::is_control) {
                return None;
            }
            let kind = match r.u8()? {
                0 => Kind::Once { at: r.i64()? },
                1 => {
                    let hour = r.u8()?;
                    let minute = r.u8()?;
                    let days = Repeat::from_mask(r.u8()?)?;
                    if hour >= 24 || minute >= 60 || days == Repeat::ONCE {
                        return None;
                    }
                    Kind::Repeating { hour, minute, days }
                }
                2 => {
                    let talk = Talk { key: r.u64()?, start: r.i64()?, travel_min: r.u16()? };
                    if talk.travel_min > TRAVEL_MAX_MIN || service.talk(talk.key).is_some() {
                        return None;
                    }
                    Kind::Talk(talk)
                }
                _ => return None,
            };
            service.entries.push(Alarm { id, kind, label, next });
        }
        (r.remaining() == 0).then_some(service)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::ical::IcalEvent;
    use crate::schedule::model::ScheduleBuilder;

    #[test]
    fn full_book_restores_snoozes_and_ids_but_not_clock() {
        let mut a = AlarmService::new(Zone::Utc);
        a.tick(Some(0));
        let id = a.add(0, 1, Repeat::ONCE, "Get up").unwrap();
        let mut s = ScheduleBuilder::new(2026);
        s.add(IcalEvent { uid: "a".into(), start: 3000, ..Default::default() }, 0);
        a.set_talk(&s.finish(0), 0, 10).unwrap();
        for _ in 2..MAX_ALARMS {
            a.add(8, 0, Repeat::WEEKDAYS, "Łódź").unwrap();
        }
        assert_eq!(a.add(7, 0, Repeat::DAILY, ""), Err(Error::Full));
        a.tick(Some(60));
        a.snooze().unwrap();
        let mut b = AlarmService::from_blob(&a.to_blob(), Zone::Utc).unwrap();
        assert_eq!(a.entries(), b.entries());
        assert_eq!(b.next_wake(60), None);
        b.tick(Some(360));
        assert_eq!(b.ringing().unwrap().id, id);
    }

    #[test]
    fn blob_truncated_or_foreign_is_rejected() {
        let mut a = AlarmService::new(Zone::Utc);
        a.tick(Some(0));
        a.add(1, 0, Repeat::DAILY, "Morning").unwrap();
        let mut blob = a.to_blob();
        for n in 1..blob.len() {
            assert!(AlarmService::from_blob(&blob[..n], Zone::Utc).is_none());
        }
        blob[2] ^= 1;
        assert!(AlarmService::from_blob(&blob, Zone::Utc).is_none());
        assert!(AlarmService::from_blob(&[], Zone::Utc).unwrap().entries().is_empty());
    }
}
