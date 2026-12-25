//! The PIN, checked with TROPIC01's MAC-and-destroy.
//!
//! This is the scheme of Tropic Square's application note on PIN verification
//! (ODN_TR01_app_002). A random secret is stored encrypted once per attempt,
//! each time under a key that needs the PIN and one answer of one chip slot.
//! Asking a slot destroys it, so each copy allows a single guess.
//!
//! Why there are never more than [`ATTEMPTS`] guesses: a guess can only be
//! checked against a copy of the secret, that takes the answer of a slot set to
//! `init`, and there are as many slots as attempts. Setting a slot to `init`
//! again needs the secret. The counter in flash only says which slot is next.
//! Someone who puts back an old counter gets slots that are destroyed already.
//!
//! The counter is written before the chip is asked. A power cut in between
//! costs the owner an attempt, and the next right PIN restores all of them.

use alloc::vec::Vec;

use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::{SecureElement, Storage, record};

pub const ATTEMPTS: u8 = 8;
pub const MIN: usize = 6;
pub const MAX: usize = 8;
/// First of the chip's 128 slots in use here.
const FIRST_SLOT: u16 = 64;

const VERSION: u8 = 1;
const COPIES: usize = 2 + 32;
const RECORD: usize = COPIES + 32 * ATTEMPTS as usize;

type Bytes = Zeroizing<[u8; 32]>;

/// What only the right PIN gives. Encrypts everything that needs protection.
pub struct Unlocked(Bytes);

impl Unlocked {
    /// A key for one purpose.
    pub(crate) fn key(&self, purpose: &[u8]) -> Bytes {
        mac(&self.0, &[purpose])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not six to eight digits. Costs no attempt.
    Format,
    NotSet,
    AlreadySet,
    /// The attempts that are left.
    Wrong(u8),
    Blocked,
    Chip,
    Storage,
}

fn mac(key: &[u8; 32], parts: &[&[u8]]) -> Bytes {
    let Ok(mut mac) = <Hmac<Sha256> as Mac>::new_from_slice(key) else {
        unreachable!("HMAC takes keys of any length")
    };
    parts.iter().for_each(|part| mac.update(part));
    Zeroizing::new(mac.finalize().into_bytes().into())
}

fn xor(a: &[u8; 32], b: &[u8; 32]) -> Bytes {
    Zeroizing::new(core::array::from_fn(|i| a[i] ^ b[i]))
}

/// What a record holds: version, attempts left, check value, then the copies.
struct Record(Vec<u8>);

impl Record {
    fn load(st: &impl Storage) -> Result<Self, Error> {
        let bytes = st.get(record::PIN).ok_or(Error::NotSet)?;
        if bytes.len() != RECORD || bytes[0] != VERSION || bytes[1] > ATTEMPTS {
            return Err(Error::Storage);
        }
        Ok(Self(bytes))
    }

    fn left(&self) -> u8 {
        self.0[1]
    }

    fn copy(&self, attempt: u8) -> [u8; 32] {
        let at = COPIES + 32 * usize::from(attempt);
        core::array::from_fn(|i| self.0[at + i])
    }

    async fn store(&self, st: &mut impl Storage) -> Result<(), Error> {
        st.set(record::PIN, &self.0).await.map_err(|_| Error::Storage)
    }

    async fn store_left(&mut self, left: u8, st: &mut impl Storage) -> Result<(), Error> {
        self.0[1] = left;
        self.store(st).await
    }
}

async fn ask(se: &mut impl SecureElement, attempt: u8, data: &[u8; 32]) -> Result<Bytes, Error> {
    let answer = se.mac_and_destroy(FIRST_SLOT + u16::from(attempt), data).await;
    answer.map(Zeroizing::new).map_err(|_| Error::Chip)
}

fn check_format(pin: &[u8]) -> Result<(), Error> {
    let ok = (MIN..=MAX).contains(&pin.len()) && pin.iter().all(u8::is_ascii_digit);
    if ok { Ok(()) } else { Err(Error::Format) }
}

/// What the chip is asked with, and what the encryption key is made of.
fn question(pin: &[u8]) -> Bytes {
    mac(&[0; 32], &[pin])
}

fn check_value(secret: &[u8; 32]) -> Bytes {
    mac(secret, &[&[0]])
}

/// Puts a slot into the state in which it answers one guess.
fn init(secret: &[u8; 32]) -> Bytes {
    mac(secret, &[&[1]])
}

fn unlocked(secret: &[u8; 32]) -> Unlocked {
    Unlocked(mac(secret, &[&[2]]))
}

pub fn is_set(st: &impl Storage) -> bool {
    st.get(record::PIN).is_some()
}

/// The attempts that are left, `None` without a PIN.
pub fn attempts(st: &impl Storage) -> Option<u8> {
    match Record::load(st) {
        Ok(record) => Some(record.left()),
        Err(Error::NotSet) => None,
        // Damaged. Only erasing helps.
        Err(_) => Some(0),
    }
}

/// Stores `secret` for a new PIN.
async fn write(
    secret: &[u8; 32],
    pin: &[u8],
    se: &mut impl SecureElement,
    st: &mut impl Storage,
) -> Result<(), Error> {
    let (question, init) = (question(pin), init(secret));
    let mut bytes = Vec::with_capacity(RECORD);
    bytes.extend_from_slice(&[VERSION, ATTEMPTS]);
    bytes.extend_from_slice(&*check_value(secret));
    for attempt in 0..ATTEMPTS {
        ask(se, attempt, &init).await?;
        let answer = ask(se, attempt, &question).await?;
        ask(se, attempt, &init).await?;
        bytes.extend_from_slice(&*xor(secret, &mac(&answer, &[pin])));
    }
    Record(bytes).store(st).await
}

/// Sets the first PIN.
pub async fn set(pin: &[u8], se: &mut impl SecureElement, st: &mut impl Storage) -> Result<(), Error> {
    check_format(pin)?;
    if is_set(st) {
        return Err(Error::AlreadySet);
    }
    let mut identity = [0; 32];
    se.random(&mut identity).await.map_err(|_| Error::Chip)?;
    st.set(record::IDENTITY, &identity).await.map_err(|_| Error::Storage)?;
    let mut secret = Zeroizing::new([0; 32]);
    se.random(&mut secret).await.map_err(|_| Error::Chip)?;
    write(&secret, pin, se, st).await
}

async fn recover(pin: &[u8], se: &mut impl SecureElement, st: &mut impl Storage) -> Result<Bytes, Error> {
    check_format(pin)?;
    let mut record = Record::load(st)?;
    let attempt = record.left().checked_sub(1).ok_or(Error::Blocked)?;
    record.store_left(attempt, st).await?;

    let answer = ask(se, attempt, &question(pin)).await?;
    let secret = xor(&record.copy(attempt), &mac(&answer, &[pin]));
    if !bool::from(check_value(&secret)[..].ct_eq(&record.0[2..COPIES])) {
        return Err(if attempt == 0 { Error::Blocked } else { Error::Wrong(attempt) });
    }
    let init = init(&secret);
    for used in attempt..ATTEMPTS {
        ask(se, used, &init).await?;
    }
    record.store_left(ATTEMPTS, st).await?;
    Ok(secret)
}

pub async fn verify(
    pin: &[u8],
    se: &mut impl SecureElement,
    st: &mut impl Storage,
) -> Result<Unlocked, Error> {
    recover(pin, se, st).await.map(|secret| unlocked(&secret))
}

/// Keeps the secret, so that everything encrypted with it stays readable.
pub async fn change(
    old: &[u8],
    new: &[u8],
    se: &mut impl SecureElement,
    st: &mut impl Storage,
) -> Result<Unlocked, Error> {
    // Before an attempt is spent.
    check_format(new)?;
    let secret = recover(old, se, st).await?;
    write(&secret, new, se, st).await?;
    Ok(unlocked(&secret))
}

pub(crate) async fn erase(se: &mut impl SecureElement, st: &mut impl Storage) -> Result<(), Error> {
    // Also in the chip, so that an old copy of the flash opens nothing.
    let mut noise = [0; 32];
    se.random(&mut noise).await.map_err(|_| Error::Chip)?;
    for attempt in 0..ATTEMPTS {
        ask(se, attempt, &noise).await?;
    }
    st.remove(record::PIN).await.map_err(|_| Error::Storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Chip, Flash, block_on, power};

    const PIN: &[u8] = b"123456";

    fn fresh() -> (Chip, Flash) {
        let (mut chip, mut flash) = (Chip::default(), Flash::default());
        block_on(set(PIN, &mut chip, &mut flash)).unwrap();
        (chip, flash)
    }

    fn try_pin(pin: &[u8], chip: &mut Chip, flash: &mut Flash) -> Result<[u8; 32], Error> {
        block_on(verify(pin, chip, flash)).map(|u| *u.0)
    }

    #[test]
    fn right_pin_restores_all_attempts() {
        let (mut chip, mut flash) = fresh();
        let secret = try_pin(PIN, &mut chip, &mut flash).unwrap();
        for _ in 0..3 {
            for left in (1..ATTEMPTS).rev() {
                assert_eq!(try_pin(b"654321", &mut chip, &mut flash), Err(Error::Wrong(left)));
            }
            assert_eq!(try_pin(PIN, &mut chip, &mut flash), Ok(secret));
            assert_eq!(attempts(&flash), Some(ATTEMPTS));
        }
    }

    #[test]
    fn wrong_format_costs_nothing() {
        let (mut chip, mut flash) = fresh();
        for pin in [&b""[..], b"12345", b"123456789", b"12345a", b"123456\xFF"] {
            assert_eq!(try_pin(pin, &mut chip, &mut flash), Err(Error::Format));
        }
        let kept = block_on(change(PIN, b"1", &mut chip, &mut flash)).err();
        assert_eq!((kept, attempts(&flash)), (Some(Error::Format), Some(ATTEMPTS)));
    }

    #[test]
    fn putting_old_flash_back_gives_no_more_guesses() {
        let (mut chip, flash) = fresh();
        // Always the full counter, then every way to aim at a chosen slot.
        for left in [ATTEMPTS; 20].into_iter().chain((1..=ATTEMPTS).rev()) {
            let mut old = flash.clone();
            old.edit(record::PIN, |bytes| bytes[1] = left);
            assert!(try_pin(b"000000", &mut chip, &mut old).is_err());
        }
        // Every slot was asked, so not even the right PIN works any more.
        for left in 1..=ATTEMPTS {
            let mut old = flash.clone();
            old.edit(record::PIN, |bytes| bytes[1] = left);
            assert!(try_pin(PIN, &mut chip, &mut old).is_err());
        }
    }

    #[test]
    fn blocked_until_erased() {
        let (mut chip, mut flash) = fresh();
        for _ in 0..ATTEMPTS {
            assert!(try_pin(b"000000", &mut chip, &mut flash).is_err());
        }
        assert_eq!(try_pin(PIN, &mut chip, &mut flash), Err(Error::Blocked));
        assert_eq!(block_on(set(PIN, &mut chip, &mut flash)), Err(Error::AlreadySet));
        block_on(crate::erase(&mut chip, &mut flash)).unwrap();
        assert!(flash.is_empty());
        block_on(set(b"24682468", &mut chip, &mut flash)).unwrap();
        assert!(try_pin(b"24682468", &mut chip, &mut flash).is_ok());
    }

    #[test]
    fn erasing_reaches_old_copies() {
        let (mut chip, mut flash) = fresh();
        let old = flash.clone();
        block_on(crate::erase(&mut chip, &mut flash)).unwrap();
        for _ in 0..ATTEMPTS {
            assert!(try_pin(PIN, &mut chip, &mut old.clone()).is_err());
        }
    }

    #[test]
    fn changing_keeps_the_secret() {
        let (mut chip, mut flash) = fresh();
        let secret = try_pin(PIN, &mut chip, &mut flash).unwrap();
        block_on(change(PIN, b"999999", &mut chip, &mut flash)).ok().unwrap();
        assert_eq!(try_pin(PIN, &mut chip, &mut flash), Err(Error::Wrong(ATTEMPTS - 1)));
        assert_eq!(try_pin(b"999999", &mut chip, &mut flash), Ok(secret));
    }

    /// Cuts the power before and after every single step of an operation.
    #[test]
    fn a_power_cut_never_locks_the_owner_out() {
        let (chip, flash) = fresh();
        let secret = try_pin(PIN, &mut chip.clone(), &mut flash.clone()).unwrap();
        for operation in 0..3 {
            for steps in 0.. {
                let (mut chip, mut flash) = (chip.clone(), flash.clone());
                power::cut_after(steps);
                let done = match operation {
                    0 => try_pin(PIN, &mut chip, &mut flash).is_ok(),
                    1 => try_pin(b"000000", &mut chip, &mut flash) == Err(Error::Wrong(ATTEMPTS - 1)),
                    _ => block_on(change(PIN, b"777777", &mut chip, &mut flash)).is_ok(),
                };
                power::restore();
                // After a cut the owner cannot know which PIN counts.
                let pins = [PIN, b"777777"].into_iter().cycle().take(ATTEMPTS.into());
                let opened = pins.map(|pin| try_pin(pin, &mut chip, &mut flash)).find_map(Result::ok);
                assert_eq!(opened, Some(secret), "operation {operation}, cut after {steps} steps");
                assert_eq!(attempts(&flash), Some(ATTEMPTS));
                if done {
                    break;
                }
            }
        }
    }

    /// Puts the old flash back after a cut at each step, a hundred times.
    #[test]
    fn a_power_cut_never_adds_a_guess() {
        for steps in 0..4 {
            let (mut chip, flash) = fresh();
            let before = chip.asked();
            for _ in 0..100 {
                power::cut_after(steps);
                assert!(try_pin(b"000000", &mut chip, &mut flash.clone()).is_err());
                power::restore();
            }
            // If a guess reached the chip, its slot is gone.
            let reached = chip.asked() > before;
            assert_eq!(try_pin(PIN, &mut chip, &mut flash.clone()).is_err(), reached, "{steps} steps");
        }
    }
}
