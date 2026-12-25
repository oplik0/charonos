//! A PIV smartcard (NIST SP 800-73) for a badge with a TROPIC01.
//!
//! TROPIC01 could hold the private keys itself, but it signs for anyone who
//! opens a session, and stock badges do so with a published pairing key. A
//! thief could reflash the badge and use the keys without the PIN. So the keys
//! are kept in flash, encrypted under a secret that the chip only gives up for
//! the right PIN, and limits the guesses itself. See [`pin`].
//!
//! Differences from a plain PIV card:
//! - There is no management key. Creating a key or storing a certificate needs
//!   the PIN and a key press on the badge instead.
//! - There is no PUK. After too many wrong PINs only erasing helps.
//! - Key 9C asks on the badge for every signature.
//! - Key 9E does not exist, because it would have to work without the PIN.
#![no_std]
#![forbid(unsafe_code)]
// Everything here runs on one thread, so the futures need not be `Send`.
#![allow(async_fn_in_trait)]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod apdu;
mod card;
mod cert;
pub mod pin;

use alloc::vec::Vec;

pub use card::{ATR, Card};

/// The two functions this needs from TROPIC01.
pub trait SecureElement {
    type Error: core::fmt::Debug;
    async fn random(&mut self, out: &mut [u8; 32]) -> Result<(), Self::Error>;
    /// Answers with a MAC that depends on `data` and the slot, and makes sure
    /// that the slot never gives the same answer again until it is set anew.
    async fn mac_and_destroy(&mut self, slot: u16, data: &[u8; 32]) -> Result<[u8; 32], Self::Error>;
}

/// Flash. An attacker who has the badge can read it, change it and put an older
/// copy back.
pub trait Storage {
    type Error: core::fmt::Debug;
    fn get(&self, key: u16) -> Option<Vec<u8>>;
    /// Replaces a value of up to [`VALUE_MAX`] bytes, completely or not at all.
    async fn set(&mut self, key: u16, value: &[u8]) -> Result<(), Self::Error>;
    async fn remove(&mut self, key: u16) -> Result<(), Self::Error>;
}

pub const VALUE_MAX: usize = 3000;

/// Asks the person holding the badge.
pub trait User {
    async fn approve(&mut self, request: Request) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Sign,
    /// Replaces the key if there is one.
    CreateKey(Key),
    StoreData,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Key {
    Authentication = 0x9A,
    Signature = 0x9C,
    KeyManagement = 0x9D,
}

impl Key {
    pub const ALL: [Self; 3] = [Self::Authentication, Self::Signature, Self::KeyManagement];

    fn from_reference(reference: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|key| *key as u8 == reference)
    }
}

/// Storage keys. They are part of the flash format.
mod record {
    pub const PIN: u16 = 1;
    /// Random identifiers for the CHUID and CCC objects.
    pub const IDENTITY: u16 = 2;
    /// Private keys, at these plus the low bits of their reference.
    pub const KEYS: u16 = 16;
    /// Data objects, at this plus the last byte of their tag.
    pub const OBJECTS: u16 = 64;
    pub const OBJECT_COUNT: u16 = 48;
}

/// Creates a key from the badge's own menu, with a certificate in `name`.
pub async fn create_key<S: SecureElement, T: Storage>(
    key: Key,
    name: &str,
    pin: &[u8],
    se: &mut S,
    st: &mut T,
) -> Result<(), pin::Error> {
    let unlocked = pin::verify(pin, se, st).await?;
    card::create_certified(key, name, &unlocked, se, st).await.map_err(|_| pin::Error::Storage)
}

pub fn has_key(key: Key, st: &impl Storage) -> bool {
    st.get(card::key_record(key)).is_some()
}

/// Erases the PIN, all keys and all data.
pub async fn erase<S: SecureElement, T: Storage>(se: &mut S, st: &mut T) -> Result<(), pin::Error> {
    // The PIN goes first: without it, whatever a power cut leaves is useless.
    pin::erase(se, st).await?;
    let keys = Key::ALL.map(card::key_record);
    let objects = (0..record::OBJECT_COUNT).map(|n| record::OBJECTS + n);
    for key in keys.into_iter().chain(objects).chain([record::IDENTITY]) {
        if st.get(key).is_some() {
            st.remove(key).await.map_err(|_| pin::Error::Storage)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod testing;
