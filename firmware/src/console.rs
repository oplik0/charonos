//! USB serial: log output and a line-based command shell on one port.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt::Write as _;

use embassy_futures::join::join;
use embassy_futures::select::select;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::pipe::Pipe;
use embassy_time::{Duration, Timer, with_timeout};
use embassy_usb::class::ccid::{self, device::CcidDevice};
use embassy_usb::class::cdc_acm::device::{CdcAcmClass, State};
use embassy_usb::{Builder, UsbDevice};
use esp_hal::peripherals::{GPIO19, GPIO20, USB_FS};
use esp_hal::rtc_cntl::WakeLock;
use esp_hal::usb::otg::Usb;
use esp_hal::usb::otg::embassy_usb_device::Driver;
use heapless::String;
use static_cell::{ConstStaticCell, StaticCell};

use crate::board::charger;
use crate::card;

pub type UsbDriver = Driver<'static>;
pub type Line = String<256>;

const PACKET: usize = 64;

/// Bytes on their way to the PC. Full or unread output is dropped, so that
/// nothing on the badge ever waits for a PC.
static OUTPUT: Pipe<CriticalSectionRawMutex, 8192> = Pipe::new();
/// Complete command lines.
pub static LINES: Channel<CriticalSectionRawMutex, Line, 4> = Channel::new();

struct Output;

impl core::fmt::Write for Output {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let mut rest = s.as_bytes();
        while !rest.is_empty() {
            match OUTPUT.try_write(rest) {
                Ok(n) => rest = &rest[n..],
                Err(_) => break,
            }
        }
        Ok(())
    }
}

/// Prints one line of a command's answer.
pub fn print(line: core::fmt::Arguments<'_>) {
    let _ = write!(Output, "{line}\r\n");
}

/// Sends text of any length, as fast as the PC reads it. Every line goes out in
/// one piece, so that log output only ever lands between lines.
pub async fn send(text: &str) {
    for line in text.split_inclusive('\n') {
        let room = async {
            while OUTPUT.free_capacity() < line.len() {
                Timer::after_millis(1).await;
            }
        };
        // Without a reader the rest is dropped like any other output.
        if with_timeout(Duration::from_secs(2), room).await.is_err() {
            return;
        }
        let _ = Output.write_str(line);
    }
}

const TRACE_LEN: usize = 32 * 1024;
/// What the radio did last, for looking into a failed card swap afterwards.
static TRACE: Mutex<CriticalSectionRawMutex, RefCell<VecDeque<u8>>> =
    Mutex::new(RefCell::new(VecDeque::new()));

fn trace(line: core::fmt::Arguments<'_>) {
    let mut text = alloc::string::String::new();
    let _ = write!(text, "{line}\r\n");
    TRACE.lock(|trace| {
        let mut trace = trace.borrow_mut();
        let excess = (trace.len() + text.len()).saturating_sub(TRACE_LEN);
        trace.drain(..excess);
        trace.extend(text.as_bytes());
    });
}

pub async fn send_log() {
    let bytes: Vec<u8> = TRACE.lock(|trace| trace.borrow().iter().copied().collect());
    // The oldest line may have lost its start.
    send(&alloc::string::String::from_utf8_lossy(&bytes)).await;
}

#[macro_export]
macro_rules! reply {
    ($($arg:tt)*) => { $crate::console::print(format_args!($($arg)*)) };
}

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        // The HAL reports every clock it switches.
        let own = ["charon", "badge_"].iter().any(|t| metadata.target().starts_with(t));
        metadata.level() <= log::Level::Info || own
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let level = record.level().as_str().as_bytes()[0] as char;
        let ms = embassy_time::Instant::now().as_millis();
        let (s, ms) = (ms / 1000, ms % 1000);
        print(format_args!("[{level} {s}.{ms:03}] {}", record.args()));
        if record.target().starts_with("badge_ble") {
            trace(format_args!("[{level} {s}.{ms:03}] {}", record.args()));
        }
    }

    fn flush(&self) {}
}

/// Call once, before the first log line.
pub fn init_logger(level: log::LevelFilter) {
    static LOGGER: Logger = Logger;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(level);
}

/// Builds the USB device with its serial port.
pub fn build(
    usb: USB_FS<'static>,
    dp: GPIO20<'static>,
    dm: GPIO19<'static>,
    serial_number: &'static str,
    smartcard: bool,
) -> (UsbDevice<'static, UsbDriver>, CdcAcmClass<'static, UsbDriver>, Option<CcidDevice<'static, UsbDriver>>)
{
    static OUT_BUFFER: ConstStaticCell<[u8; 1024]> = ConstStaticCell::new([0; 1024]);
    static CONFIG_DESCRIPTOR: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);
    static BOS_DESCRIPTOR: ConstStaticCell<[u8; 64]> = ConstStaticCell::new([0; 64]);
    static CONTROL_BUF: ConstStaticCell<[u8; 64]> = ConstStaticCell::new([0; 64]);
    static STATE: StaticCell<State<'static>> = StaticCell::new();

    let driver = Driver::new(Usb::new_fs(usb, dp, dm), OUT_BUFFER.take(), Default::default());
    // Espressif's ID for serial port examples, not that of another product.
    let mut config = embassy_usb::Config::new(0x303a, 0x4001);
    config.manufacturer = Some("decentral.community");
    config.product = Some("CDC Badge Charon");
    config.serial_number = Some(serial_number);
    config.max_power = 500;
    let mut builder = Builder::new(
        driver,
        config,
        CONFIG_DESCRIPTOR.take(),
        BOS_DESCRIPTOR.take(),
        &mut [],
        CONTROL_BUF.take(),
    );
    let class = CdcAcmClass::new(&mut builder, STATE.init(State::new()), Default::default());
    let reader = smartcard.then(|| {
        static STATE: ConstStaticCell<ccid::device::State<'static>> =
            ConstStaticCell::new(ccid::device::State::new());
        CcidDevice::new(&mut builder, STATE.take(), card::usb_config())
    });
    (builder.build(), class, reader)
}

#[embassy_executor::task]
pub async fn usb_task(mut device: UsbDevice<'static, UsbDriver>) {
    let Some(mut plugged) = charger::USB.receiver() else { return };
    // Starts as if plugged in, for a PC that waits already.
    loop {
        let awake = WakeLock::new();
        select(device.run(), plugged.changed_and(|usb| !*usb)).await;
        // Sleep stops the USB clock, so the PC must not expect answers.
        device.disable().await;
        drop(awake);
        plugged.changed_and(|usb| *usb).await;
    }
}

#[embassy_executor::task]
pub async fn serial_task(class: CdcAcmClass<'static, UsbDriver>) {
    let (mut tx, mut rx) = class.split();
    let send = async {
        let mut buf = [0; PACKET];
        loop {
            tx.wait_connection().await;
            loop {
                let n = OUTPUT.read(&mut buf).await;
                if tx.write_packet(&buf[..n]).await.is_err() {
                    break;
                }
                if OUTPUT.is_empty() && tx.flush().await.is_err() {
                    break;
                }
            }
        }
    };
    let receive = async {
        let mut buf = [0; PACKET];
        let mut line: heapless::Vec<u8, 256> = heapless::Vec::new();
        let mut too_long = false;
        loop {
            rx.wait_connection().await;
            line.clear();
            while let Ok(n) = rx.read_packet(&mut buf).await {
                for &b in &buf[..n] {
                    if b != b'\r' && b != b'\n' {
                        too_long |= line.push(b).is_err();
                        continue;
                    }
                    if too_long {
                        reply!("ERROR: line too long");
                    } else if let Ok(text) = String::from_utf8(core::mem::take(&mut line)) {
                        if !text.is_empty() {
                            LINES.send(text).await;
                        }
                    } else {
                        reply!("ERROR: not UTF-8");
                    }
                    line.clear();
                    too_long = false;
                }
            }
        }
    };
    join(send, receive).await;
}
