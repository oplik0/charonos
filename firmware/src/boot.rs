//! What survives a reset: the last panic and a count of failed starts.
//!
//! The badge has no debug port next to its USB socket. After three starts that
//! did not last, it enters download mode by itself, so that a broken build can
//! be replaced without opening the case.

use core::fmt::Write as _;
use core::ptr::{addr_of, addr_of_mut};

use embassy_time::Timer;
use esp_hal::peripherals::LPWR;
use esp_hal::ram;
use esp_hal::system::software_reset;

const MAX_FAILED_STARTS: u32 = 3;
/// A start that lasts this long counts as good.
const GOOD_START_SECS: u64 = 20;
const MAGIC: u32 = 0xC4A2_0001;
const TEXT_LEN: usize = 256;

#[ram(unstable(rtc_fast, persistent))]
static mut START_MAGIC: u32 = 0;
#[ram(unstable(rtc_fast, persistent))]
static mut FAILED_STARTS: u32 = 0;
#[ram(unstable(rtc_fast, persistent))]
static mut PANIC_MAGIC: u32 = 0;
#[ram(unstable(rtc_fast, persistent))]
static mut PANIC_LEN: u32 = 0;
#[ram(unstable(rtc_fast, persistent))]
static mut PANIC_TEXT: [u8; TEXT_LEN] = [0; TEXT_LEN];

// SAFETY, for every access below: `guard` runs before any task and the panic
// handler never returns, so nothing uses these at the same time.
fn read(p: *const u32) -> u32 {
    unsafe { p.read_volatile() }
}

fn write(p: *mut u32, v: u32) {
    unsafe { p.write_volatile(v) }
}

/// Counts this start. Call first in `main`.
pub fn guard() {
    // RTC memory holds noise after a power loss.
    let failed = if read(addr_of!(START_MAGIC)) == MAGIC {
        read(addr_of!(FAILED_STARTS))
    } else {
        write(addr_of_mut!(START_MAGIC), MAGIC);
        0
    };
    if failed >= MAX_FAILED_STARTS {
        write(addr_of_mut!(FAILED_STARTS), 0);
        enter_download_mode();
    }
    write(addr_of_mut!(FAILED_STARTS), failed + 1);
}

/// Marks this start as good once it lasted.
#[embassy_executor::task]
pub async fn confirm_start() {
    Timer::after_secs(GOOD_START_SECS).await;
    write(addr_of_mut!(FAILED_STARTS), 0);
}

/// Restarts on purpose, which is no failure.
pub fn restart() -> ! {
    write(addr_of_mut!(FAILED_STARTS), 0);
    software_reset()
}

/// Restarts into the USB loader of the ROM, for flashing.
pub fn enter_download_mode() -> ! {
    LPWR::regs().option1().write(|w| w.force_download_boot().set_bit());
    restart()
}

/// The panic that ended the previous run, reported once.
pub fn take_panic() -> Option<heapless::String<TEXT_LEN>> {
    if read(addr_of!(PANIC_MAGIC)) != MAGIC {
        return None;
    }
    write(addr_of_mut!(PANIC_MAGIC), 0);
    let len = (read(addr_of!(PANIC_LEN)) as usize).min(TEXT_LEN);
    let bytes = unsafe { addr_of!(PANIC_TEXT).read_volatile() };
    let text = bytes[..len].utf8_chunks().next()?.valid();
    heapless::String::try_from(text).ok()
}

/// Keeps what fits.
struct Truncating(heapless::String<TEXT_LEN>);

impl core::fmt::Write for Truncating {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let room = TEXT_LEN - self.0.len();
        let _ = self.0.push_str(&s[..s.floor_char_boundary(room)]);
        Ok(())
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    let mut text = Truncating(heapless::String::new());
    let _ = write!(text, "{info}");
    let mut bytes = [0; TEXT_LEN];
    bytes[..text.0.len()].copy_from_slice(text.0.as_bytes());
    unsafe { addr_of_mut!(PANIC_TEXT).write_volatile(bytes) };
    write(addr_of_mut!(PANIC_LEN), text.0.len() as u32);
    write(addr_of_mut!(PANIC_MAGIC), MAGIC);
    software_reset()
}
