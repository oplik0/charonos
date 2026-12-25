//! Turns an iCal feed into a schedule while it arrives.

use crate::congress::Congress;
use crate::consts::DESC_MAX;
use crate::tz::Zone;

use super::ical::{IcalEvent, IcalParser};
use super::model::{Schedule, ScheduleBuilder};

/// Times without a zone are local to the congress.
pub const FEED_ZONE: Zone = Zone::Berlin;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedError {
    /// Not a calendar, or cut off.
    Incomplete,
    Empty,
}

impl core::fmt::Display for FeedError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Incomplete => "Not a complete calendar",
            Self::Empty => "The calendar has no events",
        })
    }
}

impl core::error::Error for FeedError {}

/// Collects events. The first one decides which year the schedule is for.
#[derive(Default)]
pub struct Collector {
    builder: Option<ScheduleBuilder>,
}

impl Collector {
    pub fn add(&mut self, event: IcalEvent) {
        let builder = self.builder.get_or_insert_with(|| {
            let local = FEED_ZONE.to_local(event.start);
            ScheduleBuilder::new(Congress::from_local_date(local.year, local.month).year)
        });
        builder.add(event, 0);
    }

    pub fn finish(self) -> Result<Schedule, FeedError> {
        self.builder.map(|b| b.finish(0)).ok_or(FeedError::Empty)
    }
}

pub struct Feed {
    parser: IcalParser,
    events: Collector,
}

impl Default for Feed {
    fn default() -> Self {
        Self { parser: IcalParser::new(DESC_MAX, FEED_ZONE), events: Collector::default() }
    }
}

impl Feed {
    pub fn push(&mut self, bytes: &[u8]) {
        self.parser.feed(bytes, &mut |event| self.events.add(event));
    }

    pub fn finish(mut self) -> Result<Schedule, FeedError> {
        self.parser.finish(&mut |event| self.events.add(event));
        if !self.parser.complete() {
            return Err(FeedError::Incomplete);
        }
        self.events.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &[u8] = b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nSUMMARY:Opening\r\n\
        DTSTART:20261227T100000Z\r\nDTEND:20261227T103000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn read(feed: &[u8]) -> Result<Schedule, FeedError> {
        let mut reader = Feed::default();
        feed.chunks(7).for_each(|part| reader.push(part));
        reader.finish()
    }

    #[test]
    fn needs_the_whole_calendar() {
        let schedule = read(FEED).unwrap();
        assert_eq!((schedule.year, schedule.events.len()), (2026, 1));
        assert_eq!(read(&FEED[..FEED.len() - 15]), Err(FeedError::Incomplete));
        assert_eq!(read(b"<html>"), Err(FeedError::Incomplete));
        assert_eq!(read(b"BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n"), Err(FeedError::Empty));
    }
}
