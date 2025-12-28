#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use core::sync::atomic::{AtomicU32, Ordering};
use embassy_executor::Spawner;
use embassy_time::{Duration, Timer};
use embassy_usb::class::cdc_acm::State as CdcState;
use esp_hal::gpio::{DriveMode, Level, Output, OutputConfig, Pull};
use esp_hal::timer::timg::TimerGroup;
use static_cell::StaticCell;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

esp_bootloader_esp_idf::esp_app_desc!();

type CdcAcmClass = embassy_usb::class::cdc_acm::CdcAcmClass<'static, UsbDriver>;
type SmartCardClass = rugart::smartcard::SmartCardClass<'static, UsbDriver>;
type Usb = esp_hal::otg_fs::Usb<'static>;
type UsbBuilder = embassy_usb::Builder<'static, UsbDriver>;
type UsbDevice = embassy_usb::UsbDevice<'static, UsbDriver>;
type UsbDriver = esp_hal::otg_fs::asynch::Driver<'static>;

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

    let mut usb_builder = usb_builder(Usb::new(p.USB0, p.GPIO20, p.GPIO19));
    let control_class = {
        static STATE: StaticCell<CdcState> = StaticCell::new();
        let state = STATE.init(CdcState::new());
        CdcAcmClass::new(&mut usb_builder, state, 64)
    };
    let smartcard_class = {
        use rugart::smartcard::SmartCardState;
        static STATE: StaticCell<SmartCardState> = StaticCell::new();
        let state = STATE.init(SmartCardState::new());
        SmartCardClass::new(&mut usb_builder, state, 64)
    };

    spawner.spawn(usb_task(usb_builder.build())).unwrap();
    spawner.spawn(send_logs_over_usb(control_class)).unwrap();
    spawner.spawn(smartcard_task(smartcard_class)).unwrap();

    // Wait for the USB monitor to attach in the host
    Timer::after(Duration::from_millis(1500)).await;
    log::info!("Device initialized!");
    HEARTBEAT_INTERVAL_MS.store(1000, Ordering::Relaxed);
}

#[embassy_executor::task]
async fn send_logs_over_usb(class: CdcAcmClass) {
    embassy_usb_logger::with_class!(1024, log::LevelFilter::Debug, class).await
}

#[embassy_executor::task]
async fn smartcard_task(mut class: SmartCardClass) -> ! {
    class.run().await
}

static HEARTBEAT_INTERVAL_MS: AtomicU32 = AtomicU32::new(500);

#[embassy_executor::task]
async fn heartbeat(mut led: Output<'static>) {
    led.set_high();
    loop {
        let mut delay = HEARTBEAT_INTERVAL_MS.load(Ordering::Relaxed) as u64;
        if delay <= 100 {
            delay = 200;
        }
        let remain = 100;
        Timer::after(Duration::from_millis(delay - remain)).await;
        led.toggle();
        Timer::after(Duration::from_millis(remain)).await;
        led.toggle();
    }
}

fn usb_builder(usb: Usb) -> UsbBuilder {
    static USB_EP_OUT_BUFFER: StaticCell<[u8; 2048]> = StaticCell::new();
    let usb_driver = UsbDriver::new(usb, USB_EP_OUT_BUFFER.init([0u8; 2048]), Default::default());
    let usb_config = {
        // Spoof Gemalto/Gemplus GemPC433 because libccid applies a whitelist
        // instead of working off the USB descriptor...
        let mut config = embassy_usb::Config::new(0x08e6, 0x4433);
        config.manufacturer = Some("decentral.community");
        config.product = Some("CDC Badge v1.0");
        config.max_power = 100;
        config.max_packet_size_0 = 64;
        config.device_class = 0xef;
        config.device_sub_class = 0x02;
        config.device_protocol = 0x01;
        config.composite_with_iads = true;
        config
    };
    let builder = {
        static CONFIG_DESCRIPTOR: StaticCell<[u8; 256]> = StaticCell::new();
        static BOS_DESCRIPTOR: StaticCell<[u8; 256]> = StaticCell::new();
        static CONTROL_BUF: StaticCell<[u8; 64]> = StaticCell::new();
        embassy_usb::Builder::new(
            usb_driver,
            usb_config,
            CONFIG_DESCRIPTOR.init([0; 256]),
            BOS_DESCRIPTOR.init([0; 256]),
            &mut [],
            CONTROL_BUF.init([0; 64]),
        )
    };
    builder
}

#[embassy_executor::task]
async fn usb_task(mut usb_device: UsbDevice) -> ! {
    usb_device.run().await
}
