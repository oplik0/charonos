//! Reads conference schedules into the format the badge stores.

use badge_core::schedule::feed::{Collector, Feed};
use badge_core::schedule::ical::IcalEvent;
use badge_core::schedule::model::Schedule;
use badge_core::tz::Zone;
use serde::Deserialize;

use crate::Result;

/// The part of a frab `schedule.json` the badge uses. pretalx exports the same.
#[derive(Deserialize)]
struct Frab {
    schedule: FrabSchedule,
}

#[derive(Deserialize)]
struct FrabSchedule {
    conference: Conference,
}

#[derive(Deserialize)]
struct Conference {
    days: Vec<FrabDay>,
}

#[derive(Deserialize)]
struct FrabDay {
    rooms: std::collections::BTreeMap<String, Vec<FrabEvent>>,
}

#[derive(Deserialize)]
struct FrabEvent {
    guid: String,
    /// RFC 3339 with an offset.
    date: String,
    /// Hours and minutes, or days, hours and minutes.
    duration: String,
    title: String,
    #[serde(default)]
    track: Option<String>,
    #[serde(default, rename = "abstract")]
    summary: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

pub fn parse(bytes: &[u8]) -> Result<Schedule> {
    if bytes.trim_ascii_start().starts_with(b"{") {
        return from_frab(bytes);
    }
    let mut feed = Feed::default();
    feed.push(bytes);
    Ok(feed.finish()?)
}

fn from_frab(bytes: &[u8]) -> Result<Schedule> {
    let frab: Frab = serde_json::from_slice(bytes)?;
    let mut events = Collector::default();
    for (room, talks) in frab.schedule.conference.days.into_iter().flat_map(|d| d.rooms) {
        for talk in talks {
            let start = unix(&talk.date).ok_or_else(|| format!("bad date {}", talk.date))?;
            let length = seconds(&talk.duration).ok_or_else(|| format!("bad duration {}", talk.duration))?;
            let text = [talk.summary, talk.description].into_iter().flatten().filter(|t| !t.is_empty());
            events.add(IcalEvent {
                uid: talk.guid,
                summary: talk.title,
                start,
                end: start + length,
                location: room.clone(),
                categories: talk.track.into_iter().collect(),
                description: text.collect::<Vec<_>>().join("\n"),
            });
        }
    }
    Ok(events.finish()?)
}

fn seconds(duration: &str) -> Option<i64> {
    duration
        .split(':')
        .rev()
        .zip([60, 3600, 86_400])
        .try_fold(0, |sum, (part, unit)| Some(sum + part.parse::<i64>().ok()? * unit))
}

/// `2026-12-27T11:00:00+01:00`, with or without seconds, or ending in `Z`.
fn unix(date: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| date.get(range)?.parse::<u8>().ok();
    let midnight = Zone::Utc.local_to_utc(date.get(..4)?.parse().ok()?, number(5..7)?, number(8..10)?, 0, 0);
    let (clock, offset) = date.get(11..).and_then(|rest| {
        let at = rest.find(['+', '-', 'Z'])?;
        Some(rest.split_at(at))
    })?;
    let mut parts = clock.split(':').map(|p| p.split('.').next().unwrap_or(p).parse::<i64>().ok());
    let (h, m, s) = (parts.next()??, parts.next()??, parts.next().unwrap_or(Some(0))?);
    let offset = match offset.split_at(1) {
        ("Z", _) => 0,
        (sign, value) => {
            let (h, m) = value.split_once(':').or_else(|| value.split_at_checked(2))?;
            let seconds = h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60;
            if sign == "-" { -seconds } else { seconds }
        }
    };
    Some(midnight + h * 3600 + m * 60 + s - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates_with_every_kind_of_offset() {
        for date in [
            "2026-12-27T11:00:00+01:00",
            "2026-12-27T11:00+0100",
            "2026-12-27T10:00:00Z",
            "2026-12-27T05:30:00.000-04:30",
        ] {
            assert_eq!(unix(date), Some(1_798_365_600), "{date}");
        }
        for date in ["", "2026-12-27", "2026-12-27T11:00:00", "2026-12-27Tab:00+01:00"] {
            assert_eq!(unix(date), None, "{date}");
        }
    }

    #[test]
    fn reads_frab_json() {
        let json = br#"{"schedule":{"conference":{"title":"x","days":[{"index":1,"rooms":{"Saal 1":[
            {"guid":"a","date":"2026-12-27T11:00:00+01:00","duration":"1:30","title":"Opening",
             "track":null,"abstract":"","description":"Hello"}]}}]}}}"#;
        let schedule = parse(json).unwrap();
        let event = &schedule.events[0];
        assert_eq!((event.start, event.end - event.start), (1_798_365_600, 5400));
        assert_eq!((schedule.year, schedule.rooms[0].as_str()), (2026, "Saal 1"));
        assert_eq!((event.title.as_str(), event.description.as_str()), ("Opening", "Hello"));
        assert_eq!(seconds("1:02:30"), Some(86_400 + 2 * 3600 + 30 * 60));
    }

    #[test]
    fn refuses_a_cut_off_calendar() {
        assert!(parse(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\n").is_err());
    }
}
