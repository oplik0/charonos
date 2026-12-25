#![no_std]

extern crate alloc;

/// Release builds in CI set their own number.
pub const VERSION: &str = match option_env!("CHARON_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

pub mod app;
pub mod board;
pub mod boot;
pub mod card;
pub mod clock;
pub mod console;
pub mod net;
pub mod radio;
pub mod store;
