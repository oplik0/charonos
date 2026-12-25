//! Stock ALARM command grammar and UTF-8 replies. The transport handles auth.

use super::{AlarmService, Error, Kind, LABEL_MAX, Repeat};
use alloc::{format, string::String};
use core::fmt::{self, Write};

const DAYS: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];
const PRESETS: [(&str, Repeat); 4] = [
    ("once", Repeat::ONCE),
    ("daily", Repeat::DAILY),
    ("weekdays", Repeat::WEEKDAYS),
    ("weekend", Repeat::WEEKEND),
];

impl core::str::FromStr for Repeat {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some((_, days)) = PRESETS.iter().find(|(name, _)| s.eq_ignore_ascii_case(name)) {
            return Ok(*days);
        }
        let mut mask = 0;
        for name in s.split(',') {
            let day = DAYS.iter().position(|d| d.eq_ignore_ascii_case(name)).ok_or("bad_days")?;
            if mask & (1 << day) != 0 {
                return Err("bad_days");
            }
            mask |= 1 << day;
        }
        Ok(Self(mask))
    }
}

impl fmt::Display for Repeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((name, _)) = PRESETS.iter().find(|(_, days)| days == self) {
            return f.write_str(name);
        }
        let mut sep = "";
        for day in [1, 2, 3, 4, 5, 6, 0] {
            if self.mask() & (1 << day) != 0 {
                f.write_str(sep)?;
                f.write_str(DAYS[day])?;
                sep = ",";
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command<'a> {
    List,
    Add { hour: u8, minute: u8, days: Repeat, label: &'a str },
    Delete(u32),
    Enable(u32, bool),
    Clear,
    Snooze,
    Stop,
}

fn word(s: &str) -> (&str, &str) {
    let (word, rest) = s.split_once([' ', '\t']).unwrap_or((s, ""));
    (word, rest.trim_start_matches([' ', '\t']))
}

fn add(args: &str) -> Result<Command<'_>, &'static str> {
    let (time, rest) = word(args);
    let [a @ b'0'..=b'9', b @ b'0'..=b'9', b':', c @ b'0'..=b'9', d @ b'0'..=b'9'] = time.as_bytes() else {
        return Err("bad_time");
    };
    let hour = (a - b'0') * 10 + (b - b'0');
    let minute = (c - b'0') * 10 + (d - b'0');
    if hour >= 24 || minute >= 60 {
        return Err("bad_time");
    }
    let (repeat, label) = word(rest);
    let days = if repeat.is_empty() { Repeat::ONCE } else { repeat.parse()? };
    if label.chars().count() > LABEL_MAX {
        return Err("label_too_long");
    }
    Ok(Command::Add { hour, minute, days, label })
}

pub fn parse(line: &str) -> Result<Command<'_>, &'static str> {
    let (prefix, rest) = word(line.trim());
    if !prefix.eq_ignore_ascii_case("ALARM") {
        return Err("unknown_command");
    }
    let (verb, args) = word(rest);
    let id = || {
        if !args.bytes().all(|c| c.is_ascii_digit()) {
            return Err("bad_id");
        }
        args.parse::<u32>().map_err(|_| "bad_id")
    };
    if verb.eq_ignore_ascii_case("LIST") {
        Ok(Command::List)
    } else if verb.eq_ignore_ascii_case("ADD") {
        add(args)
    } else if verb.eq_ignore_ascii_case("DEL") {
        Ok(Command::Delete(id()?))
    } else if verb.eq_ignore_ascii_case("CLEAR") {
        Ok(Command::Clear)
    } else if verb.eq_ignore_ascii_case("ON") {
        Ok(Command::Enable(id()?, true))
    } else if verb.eq_ignore_ascii_case("OFF") {
        Ok(Command::Enable(id()?, false))
    } else if verb.eq_ignore_ascii_case("SNOOZE") {
        Ok(Command::Snooze)
    } else if verb.eq_ignore_ascii_case("STOP") {
        Ok(Command::Stop)
    } else {
        Err("unknown_command")
    }
}

fn reason(err: Error) -> &'static str {
    match err {
        Error::ClockUnset => "clock_not_set",
        Error::Full => "full",
        Error::TooLate => "passed",
        Error::NotFound => "not_found",
        Error::NotRinging => "not_ringing",
        Error::BadTime => "bad_time",
        Error::LabelTooLong => "label_too_long",
        Error::TravelRange | Error::TalkNotEditable => unreachable!(),
    }
}

pub fn list(service: &AlarmService) -> String {
    let mut out = String::new();
    for a in service.entries() {
        let (hour, minute, days) = a.local_time(service.zone);
        let state = if a.enabled() { "on" } else { "off" };
        let owner = if matches!(a.kind, Kind::Talk(_)) { "plugin:congress" } else { "system" };
        write!(out, "| {} {hour:02}:{minute:02} {days} {state} {owner} ", a.id).unwrap();
        let next = service.now.and_then(|now| {
            let at = a.next?;
            if at > now {
                Some(at)
            } else if matches!(a.kind, Kind::Repeating { .. }) {
                Some(a.kind.next(service.zone, now))
            } else {
                None
            }
        });
        if let Some(at) = next {
            write!(out, "{}", service.zone.to_local(at)).unwrap();
        } else {
            out.push('-');
        }
        if !a.label.is_empty() {
            out.push(' ');
            out.push_str(&a.label);
        }
        out.push_str("\r\n");
    }
    out.push_str("OK\r\n");
    out
}

pub fn execute(service: &mut AlarmService, command: Command<'_>) -> Result<String, Error> {
    match command {
        Command::List => return Ok(list(service)),
        Command::Add { hour, minute, days, label } => {
            let id = service.add(hour, minute, days, label)?;
            return Ok(format!("OK {id}\r\n"));
        }
        Command::Clear => return Ok(format!("OK {}\r\n", service.clear())),
        Command::Delete(id) => service.remove(id)?,
        Command::Enable(id, enabled) => service.set_enabled(id, enabled)?,
        Command::Snooze => service.snooze()?,
        Command::Stop => service.stop()?,
    }
    Ok(String::from("OK\r\n"))
}

pub fn run(service: &mut AlarmService, line: &str) -> String {
    parse(line)
        .and_then(|cmd| execute(service, cmd).map_err(reason))
        .unwrap_or_else(|e| format!("ERR {e}\r\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tz::Zone;

    #[test]
    fn commands_share_the_service_and_use_local_occurrences() {
        let mut a = AlarmService::new(Zone::Berlin);
        assert_eq!(run(&mut a, "ALARM ADD 06:30"), "ERR clock_not_set\r\n");
        a.tick(Some(Zone::Berlin.local_to_utc(2026, 12, 12, 14, 0)));
        assert_eq!(run(&mut a, "ALARM ADD 06:30 weekdays Wake up"), "OK 1\r\n");
        assert_eq!(run(&mut a, "ALARM ADD 19:45 Su,tu,Mo"), "OK 2\r\n");
        assert_eq!(
            run(&mut a, "ALARM LIST"),
            concat!(
                "| 1 06:30 weekdays on system 2026-12-14T06:30 Wake up\r\n",
                "| 2 19:45 Mo,Tu,Su on system 2026-12-13T19:45\r\nOK\r\n"
            )
        );
        assert_eq!(run(&mut a, "ALARM DEL 1"), "OK\r\n");
        assert_eq!(run(&mut a, "ALARM OFF 2"), "OK\r\n");
        assert_eq!(run(&mut a, "ALARM LIST"), "| 2 19:45 Mo,Tu,Su off system -\r\nOK\r\n");
        assert_eq!(run(&mut a, "ALARM ON 2"), "OK\r\n");
        a.tick(a.next_wake(a.clock().unwrap()));
        assert_eq!(run(&mut a, "ALARM SNOOZE"), "OK\r\n");
        a.tick(a.next_wake(a.clock().unwrap()));
        assert_eq!(run(&mut a, "ALARM STOP"), "OK\r\n");
        assert_eq!(run(&mut a, "ALARM CLEAR"), "OK 1\r\n");
        assert_eq!(run(&mut a, "ALARM ON 2"), "ERR not_found\r\n");
    }

    #[test]
    fn rejects_bad_clock_days_id_and_label() {
        for args in ["1:00", "24:00", "12:60", "06:123", "07:00x"] {
            assert_eq!(parse(&format!("ALARM ADD {args}")), Err("bad_time"));
        }
        for days in ["Wake up", "Su,su", "Tu,", "Mon", "MoWe"] {
            assert_eq!(parse(&format!("ALARM ADD 10:00 {days}")), Err("bad_days"));
        }
        assert_eq!(parse("ALARM DEL 12x"), Err("bad_id"));
        assert_eq!(parse(&format!("ALARM ADD 10:00 once {}", "ą".repeat(33))), Err("label_too_long"));
    }
}
