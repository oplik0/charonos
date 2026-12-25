//! BQ25895 battery charger.
//!
//! Its power-on defaults charge at 2,048 mA, which would damage the 1,200 mAh
//! battery. The settings below are written at every start and checked every ten
//! seconds, because the chip falls back to its defaults on its own watchdog.

use core::cell::Cell;
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_sync::watch::Watch;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embedded_hal_async::i2c::I2c as _;

use super::I2cPort;

const ADDR: u8 = 0x6A;

const REG_INPUT: u8 = 0x00;
const REG_ADC: u8 = 0x02;
const REG_CHARGE: u8 = 0x03;
const REG_FAST_CHARGE: u8 = 0x04;
const REG_VOLTAGE: u8 = 0x06;
const REG_TIMER: u8 = 0x07;
const REG_MISC: u8 = 0x09;
const REG_STATUS: u8 = 0x0B;
const REG_FAULT: u8 = 0x0C;
const REG_BATTERY: u8 = 0x0E;
const REG_PART: u8 = 0x14;

const CONV_START: u8 = 1 << 7;
const BATFET_DIS: u8 = 1 << 5;
const PART_BQ25895: u8 = 7;

const FAST_CHARGE_MA: u16 = 512;
const INPUT_LIMIT_MA: u16 = 500;
const MIN_SYSTEM_MV: u16 = 3300;
const CHARGE_MV: u16 = 4208;

/// Register, the bits this firmware decides on, and their value.
const CONFIG: [(u8, u8, u8); 6] = [
    // Watchdog off first, so that it cannot undo the rest.
    (REG_TIMER, 0x30, 0),
    // Input limit, and the limit set by the resistor on the board stays on.
    (REG_INPUT, 0x7F, 0x40 | ((INPUT_LIMIT_MA - 100) / 50) as u8),
    // No detection on D+ and D-, which would disturb USB. No high voltage.
    (REG_ADC, 0x0D, 0),
    // Charging on, boost off, minimum system voltage.
    (REG_CHARGE, 0x3E, 0x10 | (((MIN_SYSTEM_MV - 3000) / 100) as u8) << 1),
    (REG_FAST_CHARGE, 0x7F, (FAST_CHARGE_MA / 64) as u8),
    (REG_VOLTAGE, 0xFC, (((CHARGE_MV - 3840) / 16) as u8) << 2),
];

const CONFIG_INTERVAL: Duration = Duration::from_secs(10);
/// How often the battery is measured while nothing disturbs it.
const MEASURE_INTERVAL: Duration = Duration::from_secs(60);
/// A reading older than this is replaced even under load.
const MEASURE_ANYWAY: Duration = Duration::from_secs(600);
const SAMPLES: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Charge {
    Idle,
    Charging,
    Full,
    Fault,
}

#[derive(Clone, Copy, Debug)]
pub struct Power {
    /// Average of a few readings, 0 before the first.
    pub battery_mv: u16,
    pub usb: bool,
    pub charge: Charge,
}

static POWER: Mutex<CriticalSectionRawMutex, Cell<Power>> =
    Mutex::new(Cell::new(Power { battery_mv: 0, usb: false, charge: Charge::Idle }));
/// Set while the light draws current, which lowers the reading.
pub static LIT: AtomicBool = AtomicBool::new(false);
/// Raised when [`power`] changed in a way worth showing.
pub static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Whether USB power is there.
pub static USB: Watch<CriticalSectionRawMutex, bool, 1> = Watch::new();
/// Pretends that USB is unplugged, to test sleeping without hands.
#[cfg(feature = "debug-console")]
pub static HIDE_USB: AtomicBool = AtomicBool::new(false);
static COMMAND: Signal<CriticalSectionRawMutex, Command> = Signal::new();

enum Command {
    MeasureNow,
    /// Cuts the battery off. Only plugging in USB or the power button undoes it.
    ShipMode,
}

pub fn power() -> Power {
    POWER.lock(Cell::get)
}

pub fn measure_now() {
    COMMAND.signal(Command::MeasureNow);
}

pub fn ship_mode() {
    COMMAND.signal(Command::ShipMode);
}

type Error = <I2cPort as embedded_hal_async::i2c::ErrorType>::Error;

pub struct Charger {
    i2c: I2cPort,
}

impl Charger {
    /// Finds the chip and makes it safe for the battery.
    pub async fn start(i2c: I2cPort) -> Result<Self, Error> {
        let mut this = Self { i2c };
        let part = this.read(REG_PART).await?;
        if part >> 3 & 7 != PART_BQ25895 {
            log::error!("[charger] unexpected part {part:#04x}");
        }
        let written = this.apply().await?;
        log::info!("[charger] {FAST_CHARGE_MA} mA fast charge set, {written} registers changed");
        Ok(this)
    }

    async fn read(&mut self, reg: u8) -> Result<u8, Error> {
        let mut value = [0];
        self.i2c.write_read(ADDR, &[reg], &mut value).await?;
        Ok(value[0])
    }

    /// Writes every setting that differs. Returns how many did.
    async fn apply(&mut self) -> Result<usize, Error> {
        let mut written = 0;
        for (reg, mask, value) in CONFIG {
            let current = self.read(reg).await?;
            let wanted = current & !mask | value;
            if current != wanted {
                self.i2c.write(ADDR, &[reg, wanted]).await?;
                written += 1;
            }
        }
        Ok(written)
    }

    /// Battery voltage in steps of 20 mV.
    async fn convert(&mut self) -> Result<u16, Error> {
        let control = self.read(REG_ADC).await?;
        self.i2c.write(ADDR, &[REG_ADC, control | CONV_START]).await?;
        // A conversion takes up to a second.
        for _ in 0..100 {
            Timer::after_millis(10).await;
            if self.read(REG_ADC).await? & CONV_START == 0 {
                break;
            }
        }
        let code = self.read(REG_BATTERY).await? & 0x7F;
        Ok(2304 + u16::from(code) * 20)
    }

    async fn measure(&mut self) -> Result<u16, Error> {
        let mut sum = 0;
        for _ in 0..SAMPLES {
            sum += u32::from(self.convert().await?);
        }
        Ok((sum / SAMPLES) as u16)
    }

    async fn status(&mut self) -> Result<(bool, Charge), Error> {
        let status = self.read(REG_STATUS).await?;
        // The first read reports the faults since the last one, the second the current.
        self.read(REG_FAULT).await?;
        let fault = self.read(REG_FAULT).await?;
        let charge = match status >> 3 & 3 {
            _ if fault & 0x38 != 0 => Charge::Fault,
            1 | 2 => Charge::Charging,
            3 => Charge::Full,
            _ => Charge::Idle,
        };
        Ok((status & 1 << 2 != 0, charge))
    }

    /// Reads back the settings, for the console.
    async fn log_registers(&mut self) -> Result<(), Error> {
        let fast = self.read(REG_FAST_CHARGE).await? & 0x7F;
        let charge = self.read(REG_CHARGE).await?;
        let adc = self.read(REG_ADC).await?;
        log::info!(
            "[charger] reads back {} mA fast charge, {} mV minimum system, D+/D- detection {}",
            u16::from(fast) * 64,
            3000 + u16::from(charge >> 1 & 7) * 100,
            if adc & 1 == 0 { "off" } else { "on" },
        );
        Ok(())
    }
}

#[embassy_executor::task]
pub async fn task(mut charger: Charger) {
    let mut measured: Option<Instant> = None;
    if let Err(e) = charger.log_registers().await {
        log::error!("[charger] {e:?}");
    }
    loop {
        // The chip is awake for this anyway.
        crate::clock::calibrate().await;
        if let Err(e) = cycle(&mut charger, &mut measured).await {
            log::error!("[charger] {e:?}");
        }
        match with_timeout(CONFIG_INTERVAL, COMMAND.wait()).await {
            Ok(Command::MeasureNow) => measured = None,
            Ok(Command::ShipMode) => {
                let result = async {
                    let misc = charger.read(REG_MISC).await?;
                    charger.i2c.write(ADDR, &[REG_MISC, misc | BATFET_DIS]).await
                };
                if let Err(e) = result.await {
                    log::error!("[charger] ship mode: {e:?}");
                }
            }
            Err(_) => {}
        }
    }
}

async fn cycle(charger: &mut Charger, measured: &mut Option<Instant>) -> Result<(), Error> {
    let restored = charger.apply().await?;
    if restored > 0 {
        log::warn!("[charger] restored {restored} registers");
    }
    let old = power();
    let mut new = old;
    (new.usb, new.charge) = charger.status().await?;
    #[cfg(feature = "debug-console")]
    if HIDE_USB.load(Ordering::Relaxed) {
        new.usb = false;
    }
    USB.sender().send_if_modified(|usb| usb.replace(new.usb) != Some(new.usb));
    let loaded = LIT.load(Ordering::Relaxed) || crate::radio::LOADED.load(Ordering::Relaxed);
    let wait = if loaded { MEASURE_ANYWAY } else { MEASURE_INTERVAL };
    if measured.is_none_or(|t| t.elapsed() >= wait) {
        new.battery_mv = charger.measure().await?;
        *measured = Some(Instant::now());
    }
    POWER.lock(|p| p.set(new));
    if (new.usb, new.charge, new.battery_mv) != (old.usb, old.charge, old.battery_mv) {
        log::info!("[charger] {} mV, USB {}, {:?}", new.battery_mv, new.usb, new.charge);
        CHANGED.signal(());
    }
    Ok(())
}
