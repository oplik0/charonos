#![no_std]
#![no_main]

use charon::app::App;
use charon::board::charger::{self, Charger};
use charon::board::keypad;
use charon::board::light::Light;
use charon::board::panel::{self, Panel};
use charon::board::secure::SecureChip;
use charon::board::{I2cBus, SpiBus};
use charon::{boot, card, clock, console, net, radio, store};
use embassy_embedded_hal::shared_bus::asynch::i2c::I2cDevice;
use embassy_embedded_hal::shared_bus::asynch::spi::SpiDevice;
use embassy_executor::Spawner;
use embassy_sync::mutex::Mutex;
use esp_hal::clock::CpuClock;
use esp_hal::gpio::{AnyPin, Input, InputConfig, Level, Output, OutputConfig, Pull};
use esp_hal::i2c::master::I2c;
use esp_hal::ram;
use esp_hal::spi::master::Spi;
use esp_hal::time::Rate;
use esp_hal::timer::timg::TimerGroup;
use static_cell::StaticCell;

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_rtos::main]
async fn main(spawner: Spawner) {
    boot::guard();
    console::init_logger(log::LevelFilter::Debug);
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::_80MHz));
    // Ordinary allocations take the first region with room. The radio asks for
    // internal memory by name and must find it free whenever it starts.
    // PSRAM cannot hold atomics, so they belong in statics.
    esp_alloc::psram_allocator!(p.PSRAM, esp_hal::psram);
    esp_alloc::heap_allocator!(#[ram(reclaimed)] size: 64 * 1024);
    esp_alloc::heap_allocator!(size: 64 * 1024);
    // Sleeps whenever every task waits and nothing holds a wake lock. Keys wake
    // it through their interrupt pin.
    let sleep = esp_rtos::sleep::configure(p.LPWR);
    esp_rtos::start_with_idle_hook(TimerGroup::new(p.TIMG0).timer0, sleep.light_sleep_hook);
    clock::restore();

    static I2C: StaticCell<I2cBus> = StaticCell::new();
    let i2c =
        I2c::new(p.I2C0, Default::default()).unwrap().with_sda(p.GPIO17).with_scl(p.GPIO18).into_async();
    let i2c = I2C.init(Mutex::new(i2c));
    // The charger comes before anything that takes time or can fail.
    match Charger::start(I2cDevice::new(i2c)).await {
        Ok(c) => spawner.spawn(charger::task(c).unwrap()),
        Err(e) => log::error!("[charger] not configured: {e:?}"),
    }
    let stores = match store::open(p.FLASH).await {
        Ok(stores) => stores,
        Err(e) => panic!("storage: {e}"),
    };
    // PCs see a card reader only on a badge that has a PIN.
    let smartcard = card::has_pin(&stores.card);
    let (usb, serial, reader) = console::build(p.USB_FS, p.GPIO20, p.GPIO19, "charon", smartcard);
    spawner.spawn(console::usb_task(usb).unwrap());
    spawner.spawn(console::serial_task(serial).unwrap());
    spawner.spawn(boot::confirm_start().unwrap());
    if let Some(text) = boot::take_panic() {
        log::error!("[boot] the last run ended with: {text}");
    }

    let pull_up = InputConfig::default().with_pull(Pull::Up);
    let keypad_irq = Input::new(p.GPIO1, pull_up);
    spawner.spawn(keypad::task(I2cDevice::new(i2c), keypad_irq).unwrap());

    static SPI: StaticCell<SpiBus> = StaticCell::new();
    let spi_config = esp_hal::spi::master::Config::default().with_frequency(Rate::from_mhz(4));
    let spi = Spi::new(p.SPI2, spi_config)
        .unwrap()
        .with_sck(p.GPIO12)
        .with_mosi(p.GPIO13)
        .with_miso(p.GPIO11)
        .into_async();
    let spi = SPI.init(Mutex::new(spi));
    let high = |pin: AnyPin<'static>| Output::new(pin, Level::High, OutputConfig::default());
    // First, because its deselected chip select leaves the bus to the display.
    let secure = SecureChip::new(spi, high(p.GPIO10.into()));
    let panel = Panel::new(
        SpiDevice::new(spi, high(p.GPIO41.into())),
        Output::new(p.GPIO45, Level::Low, OutputConfig::default()),
        high(p.GPIO46.into()),
        Input::new(p.GPIO42, InputConfig::default()),
    );
    spawner.spawn(panel::task(panel).unwrap());

    spawner.spawn(radio::task(p.BT).unwrap());
    spawner.spawn(net::task(p.WIFI).unwrap());

    spawner.spawn(card::task(secure, stores.card, reader).unwrap());

    App::new(stores.app, stores.schedules, Light::new(p.LEDC, p.GPIO8)).await.run().await
}
