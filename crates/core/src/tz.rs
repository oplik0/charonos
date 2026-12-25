//! Modern EU rules, applied proleptically. No time zone database on the badge.

use crate::civil::{self, LocalDateTime, SECS_PER_DAY, SECS_PER_HOUR, SECS_PER_MIN, days_from_civil};
use core::fmt;

/// The discriminants are part of the settings format.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Zone {
    #[default]
    Utc = 0,
    London = 1,
    Warsaw = 2,
    Berlin = 3,
    Helsinki = 4,
    Kyiv = 5,
    Lima = 6,
}

impl Zone {
    pub const ALL: [Self; 7] =
        [Self::Utc, Self::London, Self::Warsaw, Self::Berlin, Self::Helsinki, Self::Kyiv, Self::Lima];

    pub const fn encode(self) -> u8 {
        self as u8
    }

    pub fn decode(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|zone| zone.encode() == code)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Utc => "UTC",
            Self::London => "London",
            Self::Warsaw => "Warsaw",
            Self::Berlin => "Berlin",
            Self::Helsinki => "Helsinki",
            Self::Kyiv => "Kyiv",
            Self::Lima => "Lima",
        }
    }

    const fn standard(self) -> i32 {
        match self {
            Self::Utc | Self::London => 0,
            Self::Warsaw | Self::Berlin => 3600,
            Self::Helsinki | Self::Kyiv => 7200,
            Self::Lima => -18000,
        }
    }

    /// Seconds east of UTC. Both EU transitions occur at 01:00 UTC.
    pub fn offset_at(self, utc: i64) -> i32 {
        let base = self.standard();
        if matches!(self, Self::Utc | Self::Lima) {
            return base;
        }
        let year = civil::civil_from_days(utc.div_euclid(SECS_PER_DAY)).0;
        let transition = |month| {
            let last = days_from_civil(year, month, 31);
            let sunday = last - (last + 4).rem_euclid(7);
            sunday * SECS_PER_DAY + SECS_PER_HOUR
        };
        if utc >= transition(3) && utc < transition(10) { base + 3600 } else { base }
    }

    pub fn to_local(self, utc: i64) -> LocalDateTime {
        civil::to_local(utc, self.offset_at(utc))
    }

    /// A missing spring time slides forward by the gap. A repeated autumn
    /// time selects the earlier occurrence, so an alarm fires only once.
    pub fn local_to_utc(self, y: i32, m: u8, d: u8, hour: u8, minute: u8) -> i64 {
        self.at_day(days_from_civil(y, m, d), hour, minute)
    }

    pub(crate) fn at_day(self, day: i64, hour: u8, minute: u8) -> i64 {
        let standard =
            day * SECS_PER_DAY + i64::from(hour) * SECS_PER_HOUR + i64::from(minute) * SECS_PER_MIN
                - i64::from(self.standard());
        let summer = standard - SECS_PER_HOUR;
        if self.offset_at(summer) > self.standard() { summer } else { standard }
    }
}

impl fmt::Display for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl fmt::Display for LocalDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}T{:02}:{:02}", self.year, self.month, self.day, self.hour, self.minute)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eu_boundaries_and_wall_clock_policy() {
        for (year, march, october) in [(2026, 29, 25), (2027, 28, 31), (2024, 31, 27)] {
            let spring = Zone::Utc.local_to_utc(year, 3, march, 1, 0);
            let autumn = Zone::Utc.local_to_utc(year, 10, october, 1, 0);
            for (zone, base) in [
                (Zone::London, 0),
                (Zone::Warsaw, 1),
                (Zone::Berlin, 1),
                (Zone::Helsinki, 2),
                (Zone::Kyiv, 2),
            ] {
                let offset = i32::from(base) * 3600;
                assert_eq!(zone.offset_at(spring - 1), offset);
                assert_eq!(zone.offset_at(spring), offset + 3600);
                assert_eq!(zone.offset_at(autumn - 1), offset + 3600);
                assert_eq!(zone.offset_at(autumn), offset);
                let gap = zone.local_to_utc(year, 3, march, base + 1, 30);
                assert_eq!(gap, spring + 1800);
                assert_eq!(zone.to_local(gap).hour, base + 2);
                let first = zone.local_to_utc(year, 10, october, base + 1, 30);
                assert_eq!(first, autumn - 1800);
                assert_eq!(zone.to_local(first), zone.to_local(first + 3600));
                assert_eq!(zone.local_to_utc(year, 10, october, base + 2, 0), autumn + 3600);
            }
        }
    }
}
