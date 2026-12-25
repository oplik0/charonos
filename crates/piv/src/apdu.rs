//! ISO 7816-4 commands and BER-TLV.

use alloc::vec::Vec;

/// Status words.
pub mod sw {
    pub const OK: u16 = 0x9000;
    /// Plus the attempts that are left.
    pub const WRONG_PIN: u16 = 0x63C0;
    /// Plus the bytes that wait, up to 255.
    pub const MORE: u16 = 0x6100;
    pub const FAILURE: u16 = 0x6F00;
    pub const WRONG_LENGTH: u16 = 0x6700;
    pub const CLASS: u16 = 0x6E00;
    pub const INSTRUCTION: u16 = 0x6D00;
    pub const NEEDS_PIN: u16 = 0x6982;
    pub const PIN_BLOCKED: u16 = 0x6983;
    pub const REFUSED: u16 = 0x6985;
    pub const BAD_DATA: u16 = 0x6A80;
    pub const NOT_SUPPORTED: u16 = 0x6A81;
    pub const NOT_FOUND: u16 = 0x6A82;
    pub const NO_SPACE: u16 = 0x6A84;
    pub const PARAMETERS: u16 = 0x6A86;
    pub const NO_REFERENCE: u16 = 0x6A88;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command<'a> {
    pub class: u8,
    pub ins: u8,
    pub p1: u8,
    pub p2: u8,
    pub data: &'a [u8],
    /// The longest answer the PC takes, if it said.
    pub expects: Option<usize>,
}

impl<'a> Command<'a> {
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        let (&[class, ins, p1, p2], rest) = bytes.split_first_chunk()?;
        let command = |data, expects| Some(Self { class, ins, p1, p2, data, expects });
        let short = |n: u8| if n == 0 { 256 } else { n.into() };
        let long = |hi: u8, lo: u8| match usize::from(u16::from_be_bytes([hi, lo])) {
            0 => 65_536,
            n => n,
        };
        match *rest {
            [] => command(&[], None),
            [expects] => command(&[], Some(short(expects))),
            [0, hi, lo] => command(&[], Some(long(hi, lo))),
            [0, hi, lo, ref rest @ ..] => {
                let (data, rest) = rest.split_at_checked(usize::from(u16::from_be_bytes([hi, lo])))?;
                match *rest {
                    [] => command(data, None),
                    [hi, lo] => command(data, Some(long(hi, lo))),
                    _ => None,
                }
            }
            [0, _] => None,
            [len, ref rest @ ..] => {
                let (data, rest) = rest.split_at_checked(len.into())?;
                match *rest {
                    [] => command(data, None),
                    [expects] => command(data, Some(short(expects))),
                    _ => None,
                }
            }
        }
    }
}

/// Splits off the first element: its tag, its value and what follows. Tags have
/// up to three bytes here.
pub fn take(bytes: &[u8]) -> Option<(u32, &[u8], &[u8])> {
    let (&first, mut rest) = bytes.split_first()?;
    let mut tag = u32::from(first);
    if first & 0x1F == 0x1F {
        loop {
            let (&next, after) = rest.split_first()?;
            tag = tag << 8 | u32::from(next);
            rest = after;
            if next & 0x80 == 0 {
                break;
            }
            if tag > 0xFFFF {
                return None;
            }
        }
    }
    let (&len, rest) = rest.split_first()?;
    let (len, rest) = match len {
        0..=0x7F => (len.into(), rest),
        0x81 => rest.split_first().map(|(&n, rest)| (n.into(), rest))?,
        0x82 => rest.split_first_chunk().map(|(n, rest)| (u16::from_be_bytes(*n).into(), rest))?,
        _ => return None,
    };
    let (value, rest) = rest.split_at_checked(len)?;
    Some((tag, value, rest))
}

/// Finds the first element with this tag.
pub fn find(mut bytes: &[u8], wanted: u32) -> Option<&[u8]> {
    while let Some((tag, value, rest)) = take(bytes) {
        if tag == wanted {
            return Some(value);
        }
        bytes = rest;
    }
    None
}

pub fn put(out: &mut Vec<u8>, tag: u32, value: &[u8]) {
    let bytes = tag.to_be_bytes();
    let start = bytes.iter().position(|b| *b != 0).unwrap_or(3);
    out.extend_from_slice(&bytes[start..]);
    match value.len() {
        n @ 0..=0x7F => out.push(n as u8),
        n @ 0x80..=0xFF => out.extend_from_slice(&[0x81, n as u8]),
        n => {
            out.push(0x82);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
    }
    out.extend_from_slice(value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parses_every_form() {
        let parse = |bytes: &[u8]| Command::parse(bytes).map(|c| (c.data.to_vec(), c.expects));
        let head = [0, 0xCB, 0x3F, 0xFF];
        let with = |tail: &[u8]| parse(&[&head[..], tail].concat());
        assert_eq!(with(&[]), Some((vec![], None)));
        assert_eq!(with(&[0]), Some((vec![], Some(256))));
        assert_eq!(with(&[2, 7, 8]), Some((vec![7, 8], None)));
        assert_eq!(with(&[2, 7, 8, 5]), Some((vec![7, 8], Some(5))));
        assert_eq!(with(&[0, 0, 0]), Some((vec![], Some(65_536))));
        assert_eq!(with(&[0, 0, 2, 7, 8]), Some((vec![7, 8], None)));
        assert_eq!(with(&[0, 0, 2, 7, 8, 1, 0]), Some((vec![7, 8], Some(256))));
        for bad in [&[2, 7][..], &[2, 7, 8, 5, 5], &[0, 0, 3, 7, 8], &[0, 0, 1, 7, 8], &[0, 1]] {
            assert_eq!(with(bad), None, "{bad:?}");
        }
        assert_eq!(parse(&head[..3]), None);
    }

    #[test]
    fn elements_survive_the_round_trip() {
        for tag in [0x53, 0x7C, 0x5F2F, 0x7F49, 0x5FC105] {
            for len in [0, 1, 0x7F, 0x80, 0xFF, 0x100, 3000] {
                let (mut out, value) = (vec![], vec![0xAB; len]);
                put(&mut out, 0x99, b"before");
                put(&mut out, tag, &value);
                assert_eq!(find(&out, tag), Some(&value[..]));
                let at = out.len() - 1;
                assert!(len == 0 || find(&out[..at], tag).is_none());
            }
        }
    }
}
