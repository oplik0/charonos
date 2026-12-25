//! Wire format of the favorite exchange message.

use crate::bytes::{Reader, printable, truncate_utf8};
use crate::consts::NICK_MAX;
use alloc::string::String;
use alloc::vec::Vec;

pub const MIME: &str = "application/x-cdc-congress-favs";
pub const PAYLOAD_MAX: usize = 4096;

const MAGIC: &[u8; 2] = b"CF";
const VERSION: u8 = 1;
const KEY_LEN: usize = 8;
/// Magic, version, year, nick length, key count.
const FIXED_LEN: usize = 2 + 1 + 2 + 1 + 2;

/// Favorites a badge hands to a friend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FavPayload {
    pub year: i32,
    pub nick: String,
    pub keys: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadError {
    Magic,
    Version,
    Truncated,
    TooLarge,
    WrongYear,
    /// The nick is empty once control characters and surrounding spaces are gone.
    NoNick,
}

/// Encode; the nick is cut to `NICK_MAX` bytes and keys beyond `PAYLOAD_MAX` are dropped.
pub fn encode(p: &FavPayload) -> Vec<u8> {
    let nick = truncate_utf8(&p.nick, NICK_MAX);
    let fit = (PAYLOAD_MAX - FIXED_LEN - nick.len()) / KEY_LEN;
    let keys = &p.keys[..p.keys.len().min(fit).min(usize::from(u16::MAX))];
    let mut o = Vec::with_capacity(FIXED_LEN + nick.len() + keys.len() * KEY_LEN);
    o.extend_from_slice(MAGIC);
    o.push(VERSION);
    o.extend_from_slice(&(p.year as u16).to_le_bytes());
    o.push(nick.len() as u8);
    o.extend_from_slice(nick.as_bytes());
    o.extend_from_slice(&(keys.len() as u16).to_le_bytes());
    for k in keys {
        o.extend_from_slice(&k.to_le_bytes());
    }
    o
}

/// Decode a payload of any year; the nick comes back printable, trimmed and cut to `NICK_MAX` bytes.
pub fn decode(b: &[u8]) -> Result<FavPayload, PayloadError> {
    if b.len() > PAYLOAD_MAX {
        return Err(PayloadError::TooLarge);
    }
    let t = PayloadError::Truncated;
    let mut r = Reader(b);
    if r.take(MAGIC.len()).ok_or(t)? != MAGIC {
        return Err(PayloadError::Magic);
    }
    if r.u8().ok_or(t)? != VERSION {
        return Err(PayloadError::Version);
    }
    let year = i32::from(r.u16().ok_or(t)?);
    let n = usize::from(r.u8().ok_or(t)?);
    let nick = printable(&String::from_utf8_lossy(r.take(n).ok_or(t)?), false);
    let nick: String = truncate_utf8(nick.trim(), NICK_MAX).into();
    if nick.is_empty() {
        return Err(PayloadError::NoNick);
    }
    let count = usize::from(r.u16().ok_or(t)?);
    if r.remaining() < count * KEY_LEN {
        return Err(t);
    }
    let keys = (0..count).map(|_| r.u64()).collect::<Option<_>>().ok_or(t)?;
    Ok(FavPayload { year, nick, keys })
}

/// Decode and require `year`.
pub fn decode_for(b: &[u8], year: i32) -> Result<FavPayload, PayloadError> {
    let p = decode(b)?;
    if p.year == year { Ok(p) } else { Err(PayloadError::WrongYear) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_payload() -> FavPayload {
        FavPayload { year: 2026, nick: "anna".into(), keys: alloc::vec![1, 2, 3] }
    }

    #[test]
    fn stock_wire_order() {
        let payload = FavPayload { year: 2026, nick: "A".into(), keys: alloc::vec![0x0102_0304_0506_0708] };
        assert_eq!(encode(&payload), b"CF\x01\xea\x07\x01A\x01\x00\x08\x07\x06\x05\x04\x03\x02\x01");
    }

    #[test]
    fn payload_roundtrip_and_year() {
        let p = sample_payload();
        assert_eq!(decode_for(&encode(&p), 2026).unwrap(), p);
        assert_eq!(decode_for(&encode(&p), 2027), Err(PayloadError::WrongYear));
    }

    #[test]
    fn payload_truncated() {
        let b = encode(&sample_payload());
        assert_eq!(decode(&b[..b.len() - 3]), Err(PayloadError::Truncated));
        for n in 0..b.len() {
            assert!(decode(&b[..n]).is_err());
        }
    }

    #[test]
    fn payload_magic_and_version() {
        let mut b = encode(&sample_payload());
        b[0] = b'X';
        assert_eq!(decode(&b), Err(PayloadError::Magic));
        let mut b = encode(&sample_payload());
        b[2] = 2;
        assert_eq!(decode(&b), Err(PayloadError::Version));
    }

    #[test]
    fn nick_is_made_printable() {
        let mut p = sample_payload();
        p.nick = "\u{1b}[2J an\nna ".into();
        assert_eq!(decode(&encode(&p)).unwrap().nick, "[2J an na");
        p.nick = " \r\n\t".into();
        assert_eq!(decode(&encode(&p)), Err(PayloadError::NoNick));
    }

    #[test]
    fn payload_caps_nick_and_keys() {
        let p = FavPayload { year: 2026, nick: "ä".repeat(NICK_MAX), keys: (0..2000).collect() };
        let b = encode(&p);
        assert!(b.len() <= PAYLOAD_MAX);
        let d = decode(&b).unwrap();
        assert!(d.nick.len() <= NICK_MAX);
        assert_eq!(d.keys, p.keys[..d.keys.len()]);
        assert_eq!(d.keys.len(), 509);
        assert_eq!(decode(&[0; PAYLOAD_MAX + 1]), Err(PayloadError::TooLarge));
    }
}
