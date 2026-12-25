//! A chip that really destroys its slots, and flash that can lose power.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::{Request, SecureElement, Storage, User};

pub use embassy_futures::block_on;

/// Counts down to a power cut, for one test thread.
pub mod power {
    use core::cell::Cell;

    std::thread_local! {
        static STEPS: Cell<Option<usize>> = const { Cell::new(None) };
    }

    /// Every operation has two steps: before and after its effect.
    pub fn cut_after(steps: usize) {
        STEPS.set(Some(steps));
    }

    pub fn restore() {
        STEPS.set(None);
    }

    pub fn step() -> Result<(), &'static str> {
        match STEPS.get() {
            None => Ok(()),
            Some(0) => Err("no power"),
            Some(n) => {
                STEPS.set(Some(n - 1));
                Ok(())
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct Chip {
    slots: BTreeMap<u16, [u8; 32]>,
    counter: u64,
    asked: usize,
}

fn prf(parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(b"only the chip knows").unwrap();
    parts.iter().for_each(|p| mac.update(p));
    mac.finalize().into_bytes().into()
}

impl Chip {
    pub fn asked(&self) -> usize {
        self.asked
    }
}

impl SecureElement for Chip {
    type Error = &'static str;

    async fn random(&mut self, out: &mut [u8; 32]) -> Result<(), Self::Error> {
        power::step()?;
        self.counter += 1;
        *out = prf(&[b"random", &self.counter.to_le_bytes()]);
        power::step()
    }

    async fn mac_and_destroy(&mut self, slot: u16, data: &[u8; 32]) -> Result<[u8; 32], Self::Error> {
        assert!(slot < 128);
        power::step()?;
        self.asked += 1;
        let state = self.slots.insert(slot, prf(&[b"state", &slot.to_le_bytes(), data])).unwrap_or_default();
        power::step()?;
        Ok(prf(&[b"answer", &slot.to_le_bytes(), &state, data]))
    }
}

#[derive(Clone, Default)]
pub struct Flash(BTreeMap<u16, Vec<u8>>);

impl Flash {
    pub fn edit(&mut self, key: u16, change: impl FnOnce(&mut Vec<u8>)) {
        change(self.0.get_mut(&key).unwrap());
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn holds(&self, needle: &[u8]) -> bool {
        self.0.values().any(|v| v.windows(needle.len()).any(|w| w == needle))
    }
}

impl Storage for Flash {
    type Error = &'static str;

    fn get(&self, key: u16) -> Option<Vec<u8>> {
        self.0.get(&key).cloned()
    }

    async fn set(&mut self, key: u16, value: &[u8]) -> Result<(), Self::Error> {
        assert!(value.len() <= crate::VALUE_MAX);
        power::step()?;
        self.0.insert(key, value.to_vec());
        power::step()
    }

    async fn remove(&mut self, key: u16) -> Result<(), Self::Error> {
        power::step()?;
        self.0.remove(&key);
        power::step()
    }
}

/// Gives a fixed answer and remembers the questions.
pub struct Person {
    pub answer: bool,
    pub asked: Vec<Request>,
}

impl User for Person {
    async fn approve(&mut self, request: Request) -> bool {
        self.asked.push(request);
        self.answer
    }
}
