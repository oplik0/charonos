//! Wall-clock time.
//!
//! Time runs on the monotonic timer. It follows the crystal while awake, and a
//! slow RC oscillator during light sleep, which [`calibrate`] measures. A copy
//! in RTC memory, next to the RTC timer that keeps running, bridges a reset.

use core::cell::Cell;
use core::ptr::{addr_of, addr_of_mut};

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Instant, Timer};
use esp_hal::peripherals::{LPWR, RTC_TIMER, TIMG0};
use esp_hal::ram;
use esp_hal::rtc_cntl::WakeLock;

/// Unix time in microseconds at the zero of [`Instant`].
static BASE: Mutex<CriticalSectionRawMutex, Cell<Option<i64>>> = Mutex::new(Cell::new(None));

const MAGIC: u64 = 0xC10C_0002_5AFE_71ED;
/// Magic, Unix time, RTC ticks and their period at the last save, check sum.
/// Raw ticks, because a small error of the period adds up since power-up.
type Saved = [u64; 5];
#[ram(unstable(rtc_fast, persistent))]
static mut SAVED: Saved = [0; 5];

/// Slow clock periods in microseconds have this many fractional bits.
const PERIOD_FRACT: u32 = 19;
/// Slow clock cycles per calibration, 7.5 ms.
const CYCLES: u16 = 1024;
const CRYSTAL_MHZ: u64 = 40;

/// The counter of slow clock ticks since power-up.
fn ticks() -> u64 {
    let rtc = RTC_TIMER::regs();
    // The request must last a slow clock period, or an old value comes back.
    for _ in 0..10 {
        rtc.time_update().write(|w| w.time_update().set_bit());
        esp_hal::rom::ets_delay_us(1);
    }
    u64::from(rtc.time_high0().read().bits()) << 32 | u64::from(rtc.time_low0().read().bits())
}

/// The period the HAL converts sleep time with.
fn period() -> u32 {
    LPWR::regs().store1().read().bits()
}

/// Measures the slow clock against the crystal.
///
/// The HAL does so only once, at the start, and for so short a time that the
/// result is off by up to 0.5 %, or seven minutes a day. The oscillator also
/// follows the temperature, so call this every few seconds.
pub async fn calibrate() {
    // Sleep would stop the crystal.
    let _awake = WakeLock::new();
    let timer = TIMG0::regs();
    timer.rtccalicfg2().reset();
    timer.rtccalicfg().modify(|_, w| unsafe {
        w.rtc_cali_start().clear_bit();
        w.rtc_cali_start_cycling().clear_bit();
        // The slow clock.
        w.rtc_cali_clk_sel().bits(0);
        w.rtc_cali_max().bits(CYCLES)
    });
    timer.rtccalicfg().modify(|_, w| w.rtc_cali_start().set_bit());
    Timer::after_millis(10).await;
    if timer.rtccalicfg().read().rtc_cali_rdy().bit_is_clear() {
        return log::warn!("[clock] calibration did not finish");
    }
    let count = u64::from(timer.rtccalicfg1().read().rtc_cali_value().bits());
    timer.rtccalicfg().modify(|_, w| w.rtc_cali_start().clear_bit());
    let new = ((count << PERIOD_FRACT) / (CRYSTAL_MHZ * u64::from(CYCLES))) as u32;
    let old = period();
    // The radio may have started a calibration of its own in between.
    if new.abs_diff(old) > old / 10 {
        return log::warn!("[clock] calibration of {new} ignored, had {old}");
    }
    // Averaged, because each measurement carries some noise.
    let averaged = if new.abs_diff(old) > old / 500 { new } else { old - old / 4 + new / 4 };
    log::debug!("[clock] slow clock period {old} -> {averaged}, measured {new}");
    LPWR::regs().store1().write(|w| unsafe { w.bits(averaged) });
}

fn check(s: &Saved) -> u64 {
    s[0] ^ s[1].rotate_left(17) ^ s[2].rotate_left(31) ^ s[3].rotate_left(47)
}

/// Takes the time over from before a reset. Call once at the start.
pub fn restore() {
    // SAFETY: `save` runs on the same thread, and never while this runs.
    let saved = unsafe { addr_of!(SAVED).read_volatile() };
    let now = ticks();
    // A power loss leaves noise, or an RTC timer that started again.
    if saved[0] == MAGIC && saved[4] == check(&saved) && now >= saved[2] {
        let elapsed = (u128::from(now - saved[2]) * u128::from(saved[3])) >> PERIOD_FRACT;
        set_us(saved[1] as i64 + elapsed as i64);
    }
}

/// Call every few minutes and before a planned restart.
pub fn save() {
    let Some(unix) = now_us() else { return };
    let mut saved = [MAGIC, unix as u64, ticks(), period().into(), 0];
    saved[4] = check(&saved);
    // SAFETY: see `restore`.
    unsafe { addr_of_mut!(SAVED).write_volatile(saved) };
}

/// Sets the time from a precise source.
pub fn set_micros(unix: i64) {
    if let Some(old) = now_us() {
        log::info!("[clock] corrected by {} ms", (unix - old) / 1000);
    }
    set_us(unix);
    save();
}

fn set_us(unix: i64) {
    let base = unix - Instant::now().as_micros() as i64;
    BASE.lock(|b| b.set(Some(base)));
}

fn now_us() -> Option<i64> {
    BASE.lock(Cell::get).map(|base| base + Instant::now().as_micros() as i64)
}

pub fn set(unix: i64) {
    set_micros(unix * 1_000_000);
}

#[cfg(feature = "debug-console")]
pub fn now_ms() -> Option<i64> {
    now_us().map(|us| us / 1000)
}

/// Unix time in seconds, once it was set.
pub fn now() -> Option<i64> {
    now_us().map(|us| us.div_euclid(1_000_000))
}

/// When the wall clock will show `unix`.
pub fn instant_of(unix: i64) -> Option<Instant> {
    let base = BASE.lock(Cell::get)?;
    Some(Instant::from_micros((unix * 1_000_000 - base).max(0) as u64))
}
