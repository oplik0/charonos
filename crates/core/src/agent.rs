//! Congress plugin commands, accepted either bare or after PLUGIN CMD congress.

use crate::alarm::{AlarmService, Error, Kind};
use crate::bytes::truncate_utf8;
use crate::consts::{TRAVEL_MAX_MIN, UID_MAX};
use crate::mine::favs::FavSet;
use crate::schedule::model::{F_HUB_FAV, F_PERSONAL, Schedule, event_key};
use alloc::{format, string::String};
use core::fmt::Write;

const LINE_MAX: usize = 200;
const PAGE_MAX: usize = 4096;
const CLOSING_RESERVE: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command<'a> {
    List(usize),
    Fav(&'a str),
    Unfav(&'a str),
    Alarm(&'a str, u16),
    Unalarm(&'a str),
}

pub fn parse(line: &str) -> Result<Command<'_>, &'static str> {
    let line = line.trim();
    let mut args = line.strip_prefix("PLUGIN CMD congress ").unwrap_or(line).split_whitespace();
    let verb = args.next().ok_or("unknown command")?;
    let first = args.next();
    let second = args.next();
    let bad = "bad arguments";
    if args.next().is_some() || first == Some("-") {
        return Err(bad);
    }
    match (verb, first, second) {
        ("list", None, None) => Ok(Command::List(0)),
        ("list", Some(n), None) => n.parse().map(Command::List).map_err(|_| bad),
        ("fav", Some(id), None) => Ok(Command::Fav(id)),
        ("unfav", Some(id), None) => Ok(Command::Unfav(id)),
        ("unalarm", Some(id), None) => Ok(Command::Unalarm(id)),
        ("alarm", Some(id), Some(lead)) => {
            let lead: u32 = lead.parse().map_err(|_| bad)?;
            if lead > u32::from(TRAVEL_MAX_MIN) {
                return Err("travel out of range");
            }
            Ok(Command::Alarm(id, lead as u16))
        }
        ("list" | "fav" | "unfav" | "alarm" | "unalarm", _, _) => Err(bad),
        _ => Err("unknown command"),
    }
}

/// Stream only the requested page. Even an all-personal schedule needs at
/// most one page and one scratch line in memory.
fn page(s: &Schedule, favs: &FavSet, alarms: &AlarmService, offset: usize) -> String {
    let mut out = String::new();
    let mut line = String::new();
    let mut count = 0;
    for e in &s.events {
        let alarm = alarms.talk(e.key);
        let source = if favs.contains(e.key) {
            "fav"
        } else if e.flags & F_HUB_FAV != 0 {
            "hub"
        } else if e.flags & F_PERSONAL != 0 {
            "personal"
        } else if alarm.is_some() {
            "-"
        } else {
            continue;
        };
        if count < offset {
            count += 1;
            continue;
        }
        let uid = if e.uid.is_empty()
            || e.uid.len() > UID_MAX
            || e.uid.contains(char::is_whitespace)
            || e.uid.contains(char::is_control)
        {
            "-"
        } else {
            &e.uid
        };
        line.clear();
        write!(line, "CG {uid} {} ", alarms.zone().to_local(e.start)).unwrap();
        if let Some(Kind::Talk(t)) = alarm.map(|a| a.kind) {
            write!(line, "{}", t.travel_min).unwrap();
        } else {
            line.push('-');
        }
        write!(line, " {source} ").unwrap();
        if let Some(room) = s.rooms.get(usize::from(e.room)) {
            line.extend(room.chars().map(|c| if c.is_whitespace() || c.is_control() { '_' } else { c }));
        } else {
            line.push('-');
        }
        line.push(' ');
        line.extend(e.title.chars().map(|c| if c.is_control() { ' ' } else { c }));
        let text = truncate_utf8(&line, LINE_MAX);
        if out.len() + text.len() + 4 + CLOSING_RESERVE > PAGE_MAX {
            write!(out, "| CG MORE {count}\r\nOK\r\n").unwrap();
            return out;
        }
        write!(out, "| {text}\r\n").unwrap();
        count += 1;
    }
    write!(out, "| CG END {count}\r\nOK\r\n").unwrap();
    out
}

pub fn execute(
    command: Command<'_>,
    schedule: Option<&Schedule>,
    favs: &mut FavSet,
    alarms: &mut AlarmService,
) -> Result<String, &'static str> {
    match command {
        Command::List(offset) => return Ok(page(schedule.ok_or("no schedule")?, favs, alarms, offset)),
        Command::Fav(uid) | Command::Unfav(uid) => {
            let key = event_key(uid, "", 0);
            let want = matches!(command, Command::Fav(_));
            if favs.contains(key) != want && favs.toggle(key) != want {
                return Err("favorites full");
            }
        }
        Command::Alarm(uid, lead) => {
            let s = schedule.ok_or("no schedule")?;
            let key = event_key(uid, "", 0);
            let i = s.events.iter().position(|e| e.key == key).ok_or("unknown event")?;
            alarms.set_talk(s, i, lead).map_err(|err| match err {
                Error::ClockUnset => "clock unset",
                Error::Full => "alarm list full",
                Error::TooLate => "too late",
                Error::TravelRange => "travel out of range",
                _ => "alarm failed",
            })?;
            favs.insert(key);
        }
        Command::Unalarm(uid) => {
            if let Some(a) = alarms.talk(event_key(uid, "", 0)) {
                alarms.remove(a.id).unwrap();
            }
        }
    }
    Ok(String::from("| CG OK\r\nOK\r\n"))
}

/// Includes the transport line prefixes and the final status, including
/// the stock handler's invalid-argument code on failure.
pub fn run(line: &str, schedule: Option<&Schedule>, favs: &mut FavSet, alarms: &mut AlarmService) -> String {
    parse(line)
        .and_then(|cmd| execute(cmd, schedule, favs, alarms))
        .unwrap_or_else(|e| format!("| CG ERR {e}\r\nERR handler -2\r\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::ical::IcalEvent;
    use crate::schedule::model::ScheduleBuilder;
    use crate::tz::Zone;

    #[test]
    fn commands_idempotent_and_share_alarms() {
        let mut b = ScheduleBuilder::new(2026);
        let uid = "a".repeat(65);
        b.add(
            IcalEvent {
                uid: uid.clone(),
                start: Zone::Utc.local_to_utc(2026, 12, 28, 13, 0),
                summary: "Talk A".into(),
                location: "Hall 1".into(),
                ..Default::default()
            },
            0,
        );
        let s = b.finish(0);
        let mut favs = FavSet::default();
        let mut alarms = AlarmService::new(Zone::Berlin);
        let command = format!("PLUGIN CMD congress alarm {uid} 15");
        assert_eq!(
            run(&command, Some(&s), &mut favs, &mut alarms),
            "| CG ERR clock unset\r\nERR handler -2\r\n"
        );
        alarms.tick(Some(0));
        let mut send = |cmd: &str| run(cmd, Some(&s), &mut favs, &mut alarms);
        assert_eq!(send(&command), "| CG OK\r\nOK\r\n");
        assert_eq!(send("list"), "| CG - 2026-12-28T14:00 15 fav Hall_1 Talk A\r\n| CG END 1\r\nOK\r\n");
        for _ in 0..2 {
            send(&format!("unfav {uid}"));
        }
        assert!(send("list").contains("15 - Hall_1"));
        for _ in 0..2 {
            send(&format!("fav {uid}"));
        }
        send(&format!("unalarm {uid}"));
        assert!(send("list").contains("- fav Hall_1"));
        assert!(alarms.entries().is_empty());
    }

    #[test]
    fn invalid_arguments() {
        assert_eq!(parse("alarm abc 120"), Ok(Command::Alarm("abc", 120)));
        assert_eq!(parse("alarm abc 121"), Err("travel out of range"));
        for cmd in ["fav -", "fav a b", "unfav", "list x", "alarm a", "alarm a x", "unalarm a 5"] {
            assert_eq!(parse(cmd), Err("bad arguments"));
        }
    }

    #[test]
    fn pages_are_bounded_and_resume_at_the_next_matching_event() {
        let mut b = ScheduleBuilder::new(2026);
        for i in 0..60 {
            b.add(
                IcalEvent {
                    uid: format!("event-{i}"),
                    start: i,
                    location: "x".repeat(63),
                    summary: "ą".repeat(60),
                    ..Default::default()
                },
                F_PERSONAL,
            );
        }
        let s = b.finish(0);
        let list = |offset| page(&s, &FavSet::default(), &AlarmService::default(), offset);
        let mut offset = 0;
        loop {
            let p = list(offset);
            assert!(p.len() <= PAGE_MAX);
            assert!(p.starts_with(&format!("| CG event-{offset} ")));
            for row in p.lines().filter(|r| r.starts_with("| CG event-")) {
                assert!((199..=200).contains(&(row.len() - 2)));
                offset += 1;
            }
            if p.contains("CG END") {
                break;
            }
            assert!(p.ends_with(&format!("| CG MORE {offset}\r\nOK\r\n")));
        }
        assert_eq!(offset, 60);
        assert_eq!(list(99), "| CG END 60\r\nOK\r\n");
    }
}
