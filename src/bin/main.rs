#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use embassy_executor::Spawner;
use embassy_time::{Duration, Timer};
use esp_hal::gpio::{DriveMode, Level, Output, OutputConfig, Pull};
use esp_hal::timer::timg::TimerGroup;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

esp_bootloader_esp_idf::esp_app_desc!();

#[allow(
    clippy::large_stack_frames,
    reason = "it's not unusual to allocate larger buffers etc. in main"
)]
#[esp_rtos::main]
async fn main(spawner: Spawner) {
    let config = esp_hal::Config::default();
    let p = esp_hal::init(config);

    esp_rtos::start(TimerGroup::new(p.TIMG0).timer0);

    let gpio0 = Output::new(
        p.GPIO0,
        Level::High,
        OutputConfig::default()
            .with_drive_mode(DriveMode::OpenDrain)
            .with_pull(Pull::Up),
    );
    spawner.spawn(heartbeat(gpio0)).unwrap();
}

#[embassy_executor::task]
async fn heartbeat(mut led: Output<'static>) {
    led.set_high();
    loop {
        Timer::after(Duration::from_millis(800)).await;
        led.toggle();
        Timer::after(Duration::from_millis(200)).await;
        led.toggle();
    }
}
