//! E-paper panel GDEY029T94 with an SSD1680 controller.
//!
//! The panel is 128 pixels wide and 296 high, and the badge shows it on its
//! side. The sequences are those of cdc-badge-os, which drives the same panel.

use embassy_embedded_hal::shared_bus::asynch::spi::SpiDevice;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embedded_hal_async::spi::{Operation, SpiDevice as _};
use esp_hal::Async;
use esp_hal::gpio::{Input, Output};
use esp_hal::spi::master::Spi;

pub const WIDTH: usize = 296;
pub const HEIGHT: usize = 128;
/// Rows of the badge's view from the top, the leftmost pixel in the highest bit,
/// 1 is white.
pub type Image = [u8; WIDTH / 8 * HEIGHT];

const ROW: usize = WIDTH / 8;
const PANEL_ROW: usize = HEIGHT / 8;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Partial refreshes before one fast refresh, and fast ones before a full one.
const PARTIALS_BEFORE_FAST: u16 = 50;
const FASTS_BEFORE_FULL: u16 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Refresh {
    /// 0.3 s without a flash.
    Partial,
    /// One flash.
    Fast,
    /// Several flashes, removes all ghosting.
    Full,
}

#[derive(Debug)]
pub enum Error {
    /// The panel did not finish in time.
    Busy,
    Spi,
}

type Device = SpiDevice<'static, CriticalSectionRawMutex, Spi<'static, Async>, Output<'static>>;

pub struct Panel {
    spi: Device,
    dc: Output<'static>,
    reset: Output<'static>,
    busy: Input<'static>,
    /// What the panel shows. A partial refresh drives only the differences.
    shown: Image,
    known: bool,
    partials: u16,
    fasts: u16,
}

impl Panel {
    pub fn new(spi: Device, dc: Output<'static>, reset: Output<'static>, busy: Input<'static>) -> Self {
        Self { spi, dc, reset, busy, shown: [0; WIDTH / 8 * HEIGHT], known: false, partials: 0, fasts: 0 }
    }

    async fn command(&mut self, command: u8, data: &[u8]) -> Result<(), Error> {
        self.dc.set_low();
        self.spi.transaction(&mut [Operation::Write(&[command])]).await.map_err(|_| Error::Spi)?;
        if !data.is_empty() {
            self.dc.set_high();
            self.spi.write(data).await.map_err(|_| Error::Spi)?;
        }
        Ok(())
    }

    async fn ready(&mut self) -> Result<(), Error> {
        with_timeout(BUSY_TIMEOUT, self.busy.wait_for_low()).await.map_err(|_| Error::Busy)
    }

    /// Runs an update sequence.
    async fn update(&mut self, sequence: u8) -> Result<(), Error> {
        self.command(0x22, &[sequence]).await?;
        self.command(0x20, &[]).await?;
        // BUSY needs a moment to rise.
        Timer::after_millis(1).await;
        let start = Instant::now();
        let result = self.ready().await;
        log::debug!("[panel] sequence {sequence:#04x}: {} ms", start.elapsed().as_millis());
        result
    }

    /// Leaves the deep sleep that ends every refresh.
    async fn wake(&mut self) -> Result<(), Error> {
        self.reset.set_low();
        Timer::after_millis(10).await;
        self.reset.set_high();
        Timer::after_millis(10).await;
        self.ready().await?;
        self.command(0x12, &[]).await?;
        self.ready().await
    }

    async fn window(&mut self) -> Result<(), Error> {
        let last = (WIDTH - 1) as u16;
        // Both directions count up.
        self.command(0x11, &[0x03]).await?;
        self.command(0x44, &[0, (PANEL_ROW - 1) as u8]).await?;
        self.command(0x45, &[0, 0, last as u8, (last >> 8) as u8]).await?;
        self.command(0x4E, &[0]).await?;
        self.command(0x4F, &[0, 0]).await
    }

    /// Writes an image into one of the two memories of the controller.
    async fn write(&mut self, memory: u8, image: &Image, invert: bool) -> Result<(), Error> {
        self.command(0x4E, &[0]).await?;
        self.command(0x4F, &[0, 0]).await?;
        self.command(memory, &[]).await?;
        self.dc.set_high();
        let mut rows = [0; PANEL_ROW * 8];
        for x in (0..WIDTH).step_by(8) {
            turn(image, x / 8, &mut rows);
            if invert {
                rows.iter_mut().for_each(|b| *b = !*b);
            }
            self.spi.write(&rows).await.map_err(|_| Error::Spi)?;
        }
        Ok(())
    }

    /// Shows an image. The mode may be raised to clear ghosting.
    pub async fn show(&mut self, image: &Image, wanted: Refresh) -> Result<Refresh, Error> {
        let mode = self.escalate(wanted);
        let result = self.drive(image, mode).await;
        self.known = result.is_ok();
        self.shown = *image;
        // Without this the panel draws current until the next refresh.
        self.command(0x10, &[0x01]).await?;
        result.map(|()| mode)
    }

    async fn drive(&mut self, image: &Image, mode: Refresh) -> Result<(), Error> {
        self.wake().await?;
        if mode == Refresh::Partial {
            self.window().await?;
            // An unknown image is taken for the opposite, so every pixel moves.
            let old = if self.known { self.shown } else { *image };
            self.write(0x26, &old, !self.known).await?;
            self.write(0x24, image, false).await?;
            return self.update(0xFF).await;
        }
        self.command(0x01, &[0x27, 0x01, 0x00]).await?;
        self.window().await?;
        self.command(0x3C, &[0x05]).await?;
        self.command(0x21, &[0x00, 0x80]).await?;
        self.command(0x18, &[0x80]).await?;
        self.ready().await?;
        if mode == Refresh::Fast {
            // The waveform for a warm panel is shorter.
            self.update(0xB1).await?;
            self.command(0x1A, &[0x64, 0x00]).await?;
            self.update(0x91).await?;
        }
        self.write(0x24, image, false).await?;
        self.update(if mode == Refresh::Fast { 0xC7 } else { 0xF7 }).await
    }

    fn escalate(&mut self, wanted: Refresh) -> Refresh {
        let mut mode = wanted;
        if mode == Refresh::Partial {
            if self.partials < PARTIALS_BEFORE_FAST {
                self.partials += 1;
                return mode;
            }
            mode = Refresh::Fast;
        }
        self.partials = 0;
        if mode == Refresh::Fast && self.fasts < FASTS_BEFORE_FULL {
            self.fasts += 1;
            return mode;
        }
        self.fasts = 0;
        Refresh::Full
    }
}

/// Turns eight columns of the image into eight rows of the panel, whose left
/// edge is the bottom of the badge.
fn turn(image: &Image, column: usize, rows: &mut [u8; PANEL_ROW * 8]) {
    rows.fill(0);
    for y in 0..HEIGHT {
        let pixels = image[y * ROW + column];
        let x = HEIGHT - 1 - y;
        for (i, row) in rows.as_chunks_mut::<PANEL_ROW>().0.iter_mut().enumerate() {
            row[x / 8] |= (pixels >> (7 - i) & 1) << (7 - x % 8);
        }
    }
}

/// The image to show next.
pub static NEXT: Mutex<CriticalSectionRawMutex, Image> = Mutex::new([0; WIDTH / 8 * HEIGHT]);
static REQUEST: Signal<CriticalSectionRawMutex, Refresh> = Signal::new();
/// Raised after every refresh.
pub static SHOWN: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Queues an image. Only the latest is shown if the panel is still busy.
pub async fn show(image: &Image, refresh: Refresh) {
    *NEXT.lock().await = *image;
    // Keep a stronger refresh that was asked for but did not run yet.
    let pending = REQUEST.try_take();
    REQUEST.signal(pending.map_or(refresh, |p| p.max(refresh)));
}

#[embassy_executor::task]
pub async fn task(mut panel: Panel) {
    static CURRENT: static_cell::ConstStaticCell<Image> =
        static_cell::ConstStaticCell::new([0; WIDTH / 8 * HEIGHT]);
    let current = CURRENT.take();
    loop {
        let refresh = REQUEST.wait().await;
        *current = *NEXT.lock().await;
        let start = Instant::now();
        match panel.show(current, refresh).await {
            Ok(mode) => log::debug!("[panel] {mode:?} in {} ms", start.elapsed().as_millis()),
            Err(e) => log::error!("[panel] {e:?}"),
        }
        SHOWN.signal(());
    }
}
