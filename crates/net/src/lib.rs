//! Time and schedules from the network. Holds no radio or socket code, so the
//! same requests run on a PC against real servers.
//!
//! The binary has to provide an `embassy_crypto` random number driver.
#![no_std]

extern crate alloc;

pub mod http;
pub mod ntp;

// Linked for the drivers it registers.
use embassy_crypto_rustcrypto as _;

pub use embedded_tls::{TlsClock, TlsError};
