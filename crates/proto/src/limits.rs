//! Limits and timeouts of cdc-badge-os `MessageTypes.h`. Times are milliseconds.

pub const PROTOCOL_VERSION: u8 = 1;

pub const MAX_PAYLOAD: usize = 4096;
pub const MAX_MIME_LEN: usize = 63;
pub const MAX_NAME_LEN: usize = 31;
/// Largest frame either side writes, whatever the MTU allows.
pub const MAX_FRAME: usize = 260;

pub const CONNECT_TIMEOUT: u32 = 10_000;
/// Covers one background search period of a sleeping stock badge.
pub const KNOWN_CONNECT_TIMEOUT: u32 = 35_000;
pub const DISCOVERY_TIMEOUT: u64 = 5_000;
pub const CONSENT_TIMEOUT: u64 = 30_000;
pub const ENCRYPT_TIMEOUT: u64 = 30_000;
/// Encryption with a stored key, where no user takes part.
pub const SECURE_TIMEOUT: u64 = 5_000;
pub const TRANSFER_IDLE_TIMEOUT: u64 = 8_000;
pub const SESSION_TIMEOUT: u64 = 120_000;
/// Lets the Done notification leave before the link is dropped.
pub const DONE_GRACE: u64 = 700;
pub const PROGRESS_STEP: usize = 512;

pub const OFFER_QUEUE_DEPTH: usize = 4;
pub const QUEUE_WAIT_TIMEOUT: u64 = CONSENT_TIMEOUT * OFFER_QUEUE_DEPTH as u64;

pub const MAX_PROMPTS_PER_WINDOW: u8 = 5;
pub const PROMPT_WINDOW: u64 = 30_000;
pub const QUIET_PERIOD: u64 = 20_000;
pub const QUIET_MAX_DOUBLINGS: u8 = 5;
pub const QUIET_TABLE_SIZE: usize = 8;
pub const RATE_TABLE_SIZE: usize = 8;
pub const MAX_OFFERS_PER_WINDOW: u8 = 3;
pub const OFFER_WINDOW: u64 = 10_000;
