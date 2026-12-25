//! A stock badge in a PC process: the real C++ of cdc-badge-os, driven through
//! its Bluetooth controller interface.

use std::ffi::CStr;
use std::sync::{Mutex, MutexGuard, Once, PoisonError};

mod ffi {
    use std::ffi::c_char;
    unsafe extern "C" {
        pub fn stock_init();
        pub fn stock_reset(peer: *const u8, known: bool, deliver_ok: bool);
        pub fn stock_tick(now_ms: u64);
        pub fn stock_connected(conn: u16, central: bool, mtu: u16);
        pub fn stock_disconnected(conn: u16);
        pub fn stock_discovered(conn: u16);
        pub fn stock_encrypted(conn: u16, ok: bool);
        pub fn stock_written(conn: u16, data: bool, bytes: *const u8, len: u16);
        pub fn stock_notified(conn: u16, bytes: *const u8, len: u16);
        pub fn stock_send(bytes: *const u8, len: u32) -> bool;
        pub fn stock_consent_pending() -> bool;
        pub fn stock_respond(accept: bool) -> bool;
        pub fn stock_cancel();
        pub fn stock_send_outcome() -> u8;
        pub fn stock_delivered(out: *mut u8, cap: usize) -> usize;
        pub fn stock_event(
            kind: *mut u8,
            conn: *mut u16,
            data: *mut bool,
            out: *mut u8,
            len: *mut u16,
        ) -> bool;
        pub fn stock_vcard_prepare(
            card: *const c_char,
            len: usize,
            out: *mut c_char,
            err: *mut c_char,
            err_len: usize,
        ) -> usize;
        pub fn stock_vcard_rewrite(
            card: *const c_char,
            edited: *mut c_char,
            edited_len: *mut usize,
            fresh: *mut c_char,
            fresh_len: *mut usize,
            cap: usize,
        );
    }
}

/// What the stock badge asked its radio to do.
#[derive(Debug, PartialEq)]
pub enum Event {
    Notify(u16, Vec<u8>),
    WriteControl(u16, Vec<u8>),
    WriteData(u16, Vec<u8>),
    Connect,
    CancelConnect,
    Discover(u16),
    Secure(u16),
    Disconnect(u16),
    Commit,
    Forget,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SendOutcome {
    Idle,
    Pending,
    Done,
    /// The reason code.
    Failed(u8),
}

/// The firmware is a process-wide singleton, so only one of these exists at a time.
pub struct StockBadge(#[expect(dead_code, reason = "held for its lifetime")] MutexGuard<'static, ()>);

impl StockBadge {
    pub fn new(peer: [u8; 6], known: bool, deliver_ok: bool) -> Self {
        static LOCK: Mutex<()> = Mutex::new(());
        static INIT: Once = Once::new();
        let guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the lock makes this the only thread in the C++ code.
        INIT.call_once(|| unsafe { ffi::stock_init() });
        unsafe { ffi::stock_reset(peer.as_ptr(), known, deliver_ok) };
        Self(guard)
    }

    pub fn tick(&mut self, now_ms: u64) {
        unsafe { ffi::stock_tick(now_ms) }
    }

    /// `mtu` is the largest write, without the ATT header.
    pub fn connected(&mut self, conn: u16, central: bool, mtu: u16) {
        unsafe { ffi::stock_connected(conn, central, mtu) }
    }

    pub fn disconnected(&mut self, conn: u16) {
        unsafe { ffi::stock_disconnected(conn) }
    }

    pub fn discovered(&mut self, conn: u16) {
        unsafe { ffi::stock_discovered(conn) }
    }

    pub fn encrypted(&mut self, conn: u16, ok: bool) {
        unsafe { ffi::stock_encrypted(conn, ok) }
    }

    pub fn control_written(&mut self, conn: u16, frame: &[u8]) {
        unsafe { ffi::stock_written(conn, false, frame.as_ptr(), frame.len() as u16) }
    }

    pub fn data_written(&mut self, conn: u16, frame: &[u8]) {
        unsafe { ffi::stock_written(conn, true, frame.as_ptr(), frame.len() as u16) }
    }

    pub fn notified(&mut self, conn: u16, frame: &[u8]) {
        unsafe { ffi::stock_notified(conn, frame.as_ptr(), frame.len() as u16) }
    }

    pub fn send(&mut self, payload: &[u8]) -> bool {
        unsafe { ffi::stock_send(payload.as_ptr(), payload.len() as u32) }
    }

    pub fn cancel_send(&mut self) {
        unsafe { ffi::stock_cancel() }
    }

    pub fn send_outcome(&self) -> SendOutcome {
        match unsafe { ffi::stock_send_outcome() } {
            0 => SendOutcome::Idle,
            1 => SendOutcome::Pending,
            2 => SendOutcome::Done,
            n => SendOutcome::Failed(n - 3),
        }
    }

    pub fn consent_pending(&self) -> bool {
        unsafe { ffi::stock_consent_pending() }
    }

    pub fn respond(&mut self, accept: bool) -> bool {
        unsafe { ffi::stock_respond(accept) }
    }

    /// The payload the badge last handed to its vCard store.
    pub fn delivered(&self) -> Vec<u8> {
        let mut out = vec![0; 4096];
        let n = unsafe { ffi::stock_delivered(out.as_mut_ptr(), out.len()) };
        out.truncate(n);
        out
    }

    pub fn event(&mut self) -> Option<Event> {
        let (mut kind, mut conn, mut data, mut len) = (0, 0, false, 0);
        let mut buf = [0; 512];
        // SAFETY: the firmware caps its frames at 260 bytes.
        if !unsafe { ffi::stock_event(&mut kind, &mut conn, &mut data, buf.as_mut_ptr(), &mut len) } {
            return None;
        }
        let bytes = buf[..usize::from(len)].to_vec();
        Some(match kind {
            0 => Event::Notify(conn, bytes),
            1 if data => Event::WriteData(conn, bytes),
            1 => Event::WriteControl(conn, bytes),
            2 => Event::Connect,
            3 => Event::CancelConnect,
            4 => Event::Discover(conn),
            5 => Event::Secure(conn),
            6 => Event::Disconnect(conn),
            7 => Event::Commit,
            _ => Event::Forget,
        })
    }
}

/// The stored form of a card, or the error text of the stock badge.
pub fn vcard_prepare(card: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = [0u8; 1024];
    let mut err = [0u8; 64];
    let n = unsafe {
        ffi::stock_vcard_prepare(
            card.as_ptr().cast(),
            card.len(),
            out.as_mut_ptr().cast(),
            err.as_mut_ptr().cast(),
            err.len(),
        )
    };
    if n == 0 {
        let err = CStr::from_bytes_until_nul(&err).expect("terminated error text");
        return Err(err.to_string_lossy().into_owned());
    }
    Ok(out[..n].to_vec())
}

/// Parses a card, then writes the contact into the same card and into a new one.
pub fn vcard_rewrite(card: &CStr) -> (Vec<u8>, Vec<u8>) {
    let (mut edited, mut fresh) = (vec![0u8; 8192], vec![0u8; 8192]);
    let (mut edited_len, mut fresh_len) = (0, 0);
    unsafe {
        ffi::stock_vcard_rewrite(
            card.as_ptr(),
            edited.as_mut_ptr().cast(),
            &mut edited_len,
            fresh.as_mut_ptr().cast(),
            &mut fresh_len,
            edited.len(),
        );
    }
    edited.truncate(edited_len);
    fresh.truncate(fresh_len);
    (edited, fresh)
}
