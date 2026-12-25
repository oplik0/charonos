//! Badge-to-badge transfer protocol, wire-compatible with cdc-badge-os.
//!
//! Nothing here touches a radio. [`recv::Receiver`] and [`send::Sender`] take
//! link events and the current time and return [`Action`]s for the BLE driver,
//! so the same code runs on the badge, on a laptop and against the stock C++.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod companion;
pub mod frame;
pub mod limits;
pub mod recv;
pub mod send;
pub mod vcard;

use heapless::{String, Vec};

pub use frame::{Reason, Status};

pub type Name = String<{ limits::MAX_NAME_LEN }>;
pub type Mime = String<{ limits::MAX_MIME_LEN }>;

/// Connection handle of the BLE stack.
pub type Conn = u16;

/// BLE device address, least significant byte first as it is on the air.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Addr {
    pub bytes: [u8; 6],
    pub random: bool,
}

impl Addr {
    /// Decides which of two badges that send to each other keeps advertising.
    pub fn is_below(&self, other: &Addr) -> bool {
        self.bytes.iter().rev().lt(other.bytes.iter().rev())
    }
}

/// What the BLE driver has to do, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Notify the Status characteristic.
    Notify(Conn, Status),
    /// Treat a pairing on this link as a badge pairing: distribute encryption
    /// keys only and keep the bond apart from phone bonds.
    MarkBadgePairing(Conn),
    /// Ask the user about [`recv::Receiver::pending`].
    Prompt,
    /// Hand [`recv::Receiver::payload`] to its owner, then call
    /// [`recv::Receiver::delivered`].
    Deliver,
    Connect {
        addr: Addr,
        timeout_ms: u32,
        keep_advertising: bool,
    },
    CancelConnect,
    Discover(Conn),
    EnableNotifications(Conn),
    /// Encrypt the link, with the stored key if there is one.
    Secure(Conn),
    /// Write [`send::Sender::offer`] to the Control characteristic.
    WriteOffer(Conn),
    /// Write the abort frame to the Control characteristic.
    WriteAbort(Conn),
    Disconnect(Conn),
    /// Keep the bond with this peer as a known badge.
    Remember(Addr, Name),
    /// Drop the bond with this peer, its key no longer works.
    Forget(Addr),
    ReceiveEnded(Result<(), Reason>),
    SendEnded(Result<(), Reason>),
}

/// Actions not yet performed. No event adds more than five.
pub type Actions = Vec<Action, 16>;

pub(crate) fn act(out: &mut Actions, action: Action) {
    let full = out.push(action).is_err();
    debug_assert!(!full, "action buffer not drained between events");
}
