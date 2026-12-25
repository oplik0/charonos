//! Central role: connect to the chosen badge and send.

use badge_proto::limits::MAX_FRAME;
use badge_proto::{Action, Addr, Name, Reason, Status, frame};
use bt_hci::param::Status as HciStatus;
use embassy_futures::select::{Either, Either4, select, select4};
use embassy_time::{Duration, Timer, with_timeout};
use trouble_host::prelude::*;

use crate::{BleStack, Node, Pairing, Side, TICK, from_addr, now};

type Client<'d, C> = GattClient<'d, C, DefaultPacketPool, 4>;

fn next_action(node: &Node) -> Option<Action> {
    node.with(|s| (!s.tx_out.is_empty()).then(|| s.tx_out.remove(0)))
}

pub(crate) async fn run<C: Controller>(node: &Node, stack: &BleStack<'_, C>) {
    loop {
        match next_action(node) {
            Some(Action::Connect { addr, timeout_ms, keep_advertising }) => {
                node.with(|s| s.connecting = !keep_advertising);
                node.adv_wake.signal(());
                let conn = connect(node, stack, addr, timeout_ms).await;
                node.with(|s| s.connecting = false);
                node.adv_wake.signal(());
                match conn {
                    Some(conn) => {
                        let mut pairing = Pairing::default();
                        transfer(node, stack, &conn, addr, &mut pairing).await;
                        node.end_code(Side::Send);
                        let id = conn.handle().raw();
                        node.with(|s| s.tx.on_disconnected(Some(id), &mut s.tx_out));
                        while let Some(action) = next_action(node) {
                            node.report(stack, action, &mut pairing).await;
                        }
                        pairing.discard(stack);
                    }
                    None => node.with(|s| s.tx.on_disconnected(None, &mut s.tx_out)),
                }
            }
            Some(action) => node.report(stack, action, &mut Pairing::default()).await,
            None => node.tx_wake.wait().await,
        }
    }
}

/// Opens the link, unless the send ends first.
async fn connect<'d, C: Controller>(
    node: &Node,
    stack: &'d BleStack<'_, C>,
    addr: Addr,
    timeout_ms: u32,
) -> Option<Connection<'d, DefaultPacketPool>> {
    let mut central = stack.central();
    let target = [from_addr(addr)];
    let config = ConnectConfig {
        connect_params: Default::default(),
        scan_config: ScanConfig {
            filter_accept_list: &target,
            interval: Duration::from_millis(60),
            window: Duration::from_millis(60),
            ..Default::default()
        },
    };
    let ended = async {
        while node.with(|s| s.tx.state().is_some()) {
            node.tx_wake.wait().await;
        }
    };
    let connecting = with_timeout(Duration::from_millis(timeout_ms.into()), central.connect(&config));
    match select(connecting, ended).await {
        Either::First(Ok(Ok(conn))) => Some(conn),
        Either::First(Ok(Err(e))) => {
            log::warn!("[send] connect: {e:?}");
            None
        }
        // The state machine reports its own timeout.
        Either::First(Err(_)) => {
            node.with(|s| s.tx.tick(now() + 1, &mut s.tx_out));
            None
        }
        Either::Second(()) => None,
    }
}

async fn transfer<'d, C: Controller>(
    node: &Node,
    stack: &'d BleStack<'_, C>,
    conn: &Connection<'d, DefaultPacketPool>,
    addr: Addr,
    pairing: &mut Pairing,
) {
    let id = conn.handle().raw();
    // Before the client, which already fails if the link is lost.
    node.with(|s| s.tx.on_connected(id, now(), &mut s.tx_out));
    // It also encrypts at once if the badge is known.
    let _ = conn.set_bondable(true);
    let client = match Client::<C>::new(stack, conn).await {
        Ok(client) => client,
        Err(e) => {
            log::warn!("[send] client: {e:?}");
            let closed = async {
                loop {
                    if let ConnectionEvent::Disconnected { reason } = conn.next().await {
                        break reason;
                    }
                }
            };
            if let Ok(reason) = with_timeout(Duration::from_secs(1), closed).await {
                on_closed(node, conn, reason);
            }
            return;
        }
    };
    log::info!("[send] linked to {addr:?}, MTU {}", conn.att_mtu());
    match select(client.task(), drive(node, stack, conn, &client, addr, pairing)).await {
        Either::First(Err(e)) => log::warn!("[send] link: {e:?}"),
        Either::First(Ok(())) | Either::Second(()) => {}
    }
}

/// A link closes for one of these reasons if one side lost the shared key.
const KEY_FAILURES: [HciStatus; 3] = [
    HciStatus::AUTHENTICATION_FAILURE,
    HciStatus::PIN_OR_KEY_MISSING,
    HciStatus::CONN_TERMINATED_DUE_TO_MIC_FAILURE,
];

fn on_closed(node: &Node, conn: &Connection<'_, DefaultPacketPool>, reason: HciStatus) {
    log::info!("[send] link closed: {reason:?}");
    if KEY_FAILURES.contains(&reason) {
        let id = conn.handle().raw();
        node.with(|s| s.tx.on_encrypted(id, false, now(), &mut s.tx_out));
    }
}

struct Handles {
    control: Characteristic<[u8]>,
    status: Characteristic<[u8]>,
    data: Characteristic<[u8]>,
}

async fn discover<C: Controller>(client: &Client<'_, C>) -> Option<Handles> {
    let uuid = |id: u128| Uuid::new_long(id.to_le_bytes());
    let services = client.services_by_uuid(&uuid(frame::SERVICE_UUID)).await.ok()?;
    let service = services.first()?;
    Some(Handles {
        control: client.characteristic_by_uuid(service, &uuid(frame::CONTROL_UUID)).await.ok()?,
        status: client.characteristic_by_uuid(service, &uuid(frame::STATUS_UUID)).await.ok()?,
        data: client.characteristic_by_uuid(service, &uuid(frame::DATA_UUID)).await.ok()?,
    })
}

async fn drive<C: Controller>(
    node: &Node,
    stack: &BleStack<'_, C>,
    conn: &Connection<'_, DefaultPacketPool>,
    client: &Client<'_, C>,
    addr: Addr,
    pairing: &mut Pairing,
) {
    let id = conn.handle().raw();
    let write_failed = |reason| node.with(|s| s.tx.on_write_failed(id, reason, &mut s.tx_out));
    let mut handles = None;
    let mut statuses = None;
    let mut buf = [0; MAX_FRAME];
    let (own_name, peer_name) = node.with(|s| {
        let peer = s.peers.iter().find(|p| p.addr == addr);
        (s.name.clone(), peer.map_or(Name::new(), |p| p.name.clone()))
    });
    loop {
        // Writes hold three bytes of ATT header.
        let mtu = usize::from(conn.att_mtu()) - 3;
        while let Some(action) = next_action(node) {
            match (action, &handles) {
                (Action::Discover(_), _) => {
                    handles = discover(client).await;
                    let found = handles.is_some();
                    node.with(|s| s.tx.on_discovered(id, found, now(), &mut s.tx_out));
                }
                (Action::EnableNotifications(_), Some(h)) => match client.subscribe(&h.status, false).await {
                    Ok(listener) => statuses = Some(listener),
                    Err(e) => {
                        log::warn!("[send] subscribe: {e:?}");
                        write_failed(Reason::Disconnected);
                    }
                },
                (Action::Secure(_), _) => {
                    if conn.security_level().is_ok_and(|l| l.authenticated()) {
                        node.with(|s| s.tx.on_encrypted(id, true, now(), &mut s.tx_out));
                    } else if let Err(e) = conn.request_security() {
                        log::warn!("[send] security: {e:?}");
                        node.with(|s| s.tx.on_encrypted(id, false, now(), &mut s.tx_out));
                    }
                }
                (Action::WriteOffer(_), Some(h)) => {
                    let Some(len) = node.with(|s| Some(s.tx.offer(&mut buf, mtu, &own_name)?.len())) else {
                        write_failed(Reason::BadFrame);
                        continue;
                    };
                    if let Err(e) = client.write_characteristic(&h.control, &buf[..len]).await {
                        log::warn!("[send] offer: {e:?}");
                        write_failed(Reason::Disconnected);
                    }
                }
                (Action::WriteAbort(_), Some(h)) => {
                    let _ = client.write_characteristic(&h.control, &frame::ABORT).await;
                }
                (Action::Disconnect(_), _) => return,
                (action, _) => node.report(stack, action, pairing).await,
            }
        }
        if let Some(matches) = node.take_code_answer(Side::Send) {
            let answer = if matches { conn.pass_key_confirm() } else { conn.pass_key_cancel() };
            if let Err(e) = answer {
                log::warn!("[send] code: {e:?}");
            }
        }

        let frame_len = node.with(|s| Some(s.tx.next_frame(&mut buf, mtu)?.1.len()));
        if let (Some(len), Some(h)) = (frame_len, &handles) {
            let written = if node.with(|s| s.tx.progress().is_some_and(|(sent, total)| sent == total)) {
                client.write_characteristic(&h.data, &buf[..len]).await
            } else {
                client.write_characteristic_without_response(&h.data, &buf[..len]).await
            };
            match written {
                Ok(()) => node.with(|s| s.tx.on_written(len, now())),
                Err(e) => {
                    log::warn!("[send] data: {e:?}");
                    write_failed(Reason::Disconnected);
                }
            }
            continue;
        }

        let status = async {
            match &mut statuses {
                Some(listener) => Status::parse(listener.next().await.as_ref()),
                None => core::future::pending().await,
            }
        };
        match select4(status, conn.next(), node.tx_wake.wait(), Timer::after(TICK)).await {
            Either4::First(Some(status)) => {
                log::info!("[send] <- {status:?}");
                node.with(|s| s.tx.on_status(id, status, &peer_name, now(), &mut s.tx_out));
            }
            Either4::First(None) => log::warn!("[send] unknown status"),
            Either4::Second(event) => match event {
                ConnectionEvent::Disconnected { reason } => return on_closed(node, conn, reason),
                ConnectionEvent::PassKeyConfirm(code) => {
                    if node.with(|s| s.tx.state()) == Some(badge_proto::send::State::Encrypting) {
                        node.show_code(Side::Send, code.value()).await;
                    } else {
                        // The stored key failed. The badge is forgotten and the
                        // next send pairs anew.
                        let _ = conn.pass_key_cancel();
                    }
                }
                ConnectionEvent::PairingComplete { bond, .. } => {
                    pairing.bond = bond.or(pairing.bond.take());
                    node.settle(stack, pairing).await;
                }
                ConnectionEvent::Encrypted { security_level, .. } => {
                    log::info!("[send] encrypted: {security_level:?}");
                    node.end_code(Side::Send);
                    let ok = security_level.authenticated();
                    node.with(|s| s.tx.on_encrypted(id, ok, now(), &mut s.tx_out));
                }
                ConnectionEvent::PairingFailed(e) => {
                    log::warn!("[send] pairing failed: {e:?}");
                    node.end_code(Side::Send);
                    node.with(|s| s.tx.on_encrypted(id, false, now(), &mut s.tx_out));
                }
                ConnectionEvent::RequestConnectionParams(req) => {
                    if let Err(e) = req.accept(None, stack).await {
                        log::warn!("[send] parameters: {e:?}");
                    }
                }
                _ => {}
            },
            Either4::Third(()) | Either4::Fourth(()) => {}
        }
        node.with(|s| s.tx.tick(now(), &mut s.tx_out));
    }
}
