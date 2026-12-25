//! The smartcard: a PIV card, its secure element, and a USB reader for it.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;

use badge_piv::{ATR, Card, Key, Request, Storage, User, pin};
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Ticker, with_timeout};
use embassy_usb::class::ccid::device::{CcidCommand, CcidDevice, CcidWriter, Config};
use embassy_usb::class::ccid::{
    CCID_ERR_CMD_NOT_SUPPORTED, CCID_ICC_PRESENT_ACTIVE, CCID_ICC_PRESENT_INACTIVE, CCID_STATUS_CMD_FAILED,
    CCID_STATUS_TIME_EXTENSION,
};
use zeroize::Zeroizing;

use crate::board::secure::SecureChip;
use crate::console::UsbDriver;
use crate::store::{Error, Records};

/// Longest message: a stored object with its headers.
const MESSAGE: usize = badge_piv::VALUE_MAX + 128;
/// How long the badge waits for its owner. PCs give up a little later.
const PATIENCE: Duration = Duration::from_secs(30);
/// How often the PC hears that an answer takes longer.
const EXTENSION: Duration = Duration::from_millis(800);
/// T=1 parameters: speed, check byte, guard time, waiting times, no clock stop,
/// 254 bytes per block. No real wire uses them.
const PARAMETERS: [u8; 7] = [0x11, 0x10, 0x00, 0x4D, 0x00, 0xFE, 0x00];

/// Digits of a PIN, wiped from memory after use.
pub type Digits = Zeroizing<Vec<u8>>;

/// What the badge's own menu asks for.
pub enum Job {
    SetPin(Digits),
    ChangePin(Digits, Digits),
    CreateKey {
        key: Key,
        name: String,
        pin: Digits,
    },
    Erase,
    /// A command as from a PC, over the debug console.
    #[cfg(feature = "debug-console")]
    Command(Vec<u8>),
}

pub enum Event {
    /// Ask the user, then raise [`ANSWER`].
    Ask(Request),
    /// Nobody answered in time.
    Withdraw,
    Done(Result<(), pin::Error>),
    #[cfg(feature = "debug-console")]
    Answer(Vec<u8>),
}

pub static JOBS: Channel<CriticalSectionRawMutex, Job, 1> = Channel::new();
pub static EVENTS: Channel<CriticalSectionRawMutex, Event, 4> = Channel::new();
pub static ANSWER: Signal<CriticalSectionRawMutex, bool> = Signal::new();

impl Storage for Records {
    type Error = Error;

    fn get(&self, key: u16) -> Option<Vec<u8>> {
        Records::get(self, key).map(<[u8]>::to_vec)
    }

    async fn set(&mut self, key: u16, value: &[u8]) -> Result<(), Error> {
        Records::set(self, key, value).await
    }

    async fn remove(&mut self, key: u16) -> Result<(), Error> {
        Records::remove(self, key).await
    }
}

struct Owner;

impl User for Owner {
    async fn approve(&mut self, request: Request) -> bool {
        ANSWER.reset();
        EVENTS.send(Event::Ask(request)).await;
        let answer = with_timeout(PATIENCE, ANSWER.wait()).await;
        if answer.is_err() {
            EVENTS.send(Event::Withdraw).await;
        }
        answer.unwrap_or(false)
    }
}

pub fn has_pin(records: &Records) -> bool {
    pin::is_set(records)
}

pub fn usb_config() -> Config<'static> {
    Config {
        // T=1 over whole commands of any length, with everything else automatic.
        protocols: 2,
        features: 0x0004_00BA,
        max_ifsd: 254,
        max_message_length: MESSAGE as u32,
        ..Config::default()
    }
}

struct Smartcard {
    card: Card,
    chip: SecureChip,
    records: Records,
    usb: bool,
}

impl Smartcard {
    fn publish(&self) {
        let keys = Key::ALL.map(|key| badge_piv::has_key(key, &self.records));
        let state = State { attempts: pin::attempts(&self.records), keys, usb: self.usb };
        STATE.lock(|s| s.set(state));
    }

    async fn transmit(&mut self, command: &[u8]) -> Vec<u8> {
        let answer = self.card.transmit(command, &mut self.chip, &mut self.records, &mut Owner).await;
        self.chip.close();
        self.publish();
        answer
    }

    async fn job(&mut self, job: Job) {
        let (chip, records) = (&mut self.chip, &mut self.records);
        let result = match job {
            Job::SetPin(new) => pin::set(&new, chip, records).await,
            Job::ChangePin(old, new) => pin::change(&old, &new, chip, records).await.map(|_| ()),
            Job::CreateKey { key, name, pin } => badge_piv::create_key(key, &name, &pin, chip, records).await,
            Job::Erase => badge_piv::erase(chip, records).await,
            #[cfg(feature = "debug-console")]
            Job::Command(command) => {
                let answer = self.transmit(&command).await;
                return EVENTS.send(Event::Answer(answer)).await;
            }
        };
        self.chip.close();
        // Whatever the PC unlocked was unlocked with the old state.
        self.card.reset();
        self.publish();
        EVENTS.send(Event::Done(result)).await;
    }
}

/// What the menu shows.
#[derive(Clone, Copy)]
pub struct State {
    /// Attempts left, `None` without a PIN.
    pub attempts: Option<u8>,
    /// Which of [`Key::ALL`] exist.
    pub keys: [bool; 3],
    /// Whether PCs see a card reader.
    pub usb: bool,
}

static STATE: Mutex<CriticalSectionRawMutex, Cell<State>> =
    Mutex::new(Cell::new(State { attempts: None, keys: [false; 3], usb: false }));

pub fn state() -> State {
    STATE.lock(Cell::get)
}

type Usb = CcidDevice<'static, UsbDriver>;

/// `usb` is `None` until the first PIN is set and the badge restarted.
#[embassy_executor::task]
pub async fn task(chip: SecureChip, records: Records, usb: Option<Usb>) {
    let mut this = Smartcard { card: Card::new(), chip, records, usb: usb.is_some() };
    this.publish();
    match this.chip.versions().await {
        Ok([riscv, spect]) => log::info!("[secure] firmware {riscv:02x?}, {spect:02x?}"),
        Err(_) => log::warn!("[secure] the chip does not answer"),
    }
    let Some(usb) = usb else {
        loop {
            let job = JOBS.receive().await;
            this.job(job).await;
        }
    };
    let (mut reader, mut writer) = usb.split();
    let mut buffer = vec![0; MESSAGE + 10];
    loop {
        // The menu also works without a PC.
        while let Either::Second(job) = select(reader.wait_connection(), JOBS.receive()).await {
            this.job(job).await;
        }
        loop {
            match select(reader.read_command(&mut buffer), JOBS.receive()).await {
                Either::First(Ok(command)) => {
                    if serve(&mut this, command, &mut writer).await.is_err() {
                        break;
                    }
                }
                Either::First(Err(e)) => {
                    log::debug!("[card] {e:?}");
                    break;
                }
                Either::Second(job) => this.job(job).await,
            }
        }
        // Unplugged. Whoever comes next needs the PIN again.
        this.card.reset();
    }
}

async fn serve(
    this: &mut Smartcard,
    command: CcidCommand<'_>,
    writer: &mut CcidWriter<'static, UsbDriver>,
) -> Result<(), embassy_usb::driver::EndpointError> {
    match command {
        CcidCommand::IccPowerOn { slot, seq, .. } => {
            this.card.reset();
            writer.send_data_block(slot, seq, CCID_ICC_PRESENT_ACTIVE, 0, ATR).await
        }
        CcidCommand::IccPowerOff { slot, seq } => {
            this.card.reset();
            writer.send_slot_status(slot, seq, CCID_ICC_PRESENT_INACTIVE, 0, 0).await
        }
        CcidCommand::GetSlotStatus { slot, seq } | CcidCommand::Abort { slot, seq } => {
            writer.send_slot_status(slot, seq, CCID_ICC_PRESENT_ACTIVE, 0, 0).await
        }
        CcidCommand::GetParameters { slot, seq }
        | CcidCommand::SetParameters { slot, seq, .. }
        | CcidCommand::ResetParameters { slot, seq } => {
            writer.send_parameters(slot, seq, CCID_ICC_PRESENT_ACTIVE, 0, 1, &PARAMETERS).await
        }
        CcidCommand::XfrBlock { slot, seq, apdu, .. } => {
            let mut answer = core::pin::pin!(this.transmit(apdu));
            let mut ticker = Ticker::every(EXTENSION);
            let answer = loop {
                match select(&mut answer, ticker.next()).await {
                    Either::First(answer) => break answer,
                    Either::Second(()) => {
                        // Once more the usual waiting time.
                        writer.send_data_block(slot, seq, CCID_STATUS_TIME_EXTENSION, 1, &[]).await?;
                    }
                }
            };
            writer.send_data_block(slot, seq, CCID_ICC_PRESENT_ACTIVE, 0, &answer).await
        }
        CcidCommand::Unknown { slot, seq, .. } => {
            writer.send_slot_status(slot, seq, CCID_STATUS_CMD_FAILED, CCID_ERR_CMD_NOT_SUPPORTED, 0).await
        }
    }
}
