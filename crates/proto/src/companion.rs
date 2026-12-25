//! Companion BLE protocol for syncing a Charon badge with a phone.
//!
//! Runs over its own GATT service alongside the stock badge-to-badge transfer
//! service. All writes require an authenticated (paired) link to a bonded phone.
//!
//! Wire framing splits arbitrarily sized requests and responses (up to 1 MB for
//! conference schedules) into MTU-sized packets, verified end-to-end with CRC-32.

use alloc::string::String;
use alloc::vec::Vec;

use crate::frame::crc32;
use crate::limits::MAX_FRAME;

pub const SERVICE_UUID: u128 = 0xCDC51001_B0A7_4E3D_9C82_5A6F1B3E9D2C;
pub const RX_UUID: u128 = 0xCDC51002_B0A7_4E3D_9C82_5A6F1B3E9D2C;
pub const TX_UUID: u128 = 0xCDC51003_B0A7_4E3D_9C82_5A6F1B3E9D2C;

pub const PROTO_VERSION: u8 = 1;
/// Maximum payload accepted in one framed message (matches serial schedule limit).
pub const MAX_PAYLOAD: usize = 1 << 20;
/// Emit a progress notification every this many bytes during large uploads.
pub const PROGRESS_STEP: usize = 4096;

/// Packet types on RX (phone -> badge) and TX (badge -> phone).
pub const PKT_START: u8 = 0x01;
pub const PKT_CONT: u8 = 0x02;
pub const PKT_PROGRESS: u8 = 0x03;
pub const PKT_ABORT: u8 = 0x04;

pub const START_HEADER: usize = 11;
pub const CONT_HEADER: usize = 6;
pub const PROGRESS_LEN: usize = 6;

/// Companion command opcodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    GetInfo = 0x01,
    SetTime = 0x02,

    GetSettings = 0x10,
    SetSettings = 0x11,
    SetWifi = 0x12,
    SetSource = 0x13,

    GetOwnCard = 0x20,
    SetOwnCard = 0x21,
    GetQrSlots = 0x22,
    SetQrSlot = 0x23,
    ListReceivedCards = 0x24,
    DeleteReceivedCard = 0x25,
    AddReceivedCard = 0x26,

    PutSchedule = 0x30,
    GetScheduleMeta = 0x31,
    GetSchedule = 0x32,

    GetAlarms = 0x40,
    AddAlarm = 0x41,
    EditAlarm = 0x42,
    SetAlarmEnabled = 0x43,
    DeleteAlarm = 0x44,
    ClearAlarms = 0x45,

    GetStars = 0x50,
    SetStar = 0x51,
    SetStarsBulk = 0x52,
}

impl Op {
    pub fn from_wire(code: u8) -> Option<Self> {
        Some(match code {
            0x01 => Self::GetInfo,
            0x02 => Self::SetTime,
            0x10 => Self::GetSettings,
            0x11 => Self::SetSettings,
            0x12 => Self::SetWifi,
            0x13 => Self::SetSource,
            0x20 => Self::GetOwnCard,
            0x21 => Self::SetOwnCard,
            0x22 => Self::GetQrSlots,
            0x23 => Self::SetQrSlot,
            0x24 => Self::ListReceivedCards,
            0x25 => Self::DeleteReceivedCard,
            0x26 => Self::AddReceivedCard,
            0x30 => Self::PutSchedule,
            0x31 => Self::GetScheduleMeta,
            0x32 => Self::GetSchedule,
            0x40 => Self::GetAlarms,
            0x41 => Self::AddAlarm,
            0x42 => Self::EditAlarm,
            0x43 => Self::SetAlarmEnabled,
            0x44 => Self::DeleteAlarm,
            0x45 => Self::ClearAlarms,
            0x50 => Self::GetStars,
            0x51 => Self::SetStar,
            0x52 => Self::SetStarsBulk,
            _ => return None,
        })
    }
}

/// Companion response status codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ReplyStatus {
    Ok = 0x00,
    UnknownOp = 0x01,
    BadPayload = 0x02,
    TooLarge = 0x03,
    CrcMismatch = 0x04,
    Busy = 0x05,
    StorageError = 0x06,
    NotFound = 0x07,
    ClockUnset = 0x08,
    Full = 0x09,
    TooLate = 0x0A,
    Unauthorized = 0x0B,
    InvalidData = 0x0C,
}

impl ReplyStatus {
    pub fn from_wire(code: u8) -> Self {
        match code {
            0x00 => Self::Ok,
            0x01 => Self::UnknownOp,
            0x02 => Self::BadPayload,
            0x03 => Self::TooLarge,
            0x04 => Self::CrcMismatch,
            0x05 => Self::Busy,
            0x06 => Self::StorageError,
            0x07 => Self::NotFound,
            0x08 => Self::ClockUnset,
            0x09 => Self::Full,
            0x0A => Self::TooLate,
            0x0B => Self::Unauthorized,
            _ => Self::InvalidData,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::UnknownOp => "Unsupported command",
            Self::BadPayload => "Malformed request",
            Self::TooLarge => "Payload too large",
            Self::CrcMismatch => "Checksum mismatch",
            Self::Busy => "Badge is busy",
            Self::StorageError => "Storage write failed",
            Self::NotFound => "Not found",
            Self::ClockUnset => "Set badge time first",
            Self::Full => "Badge list is full",
            Self::TooLate => "Time has already passed",
            Self::Unauthorized => "Phone not paired",
            Self::InvalidData => "Invalid data",
        }
    }
}

/// Splits a framed message (`tag` = opcode in request or status in response)
/// into MTU-sized packets.
pub fn encode_packets(seq: u8, tag: u8, payload: &[u8], mtu: usize) -> Vec<Vec<u8>> {
    let cap = mtu.clamp(START_HEADER + 1, MAX_FRAME);
    let crc = crc32(payload);
    let first_room = cap - START_HEADER;
    let first_len = payload.len().min(first_room);

    let mut packets = Vec::new();
    let mut start = Vec::with_capacity(START_HEADER + first_len);
    start.push(PKT_START);
    start.push(seq);
    start.push(tag);
    start.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    start.extend_from_slice(&crc.to_le_bytes());
    start.extend_from_slice(&payload[..first_len]);
    packets.push(start);

    let mut offset = first_len;
    let cont_room = cap - CONT_HEADER;
    while offset < payload.len() {
        let len = (payload.len() - offset).min(cont_room);
        let mut pkt = Vec::with_capacity(CONT_HEADER + len);
        pkt.push(PKT_CONT);
        pkt.push(seq);
        pkt.extend_from_slice(&(offset as u32).to_le_bytes());
        pkt.extend_from_slice(&payload[offset..offset + len]);
        packets.push(pkt);
        offset += len;
    }
    packets
}

pub fn encode_progress(seq: u8, received: u32) -> [u8; PROGRESS_LEN] {
    let mut out = [0u8; PROGRESS_LEN];
    out[0] = PKT_PROGRESS;
    out[1] = seq;
    out[2..6].copy_from_slice(&received.to_le_bytes());
    out
}

pub fn encode_abort(seq: u8) -> [u8; 2] {
    [PKT_ABORT, seq]
}

/// Outcome of feeding one incoming packet to [`Reassembler`].
#[derive(Debug, PartialEq, Eq)]
pub enum Feed {
    /// More chunks needed.
    Incomplete,
    /// Progress milestone reached (sender should be notified with `received`).
    Progress { seq: u8, received: u32 },
    /// Complete CRC-verified message arrived.
    Complete { seq: u8, tag: u8, payload: Vec<u8> },
    /// Progress notification from the peer (client side).
    PeerProgress { seq: u8, received: u32 },
    /// Peer aborted the active sequence.
    Aborted { seq: u8 },
    /// Framing or integrity failure.
    Error { seq: u8, status: ReplyStatus },
}

/// Reassembles one framed message at a time.
#[derive(Default)]
pub struct Reassembler {
    active: Option<Active>,
}

struct Active {
    seq: u8,
    tag: u8,
    total_len: usize,
    expected_crc: u32,
    buf: Vec<u8>,
    last_progress: usize,
}

impl Reassembler {
    pub const fn new() -> Self {
        Self { active: None }
    }

    pub fn reset(&mut self) {
        self.active = None;
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn feed(&mut self, data: &[u8]) -> Feed {
        let Some(&kind) = data.first() else {
            return Feed::Error { seq: 0, status: ReplyStatus::BadPayload };
        };
        match kind {
            PKT_START => self.on_start(data),
            PKT_CONT => self.on_cont(data),
            PKT_PROGRESS => {
                if data.len() < PROGRESS_LEN {
                    return Feed::Error {
                        seq: data.get(1).copied().unwrap_or(0),
                        status: ReplyStatus::BadPayload,
                    };
                }
                let seq = data[1];
                let received = u32::from_le_bytes([data[2], data[3], data[4], data[5]]);
                Feed::PeerProgress { seq, received }
            }
            PKT_ABORT => {
                let seq = data.get(1).copied().unwrap_or(0);
                if self.active.as_ref().is_some_and(|a| a.seq == seq) {
                    self.active = None;
                }
                Feed::Aborted { seq }
            }
            _ => Feed::Error { seq: data.get(1).copied().unwrap_or(0), status: ReplyStatus::BadPayload },
        }
    }

    fn on_start(&mut self, data: &[u8]) -> Feed {
        if data.len() < START_HEADER {
            return Feed::Error { seq: data.get(1).copied().unwrap_or(0), status: ReplyStatus::BadPayload };
        }
        let seq = data[1];
        let tag = data[2];
        let total_len = u32::from_le_bytes([data[3], data[4], data[5], data[6]]) as usize;
        let expected_crc = u32::from_le_bytes([data[7], data[8], data[9], data[10]]);
        let chunk = &data[START_HEADER..];

        if total_len > MAX_PAYLOAD {
            self.active = None;
            return Feed::Error { seq, status: ReplyStatus::TooLarge };
        }
        if chunk.len() > total_len {
            self.active = None;
            return Feed::Error { seq, status: ReplyStatus::BadPayload };
        }

        // Fast path: single-packet message.
        if chunk.len() == total_len {
            self.active = None;
            if crc32(chunk) != expected_crc {
                return Feed::Error { seq, status: ReplyStatus::CrcMismatch };
            }
            return Feed::Complete { seq, tag, payload: chunk.to_vec() };
        }

        let mut buf = Vec::with_capacity(total_len);
        buf.extend_from_slice(chunk);
        self.active = Some(Active { seq, tag, total_len, expected_crc, buf, last_progress: 0 });
        Feed::Incomplete
    }

    fn on_cont(&mut self, data: &[u8]) -> Feed {
        if data.len() < CONT_HEADER {
            return Feed::Error { seq: data.get(1).copied().unwrap_or(0), status: ReplyStatus::BadPayload };
        }
        let seq = data[1];
        let offset = u32::from_le_bytes([data[2], data[3], data[4], data[5]]) as usize;
        let chunk = &data[CONT_HEADER..];

        let Some(active) = &mut self.active else {
            return Feed::Error { seq, status: ReplyStatus::BadPayload };
        };
        if active.seq != seq
            || offset != active.buf.len()
            || active.buf.len() + chunk.len() > active.total_len
        {
            self.active = None;
            return Feed::Error { seq, status: ReplyStatus::BadPayload };
        }
        active.buf.extend_from_slice(chunk);
        if active.buf.len() == active.total_len {
            let done = self.active.take().unwrap();
            if crc32(&done.buf) != done.expected_crc {
                return Feed::Error { seq: done.seq, status: ReplyStatus::CrcMismatch };
            }
            return Feed::Complete { seq: done.seq, tag: done.tag, payload: done.buf };
        }
        if active.buf.len() - active.last_progress >= PROGRESS_STEP {
            active.last_progress = active.buf.len();
            return Feed::Progress { seq: active.seq, received: active.buf.len() as u32 };
        }
        Feed::Incomplete
    }
}

// ---------------------------------------------------------------------------
// Payload wire helpers & structured message types
// ---------------------------------------------------------------------------

pub struct Writer {
    pub out: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self { out: Vec::new() }
    }

    pub fn u8(&mut self, v: u8) {
        self.out.push(v);
    }

    pub fn u16(&mut self, v: u16) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i16(&mut self, v: i16) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i32(&mut self, v: i32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i64(&mut self, v: i64) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn str8(&mut self, s: &str) {
        let s = &s[..s.floor_char_boundary(u8::MAX as usize)];
        self.u8(s.len() as u8);
        self.out.extend_from_slice(s.as_bytes());
    }

    pub fn str16(&mut self, s: &str) {
        let s = &s[..s.floor_char_boundary(u16::MAX as usize)];
        self.u16(s.len() as u16);
        self.out.extend_from_slice(s.as_bytes());
    }
}

impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }

    pub fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    pub fn i16(&mut self) -> Option<i16> {
        Some(i16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    pub fn i32(&mut self) -> Option<i32> {
        Some(i32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    pub fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    pub fn str8(&mut self) -> Option<String> {
        let len = usize::from(self.u8()?);
        core::str::from_utf8(self.take(len)?).ok().map(String::from)
    }

    pub fn str16(&mut self) -> Option<String> {
        let len = usize::from(self.u16()?);
        core::str::from_utf8(self.take(len)?).ok().map(String::from)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Sentinel indicating the badge clock has not been set yet.
pub const TIME_UNSET: i64 = i64::MIN;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadgeInfo {
    pub proto_version: u8,
    pub firmware_version: String,
    pub battery_mv: u16,
    pub battery_percent: u8,
    /// 0 = Idle, 1 = Charging, 2 = Full, 3 = Fault.
    pub charge_state: u8,
    pub usb_connected: bool,
    pub unix_time: Option<i64>,
    pub uptime_secs: u32,
    pub talk_count: u16,
    pub schedule_year: i32,
    pub star_count: u16,
    pub alarm_count: u8,
    pub received_cards_count: u16,
    pub wifi_ssid: String,
    pub source_url: String,
}

impl BadgeInfo {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.proto_version);
        w.str8(&self.firmware_version);
        w.u16(self.battery_mv);
        w.u8(self.battery_percent);
        w.u8(self.charge_state);
        w.u8(u8::from(self.usb_connected));
        w.i64(self.unix_time.unwrap_or(TIME_UNSET));
        w.u32(self.uptime_secs);
        w.u16(self.talk_count);
        w.i32(self.schedule_year);
        w.u16(self.star_count);
        w.u8(self.alarm_count);
        w.u16(self.received_cards_count);
        w.str8(&self.wifi_ssid);
        w.str16(&self.source_url);
        w.out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        let proto_version = r.u8()?;
        let firmware_version = r.str8()?;
        let battery_mv = r.u16()?;
        let battery_percent = r.u8()?;
        let charge_state = r.u8()?;
        let usb_connected = r.u8()? != 0;
        let raw_time = r.i64()?;
        let unix_time = (raw_time != TIME_UNSET).then_some(raw_time);
        let uptime_secs = r.u32()?;
        let talk_count = r.u16()?;
        let schedule_year = r.i32()?;
        let star_count = r.u16()?;
        let alarm_count = r.u8()?;
        let received_cards_count = r.u16()?;
        let wifi_ssid = r.str8()?;
        let source_url = r.str16()?;
        Some(Self {
            proto_version,
            firmware_version,
            battery_mv,
            battery_percent,
            charge_state,
            usb_connected,
            unix_time,
            uptime_secs,
            talk_count,
            schedule_year,
            star_count,
            alarm_count,
            received_cards_count,
            wifi_ssid,
            source_url,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetTimeReq {
    pub unix_time: i64,
    /// Optional `badge_core::tz::Zone` code (`None` keeps existing zone).
    pub zone: Option<u8>,
}

impl SetTimeReq {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.i64(self.unix_time);
        w.u8(self.zone.unwrap_or(0xFF));
        w.out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        let unix_time = r.i64()?;
        let zone = match r.u8() {
            Some(0xFF) | None => None,
            Some(z) => Some(z),
        };
        Some(Self { unix_time, zone })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrSlot {
    pub slot: u8,
    pub label: String,
    pub text: String,
}

impl QrSlot {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.slot);
        w.str8(&self.label);
        w.str16(&self.text);
        w.out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        let slot = r.u8()?;
        let label = r.str8()?;
        let text = r.str16()?;
        Some(Self { slot, label, text })
    }
}

pub fn encode_qr_slots(slots: &[QrSlot]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(slots.len().min(u8::MAX as usize) as u8);
    for s in slots.iter().take(u8::MAX as usize) {
        w.u8(s.slot);
        w.str8(&s.label);
        w.str16(&s.text);
    }
    w.out
}

pub fn decode_qr_slots(data: &[u8]) -> Option<Vec<QrSlot>> {
    let mut r = Reader(data);
    let count = usize::from(r.u8()?);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let slot = r.u8()?;
        let label = r.str8()?;
        let text = r.str16()?;
        out.push(QrSlot { slot, label, text });
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedCardItem {
    pub slot: u16,
    pub received_at: i64,
    pub text: String,
}

pub fn encode_received_cards(cards: &[ReceivedCardItem]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(cards.len().min(u16::MAX as usize) as u16);
    for c in cards.iter().take(u16::MAX as usize) {
        w.u16(c.slot);
        w.i64(c.received_at);
        w.str16(&c.text);
    }
    w.out
}

pub fn decode_received_cards(data: &[u8]) -> Option<Vec<ReceivedCardItem>> {
    let mut r = Reader(data);
    let count = usize::from(r.u16()?);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let slot = r.u16()?;
        let received_at = r.i64()?;
        let text = r.str16()?;
        out.push(ReceivedCardItem { slot, received_at, text });
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleUploadReply {
    pub talk_count: u16,
    pub changes: Vec<(String, String)>,
}

impl ScheduleUploadReply {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(self.talk_count);
        w.u16(self.changes.len().min(u16::MAX as usize) as u16);
        for (kind, title) in self.changes.iter().take(u16::MAX as usize) {
            w.str8(kind);
            w.str8(title);
        }
        w.out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        let talk_count = r.u16()?;
        let count = usize::from(r.u16()?);
        let mut changes = Vec::with_capacity(count);
        for _ in 0..count {
            let kind = r.str8()?;
            let title = r.str8()?;
            changes.push((kind, title));
        }
        Some(Self { talk_count, changes })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleMeta {
    pub present: bool,
    pub year: i32,
    pub src_hash: u64,
    pub event_count: u16,
    pub dropped: u16,
}

impl ScheduleMeta {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(u8::from(self.present));
        w.i32(self.year);
        w.u64(self.src_hash);
        w.u16(self.event_count);
        w.u16(self.dropped);
        w.out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        let present = r.u8()? != 0;
        let year = r.i32()?;
        let src_hash = r.u64()?;
        let event_count = r.u16()?;
        let dropped = r.u16()?;
        Some(Self { present, year, src_hash, event_count, dropped })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiReq {
    pub ssid: String,
    pub password: String,
}

impl WifiReq {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.str8(&self.ssid);
        w.str8(&self.password);
        w.out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        let ssid = r.str8()?;
        let password = r.str8()?;
        Some(Self { ssid, password })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlarmSpec {
    pub id: Option<u32>,
    pub hour: u8,
    pub minute: u8,
    pub repeat_mask: u8,
    pub label: String,
}

impl AlarmSpec {
    pub fn encode_add(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.hour);
        w.u8(self.minute);
        w.u8(self.repeat_mask);
        w.str8(&self.label);
        w.out
    }

    pub fn decode_add(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        let hour = r.u8()?;
        let minute = r.u8()?;
        let repeat_mask = r.u8()?;
        let label = r.str8()?;
        Some(Self { id: None, hour, minute, repeat_mask, label })
    }

    pub fn encode_edit(&self) -> Option<Vec<u8>> {
        let id = self.id?;
        let mut w = Writer::new();
        w.u32(id);
        w.u8(self.hour);
        w.u8(self.minute);
        w.u8(self.repeat_mask);
        w.str8(&self.label);
        Some(w.out)
    }

    pub fn decode_edit(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        let id = r.u32()?;
        let hour = r.u8()?;
        let minute = r.u8()?;
        let repeat_mask = r.u8()?;
        let label = r.str8()?;
        Some(Self { id: Some(id), hour, minute, repeat_mask, label })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetAlarmEnabledReq {
    pub id: u32,
    pub enabled: bool,
}

impl SetAlarmEnabledReq {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.id);
        w.u8(u8::from(self.enabled));
        w.out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        Some(Self { id: r.u32()?, enabled: r.u8()? != 0 })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetStarReq {
    pub event_key: u64,
    pub starred: bool,
    /// `None` means no talk alarm; `Some(min)` sets talk alarm `min` minutes before start.
    pub lead_min: Option<u16>,
}

impl SetStarReq {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u64(self.event_key);
        w.u8(u8::from(self.starred));
        w.i16(self.lead_min.map_or(-1, |m| m as i16));
        w.out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        let event_key = r.u64()?;
        let starred = r.u8()? != 0;
        let lead = r.i16()?;
        let lead_min = (lead >= 0).then_some(lead as u16);
        Some(Self { event_key, starred, lead_min })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn framing_roundtrip_across_mtus() {
        for len in [0, 1, 9, 10, 200, 10_000] {
            let payload: Vec<u8> = (0..len).map(|i| (i * 31 + 7) as u8).collect();
            for mtu in [20, 64, 244] {
                let packets = encode_packets(42, Op::PutSchedule as u8, &payload, mtu);
                assert!(!packets.is_empty());
                assert!(packets.iter().all(|p| p.len() <= mtu));

                let mut rx = Reassembler::new();
                let mut result = None;
                let mut progress_seen = 0;
                for pkt in packets {
                    match rx.feed(&pkt) {
                        Feed::Incomplete => {}
                        Feed::Progress { seq, .. } => {
                            assert_eq!(seq, 42);
                            progress_seen += 1;
                        }
                        Feed::Complete { seq, tag, payload } => {
                            result = Some((seq, tag, payload));
                        }
                        other => panic!("unexpected feed result: {other:?}"),
                    }
                }
                if len >= PROGRESS_STEP * 2 {
                    assert!(progress_seen > 0);
                }
                assert_eq!(result, Some((42, Op::PutSchedule as u8, payload.clone())));
                assert!(!rx.is_active());
            }
        }
    }

    #[test]
    fn framing_rejects_corruption_and_bad_offset() {
        let payload = vec![0xAB; 500];
        let mut packets = encode_packets(7, Op::SetSettings as u8, &payload, 100);
        packets[2][10] ^= 0xFF;

        let mut rx = Reassembler::new();
        let mut last = Feed::Incomplete;
        for pkt in packets {
            last = rx.feed(&pkt);
        }
        assert_eq!(last, Feed::Error { seq: 7, status: ReplyStatus::CrcMismatch });

        // Out-of-order chunk fails immediately.
        let packets = encode_packets(9, Op::SetSettings as u8, &payload, 100);
        assert_eq!(rx.feed(&packets[0]), Feed::Incomplete);
        assert_eq!(rx.feed(&packets[2]), Feed::Error { seq: 9, status: ReplyStatus::BadPayload });
    }

    #[test]
    fn payload_codecs_roundtrip() {
        let info = BadgeInfo {
            proto_version: PROTO_VERSION,
            firmware_version: "0.1.0".into(),
            battery_mv: 4080,
            battery_percent: 85,
            charge_state: 1,
            usb_connected: true,
            unix_time: Some(1_798_365_600),
            uptime_secs: 1234,
            talk_count: 412,
            schedule_year: 2026,
            star_count: 14,
            alarm_count: 3,
            received_cards_count: 27,
            wifi_ssid: "39C3".into(),
            source_url: "https://api.events.ccc.de/congress/{year}/ical/events/".into(),
        };
        assert_eq!(BadgeInfo::decode(&info.encode()), Some(info));

        let time_req = SetTimeReq { unix_time: 1_798_365_600, zone: Some(2) };
        assert_eq!(SetTimeReq::decode(&time_req.encode()), Some(time_req));

        let slots = vec![
            QrSlot { slot: 4, label: "Matrix".into(), text: "https://matrix.to/#/@a:b".into() },
            QrSlot { slot: 9, label: "PGP".into(), text: "OPENPGP4FPR:1234".into() },
        ];
        assert_eq!(decode_qr_slots(&encode_qr_slots(&slots)), Some(slots));

        let cards = vec![ReceivedCardItem {
            slot: 3,
            received_at: 1_798_365_600,
            text: "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Ada\r\nEND:VCARD\r\n".into(),
        }];
        assert_eq!(decode_received_cards(&encode_received_cards(&cards)), Some(cards));

        let upload =
            ScheduleUploadReply { talk_count: 200, changes: vec![("Moved".into(), "Keynote".into())] };
        assert_eq!(ScheduleUploadReply::decode(&upload.encode()), Some(upload));

        let star = SetStarReq { event_key: 0xDEADBEEF, starred: true, lead_min: Some(15) };
        assert_eq!(SetStarReq::decode(&star.encode()), Some(star));
        let star_no_alarm = SetStarReq { event_key: 0x1234, starred: true, lead_min: None };
        assert_eq!(SetStarReq::decode(&star_no_alarm.encode()), Some(star_no_alarm));
    }
}
