//! The commands of the card.

use alloc::vec;
use alloc::vec::Vec;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use p256::ecdsa::SigningKey;
use p256::ecdsa::signature::hazmat::PrehashSigner;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey, ecdh};
use zeroize::{Zeroize, Zeroizing};

use crate::apdu::{Command, find, put, sw, take};
use crate::cert;
use crate::pin::{self, Unlocked};
use crate::{Key, Request, SecureElement, Storage, User, VALUE_MAX, record};

/// T=1 with default parameters and "Charon" as historical bytes.
pub const ATR: &[u8] = &[0x3B, 0x86, 0x80, 0x01, b'C', b'h', b'a', b'r', b'o', b'n', 0x3E];

const RID: &[u8] = &[0xA0, 0x00, 0x00, 0x03, 0x08];
const PIX: &[u8] = &[0x00, 0x00, 0x10, 0x00, 0x01, 0x00];

const CHAINED: u8 = 0x10;
const PIN_REFERENCE: u8 = 0x80;
const P256: u8 = 0x11;
/// Uncompressed P-256 point.
const POINT: usize = 65;
const NONCE: usize = 12;
/// Longest command that arrives in pieces.
const CHAIN_MAX: usize = VALUE_MAX + 64;

const TAG_DISCOVERY: u32 = 0x7E;
const TAG_CHUID: u32 = 0x5F_C102;
const TAG_CCC: u32 = 0x5F_C107;
const TAG_OBJECTS: u32 = 0x5F_C100;

type Answer = Result<Vec<u8>, u16>;

#[derive(Default)]
pub struct Card {
    selected: bool,
    unlocked: Option<Unlocked>,
    /// No command came since the PIN, which key 9C wants for each signature.
    just_verified: bool,
    /// Command so far, and its data.
    chain: Option<([u8; 3], Vec<u8>)>,
    /// What GET RESPONSE still has to fetch.
    waiting: Vec<u8>,
}

pub(crate) fn key_record(key: Key) -> u16 {
    record::KEYS + u16::from(key as u8 & 0x0F)
}

fn object_record(tag: u32) -> Option<u16> {
    let number = tag.checked_sub(TAG_OBJECTS)?;
    (1..u32::from(record::OBJECT_COUNT)).contains(&number).then_some(record::OBJECTS + number as u16)
}

fn pin_status(error: pin::Error) -> u16 {
    match error {
        pin::Error::Format => sw::BAD_DATA,
        pin::Error::NotSet | pin::Error::AlreadySet => sw::NO_REFERENCE,
        pin::Error::Wrong(left) => sw::WRONG_PIN | u16::from(left),
        pin::Error::Blocked => sw::PIN_BLOCKED,
        pin::Error::Chip | pin::Error::Storage => sw::FAILURE,
    }
}

/// Removes the padding of a PIN field.
fn unpad(field: &[u8]) -> &[u8] {
    let len = field.iter().rposition(|b| *b != 0xFF).map_or(0, |last| last + 1);
    &field[..len]
}

/// Encrypted under the PIN. The reference keeps keys from being swapped.
fn cipher(unlocked: &Unlocked) -> Aes256Gcm {
    Aes256Gcm::new(&(*unlocked.key(b"private keys")).into())
}

fn load_public(key: Key, st: &impl Storage) -> Result<Vec<u8>, u16> {
    let stored = st.get(key_record(key)).ok_or(sw::NO_REFERENCE)?;
    stored.get(..POINT).map(<[u8]>::to_vec).ok_or(sw::FAILURE)
}

fn load_private(key: Key, unlocked: &Unlocked, st: &impl Storage) -> Result<SecretKey, u16> {
    let stored = st.get(key_record(key)).ok_or(sw::NO_REFERENCE)?;
    let (public, sealed) = stored.split_at_checked(POINT).ok_or(sw::FAILURE)?;
    let (nonce, sealed) = sealed.split_at_checked(NONCE).ok_or(sw::FAILURE)?;
    let aad = [&[key as u8], public].concat();
    let opened = cipher(unlocked).decrypt(Nonce::from_slice(nonce), Payload { msg: sealed, aad: &aad });
    let opened = Zeroizing::new(opened.map_err(|_| sw::FAILURE)?);
    SecretKey::from_slice(&opened).map_err(|_| sw::FAILURE)
}

async fn create(
    key: Key,
    unlocked: &Unlocked,
    se: &mut impl SecureElement,
    st: &mut impl Storage,
) -> Result<SecretKey, u16> {
    let mut random = Zeroizing::new([0; 32]);
    let secret = loop {
        se.random(&mut random).await.map_err(|_| sw::FAILURE)?;
        // All but a few in 2^32 values are valid keys.
        if let Ok(secret) = SecretKey::from_slice(&*random) {
            break secret;
        }
    };
    let public = secret.public_key().to_encoded_point(false);
    se.random(&mut random).await.map_err(|_| sw::FAILURE)?;
    let nonce = &random[..NONCE];
    let aad = [&[key as u8], public.as_bytes()].concat();
    let plain = Zeroizing::new(secret.to_bytes());
    let sealed = cipher(unlocked)
        .encrypt(Nonce::from_slice(nonce), Payload { msg: &plain[..], aad: &aad })
        .map_err(|_| sw::FAILURE)?;
    let stored = [public.as_bytes(), nonce, &sealed].concat();
    st.set(key_record(key), &stored).await.map_err(|_| sw::FAILURE)?;
    Ok(secret)
}

/// Creates a key and stores a certificate where PIV expects it.
pub(crate) async fn create_certified(
    key: Key,
    name: &str,
    unlocked: &Unlocked,
    se: &mut impl SecureElement,
    st: &mut impl Storage,
) -> Result<(), u16> {
    let object = record::OBJECTS
        + match key {
            Key::Authentication => 0x05,
            Key::Signature => 0x0A,
            Key::KeyManagement => 0x0B,
        };
    // The old certificate would not fit the new key if power fails in between.
    st.remove(object).await.map_err(|_| sw::FAILURE)?;
    let secret = create(key, unlocked, se, st).await?;
    let mut random = [0; 32];
    se.random(&mut random).await.map_err(|_| sw::FAILURE)?;
    let serial = core::array::from_fn(|i| random[i]);
    let mut value = Vec::new();
    put(&mut value, 0x70, &cert::self_signed(&secret, name, &serial));
    // Not compressed, and no error detection code.
    put(&mut value, 0x71, &[0]);
    put(&mut value, 0xFE, &[]);
    st.set(object, &value).await.map_err(|_| sw::FAILURE)
}

/// A random identifier that stays the same until the card is erased.
fn identity(st: &impl Storage) -> [u8; 32] {
    st.get(record::IDENTITY).and_then(|v| v.try_into().ok()).unwrap_or_default()
}

/// Card holder unique identifier (SP 800-73, 3.1.2), with the number for cards
/// outside of the US government.
fn chuid(st: &impl Storage) -> Vec<u8> {
    const FASC_N: [u8; 25] = [
        0xD4, 0xE7, 0x39, 0xDA, 0x73, 0x9C, 0xED, 0x39, 0xCE, 0x73, 0x9D, 0x83, 0x68, 0x58, 0x21, 0x08, 0x42,
        0x10, 0x84, 0x21, 0xC8, 0x42, 0x10, 0xC3, 0xEB,
    ];
    let mut out = Vec::new();
    put(&mut out, 0x30, &FASC_N);
    put(&mut out, 0x34, &identity(st)[..16]);
    put(&mut out, 0x35, b"20991231");
    put(&mut out, 0x3E, &[]);
    put(&mut out, 0xFE, &[]);
    out
}

/// Card capability container (SP 800-73, 3.1.1).
fn ccc(st: &impl Storage) -> Vec<u8> {
    let mut out = Vec::new();
    let id = [&[0xA0, 0x00, 0x00, 0x01, 0x16, 0xFF, 0x02][..], &identity(st)[16..30]].concat();
    put(&mut out, 0xF0, &id);
    put(&mut out, 0xF1, &[0x21]);
    put(&mut out, 0xF2, &[0x21]);
    put(&mut out, 0xF3, &[]);
    put(&mut out, 0xF4, &[0x00]);
    put(&mut out, 0xF5, &[0x10]);
    for tag in [0xF6, 0xF7, 0xFA, 0xFB, 0xFC, 0xFD, 0xFE] {
        put(&mut out, tag, &[]);
    }
    out
}

fn discovery() -> Vec<u8> {
    let mut inner = Vec::new();
    put(&mut inner, 0x4F, &[RID, PIX].concat());
    // Only the PIN of this card, no global one.
    put(&mut inner, 0x5F2F, &[0x40, 0x00]);
    inner
}

impl Card {
    pub fn new() -> Self {
        Self::default()
    }

    /// The card lost power, or the PC took it out.
    pub fn reset(&mut self) {
        self.waiting.zeroize();
        *self = Self::default();
    }

    /// Whether a right PIN was given since the last reset.
    pub fn is_unlocked(&self) -> bool {
        self.unlocked.is_some()
    }

    /// Answers a command. The answer always ends with a status word.
    pub async fn transmit(
        &mut self,
        bytes: &[u8],
        se: &mut impl SecureElement,
        st: &mut impl Storage,
        user: &mut impl User,
    ) -> Vec<u8> {
        let Some(command) = Command::parse(bytes) else {
            self.chain = None;
            return sw::WRONG_LENGTH.to_be_bytes().to_vec();
        };
        // Without a length the answer may still be fetched in pieces.
        let room = command.expects.unwrap_or(256);
        if command.ins == 0xC0 && command.class == 0 {
            return self.send(room);
        }
        self.waiting.zeroize();
        let answer = match self.assemble(&command) {
            Ok(Some(data)) => {
                let data = Zeroizing::new(data);
                self.run(&Command { data: &data, ..command }, se, st, user).await
            }
            Ok(None) => Ok(Vec::new()),
            Err(status) => Err(status),
        };
        match answer {
            Ok(data) => {
                self.waiting = data;
                self.send(room)
            }
            Err(status) => status.to_be_bytes().to_vec(),
        }
    }

    /// Hands out the next piece of an answer.
    fn send(&mut self, room: usize) -> Vec<u8> {
        let len = self.waiting.len().min(room);
        let mut out: Vec<u8> = self.waiting.drain(..len).collect();
        let status = match self.waiting.len() {
            0 => sw::OK,
            left => sw::MORE | left.min(0xFF) as u16,
        };
        out.extend_from_slice(&status.to_be_bytes());
        out
    }

    /// Collects a command that comes in pieces. `None` until the last one.
    fn assemble(&mut self, command: &Command<'_>) -> Result<Option<Vec<u8>>, u16> {
        let chain = self.chain.take();
        let more = match command.class {
            0 => false,
            CHAINED => true,
            _ => return Err(sw::CLASS),
        };
        let head = [command.ins, command.p1, command.p2];
        let mut data = match chain {
            Some((started, data)) if started == head => data,
            // Another command drops an unfinished one.
            _ => Vec::new(),
        };
        if data.len() + command.data.len() > CHAIN_MAX {
            return Err(sw::NO_SPACE);
        }
        data.extend_from_slice(command.data);
        if more {
            self.chain = Some((head, data));
            return Ok(None);
        }
        Ok(Some(data))
    }

    async fn run(
        &mut self,
        command: &Command<'_>,
        se: &mut impl SecureElement,
        st: &mut impl Storage,
        user: &mut impl User,
    ) -> Answer {
        let just_verified = core::mem::take(&mut self.just_verified);
        if command.ins == 0xA4 {
            return self.select(command);
        }
        if !self.selected {
            return Err(sw::INSTRUCTION);
        }
        let parameters = (command.p1, command.p2);
        match (command.ins, parameters) {
            (0xCB, (0x3F, 0xFF)) => get_data(command.data, st),
            (0xDB, (0x3F, 0xFF)) => {
                self.needs_pin()?;
                put_data(command.data, st, user).await
            }
            (0x20, (p1, PIN_REFERENCE)) => self.verify(p1, command.data, se, st).await,
            (0x24, (0, PIN_REFERENCE)) => {
                let (old, new) = command.data.split_at_checked(pin::MAX).ok_or(sw::WRONG_LENGTH)?;
                if new.len() != pin::MAX {
                    return Err(sw::WRONG_LENGTH);
                }
                self.unlocked = None;
                let changed = pin::change(unpad(old), unpad(new), se, st).await;
                self.unlocked = Some(changed.map_err(pin_status)?);
                Ok(Vec::new())
            }
            // There is no PUK and no global PIN.
            (0x20 | 0x24 | 0x2C, _) => Err(sw::NO_REFERENCE),
            (0x47, (0, reference)) => {
                let key = Key::from_reference(reference).ok_or(sw::PARAMETERS)?;
                let algorithm = find(command.data, 0xAC).and_then(|c| find(c, 0x80)).ok_or(sw::BAD_DATA)?;
                if algorithm != [P256] {
                    return Err(sw::NOT_SUPPORTED);
                }
                let unlocked = self.needs_pin()?;
                if !user.approve(Request::CreateKey(key)).await {
                    return Err(sw::REFUSED);
                }
                let public = create(key, unlocked, se, st).await?.public_key().to_encoded_point(false);
                let (mut inner, mut out) = (Vec::new(), Vec::new());
                put(&mut inner, 0x86, public.as_bytes());
                put(&mut out, 0x7F49, &inner);
                Ok(out)
            }
            (0x87, (algorithm, reference)) => {
                let key = Key::from_reference(reference).ok_or(sw::NO_REFERENCE)?;
                if algorithm != P256 {
                    return Err(sw::NOT_SUPPORTED);
                }
                self.use_key(key, just_verified, command.data, st, user).await
            }
            (0xCB | 0xDB | 0x47, _) => Err(sw::PARAMETERS),
            _ => Err(sw::INSTRUCTION),
        }
    }

    fn needs_pin(&self) -> Result<&Unlocked, u16> {
        self.unlocked.as_ref().ok_or(sw::NEEDS_PIN)
    }

    /// Takes the whole name of the application or its start.
    fn select(&mut self, command: &Command<'_>) -> Answer {
        let aid = [RID, PIX].concat();
        let known = command.data.len() >= RID.len() && aid.starts_with(command.data);
        if command.p1 != 0x04 || !known {
            // The PC looks for another application. This one stays selected.
            return Err(sw::NOT_FOUND);
        }
        self.unlocked = None;
        self.selected = true;
        let (mut authority, mut algorithms, mut inner, mut out) = (vec![], vec![], vec![], vec![]);
        put(&mut authority, 0x4F, RID);
        put(&mut algorithms, 0x80, &[P256]);
        put(&mut algorithms, 0x06, &[0x00]);
        put(&mut inner, 0x4F, PIX);
        put(&mut inner, 0x79, &authority);
        put(&mut inner, 0x50, b"Charon");
        put(&mut inner, 0xAC, &algorithms);
        put(&mut out, 0x61, &inner);
        Ok(out)
    }

    async fn verify(
        &mut self,
        p1: u8,
        data: &[u8],
        se: &mut impl SecureElement,
        st: &mut impl Storage,
    ) -> Answer {
        match (p1, data.len()) {
            (0xFF, 0) => self.unlocked = None,
            (0, 0) if self.is_unlocked() => {}
            (0, 0) => {
                return Err(match pin::attempts(st) {
                    None => sw::NO_REFERENCE,
                    Some(0) => sw::PIN_BLOCKED,
                    Some(left) => sw::WRONG_PIN | u16::from(left),
                });
            }
            (0, pin::MAX) => {
                self.unlocked = None;
                self.unlocked = Some(pin::verify(unpad(data), se, st).await.map_err(pin_status)?);
                self.just_verified = true;
            }
            (0, _) => return Err(sw::WRONG_LENGTH),
            _ => return Err(sw::PARAMETERS),
        }
        Ok(Vec::new())
    }

    async fn use_key(
        &self,
        key: Key,
        just_verified: bool,
        data: &[u8],
        st: &impl Storage,
        user: &mut impl User,
    ) -> Answer {
        let (tag, template, _) = take(data).ok_or(sw::BAD_DATA)?;
        if tag != 0x7C {
            return Err(sw::BAD_DATA);
        }
        // Checked first, so that a missing key does not look like a missing PIN.
        load_public(key, st)?;
        let unlocked = self.needs_pin()?;
        let result = if key == Key::KeyManagement {
            let point = find(template, 0x85).ok_or(sw::BAD_DATA)?;
            let point = PublicKey::from_sec1_bytes(point).map_err(|_| sw::BAD_DATA)?;
            let secret = load_private(key, unlocked, st)?;
            ecdh::diffie_hellman(secret.to_nonzero_scalar(), point.as_affine()).raw_secret_bytes().to_vec()
        } else {
            let hash = find(template, 0x81).ok_or(sw::BAD_DATA)?;
            // A hash. Anything longer was not made for this key.
            if !(16..=32).contains(&hash.len()) {
                return Err(sw::BAD_DATA);
            }
            if key == Key::Signature {
                if !just_verified {
                    return Err(sw::NEEDS_PIN);
                }
                if !user.approve(Request::Sign).await {
                    return Err(sw::REFUSED);
                }
            }
            // Shorter hashes count as a number, so zeros go in front.
            let mut padded = [0; 32];
            padded[32 - hash.len()..].copy_from_slice(hash);
            let signer = SigningKey::from(load_private(key, unlocked, st)?);
            let signature: p256::ecdsa::Signature = signer.sign_prehash(&padded).map_err(|_| sw::FAILURE)?;
            signature.to_der().as_bytes().to_vec()
        };
        let (mut inner, mut out) = (Vec::new(), Vec::new());
        put(&mut inner, 0x82, &result);
        put(&mut out, 0x7C, &inner);
        Ok(out)
    }
}

fn get_data(data: &[u8], st: &impl Storage) -> Answer {
    let name = find(data, 0x5C).ok_or(sw::BAD_DATA)?;
    let tag = name.iter().fold(0, |tag: u32, b| tag << 8 | u32::from(*b));
    let (outer, value) = match tag {
        TAG_DISCOVERY => (TAG_DISCOVERY, discovery()),
        // Without a PIN there is no identity yet.
        _ if !pin::is_set(st) => return Err(sw::NOT_FOUND),
        TAG_CHUID => (0x53, chuid(st)),
        TAG_CCC => (0x53, ccc(st)),
        _ => (0x53, object_record(tag).and_then(|key| st.get(key)).ok_or(sw::NOT_FOUND)?),
    };
    let mut out = Vec::new();
    put(&mut out, outer, &value);
    Ok(out)
}

async fn put_data(data: &[u8], st: &mut impl Storage, user: &mut impl User) -> Answer {
    let (name, value) = (find(data, 0x5C).ok_or(sw::BAD_DATA)?, find(data, 0x53).ok_or(sw::BAD_DATA)?);
    let tag = name.iter().fold(0, |tag: u32, b| tag << 8 | u32::from(*b));
    if matches!(tag, TAG_CHUID | TAG_CCC) {
        // These describe this card and are made here.
        return Err(sw::NOT_SUPPORTED);
    }
    let key = object_record(tag).ok_or(sw::NOT_SUPPORTED)?;
    if value.len() > VALUE_MAX {
        return Err(sw::NO_SPACE);
    }
    if !user.approve(Request::StoreData).await {
        return Err(sw::REFUSED);
    }
    let result = if value.is_empty() { st.remove(key).await } else { st.set(key, value).await };
    result.map(|()| Vec::new()).map_err(|_| sw::FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Chip, Flash, Person, block_on};
    use p256::ecdsa::VerifyingKey;
    use p256::ecdsa::signature::hazmat::PrehashVerifier;

    const PIN: [u8; 8] = *b"123456\xFF\xFF";

    struct World {
        card: Card,
        chip: Chip,
        flash: Flash,
        person: Person,
    }

    impl World {
        fn new() -> Self {
            let (mut chip, mut flash) = (Chip::default(), Flash::default());
            block_on(pin::set(b"123456", &mut chip, &mut flash)).unwrap();
            let person = Person { answer: true, asked: Vec::new() };
            let mut this = Self { card: Card::new(), chip, flash, person };
            this.ok(&[&[0, 0xA4, 4, 0, 5], RID].concat());
            this
        }

        fn raw(&mut self, bytes: &[u8]) -> (Vec<u8>, u16) {
            let Self { card, chip, flash, person } = self;
            let mut answer = block_on(card.transmit(bytes, chip, flash, person));
            let status = answer.split_off(answer.len() - 2);
            (answer, u16::from_be_bytes(status.try_into().unwrap()))
        }

        /// Sends a command in pieces if needed and fetches the whole answer.
        fn send(&mut self, bytes: &[u8]) -> (Vec<u8>, u16) {
            let (mut answer, mut status) = self.raw(bytes);
            while status & 0xFF00 == sw::MORE {
                let (more, next) = self.raw(&[0, 0xC0, 0, 0, status as u8]);
                answer.extend(more);
                status = next;
            }
            (answer, status)
        }

        fn long(&mut self, head: [u8; 4], data: &[u8]) -> (Vec<u8>, u16) {
            let mut pieces = data.chunks(255).peekable();
            while let Some(piece) = pieces.next() {
                let class = if pieces.peek().is_some() { CHAINED } else { 0 };
                let command = [&[class, head[1], head[2], head[3], piece.len() as u8], piece].concat();
                if class == 0 {
                    return self.send(&command);
                }
                assert_eq!(self.raw(&command), (vec![], sw::OK));
            }
            unreachable!()
        }

        fn ok(&mut self, bytes: &[u8]) -> Vec<u8> {
            let (answer, status) = self.send(bytes);
            assert_eq!(status, sw::OK, "{bytes:02x?} -> {status:04x}");
            answer
        }

        fn status(&mut self, bytes: &[u8]) -> u16 {
            self.send(bytes).1
        }

        fn verify(&mut self) {
            self.ok(&[&[0, 0x20, 0, 0x80, 8][..], &PIN].concat());
        }

        fn create(&mut self, key: Key) -> Vec<u8> {
            let answer = self.ok(&[0, 0x47, 0, key as u8, 5, 0xAC, 3, 0x80, 1, 0x11, 0]);
            find(find(&answer, 0x7F49).unwrap(), 0x86).unwrap().to_vec()
        }

        fn sign(&mut self, key: Key, hash: &[u8]) -> (Vec<u8>, u16) {
            let mut inner = vec![0x82, 0];
            put(&mut inner, 0x81, hash);
            let mut data = Vec::new();
            put(&mut data, 0x7C, &inner);
            let head = [0, 0x87, P256, key as u8, data.len() as u8];
            let (answer, status) = self.send(&[&head[..], &data, &[0]].concat());
            let signature = find(&answer, 0x7C).and_then(|t| find(t, 0x82));
            (signature.unwrap_or_default().to_vec(), status)
        }
    }

    fn check(public: &[u8], hash: &[u8; 32], signature: &[u8]) {
        let key = VerifyingKey::from_sec1_bytes(public).unwrap();
        key.verify_prehash(hash, &p256::ecdsa::Signature::from_der(signature).unwrap()).unwrap();
    }

    #[test]
    fn answer_to_reset_is_consistent() {
        assert_eq!(ATR[1] & 0x0F, 6, "historical bytes");
        assert_eq!(ATR[1..].iter().fold(0, |sum, b| sum ^ b), 0, "check byte");
    }

    #[test]
    fn signs_and_agrees_on_secrets() {
        let mut world = World::new();
        world.verify();
        let hash = [7; 32];
        let public = world.create(Key::Authentication);
        for _ in 0..2 {
            let (signature, status) = world.sign(Key::Authentication, &hash);
            assert_eq!(status, sw::OK);
            check(&public, &hash, &signature);
        }
        // A SHA-1 or SHA-224 hash is a smaller number.
        let (signature, _) = world.sign(Key::Authentication, &[9; 20]);
        check(&public, &core::array::from_fn(|i| if i < 12 { 0 } else { 9 }), &signature);

        let public = PublicKey::from_sec1_bytes(&world.create(Key::KeyManagement)).unwrap();
        let other = SecretKey::from_slice(&[5; 32]).unwrap();
        let point = other.public_key().to_encoded_point(false);
        let mut data = vec![0x7C, 69, 0x82, 0, 0x85, 65];
        data.extend_from_slice(point.as_bytes());
        let answer = world.ok(&[&[0, 0x87, P256, 0x9D, 71][..], &data, &[0]].concat());
        let expected = ecdh::diffie_hellman(other.to_nonzero_scalar(), public.as_affine());
        assert_eq!(&answer[4..], &expected.raw_secret_bytes()[..]);
    }

    #[test]
    fn keys_from_the_menu_come_with_a_certificate() {
        let mut world = World::new();
        let World { chip, flash, .. } = &mut world;
        let make = |pin: &[u8], chip: &mut Chip, flash: &mut Flash| {
            block_on(crate::create_key(Key::Authentication, "Renée", pin, chip, flash))
        };
        assert_eq!(make(b"000000", chip, flash), Err(pin::Error::Wrong(7)));
        assert!(!crate::has_key(Key::Authentication, flash));
        make(b"123456", chip, flash).unwrap();
        let answer = world.ok(&[0, 0xCB, 0x3F, 0xFF, 5, 0x5C, 3, 0x5F, 0xC1, 0x05]);
        let der = find(find(&answer, 0x53).unwrap(), 0x70).unwrap();
        world.verify();
        let (signature, _) = world.sign(Key::Authentication, &[7; 32]);
        let public = load_public(Key::Authentication, &world.flash).unwrap();
        check(&public, &[7; 32], &signature);
        assert!(der.windows(public.len()).any(|w| w == public));
    }

    #[test]
    fn keys_need_the_pin() {
        let mut world = World::new();
        assert_eq!(world.sign(Key::Authentication, &[1; 32]).1, sw::NO_REFERENCE);
        world.verify();
        world.create(Key::Authentication);
        for drop_pin in [&[0, 0x20, 0xFF, 0x80][..], &[&[0, 0xA4, 4, 0, 5], RID].concat()] {
            world.ok(drop_pin);
            assert_eq!(world.sign(Key::Authentication, &[1; 32]).1, sw::NEEDS_PIN);
            assert_eq!(world.status(&[0, 0x47, 0, 0x9A, 5, 0xAC, 3, 0x80, 1, 0x11]), sw::NEEDS_PIN);
            assert_eq!(
                world.status(&[0, 0xDB, 0x3F, 0xFF, 8, 0x5C, 3, 0x5F, 0xC1, 5, 0x53, 1, 1]),
                sw::NEEDS_PIN
            );
            world.verify();
        }
        world.card.reset();
        assert_eq!(world.sign(Key::Authentication, &[1; 32]).1, sw::INSTRUCTION);
        assert_eq!(world.person.asked, [Request::CreateKey(Key::Authentication)]);
    }

    #[test]
    fn signature_key_asks_every_time() {
        let mut world = World::new();
        world.verify();
        let public = world.create(Key::Signature);
        assert_eq!(world.sign(Key::Signature, &[1; 32]).1, sw::NEEDS_PIN);
        for _ in 0..2 {
            world.verify();
            let (signature, status) = world.sign(Key::Signature, &[1; 32]);
            assert_eq!(status, sw::OK);
            check(&public, &[1; 32], &signature);
            assert_eq!(world.sign(Key::Signature, &[1; 32]).1, sw::NEEDS_PIN);
        }
        world.person.answer = false;
        world.verify();
        assert_eq!(world.sign(Key::Signature, &[1; 32]).1, sw::REFUSED);
        assert_eq!(world.person.asked.iter().filter(|r| **r == Request::Sign).count(), 3);
    }

    #[test]
    fn certificates_survive_every_transport() {
        let mut world = World::new();
        world.verify();
        let certificate: Vec<u8> = (0..2000).map(|i| i as u8).collect();
        let mut data = vec![0x5C, 3, 0x5F, 0xC1, 0x05];
        put(&mut data, 0x53, &certificate);
        assert_eq!(world.long([0, 0xDB, 0x3F, 0xFF], &data).1, sw::OK);
        let get = [0, 0xCB, 0x3F, 0xFF, 5, 0x5C, 3, 0x5F, 0xC1, 0x05];
        let expected = &data[5..];
        assert_eq!(world.ok(&get), expected);
        assert_eq!(world.ok(&[&get[..], &[0]].concat()), expected);
        assert_eq!(world.ok(&[&get[..], &[100]].concat()), expected);
        let extended = [&[0, 0xCB, 0x3F, 0xFF, 0, 0, 5][..], &get[5..], &[0, 0]].concat();
        assert_eq!(world.raw(&extended), (expected.to_vec(), sw::OK));
        let put_long = [&[0, 0xDB, 0x3F, 0xFF, 0][..], &(data.len() as u16).to_be_bytes(), &data].concat();
        world.ok(&put_long);
        // It stays readable without the PIN, and an empty value removes it.
        world.card.unlocked = None;
        assert_eq!(world.ok(&get), expected);
        world.verify();
        world.ok(&[0, 0xDB, 0x3F, 0xFF, 7, 0x5C, 3, 0x5F, 0xC1, 0x05, 0x53, 0]);
        assert_eq!(world.status(&get), sw::NOT_FOUND);
        let too_long = vec![0; VALUE_MAX + 1];
        let mut data = vec![0x5C, 3, 0x5F, 0xC1, 0x05];
        put(&mut data, 0x53, &too_long);
        assert_eq!(world.long([0, 0xDB, 0x3F, 0xFF], &data).1, sw::NO_SPACE);
    }

    #[test]
    fn describes_itself() {
        let mut world = World::new();
        let get =
            |tag: &[u8]| [&[0, 0xCB, 0x3F, 0xFF, tag.len() as u8 + 2, 0x5C, tag.len() as u8], tag].concat();
        let discovery = world.ok(&get(&[0x7E]));
        assert_eq!(find(find(&discovery, 0x7E).unwrap(), 0x4F).unwrap(), [RID, PIX].concat());
        let chuid = world.ok(&get(&[0x5F, 0xC1, 0x02]));
        let id = find(find(&chuid, 0x53).unwrap(), 0x34).unwrap().to_vec();
        assert!(id.len() == 16 && id != [0; 16]);
        world.ok(&get(&[0x5F, 0xC1, 0x07]));
        assert_eq!(world.status(&get(&[0x5F, 0xC1, 0x0A])), sw::NOT_FOUND);
        // Before the first PIN the card answers, but holds nothing.
        world.flash = Flash::default();
        assert_eq!(world.status(&get(&[0x5F, 0xC1, 0x02])), sw::NOT_FOUND);
        assert_eq!(world.status(&[0, 0x20, 0, 0x80]), sw::NO_REFERENCE);
        assert_eq!(world.status(&[&[0, 0x20, 0, 0x80, 8][..], &PIN].concat()), sw::NO_REFERENCE);
    }

    #[test]
    fn pin_commands() {
        let mut world = World::new();
        assert_eq!(world.status(&[0, 0x20, 0, 0x80]), 0x63C8);
        assert_eq!(world.status(b"\x00\x20\x00\x80\x08654321\xFF\xFF"), 0x63C7);
        assert_eq!(world.status(b"\x00\x20\x00\x80\x086543"), sw::WRONG_LENGTH);
        assert_eq!(world.status(b"\x00\x20\x00\x80\x0865\xFF\xFF\xFF\xFF\xFF\xFF"), sw::BAD_DATA);
        assert_eq!(world.status(&[0, 0x20, 0, 0x80]), 0x63C7);
        world.verify();
        assert_eq!(world.status(&[0, 0x20, 0, 0x80]), sw::OK);
        world.create(Key::Authentication);
        world.ok(&[&[0, 0x24, 0, 0x80, 16][..], &PIN, b"11111111"].concat());
        assert_eq!(world.sign(Key::Authentication, &[3; 32]).1, sw::OK);
        assert_eq!(world.status(&[&[0, 0x20, 0, 0x80, 8][..], &PIN].concat()), 0x63C7);
        for reference in [0x00, 0x81] {
            assert_eq!(world.status(&[0, 0x20, 0, reference]), sw::NO_REFERENCE);
        }
        for left in (1..7).rev() {
            assert_eq!(world.status(&[&[0, 0x20, 0, 0x80, 8][..], &PIN].concat()), 0x63C0 + left);
        }
        assert_eq!(world.status(&[&[0, 0x20, 0, 0x80, 8][..], &PIN].concat()), sw::PIN_BLOCKED);
        assert_eq!(world.status(b"\x00\x20\x00\x80\x0811111111"), sw::PIN_BLOCKED);
        assert_eq!(world.status(&[0, 0x20, 0, 0x80]), sw::PIN_BLOCKED);
    }

    #[test]
    fn flash_never_holds_a_private_key() {
        let mut world = World::new();
        world.verify();
        world.create(Key::Authentication);
        let unlocked = world.card.unlocked.as_ref().unwrap();
        let secret = load_private(Key::Authentication, unlocked, &world.flash).unwrap();
        assert!(!world.flash.holds(&secret.to_bytes()));
        // A key moved to another place is refused.
        let stolen = world.flash.get(key_record(Key::Authentication)).unwrap();
        block_on(world.flash.set(key_record(Key::KeyManagement), &stolen)).unwrap();
        assert!(load_private(Key::KeyManagement, unlocked, &world.flash).is_err());
    }

    /// Any bytes get a status word. Half of them look almost right.
    #[test]
    fn survives_nonsense() {
        let mut world = World::new();
        world.verify();
        world.create(Key::Authentication);
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let heads: [[u8; 4]; 8] = [
            [0, 0xA4, 4, 0],
            [0, 0xCB, 0x3F, 0xFF],
            [0, 0xDB, 0x3F, 0xFF],
            [0, 0x20, 0, 0x81],
            [0, 0x47, 0, 0x9A],
            [0, 0x87, 0x11, 0x9A],
            [0, 0x87, 0x11, 0x9D],
            [0, 0xC0, 0, 0],
        ];
        let tags = [0x5C, 0x53, 0x7C, 0x81, 0x82, 0x85, 0xAC, 0x80, 0x5F, 0xC1, 0xFF, 0x00, 0x11];
        for round in 0..100_000 {
            let mut bytes = Vec::new();
            if round % 2 == 0 {
                let head = heads[random() as usize % heads.len()];
                bytes.extend_from_slice(&head);
                bytes[0] = if random() % 4 == 0 { CHAINED } else { 0 };
                let data: Vec<u8> = (0..random() % 40)
                    .map(|_| {
                        if random() % 2 == 0 {
                            tags[random() as usize % tags.len()]
                        } else {
                            random() as u8 % 12
                        }
                    })
                    .collect();
                bytes.push(data.len() as u8);
                bytes.extend(data);
            } else {
                bytes.extend((0..random() % 24).map(|_| random() as u8));
            }
            world.raw(&bytes);
        }
    }
}
