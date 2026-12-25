//! Bounds for calendar ingestion, storage and exchange.

pub const EVENTS_MAX: usize = 1200;
pub const BUILDER_SLACK: usize = EVENTS_MAX / 8;
pub const EVENT_DURATION_MAX_S: i64 = 7 * 24 * 3600;
pub const TITLE_MAX: usize = 120;
pub const DESC_MAX: usize = 280;
pub const STAGE_MIN_EVENTS: usize = 10;
pub const DAY_CUTOFF_H: u16 = 6;
pub const FAV_MAX: usize = 512;
pub const FRIENDS_MAX: usize = 8;
pub const NICK_MAX: usize = 16;
pub const UID_MAX: usize = 64;
pub const NAME_MAX: usize = 64;
pub const TRAVEL_MAX_MIN: u16 = 120;
pub const DEFAULT_TRAVEL_MIN: u16 = 10;
pub const ICAL_LINE_MAX: usize = 8192;
pub const ICAL_DEFAULT_DURATION_S: i64 = 30 * 60;
pub const ICAL_HEADING_MAX_CHARS: usize = 20;
pub const CAT_OFFICIAL: &str = "official";
pub const CAT_NOT_RECORDED: &str = "not recorded";
pub const ICAL_CATEGORIES_MAX: usize = 16;
pub const IDX_NONE: u8 = 0xFF;
