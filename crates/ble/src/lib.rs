//! Connects the transfer state machines of `badge-proto` to TrouBLE.
//!
//! The app owns a [`Node`], calls its methods and reads [`Node::event`], while
//! [`run`] drives the radio. The same code runs on the badge and on a laptop.
#![no_std]

extern crate alloc;

mod receive;
mod scan;
mod send;

use core::cell::RefCell;

use alloc::vec::Vec as AllocVec;
use badge_proto::companion::ReplyStatus;
use badge_proto::recv::{Incoming, Receiver};
use badge_proto::send::Sender;
use badge_proto::{Action, Actions, Addr, Name, Reason, frame};
use bt_hci::cmd::le::{LeReadLocalSupportedFeatures, LeSetDataLength, LeSetScanEnable, LeSetScanParams};
use bt_hci::controller::ControllerCmdSync;
use bt_hci::param::{AddrKind, BdAddr};
use embassy_futures::join::join3;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};
use heapless::Vec;
use trouble_host::prelude::*;

pub use badge_proto as proto;
pub use trouble_host;

pub const MAX_PEERS: usize = 16;
/// Known badges, kept apart from any phone bonds.
pub const MAX_BONDS: usize = 32;
/// Paired companion phones (kept separate from badge bonds, with IRKs preserved).
pub const MAX_PHONE_BONDS: usize = 4;
const STACK_BONDS: usize = MAX_BONDS + MAX_PHONE_BONDS;
/// One link as sender, one as receiver.
pub const CONNECTIONS: usize = 2;
pub const CHANNELS: usize = 4;

pub type Resources<C> = HostResources<C, DefaultPacketPool, CONNECTIONS, CHANNELS, 1, STACK_BONDS>;
pub type BleStack<'d, C> = Stack<'d, C, DefaultPacketPool>;

/// How often timeouts are checked.
const TICK: Duration = Duration::from_millis(50);
/// A link without a transfer is dropped after this time, as stock does.
const IDLE_LINK: Duration = Duration::from_secs(40);
/// An authenticated phone companion link may stay open while the user edits.
const COMPANION_IDLE_LINK: Duration = Duration::from_secs(300);

/// A complete authenticated command received over the companion GATT service.
#[derive(Debug)]
pub struct CompanionRequest {
    pub seq: u8,
    pub op: u8,
    pub payload: AllocVec<u8>,
}

pub(crate) struct CompanionReply {
    pub seq: u8,
    pub status: ReplyStatus,
    pub payload: AllocVec<u8>,
}

/// A badge in range.
#[derive(Clone, Debug)]
pub struct Peer {
    pub addr: Addr,
    pub name: Name,
    pub rssi: i8,
    pub known: bool,
    seen: Instant,
}

/// Something the app has to show or store.
#[derive(Debug)]
pub enum Event {
    /// Ask about [`Node::pending`], then call [`Node::respond`].
    Prompt,
    /// Show this pairing code, then call [`Node::confirm_code`].
    Code(u32),
    /// Store [`Node::with_payload`], then call [`Node::delivered`].
    Deliver,
    Received(Result<(), Reason>),
    Sent(Result<(), Reason>),
    /// Store the bond of a badge a transfer succeeded with.
    Remember(BondInformation, Name),
    /// Delete the stored bond.
    Forget(Addr),
    /// Store the bond of a paired companion phone (separate from badge bonds).
    RememberPhone(BondInformation),
    /// Delete an evicted phone bond.
    ForgetPhone(Identity),
    /// An authenticated companion command from a paired phone.
    Companion(CompanionRequest),
    /// Companion link connected or disconnected.
    CompanionConnected(bool),
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Send,
    Receive,
}

struct State {
    own: Addr,
    name: Name,
    rx: Receiver,
    tx: Sender,
    rx_out: Actions,
    tx_out: Actions,
    peers: Vec<Peer, MAX_PEERS>,
    /// Names of the bonds in the stack.
    known: Vec<(Addr, Name), MAX_BONDS>,
    /// Identities (including IRKs) of paired companion phones.
    phones: Vec<Identity, MAX_PHONE_BONDS>,
    /// True while the user explicitly opened "Pair phone" on the badge.
    phone_pairing: bool,
    /// True while an authenticated companion phone is connected.
    companion_connected: bool,
    /// The side whose link shows a pairing code.
    code_on: Option<Side>,
    code_answer: Option<bool>,
    /// The user lets other badges find this one.
    visible: bool,
    /// A connect that needs the radio for itself.
    connecting: bool,
    scan_until: Option<Instant>,
}

type Shared = Mutex<CriticalSectionRawMutex, RefCell<State>>;

pub struct Node {
    state: Shared,
    events: Channel<CriticalSectionRawMutex, Event, 8>,
    companion_replies: Channel<CriticalSectionRawMutex, CompanionReply, 4>,
    rx_wake: Signal<CriticalSectionRawMutex, ()>,
    tx_wake: Signal<CriticalSectionRawMutex, ()>,
    adv_wake: Signal<CriticalSectionRawMutex, ()>,
    scan_wake: Signal<CriticalSectionRawMutex, ()>,
}

fn now() -> u64 {
    Instant::now().as_millis()
}

pub fn to_addr(a: Address) -> Addr {
    let bytes = a.addr.raw().try_into().unwrap_or_default();
    Addr { bytes, random: a.kind != AddrKind::PUBLIC }
}

pub fn from_addr(a: Addr) -> Address {
    let kind = if a.random { AddrKind::RANDOM } else { AddrKind::PUBLIC };
    Address { kind, addr: BdAddr::new(a.bytes) }
}

impl Node {
    /// `own` is the address other badges see.
    pub const fn new(own: Addr) -> Self {
        Self {
            state: Mutex::new(RefCell::new(State {
                own,
                name: Name::new(),
                rx: Receiver::new(),
                tx: Sender::new(),
                rx_out: Actions::new(),
                tx_out: Actions::new(),
                peers: Vec::new(),
                known: Vec::new(),
                phones: Vec::new(),
                phone_pairing: false,
                companion_connected: false,
                code_on: None,
                code_answer: None,
                visible: false,
                connecting: false,
                scan_until: None,
            })),
            events: Channel::new(),
            companion_replies: Channel::new(),
            rx_wake: Signal::new(),
            tx_wake: Signal::new(),
            adv_wake: Signal::new(),
            scan_wake: Signal::new(),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        self.state.lock(|s| f(&mut s.borrow_mut()))
    }

    pub async fn event(&self) -> Event {
        self.events.receive().await
    }

    pub fn set_name(&self, name: &str) {
        let name = &name[..name.floor_char_boundary(proto::limits::MAX_NAME_LEN)];
        self.with(|s| s.name = Name::try_from(name).unwrap_or_default());
        self.adv_wake.signal(());
    }

    /// The address other badges see, once the controller reported it.
    pub fn set_address(&self, own: Addr) {
        self.with(|s| s.own = own);
    }

    /// Lets other badges find and connect to this one.
    pub fn set_visible(&self, visible: bool) {
        self.with(|s| s.visible = visible);
        self.adv_wake.signal(());
    }

    /// Allows a new phone to pair via numeric comparison for the companion service.
    pub fn set_phone_pairing(&self, enabled: bool) {
        self.with(|s| s.phone_pairing = enabled);
        self.rx_wake.signal(());
    }

    pub fn is_phone_pairing(&self) -> bool {
        self.with(|s| s.phone_pairing)
    }

    pub fn companion_connected(&self) -> bool {
        self.with(|s| s.companion_connected)
    }

    pub(crate) fn is_known_phone(&self, address: &Address) -> bool {
        self.with(|s| s.phones.iter().any(|id| id.match_address(address)))
    }

    pub(crate) async fn set_companion_connected(&self, connected: bool) {
        let changed = self.with(|s| {
            let prev = s.companion_connected;
            s.companion_connected = connected;
            prev != connected
        });
        if changed {
            self.events.send(Event::CompanionConnected(connected)).await;
        }
    }

    /// Sends a response back to the connected companion phone.
    pub async fn reply_companion(&self, seq: u8, status: ReplyStatus, payload: AllocVec<u8>) {
        self.companion_replies.send(CompanionReply { seq, status, payload }).await;
    }

    pub(crate) async fn remember_phone<C: Controller>(&self, stack: &BleStack<'_, C>, bond: BondInformation) {
        let id = bond.identity;
        let evicted = self.with(|s| {
            s.phones.retain(|existing| !existing.match_identity(&id));
            let oldest = s.phones.is_full().then(|| s.phones.remove(0));
            let _ = s.phones.push(id);
            oldest
        });
        if let Some(oldest) = evicted {
            let _ = stack.remove_bond_information(oldest);
            self.events.send(Event::ForgetPhone(oldest)).await;
        }
        self.events.send(Event::RememberPhone(bond)).await;
    }

    /// Gives a new stack the stored phone bonds, oldest first.
    pub fn restore_phones<C: Controller>(
        &self,
        stack: &BleStack<'_, C>,
        phones: impl IntoIterator<Item = BondInformation>,
    ) {
        self.with(|s| {
            s.phones.clear();
            for bond in phones {
                let id = bond.identity;
                if stack.add_bond_information(bond).is_ok() {
                    let _ = s.phones.push(id);
                }
            }
        });
    }

    pub fn scan(&self, duration: Duration) {
        self.with(|s| s.scan_until = Some(Instant::now() + duration));
        self.scan_wake.signal(());
    }

    /// Badges heard within the last 12 seconds, strongest first.
    pub fn peers(&self) -> Vec<Peer, MAX_PEERS> {
        self.with(|s| {
            s.peers.retain(|p| p.seen.elapsed() < Duration::from_secs(12));
            for p in &mut s.peers {
                p.known = s.known.iter().any(|(a, _)| *a == p.addr);
            }
            s.peers.sort_unstable_by_key(|p| core::cmp::Reverse(p.rssi));
            s.peers.clone()
        })
    }

    /// Offers a payload to a badge. `false` if a send runs already.
    pub fn send(&self, to: Addr, mime: &str, payload: &[u8]) -> bool {
        let started = self.with(|s| {
            let known = s.known.iter().any(|(a, _)| *a == to);
            let request = proto::send::Request { own: s.own, target: to, known, mime, payload };
            s.tx.start(request, now(), &mut s.tx_out)
        });
        self.tx_wake.signal(());
        started
    }

    pub fn cancel_send(&self) {
        self.with(|s| s.tx.cancel(&mut s.tx_out));
        self.tx_wake.signal(());
    }

    pub fn sending(&self) -> Option<proto::send::State> {
        self.with(|s| s.tx.state())
    }

    /// How much of the running transfer in one direction is done, in percent.
    pub fn progress(&self, sending: bool) -> u8 {
        self.with(|s| {
            let progress = if sending { s.tx.progress() } else { s.rx.progress() };
            let arrived = !sending && s.rx.payload().is_some();
            let (done, total) = progress.unwrap_or((arrived.into(), 1));
            (done * 100 / total.max(1)) as u8
        })
    }

    /// The offer to ask the user about.
    pub fn pending(&self) -> Option<Incoming> {
        self.with(|s| s.rx.pending().cloned())
    }

    pub fn respond(&self, accept: bool) {
        self.with(|s| s.rx.respond(accept, now(), &mut s.rx_out));
        self.rx_wake.signal(());
    }

    /// Whether both badges show the same code.
    pub fn confirm_code(&self, matches: bool) {
        let side = self.with(|s| {
            s.code_answer = s.code_on.map(|_| matches);
            s.code_on
        });
        match side {
            Some(Side::Send) => self.tx_wake.signal(()),
            Some(Side::Receive) => self.rx_wake.signal(()),
            None => {}
        }
    }

    pub fn with_payload<R>(&self, f: impl FnOnce(&Incoming, &[u8]) -> R) -> Option<R> {
        self.with(|s| s.rx.payload().map(|(offer, bytes)| f(offer, bytes)))
    }

    /// Whether the payload was stored.
    pub fn delivered(&self, ok: bool) {
        self.with(|s| s.rx.delivered(ok, now(), &mut s.rx_out));
        self.rx_wake.signal(());
    }

    async fn show_code(&self, side: Side, code: u32) {
        self.with(|s| {
            s.code_on = Some(side);
            s.code_answer = None;
        });
        self.events.send(Event::Code(code)).await;
    }

    /// The user's answer to the code shown on this side.
    fn take_code_answer(&self, side: Side) -> Option<bool> {
        self.with(|s| {
            let answer = s.code_answer.take_if(|_| s.code_on == Some(side))?;
            s.code_on = None;
            Some(answer)
        })
    }

    fn end_code(&self, side: Side) {
        self.with(|s| s.code_on.take_if(|on| *on == side));
    }

    /// Handles the actions both sides share.
    async fn report<C: Controller>(&self, stack: &BleStack<'_, C>, action: Action, pairing: &mut Pairing) {
        match action {
            Action::Prompt => self.events.send(Event::Prompt).await,
            Action::Deliver => self.events.send(Event::Deliver).await,
            Action::ReceiveEnded(r) => self.events.send(Event::Received(r)).await,
            Action::SendEnded(r) => self.events.send(Event::Sent(r)).await,
            Action::Remember(addr, name) => {
                pairing.peer = Some((addr, name));
                self.settle(stack, pairing).await;
            }
            Action::Forget(addr) => self.forget(stack, addr).await,
            _ => {}
        }
    }

    /// Keeps a new bond once the transfer succeeded and the key is complete.
    async fn settle<C: Controller>(&self, stack: &BleStack<'_, C>, pairing: &mut Pairing) {
        if pairing.bond.is_some()
            && let Some((addr, name)) = pairing.peer.take()
            && let Some(bond) = pairing.bond.take()
        {
            self.remember(stack, addr, name.clone()).await;
            self.events.send(Event::Remember(bond, name)).await;
        }
    }

    async fn remember<C: Controller>(&self, stack: &BleStack<'_, C>, addr: Addr, name: Name) {
        // The stack holds the new bond already. Entries are in order of age.
        let evicted = self.with(|s| {
            s.known.retain(|(a, _)| *a != addr);
            let oldest = s.known.is_full().then(|| s.known.remove(0).0);
            let _ = s.known.push((addr, name));
            oldest
        });
        if let Some(oldest) = evicted {
            self.forget(stack, oldest).await;
        }
    }

    pub async fn forget<C: Controller>(&self, stack: &BleStack<'_, C>, addr: Addr) {
        self.with(|s| s.known.retain(|(a, _)| *a != addr));
        let _ = stack.remove_bond_information(Identity { addr: from_addr(addr), irk: None });
        self.events.send(Event::Forget(addr)).await;
    }

    /// Gives a new stack the stored bonds, oldest first.
    pub fn restore<C: Controller>(
        &self,
        stack: &BleStack<'_, C>,
        bonds: impl IntoIterator<Item = (BondInformation, Name)>,
    ) {
        self.with(|s| {
            s.known.clear();
            s.peers.clear();
            s.connecting = false;
            for (bond, name) in bonds {
                let addr = to_addr(bond.identity.addr);
                if stack.add_bond_information(bond).is_ok() {
                    let _ = s.known.push((addr, name));
                }
            }
        });
    }

    /// Ends what the radio can no longer finish, before or after it stopped.
    pub fn abandon(&self) {
        self.with(|s| {
            s.tx.cancel(&mut s.tx_out);
            s.tx_out.clear();
            s.rx.reset();
            s.rx_out.clear();
            s.code_on = None;
            s.companion_connected = false;
        });
        while self.companion_replies.try_receive().is_ok() {}
    }
}

/// What a pairing on one link left behind. The key can become complete after a
/// short transfer is already over, so the two halves arrive in either order.
/// Without a new pairing there is no bond, because it is stored already.
#[derive(Default)]
struct Pairing {
    bond: Option<BondInformation>,
    /// The badge a transfer succeeded with.
    peer: Option<(Addr, Name)>,
}

impl Pairing {
    /// Drops a bond whose transfer did not succeed.
    fn discard<C: Controller>(self, stack: &BleStack<'_, C>) {
        if let Some(bond) = self.bond {
            let _ = stack.remove_bond_information(bond.identity);
        }
    }
}

/// The advertising data of a badge: the service, then as much name as fits.
fn encode_advert(name: &str, adv: &mut [u8; 31], scan: &mut [u8; 31]) -> (usize, usize) {
    let service = [frame::SERVICE_UUID.to_le_bytes()];
    let adv_len = AdStructure::encode_slice(
        &[
            AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
            AdStructure::CompleteServiceUuids128(&service),
        ],
        adv,
    );
    let short = &name[..name.floor_char_boundary(29)];
    let name = if short.len() == name.len() {
        AdStructure::CompleteLocalName(name.as_bytes())
    } else {
        AdStructure::ShortenedLocalName(short.as_bytes())
    };
    let scan_len = AdStructure::encode_slice(&[name], scan);
    (adv_len.unwrap_or(0), scan_len.unwrap_or(0))
}

/// Everything the driver asks of a controller.
pub trait BadgeController:
    Controller
    + ControllerCmdSync<LeReadLocalSupportedFeatures>
    + ControllerCmdSync<LeSetDataLength>
    + ControllerCmdSync<LeSetScanEnable>
    + ControllerCmdSync<LeSetScanParams>
{
}

impl<C> BadgeController for C where
    C: Controller
        + ControllerCmdSync<LeReadLocalSupportedFeatures>
        + ControllerCmdSync<LeSetDataLength>
        + ControllerCmdSync<LeSetScanEnable>
        + ControllerCmdSync<LeSetScanParams>
{
}

/// Drives the radio. Returns only if the controller fails.
///
/// The stack must be built with [`IoCapabilities::DisplayYesNo`], or a pairing
/// has no code to compare and is refused.
pub async fn run<C: BadgeController>(
    node: &Node,
    stack: &BleStack<'_, C>,
    accept: &impl proto::recv::Accept,
) {
    let mut runner = stack.runner();
    let radio = async {
        if let Err(e) = runner.run_with_handler(node).await {
            log::error!("[ble] controller failed: {e:?}");
        }
    };
    let roles = join3(receive::run(node, stack, accept), send::run(node, stack), scan::run(node, stack));
    embassy_futures::select::select(radio, roles).await;
}
