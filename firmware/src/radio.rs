//! Bluetooth, running only while the app wants it.

use alloc::vec::Vec;
use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};

use badge_ble::proto::{Addr, Name, Reason, vcard};
use badge_ble::trouble_host::prelude::*;
use badge_ble::{Node, Resources};
use badge_core::friends::payload;
use bt_hci::cmd::info::ReadBdAddr;
use bt_hci::controller::ExternalController;
use embassy_futures::join::join;
use embassy_futures::select::select;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use esp_hal::peripherals::BT;
use esp_radio::ble::controller::BleConnector;

/// Set while the radio runs. Its current lowers the battery reading.
pub static LOADED: AtomicBool = AtomicBool::new(false);

pub static NODE: Node = Node::new(Addr { bytes: [0; 6], random: false });
/// Whether another received card fits.
pub static CARD_FITS: AtomicBool = AtomicBool::new(true);
/// Bonds to load at the next start of the radio, oldest first.
pub static BONDS: Mutex<CriticalSectionRawMutex, RefCell<Vec<(BondInformation, Name)>>> =
    Mutex::new(RefCell::new(Vec::new()));
/// Companion phone bonds to load at the next start of the radio, oldest first.
pub static PHONE_BONDS: Mutex<CriticalSectionRawMutex, RefCell<Vec<BondInformation>>> =
    Mutex::new(RefCell::new(Vec::new()));

static WANTED: AtomicBool = AtomicBool::new(false);
static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn set_on(on: bool) {
    if WANTED.swap(on, Ordering::Relaxed) != on {
        CHANGED.signal(());
    }
}

pub fn is_on() -> bool {
    WANTED.load(Ordering::Relaxed)
}

/// Restarts a running radio, to drop a bond that was deleted.
pub fn reload() {
    CHANGED.signal(());
}

fn accept(mime: &str, len: usize) -> Result<(), Reason> {
    match mime {
        vcard::MIME if len <= vcard::MAX_LEN && CARD_FITS.load(Ordering::Relaxed) => Ok(()),
        vcard::MIME => Err(Reason::Refused),
        payload::MIME => Ok(()),
        _ => Err(Reason::NoHandler),
    }
}

#[embassy_executor::task]
pub async fn task(mut bt: BT<'static>) {
    loop {
        while !WANTED.load(Ordering::Relaxed) {
            CHANGED.wait().await;
        }
        CHANGED.reset();
        NODE.set_visible(true);
        LOADED.store(true, Ordering::Relaxed);
        select(run(bt.reborrow()), CHANGED.wait()).await;
        LOADED.store(false, Ordering::Relaxed);
        NODE.abandon();
        log::info!("[radio] off");
    }
}

async fn run(bt: BT<'_>) {
    let connector = match BleConnector::new(bt, Default::default()) {
        Ok(connector) => connector,
        Err(e) => {
            log::error!("[radio] {e:?}");
            return core::future::pending().await;
        }
    };
    let controller = ExternalController::<_, 8>::new(connector);
    let mut resources = Resources::new();
    let stack = badge_ble::trouble_host::new(controller, &mut resources)
        .set_io_capabilities(IoCapabilities::DisplayYesNo)
        .build();
    BONDS.lock(|b| NODE.restore(&stack, b.borrow().iter().cloned()));
    PHONE_BONDS.lock(|b| NODE.restore_phones(&stack, b.borrow().iter().cloned()));
    let address = async {
        match stack.command(ReadBdAddr::new()).await {
            Ok(own) => {
                let bytes = own.raw().try_into().unwrap_or_default();
                NODE.set_address(Addr { bytes, random: false });
                log::info!("[radio] on as {own:?}");
            }
            Err(e) => log::error!("[radio] address: {e:?}"),
        }
    };
    join(badge_ble::run(&NODE, &stack, &accept), address).await;
}
