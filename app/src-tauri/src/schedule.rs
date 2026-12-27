//! Conference schedule import (iCal, frab JSON, pretalx JSON) and browsing helpers
//! backed directly by `badge-core`.

use std::collections::BTreeMap;

use badge_core::alarm::{AlarmService, Kind};
use badge_core::consts::FAV_MAX;
use badge_core::mine::favs::FavSet;
use badge_core::schedule::feed::{Collector, Feed};
use badge_core::schedule::ical::IcalEvent;
use badge_core::schedule::model::Schedule;
use badge_core::schedule::{query, store};
use badge_core::tz::Zone;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Frab {
    schedule: FrabSchedule,
}

#[derive(Deserialize)]
struct FrabSchedule {
    conference: FrabConference,
}

#[derive(Deserialize)]
struct FrabConference {
    days: Vec<FrabDay>,
}

#[derive(Deserialize)]
struct FrabDay {
    rooms: BTreeMap<String, Vec<FrabEvent>>,
}

#[derive(Deserialize)]
struct FrabEvent {
    guid: String,
    date: String,
    duration: String,
    title: String,
    #[serde(default)]
    track: Option<String>,
    #[serde(default, rename = "abstract")]
    summary: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// Parses an iCal, frab JSON, or pretalx JSON schedule into `badge-core`'s model.
pub fn parse_schedule(bytes: &[u8]) -> Result<Schedule, String> {
    if bytes.trim_ascii_start().starts_with(b"{") {
        return from_frab(bytes);
    }
    let mut feed = Feed::default();
    feed.push(bytes);
    feed.finish().map_err(|e| format!("Invalid iCal schedule: {e:?}"))
}

pub fn encode_schedule(schedule: &Schedule) -> Vec<u8> {
    store::encode(schedule)
}

pub fn decode_schedule(blob: &[u8]) -> Result<Schedule, String> {
    store::decode(blob).map_err(|e| format!("Invalid badge schedule: {e:?}"))
}

pub async fn fetch_url(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .user_agent("Charon-Companion/0.1")
        .timeout(std::time::Duration::from_secs(45))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let resp = client.get(url).send().await.map_err(|e| format!("Failed to fetch schedule: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Server returned HTTP {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("Failed to read schedule body: {e}"))?;
    Ok(bytes.to_vec())
}

fn from_frab(bytes: &[u8]) -> Result<Schedule, String> {
    let frab: Frab = serde_json::from_slice(bytes).map_err(|e| format!("Invalid frab/pretalx JSON: {e}"))?;
    let mut events = Collector::default();
    for (room, talks) in frab.schedule.conference.days.into_iter().flat_map(|d| d.rooms) {
        for talk in talks {
            let start = unix(&talk.date).ok_or_else(|| format!("Bad talk date {}", talk.date))?;
            let length =
                seconds(&talk.duration).ok_or_else(|| format!("Bad talk duration {}", talk.duration))?;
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
    events.finish().map_err(|e| format!("Could not build schedule: {e:?}"))
}

fn seconds(duration: &str) -> Option<i64> {
    duration
        .split(':')
        .rev()
        .zip([60, 3600, 86_400])
        .try_fold(0, |sum, (part, unit)| Some(sum + part.parse::<i64>().ok()? * unit))
}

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

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkView {
    pub index: usize,
    pub key: String,
    pub uid: String,
    pub title: String,
    pub room: String,
    pub track: String,
    pub description: String,
    pub start: i64,
    pub end: i64,
    pub start_local: String,
    pub end_local: String,
    pub day_label: String,
    pub starred: bool,
    pub alarm_lead_min: Option<u16>,
    pub conflicts: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayView {
    pub index: usize,
    pub label: String,
    pub talks: Vec<TalkView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleView {
    pub year: i32,
    pub total_talks: usize,
    pub dropped: u16,
    pub blob_bytes: usize,
    pub days: Vec<DayView>,
}

pub fn build_schedule_view(
    schedule: &Schedule,
    favs: &FavSet,
    alarms: &AlarmService,
    zone: Zone,
) -> ScheduleView {
    let days = query::days(schedule, zone);
    let blob_bytes = store::encoded_len(schedule);
    let mut day_views = Vec::with_capacity(days.len());

    for (day_idx, day) in days.iter().enumerate() {
        let day_label = format!("Day {} ({:04}-{:02}-{:02})", day_idx + 1, day.year, day.month, day.day);
        let indices = query::day_events(schedule, day, false, zone);
        let mut talks = Vec::with_capacity(indices.len());
        for i in indices {
            let e = &schedule.events[i];
            let room = schedule.rooms.get(usize::from(e.room)).cloned().unwrap_or_default();
            let track = schedule.tracks.get(usize::from(e.track)).cloned().unwrap_or_default();
            let start_dt = zone.to_local(e.start);
            let end_dt = zone.to_local(e.end);
            let starred = favs.contains(e.key);
            let alarm_lead_min = alarms.talk(e.key).and_then(|a| match a.kind {
                Kind::Talk(t) => Some(t.travel_min),
                _ => None,
            });
            let conflicts = if starred || alarm_lead_min.is_some() {
                query::conflicts(schedule, (favs, alarms), i)
                    .into_iter()
                    .map(|ci| schedule.events[ci].title.clone())
                    .collect()
            } else {
                Vec::new()
            };
            talks.push(TalkView {
                index: i,
                key: e.key.to_string(),
                uid: e.uid.clone(),
                title: e.title.clone(),
                room,
                track,
                description: e.description.clone(),
                start: e.start,
                end: e.end,
                start_local: format!("{:02}:{:02}", start_dt.hour, start_dt.minute),
                end_local: format!("{:02}:{:02}", end_dt.hour, end_dt.minute),
                day_label: day_label.clone(),
                starred,
                alarm_lead_min,
                conflicts,
            });
        }
        day_views.push(DayView { index: day_idx, label: day_label, talks });
    }

    ScheduleView {
        year: schedule.year,
        total_talks: schedule.events.len(),
        dropped: schedule.dropped,
        blob_bytes,
        days: day_views,
    }
}

pub fn import_stars(
    schedule: &Schedule,
    current: &FavSet,
    keys: &[String],
    replace: bool,
) -> Result<FavSet, String> {
    if keys.is_empty() {
        return Err("No matching talks to import.".into());
    }
    let mut next = if replace { FavSet::default() } else { current.clone() };
    for key in keys {
        let key = key.parse::<u64>().map_err(|_| "Invalid talk key")?;
        if !schedule.events.iter().any(|e| e.key == key) {
            return Err("The schedule changed. Pull it again before importing favorites.".into());
        }
        if !next.contains(key) && !next.insert(key) {
            return Err(format!("The badge can hold at most {FAV_MAX} favorites. Nothing was changed."));
        }
    }
    Ok(next)
}

pub fn removed_talk_alarms(alarms: &AlarmService, current: &FavSet, next: &FavSet) -> Vec<u32> {
    alarms
        .entries()
        .iter()
        .filter_map(|alarm| match alarm.kind {
            Kind::Talk(t) if current.contains(t.key) && !next.contains(t.key) => Some(alarm.id),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_full_exports_replace_all_days_but_add_keeps_old_stars() {
        let mut events = Collector::default();
        for (uid, start) in [("old", 3600), ("kept", 7200), ("tomorrow", 90000)] {
            events.add(IcalEvent { uid: uid.into(), start, end: start + 600, ..Default::default() });
        }
        let schedule = events.finish().unwrap();
        let keys: Vec<_> = schedule.events.iter().map(|e| e.key.to_string()).collect();
        let day_one = import_stars(&schedule, &FavSet::default(), &keys[..2], false).unwrap();
        let full = [keys[1].clone(), keys[2].clone(), keys[1].clone()];
        let added = import_stars(&schedule, &day_one, &full, false).unwrap();
        assert!(schedule.events.iter().all(|e| added.contains(e.key)));
        let replaced = import_stars(&schedule, &day_one, &full, true).unwrap();
        assert!(!replaced.contains(schedule.events[0].key));
        assert!(schedule.events[1..].iter().all(|e| replaced.contains(e.key)));
        assert_eq!(import_stars(&schedule, &replaced, &full, true).unwrap(), replaced);

        let mut alarms = AlarmService::new(Zone::Utc);
        alarms.tick(Some(0));
        alarms.add(8, 0, badge_core::alarm::Repeat::DAILY, "Wake up").unwrap();
        alarms.set_talk(&schedule, 0, 5).unwrap();
        alarms.set_talk(&schedule, 1, 15).unwrap();
        let old_alarm = alarms.talk(schedule.events[0].key).unwrap();
        assert_eq!(removed_talk_alarms(&alarms, &day_one, &replaced), [old_alarm.id]);
        assert!(removed_talk_alarms(&alarms, &day_one, &added).is_empty());
    }

    #[test]
    fn invalid_or_oversized_imports_do_not_produce_a_partial_set() {
        let mut events = Collector::default();
        for n in 0..=FAV_MAX {
            events.add(IcalEvent { uid: n.to_string(), ..Default::default() });
        }
        let schedule = events.finish().unwrap();
        let keys: Vec<_> = schedule.events.iter().map(|e| e.key.to_string()).collect();
        let full = import_stars(&schedule, &FavSet::default(), &keys[..FAV_MAX], true).unwrap();
        assert!(import_stars(&schedule, &full, &keys, false).is_err());
        assert!(import_stars(&schedule, &full, &keys, true).is_err());
        assert!(import_stars(&schedule, &full, &[], true).is_err());
        assert!(import_stars(&schedule, &full, &[keys[0].clone(), "0".into()], true).is_err());
    }

    #[test]
    fn parses_frab_and_builds_view() {
        let json = br#"{"schedule":{"conference":{"title":"40C3","days":[{"index":1,"rooms":{"Saal 1":[
            {"guid":"a1","date":"2026-12-27T11:00:00+01:00","duration":"1:00","title":"Opening","track":"Main","abstract":"Hi","description":""},
            {"guid":"a2","date":"2026-12-27T11:30:00+01:00","duration":"0:45","title":"Overlap","track":"Main","abstract":"","description":"Body"}
        ]}}]}}}"#;
        let sched = parse_schedule(json).unwrap();
        let blob = encode_schedule(&sched);
        let decoded = decode_schedule(&blob).unwrap();
        assert_eq!(decoded.events.len(), 2);

        let mut favs = FavSet::default();
        favs.insert(decoded.events[0].key);
        favs.insert(decoded.events[1].key);
        let alarms = AlarmService::new(Zone::Berlin);
        let view = build_schedule_view(&decoded, &favs, &alarms, Zone::Berlin);
        assert_eq!(view.days.len(), 1);
        assert_eq!(view.days[0].talks[0].conflicts, vec!["Overlap"]);
    }
}
