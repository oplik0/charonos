//! Wire format of the Control, Status and Data characteristics.

use crate::limits::*;

pub const SERVICE_UUID: u128 = 0xCDC50001_B0A7_4E3D_9C82_5A6F1B3E9D2C;
pub const CONTROL_UUID: u128 = 0xCDC50002_B0A7_4E3D_9C82_5A6F1B3E9D2C;
pub const STATUS_UUID: u128 = 0xCDC50003_B0A7_4E3D_9C82_5A6F1B3E9D2C;
pub const DATA_UUID: u128 = 0xCDC50004_B0A7_4E3D_9C82_5A6F1B3E9D2C;

const OP_OFFER: u8 = 0x01;
const OP_ABORT: u8 = 0x02;
const OP_CHUNK: u8 = 0x10;
const OP_COMPLETE: u8 = 0x11;

const OFFER_HEADER: usize = 8;
const NAME_LEN_MASK: u8 = 0x1F;
const NAME_LEN_RESERVED: u8 = 0x60;
pub const CHUNK_HEADER: usize = 2;
const COMPLETE_LEN: usize = 6;

pub const ABORT: [u8; 1] = [OP_ABORT];

/// Why a transfer failed. `Cancelled` and `PeerSending` never go on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    None = 0,
    NoHandler = 1,
    UserDeclined = 2,
    TooLarge = 3,
    Busy = 4,
    Timeout = 5,
    BadFrame = 6,
    CrcMismatch = 7,
    Disconnected = 8,
    PairFailed = 9,
    Refused = 10,
    Unconfirmed = 11,
    Cancelled = 12,
    PeerSending = 13,
}

impl Reason {
    /// A code this version does not know reads as `None`.
    fn from_wire(code: u8) -> Self {
        use Reason::*;
        [
            None,
            NoHandler,
            UserDeclined,
            TooLarge,
            Busy,
            Timeout,
            BadFrame,
            CrcMismatch,
            Disconnected,
            PairFailed,
            Refused,
            Unconfirmed,
        ]
        .into_iter()
        .find(|r| *r as u8 == code)
        .unwrap_or(None)
    }
}

#[derive(Debug, PartialEq)]
pub enum Control<'a> {
    Offer(Offer<'a>),
    Abort,
}

#[derive(Debug, PartialEq)]
pub struct Offer<'a> {
    pub total_len: usize,
    pub mime: &'a str,
    /// Unverified. Cut at the first byte that is not UTF-8.
    pub name: &'a str,
}

/// `Ok(None)` is an opcode this version does not know, which is ignored.
pub fn parse_control(data: &[u8]) -> Result<Option<Control<'_>>, Reason> {
    match data.first() {
        Some(&OP_ABORT) => Ok(Some(Control::Abort)),
        Some(&OP_OFFER) => parse_offer(data).map(|o| Some(Control::Offer(o))),
        _ => Ok(None),
    }
}

fn parse_offer(data: &[u8]) -> Result<Offer<'_>, Reason> {
    let (header, rest) = data.split_first_chunk::<OFFER_HEADER>().ok_or(Reason::BadFrame)?;
    let [_, version, l0, l1, l2, l3, mime_len, name_bits] = *header;
    let mime_len = usize::from(mime_len);
    let name_len = usize::from(name_bits & NAME_LEN_MASK);
    if version != PROTOCOL_VERSION
        || mime_len == 0
        || mime_len > MAX_MIME_LEN
        || name_bits & NAME_LEN_RESERVED != 0
        || mime_len + name_len > rest.len()
    {
        return Err(Reason::BadFrame);
    }
    let total_len = u32::from_le_bytes([l0, l1, l2, l3]) as usize;
    if total_len == 0 || total_len > MAX_PAYLOAD {
        return Err(Reason::TooLarge);
    }
    let (mime, rest) = rest.split_at(mime_len);
    Ok(Offer {
        total_len,
        // No handler has a MIME type that is not ASCII.
        mime: core::str::from_utf8(mime).map_err(|_| Reason::NoHandler)?,
        name: text_prefix(&rest[..name_len]),
    })
}

/// The text up to the first NUL or invalid byte: stock badges cut names at a
/// byte count, which can split a character.
fn text_prefix(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    match core::str::from_utf8(&bytes[..end]) {
        Ok(s) => s,
        Err(e) => core::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or_default(),
    }
}

/// Encodes an offer into at most `mtu` bytes, shortening the name if needed.
/// `None` if not even the MIME type fits.
pub fn encode_offer<'b>(
    buf: &'b mut [u8; MAX_FRAME],
    mtu: usize,
    total_len: usize,
    mime: &str,
    name: &str,
) -> Option<&'b [u8]> {
    let room = mtu.min(MAX_FRAME).checked_sub(OFFER_HEADER + mime.len())?;
    let name = &name[..name.floor_char_boundary(room.min(MAX_NAME_LEN))];
    buf[0] = OP_OFFER;
    buf[1] = PROTOCOL_VERSION;
    buf[2..6].copy_from_slice(&(total_len as u32).to_le_bytes());
    buf[6] = mime.len() as u8;
    buf[7] = name.len() as u8;
    let name_at = OFFER_HEADER + mime.len();
    let end = name_at + name.len();
    buf[OFFER_HEADER..name_at].copy_from_slice(mime.as_bytes());
    buf[name_at..end].copy_from_slice(name.as_bytes());
    Some(&buf[..end])
}

#[derive(Debug, PartialEq)]
pub enum Data<'a> {
    Chunk(&'a [u8]),
    Complete { crc: u32 },
}

/// `Ok(None)` is an opcode this version does not know, which is ignored.
pub fn parse_data(data: &[u8]) -> Result<Option<Data<'_>>, Reason> {
    match *data {
        [OP_CHUNK, 0, ref bytes @ ..] if !bytes.is_empty() => Ok(Some(Data::Chunk(bytes))),
        [OP_COMPLETE, 0, c0, c1, c2, c3, ..] => {
            Ok(Some(Data::Complete { crc: u32::from_le_bytes([c0, c1, c2, c3]) }))
        }
        [OP_CHUNK | OP_COMPLETE, ..] => Err(Reason::BadFrame),
        _ => Ok(None),
    }
}

/// Encodes a chunk with as much of `payload` as fits and returns the frame.
pub fn encode_chunk<'b>(buf: &'b mut [u8; MAX_FRAME], mtu: usize, payload: &[u8]) -> &'b [u8] {
    let n = payload.len().min(mtu.min(MAX_FRAME) - CHUNK_HEADER);
    buf[0] = OP_CHUNK;
    buf[1] = 0;
    buf[CHUNK_HEADER..CHUNK_HEADER + n].copy_from_slice(&payload[..n]);
    &buf[..CHUNK_HEADER + n]
}

pub fn encode_complete(buf: &mut [u8; MAX_FRAME], crc: u32) -> &[u8] {
    buf[0] = OP_COMPLETE;
    buf[1] = 0;
    buf[2..COMPLETE_LEN].copy_from_slice(&crc.to_le_bytes());
    &buf[..COMPLETE_LEN]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Accept,
    Decline(Reason),
    Progress(u32),
    Done,
    Error(Reason),
    Busy,
    Queued,
}

impl Status {
    pub fn parse(data: &[u8]) -> Option<Self> {
        let (op, arg) = data.split_first()?;
        Some(match op {
            0x01 => Self::Accept,
            0x02 => Self::Decline(arg.first().map_or(Reason::UserDeclined, |c| Reason::from_wire(*c))),
            0x03 => Self::Progress(u32::from_le_bytes(*arg.first_chunk()?)),
            0x04 => Self::Done,
            0x05 => Self::Error(arg.first().map_or(Reason::None, |c| Reason::from_wire(*c))),
            0x06 => Self::Busy,
            0x07 => Self::Queued,
            _ => return None,
        })
    }

    pub fn encode(self) -> heapless::Vec<u8, 5> {
        let (op, arg): (u8, &[u8]) = match self {
            Self::Accept => (0x01, &[]),
            Self::Decline(r) => (0x02, &[r as u8]),
            Self::Progress(n) => (0x03, &n.to_le_bytes()),
            Self::Done => (0x04, &[]),
            Self::Error(r) => (0x05, &[r as u8]),
            Self::Busy => (0x06, &[]),
            Self::Queued => (0x07, &[]),
        };
        core::iter::once(op).chain(arg.iter().copied()).collect()
    }
}

/// CRC-32/ISO-HDLC, what `esp_rom_crc32_le(0, ..)` computes.
pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |c, _| (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg()))
    })
}
