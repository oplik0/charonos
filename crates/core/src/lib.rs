//! Hardware-independent badge services. All timestamps are UTC Unix seconds.
//!
//! Calendar, plan and favourite exchange code adapted from the GPLv3
//! cdc-badge-plugins congress plugin. Alarm semantics follow cdc-badge-os.
#![no_std]

extern crate alloc;

pub mod agent;
pub mod alarm;
pub mod battery;
mod bytes;
pub mod civil;
pub mod congress;
pub mod consts;
mod hash;
pub mod refresh;
pub mod settings;
pub mod tz;

pub mod friends {
    pub mod book;
    pub mod payload;
}

pub mod mine {
    pub mod alarms;
    pub mod favs;
}

pub mod schedule {
    pub mod feed;
    pub mod ical;
    pub mod model;
    pub mod query;
    pub mod store;
}
