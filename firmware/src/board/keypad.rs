//! Twelve keys behind a TCA9535 I/O expander, one input each.

use embassy_futures::select::select;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer};
use embedded_hal_async::i2c::I2c as _;
use esp_hal::gpio::Input;

use super::I2cPort;

const ADDR: u8 = 0x20;
const REG_INPUT: u8 = 0x00;
const KEY_MASK: u16 = 0x0FFF;

const DEBOUNCE: Duration = Duration::from_millis(10);
/// Rescan while a key is down, in case an edge was missed.
const SCAN: Duration = Duration::from_millis(50);
const HOLD: Duration = Duration::from_millis(800);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Digit(u8),
    Yes,
    No,
}

impl Key {
    /// Keys 0 to 9, YES and NO are bits 0 to 11.
    fn from_bit(bit: u32) -> Self {
        match bit {
            10 => Self::Yes,
            11 => Self::No,
            digit => Self::Digit(digit as u8),
        }
    }

    pub fn from_char(c: char) -> Option<Self> {
        match c {
            '0'..='9' => Some(Self::Digit(c as u8 - b'0')),
            'Y' | 'y' => Some(Self::Yes),
            'N' | 'n' => Some(Self::No),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEvent {
    Down(Key),
    /// Held for 0.8 s, sent once.
    Hold(Key),
    /// Released before it counted as held.
    Tap(Key),
    /// Released after [`Self::Hold`].
    HoldEnd(Key),
}

pub static EVENTS: Channel<CriticalSectionRawMutex, KeyEvent, 16> = Channel::new();

/// Nothing on the badge waits for a user interface that does not keep up.
pub fn send(event: KeyEvent) {
    if EVENTS.try_send(event).is_err() {
        log::warn!("[keypad] dropped {event:?}");
    }
}

/// Reads the pressed keys, which also releases the interrupt line.
async fn scan(i2c: &mut I2cPort) -> Option<u16> {
    let mut inputs = [0; 2];
    match i2c.write_read(ADDR, &[REG_INPUT], &mut inputs).await {
        Ok(()) => Some(!u16::from_le_bytes(inputs) & KEY_MASK),
        Err(e) => {
            log::error!("[keypad] {e:?}");
            None
        }
    }
}

#[embassy_executor::task]
pub async fn task(mut i2c: I2cPort, mut irq: Input<'static>) {
    // All pins are inputs that are not inverted. That is also the reset state,
    // but the expander keeps its state when only the ESP32 restarts.
    for (reg, value) in [(0x04, 0x00), (0x06, 0xFF)] {
        if let Err(e) = i2c.write(ADDR, &[reg, value, value]).await {
            log::error!("[keypad] setup: {e:?}");
        }
    }
    // Keys held at the start mean nothing until they are released.
    let mut ignored = scan(&mut i2c).await.unwrap_or(0);
    let mut held: Option<(Key, u16, Instant, bool)> = None;
    loop {
        if held.is_none() && ignored == 0 {
            // The line stays low until the inputs are read.
            irq.wait_for_low().await;
        } else {
            select(irq.wait_for_low(), Timer::after(SCAN)).await;
        }
        Timer::after(DEBOUNCE).await;
        let Some(all) = scan(&mut i2c).await else {
            Timer::after(SCAN).await;
            continue;
        };
        ignored &= all;
        let pressed = all & !ignored;

        if let Some((key, bit, since, hold_sent)) = &mut held {
            if pressed & *bit == 0 {
                send(if *hold_sent { KeyEvent::HoldEnd(*key) } else { KeyEvent::Tap(*key) });
                held = None;
            } else if !*hold_sent && since.elapsed() >= HOLD {
                *hold_sent = true;
                send(KeyEvent::Hold(*key));
            }
        }
        if held.is_none() && pressed != 0 {
            let index = pressed.trailing_zeros();
            let key = Key::from_bit(index);
            log::info!("[keypad] {key:?}");
            send(KeyEvent::Down(key));
            held = Some((key, 1 << index, Instant::now(), false));
            // A second key pressed at the same time counts once this one is up.
        }
    }
}
