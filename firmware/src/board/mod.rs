//! Drivers for the parts of the CDC Badge v1.0. Pins come from its PCB file.

pub mod charger;
pub mod keypad;
pub mod light;
pub mod panel;
pub mod secure;

use embassy_embedded_hal::shared_bus::asynch::i2c::I2cDevice;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use esp_hal::Async;
use esp_hal::i2c::master::I2c;
use esp_hal::spi::master::Spi;

/// Charger and keypad share this bus.
pub type I2cBus = Mutex<CriticalSectionRawMutex, I2c<'static, Async>>;
pub type I2cPort = I2cDevice<'static, CriticalSectionRawMutex, I2c<'static, Async>>;
/// Display and secure element share this bus, each with its own chip select.
pub type SpiBus = Mutex<CriticalSectionRawMutex, Spi<'static, Async>>;
