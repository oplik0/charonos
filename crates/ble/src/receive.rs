//! Peripheral role: advertise, take one link at a time, serve badge transfer
//! and the paired phone companion service.

use badge_proto::Action;
use badge_proto::companion::{self, Feed, ReplyStatus};
use badge_proto::limits::MAX_FRAME;
use badge_proto::recv::{Accept, Link};
use embassy_futures::select::{Either, Either4, select, select4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::lazy_lock::LazyLock;
use embassy_time::{Duration, Instant, Timer};
use heapless::Vec;
use trouble_host::prelude::*;

use crate::{
    BadgeController, BleStack, COMPANION_IDLE_LINK, CompanionReply, CompanionRequest, Event, IDLE_LINK, Node,
    Pairing, Side, TICK, encode_advert, now, to_addr,
};

/// Shared by every run of the radio: its values live in statics that can be
/// taken only once.
static SERVER: LazyLock<Server<'static>> = LazyLock::new(|| {
    let config = PeripheralConfig { name: "Badge", appearance: &appearance::UNKNOWN };
    Server::new_with_config(GapConfig::Peripheral(config)).expect("the GATT table has a fixed size")
});

/// A schedule has 300 KB. Storing it stops the radio for up to 50 ms at a time,
/// and the short timeout that Linux chooses would end the link.
const PHONE_LINK: RequestedConnParams = RequestedConnParams {
    min_connection_interval: Duration::from_millis(15),
    max_connection_interval: Duration::from_millis(30),
    max_latency: 0,
    min_event_length: Duration::from_millis(0),
    max_event_length: Duration::from_millis(0),
    supervision_timeout: Duration::from_secs(6),
};

#[gatt_server(mutex_type = CriticalSectionRawMutex)]
struct Server {
    transfer: Transfer,
    companion: Companion,
}

#[gatt_service(uuid = "cdc50001-b0a7-4e3d-9c82-5a6f1b3e9d2c")]
struct Transfer {
    #[characteristic(uuid = "cdc50002-b0a7-4e3d-9c82-5a6f1b3e9d2c", write)]
    control: Vec<u8, MAX_FRAME>,
    #[characteristic(uuid = "cdc50003-b0a7-4e3d-9c82-5a6f1b3e9d2c", notify)]
    status: Vec<u8, 5>,
    /// Only written over a link whose code the user compared.
    #[characteristic(
        uuid = "cdc50004-b0a7-4e3d-9c82-5a6f1b3e9d2c",
        write,
        write_without_response,
        permissions(write = authenticated)
    )]
    data: Vec<u8, MAX_FRAME>,
}

#[gatt_service(uuid = "cdc51001-b0a7-4e3d-9c82-5a6f1b3e9d2c")]
struct Companion {
    /// Commands and uploads from a paired companion phone.
    #[characteristic(
        uuid = "cdc51002-b0a7-4e3d-9c82-5a6f1b3e9d2c",
        write,
        write_without_response,
        permissions(write = authenticated)
    )]
    rx: Vec<u8, MAX_FRAME>,
    /// Chunked responses and progress notifications to the phone.
    #[characteristic(uuid = "cdc51003-b0a7-4e3d-9c82-5a6f1b3e9d2c", notify)]
    tx: Vec<u8, MAX_FRAME>,
}

pub(crate) async fn run<C: BadgeController>(node: &Node, stack: &BleStack<'_, C>, accept: &impl Accept) {
    let server = SERVER.get();
    let mut peripheral = stack.peripheral();
    loop {
        let (visible, name) = node.with(|s| (s.visible && !s.connecting, s.name.clone()));
        if !visible {
            node.adv_wake.wait().await;
            continue;
        }
        let (mut adv, mut scan) = ([0; 31], [0; 31]);
        let (adv_len, scan_len) = encode_advert(&name, &mut adv, &mut scan);
        let connect = async {
            peripheral
                .advertise(
                    &Default::default(),
                    Advertisement::ConnectableScannableUndirected {
                        adv_data: &adv[..adv_len],
                        scan_data: &scan[..scan_len],
                    },
                )
                .await?
                .accept()
                .await
                .map_err(BleHostError::BleHost)
        };
        match select(connect, node.adv_wake.wait()).await {
            Either::First(Ok(conn)) => match conn.with_attribute_server(server) {
                Ok(conn) => serve(node, stack, server, &conn, accept).await,
                Err(e) => log::warn!("[recv] {e:?}"),
            },
            Either::First(Err(e)) => {
                log::warn!("[recv] advertise: {e:?}");
                Timer::after_millis(500).await;
            }
            // Name or visibility changed.
            Either::Second(()) => {}
        }
    }
}

async fn notify_companion(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    bytes: &[u8],
) {
    if let Ok(frame) = Vec::<u8, MAX_FRAME>::from_slice(bytes)
        && let Err(e) = server.companion.tx.notify(conn, &frame, false).await
    {
        log::warn!("[companion] notify: {e:?}");
    }
}

async fn send_companion_reply(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    reply: CompanionReply,
) {
    let mtu = usize::from(conn.raw().att_mtu()).saturating_sub(3).max(20);
    let packets = companion::encode_packets(reply.seq, reply.status as u8, &reply.payload, mtu);
    let multi = packets.len() > 1;
    for (i, pkt) in packets.iter().enumerate() {
        notify_companion(server, conn, pkt).await;
        if multi && i + 1 < packets.len() {
            Timer::after(Duration::from_millis(8)).await;
        }
    }
}

/// Runs one link until it closes. Dropping the connection disconnects it.
async fn serve<C: BadgeController>(
    node: &Node,
    stack: &BleStack<'_, C>,
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    accept: &impl Accept,
) {
    let id = conn.raw().handle().raw();
    let peer = to_addr(conn.raw().peer_address());
    let mut pairing = Pairing::default();
    let mut idle_since = Instant::now();
    let mut phone_pairing_link = false;
    let mut phone_authorized = false;
    let mut phone_tuned = false;
    let mut companion_rx = companion::Reassembler::new();
    while node.companion_replies.try_receive().is_ok() {}

    if node.is_phone_pairing() {
        let _ = conn.raw().set_bondable(true);
    }

    log::info!("[recv] link {id} from {peer:?}");
    'link: loop {
        if node.is_phone_pairing() {
            let _ = conn.raw().set_bondable(true);
        }
        while let Some(action) = node.with(|s| (!s.rx_out.is_empty()).then(|| s.rx_out.remove(0))) {
            match action {
                Action::Notify(c, status) if c == id => {
                    log::info!("[recv] -> {status:?}");
                    if let Err(e) = server.transfer.status.notify(conn, &status.encode(), false).await {
                        log::warn!("[recv] notify: {e:?}");
                    }
                }
                Action::MarkBadgePairing(c) if c == id => {
                    let _ = conn.raw().set_bondable(true);
                }
                Action::Disconnect(c) if c == id => break 'link,
                other => node.report(stack, other, &mut pairing).await,
            }
        }
        if let Some(matches) = node.take_code_answer(Side::Receive) {
            let answer = if matches { conn.pass_key_confirm() } else { conn.pass_key_cancel() };
            if let Err(e) = answer {
                log::warn!("[recv] code: {e:?}");
            }
        }

        match select4(conn.next(), node.rx_wake.wait(), node.companion_replies.receive(), Timer::after(TICK))
            .await
        {
            Either4::First(event) => match event {
                GattConnectionEvent::Disconnected { reason } => {
                    log::info!("[recv] link closed: {reason:?}");
                    break;
                }
                GattConnectionEvent::Gatt { event } => {
                    let mut companion_feed = None;
                    let mut companion_unauth_seq = None;
                    if let GattEvent::Write(write) = &event {
                        let handle = write.handle();
                        write.with_data(|offset, data| {
                            if offset != 0 {
                                return;
                            }
                            if handle == server.companion.rx.handle {
                                let authed = conn.raw().security_level().is_ok_and(|l| l.authenticated());
                                let is_phone = phone_authorized
                                    || phone_pairing_link
                                    || node.is_known_phone(&conn.raw().peer_address());
                                if authed && is_phone {
                                    companion_feed = Some(companion_rx.feed(data));
                                } else {
                                    companion_unauth_seq = Some(data.get(1).copied().unwrap_or(0));
                                }
                            } else {
                                on_write(node, stack, server, conn, handle, data, accept);
                            }
                        });
                    }
                    match event.accept() {
                        Ok(reply) => reply.send().await,
                        Err(e) => log::warn!("[recv] reply: {e:?}"),
                    }
                    if let Some(seq) = companion_unauth_seq {
                        log::warn!("[companion] rejected write from non-phone peer");
                        send_companion_reply(
                            server,
                            conn,
                            CompanionReply {
                                seq,
                                status: ReplyStatus::Unauthorized,
                                payload: alloc::vec::Vec::new(),
                            },
                        )
                        .await;
                    } else if let Some(feed) = companion_feed {
                        idle_since = Instant::now();
                        if !phone_authorized {
                            phone_authorized = true;
                            node.set_companion_connected(true).await;
                        }
                        match feed {
                            Feed::Incomplete | Feed::Aborted { .. } | Feed::PeerProgress { .. } => {}
                            Feed::Progress { seq, received } => {
                                let pkt = companion::encode_progress(seq, received);
                                notify_companion(server, conn, &pkt).await;
                            }
                            Feed::Complete { seq, tag, payload } => {
                                log::info!("[companion] <- op 0x{tag:02x} ({} B)", payload.len());
                                node.events
                                    .send(Event::Companion(CompanionRequest { seq, op: tag, payload }))
                                    .await;
                            }
                            Feed::Error { seq, status } => {
                                log::warn!("[companion] framing error: {status:?}");
                                send_companion_reply(
                                    server,
                                    conn,
                                    CompanionReply { seq, status, payload: alloc::vec::Vec::new() },
                                )
                                .await;
                            }
                        }
                    }
                }
                GattConnectionEvent::PassKeyConfirm(code) => {
                    if node.with(|s| s.rx.awaits_pairing(id)) {
                        node.show_code(Side::Receive, code.value()).await;
                    } else if node.is_phone_pairing() {
                        phone_pairing_link = true;
                        let _ = conn.raw().set_bondable(true);
                        log::info!("[companion] phone pairing code {:06}", code.value());
                        node.show_code(Side::Receive, code.value()).await;
                    } else {
                        log::warn!("[recv] refused a pairing nobody asked for");
                        let _ = conn.pass_key_cancel();
                    }
                }
                GattConnectionEvent::PairingComplete { bond, .. } => {
                    if phone_pairing_link {
                        if let Some(bond) = bond {
                            log::info!("[companion] phone paired: {:?}", bond.identity.addr);
                            node.remember_phone(stack, bond).await;
                            node.set_phone_pairing(false);
                        }
                    } else {
                        pairing.bond = bond.or(pairing.bond.take());
                        node.settle(stack, &mut pairing).await;
                    }
                }
                GattConnectionEvent::Encrypted { security_level, .. } => {
                    log::info!("[recv] encrypted: {security_level:?}");
                    node.end_code(Side::Receive);
                    let ok = security_level.authenticated();
                    node.with(|s| s.rx.on_encrypted(id, ok, now(), &mut s.rx_out));
                    if ok && (phone_pairing_link || node.is_known_phone(&conn.raw().peer_address())) {
                        phone_authorized = true;
                        idle_since = Instant::now();
                        node.set_companion_connected(true).await;
                    }
                }
                GattConnectionEvent::PairingFailed(e) => {
                    log::warn!("[recv] pairing failed: {e:?}");
                    node.end_code(Side::Receive);
                    phone_pairing_link = false;
                    node.with(|s| s.rx.on_encrypted(id, false, now(), &mut s.rx_out));
                }
                GattConnectionEvent::ConnectionParamsUpdated {
                    conn_interval, supervision_timeout, ..
                } => {
                    log::info!(
                        "[recv] every {} us, timeout {} ms",
                        conn_interval.as_micros(),
                        supervision_timeout.as_millis()
                    );
                }
                GattConnectionEvent::DataLengthUpdated { max_tx_octets, max_rx_octets, .. } => {
                    log::info!("[recv] packets of {max_tx_octets} out, {max_rx_octets} in");
                }
                GattConnectionEvent::RequestConnectionParams(req) => {
                    if let Err(e) = req.accept(None, stack).await {
                        log::warn!("[recv] parameters: {e:?}");
                    }
                }
                _ => {}
            },
            Either4::Second(()) => {}
            Either4::Third(reply) => {
                if phone_authorized {
                    idle_since = Instant::now();
                    send_companion_reply(server, conn, reply).await;
                }
            }
            Either4::Fourth(()) => {}
        }

        if phone_authorized && !phone_tuned {
            phone_tuned = true;
            if let Err(e) = conn.raw().update_connection_params(stack, &PHONE_LINK).await {
                log::warn!("[companion] parameters: {e:?}");
            }
            if let Err(e) = conn.raw().update_data_length(stack, 251, 2120).await {
                log::warn!("[companion] data length: {e:?}");
            }
        }

        let used = node.with(|s| {
            s.rx.tick(now(), &mut s.rx_out);
            s.rx.uses(id)
        }) || companion_rx.is_active();
        let idle_limit = if phone_authorized { COMPANION_IDLE_LINK } else { IDLE_LINK };
        if used {
            idle_since = Instant::now();
        } else if idle_since.elapsed() > idle_limit {
            log::info!("[recv] dropping an idle link");
            break;
        }
    }
    if phone_authorized {
        node.set_companion_connected(false).await;
    }
    while node.companion_replies.try_receive().is_ok() {}
    node.end_code(Side::Receive);
    node.with(|s| s.rx.on_disconnected(id, &mut s.rx_out));
    while let Some(action) = node.with(|s| (!s.rx_out.is_empty()).then(|| s.rx_out.remove(0))) {
        node.report(stack, action, &mut pairing).await;
    }
    pairing.discard(stack);
}

fn on_write<C: Controller>(
    node: &Node,
    stack: &BleStack<'_, C>,
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    handle: u16,
    data: &[u8],
    accept: &impl Accept,
) {
    let raw = conn.raw();
    let id = raw.handle().raw();
    if handle == server.transfer.data.handle {
        log::debug!("[recv] <- {} bytes of data", data.len());
        // The attribute server rejects this write over an unencrypted link.
        node.with(|s| s.rx.on_data(id, data, now(), &mut s.rx_out));
    } else if handle == server.transfer.control.handle {
        log::debug!("[recv] <- control {data:02x?}");
        let addr = to_addr(raw.peer_address());
        let encrypted = raw.security_level().is_ok_and(|l| l.authenticated());
        let bonded =
            stack.with_bond_information(|bonds| bonds.iter().any(|b| to_addr(b.identity.addr) == addr));
        let yielded = node.with(|s| {
            let known =
                s.known.iter().find(|(a, _)| encrypted && bonded && *a == addr).map(|(_, name)| name.clone());
            let link = Link { conn: id, addr, known };
            s.rx.on_control(&link, data, accept, now(), &mut s.rx_out);
            let yields = s.rx.uses(id) && s.tx.is_connecting_to(&addr);
            if yields {
                s.tx.yield_to_peer(&mut s.tx_out);
            }
            yields
        });
        if yielded {
            node.tx_wake.signal(());
        }
    }
}
