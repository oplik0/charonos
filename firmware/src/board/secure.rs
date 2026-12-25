//! TROPIC01 secure element, on the bus of the display.
//!
//! Its application firmware here is 1.0.0. Before 2.2.0 waking from sleep can
//! raise a false alarm that locks the chip, so it is never sent to sleep. Its
//! configuration is never written either, because parts of that are permanent.

use core::cell::RefCell;

use badge_piv::SecureElement;
use dummy_pin::DummyPin;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::MutexGuard;
use embassy_time::{Duration, Timer};
use embedded_hal::spi::{ErrorKind, ErrorType, Operation, SpiBus, SpiDevice};
use esp_hal::Async;
use esp_hal::delay::Delay;
use esp_hal::gpio::Output;
use esp_hal::rng::Rng;
use esp_hal::spi::master::Spi;
use static_cell::StaticCell;
use tropic01::keys::{SH0PRIV_PROD0, SH0PUB_PROD0};
use tropic01::{ActiveSession, StartupReq, Tropic01, X25519Dalek};
use x25519_dalek::{PublicKey, StaticSecret};

use super::SpiBus as SharedBus;

type Bus = MutexGuard<'static, CriticalSectionRawMutex, Spi<'static, Async>>;

struct Line {
    /// Borrowed while the driver runs, which cannot wait for the bus itself.
    bus: Option<Bus>,
    cs: Output<'static>,
}

#[derive(Clone, Copy)]
struct Port(&'static RefCell<Line>);

impl ErrorType for Port {
    type Error = ErrorKind;
}

impl SpiDevice for Port {
    fn transaction(&mut self, operations: &mut [Operation<'_, u8>]) -> Result<(), ErrorKind> {
        let mut line = self.0.borrow_mut();
        let Line { bus: Some(bus), cs } = &mut *line else {
            return Err(ErrorKind::Other);
        };
        // The HAL has methods of the same names, for its own buffers.
        let bus = &mut **bus;
        cs.set_low();
        let mut result = Ok(());
        for operation in operations {
            result = result.and(match operation {
                Operation::Read(words) => SpiBus::read(bus, words),
                Operation::Write(words) => SpiBus::write(bus, words),
                Operation::Transfer(read, write) => SpiBus::transfer(bus, read, write),
                Operation::TransferInPlace(words) => SpiBus::transfer_in_place(bus, words),
                Operation::DelayNs(ns) => {
                    let _ = SpiBus::flush(bus);
                    Delay::new().delay_nanos(*ns);
                    Ok(())
                }
            });
        }
        let flushed = SpiBus::flush(bus);
        cs.set_high();
        result.and(flushed).map_err(|_| ErrorKind::Other)
    }
}

/// What Tropic Square's own library waits, and a margin.
const RESTART: Duration = Duration::from_millis(300);

type Session = Tropic01<Port, DummyPin, ActiveSession>;

pub struct SecureChip {
    bus: &'static SharedBus,
    port: Port,
    session: Option<Session>,
}

#[derive(Debug)]
pub struct ChipError;

impl SecureChip {
    pub fn new(bus: &'static SharedBus, cs: Output<'static>) -> Self {
        static LINE: StaticCell<RefCell<Line>> = StaticCell::new();
        let port = Port(LINE.init(RefCell::new(Line { bus: None, cs })));
        Self { bus, port, session: None }
    }

    /// Runs `f` in an encrypted session, while the display waits.
    async fn with<R, E: core::fmt::Debug>(
        &mut self,
        f: impl FnOnce(&mut Session) -> Result<R, E>,
    ) -> Result<R, ChipError> {
        let bus = self.bus.lock().await;
        self.port.0.borrow_mut().bus = Some(bus);
        let result = self.run(f).await;
        self.port.0.borrow_mut().bus = None;
        if result.is_err() {
            self.session = None;
        }
        result
    }

    async fn run<R, E: core::fmt::Debug>(
        &mut self,
        f: impl FnOnce(&mut Session) -> Result<R, E>,
    ) -> Result<R, ChipError> {
        if self.session.is_none() {
            self.session = Some(self.open().await?);
        }
        let session = self.session.as_mut().ok_or(ChipError)?;
        f(session).map_err(|e| {
            log::error!("[secure] {e:?}");
            ChipError
        })
    }

    async fn open(&self) -> Result<Session, ChipError> {
        // Firmware 1.0.0 misreads a MAC-and-destroy slot when the first use in
        // a session is of the slot used last in the session before, even if
        // that one was closed properly. After a restart it reads all of them
        // right, and used slots stay used.
        Tropic01::new(self.port).startup_req(StartupReq::Reboot).map_err(|e| {
            log::error!("[secure] no restart: {e:?}");
            ChipError
        })?;
        Timer::after(RESTART).await;
        let mut secret = [0; 32];
        // Only protects the bus between the two chips, so this will do.
        Rng::new().read(&mut secret);
        let secret = StaticSecret::from(secret);
        let public = PublicKey::from(&secret);
        // Every chip accepts this published key unless its owner changed that.
        let (own, own_public) = (StaticSecret::from(SH0PRIV_PROD0), PublicKey::from(SH0PUB_PROD0));
        let chip = Tropic01::new(self.port);
        chip.session_start(&X25519Dalek, own_public, own, public, secret, 0).map_err(|(_, e)| {
            log::error!("[secure] no session: {e:?}");
            ChipError
        })
    }

    /// Forgets the session keys. The next use opens a new session.
    pub fn close(&mut self) {
        self.session = None;
    }

    /// Versions of the chip's two processors, for the console.
    pub async fn versions(&mut self) -> Result<[[u8; 4]; 2], ChipError> {
        let bus = self.bus.lock().await;
        self.port.0.borrow_mut().bus = Some(bus);
        let mut chip = Tropic01::new(self.port);
        let mut read = || {
            let riscv = chip.get_info_riscv_fw_ver().ok()?.first_chunk().copied()?;
            let spect = chip.get_info_spect_fw_ver().ok()?.first_chunk().copied()?;
            Some([riscv, spect])
        };
        let versions = read();
        self.port.0.borrow_mut().bus = None;
        versions.ok_or(ChipError)
    }
}

impl SecureElement for SecureChip {
    type Error = ChipError;

    async fn random(&mut self, out: &mut [u8; 32]) -> Result<(), ChipError> {
        self.with(|chip| {
            let bytes = chip.get_random_value(32)?;
            // The driver checked the length of the answer only against its frame.
            out.copy_from_slice(bytes.get(..32).ok_or(tropic01::Error::InvalidResponse)?);
            Ok::<_, tropic01::Error<_, _>>(())
        })
        .await
    }

    async fn mac_and_destroy(&mut self, slot: u16, data: &[u8; 32]) -> Result<[u8; 32], ChipError> {
        self.with(|chip| chip.mac_and_destroy(slot.into(), data).copied()).await
    }
}
