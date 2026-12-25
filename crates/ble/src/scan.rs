//! Finds other badges by the service UUID they advertise.

use badge_proto::{Name, frame};
use bt_hci::param::{LeAdvReportsIter, LeExtAdvReportsIter};
use embassy_futures::select::select;
use embassy_time::{Duration, Instant, Timer};
use trouble_host::prelude::*;

use crate::{BadgeController, BleStack, Node, Peer, to_addr};

pub(crate) async fn run<C: BadgeController>(node: &Node, stack: &BleStack<'_, C>) {
    let mut scanner = Scanner::new(stack.central());
    let config = ScanConfig {
        interval: Duration::from_millis(60),
        window: Duration::from_millis(50),
        ..Default::default()
    };
    loop {
        let Some(until) = node.with(|s| s.scan_until) else {
            node.scan_wake.wait().await;
            continue;
        };
        match scanner.scan(&config).await {
            Ok(_session) => {
                select(Timer::at(until), node.scan_wake.wait()).await;
            }
            Err(e) => {
                log::warn!("[scan] {e:?}");
                Timer::after_millis(500).await;
            }
        }
        node.with(|s| s.scan_until.take_if(|t| *t <= Instant::now()));
    }
}

impl EventHandler for Node {
    fn on_adv_reports(&self, reports: LeAdvReportsIter<'_>) {
        for r in reports.flatten() {
            self.heard(Address { kind: r.addr_kind, addr: r.addr }, r.data, r.rssi);
        }
    }

    fn on_ext_adv_reports(&self, reports: LeExtAdvReportsIter<'_>) {
        for r in reports.flatten() {
            self.heard(Address { kind: r.addr_kind, addr: r.addr }, r.data, r.rssi);
        }
    }
}

impl Node {
    fn heard(&self, addr: Address, data: &[u8], rssi: i8) {
        let service = frame::SERVICE_UUID.to_le_bytes();
        let mut is_badge = false;
        let mut name = None;
        for ad in AdStructure::decode(data).map_while(Result::ok) {
            match ad {
                AdStructure::CompleteServiceUuids128(ids) | AdStructure::IncompleteServiceUuids128(ids) => {
                    is_badge |= ids.contains(&service);
                }
                AdStructure::CompleteLocalName(n) | AdStructure::ShortenedLocalName(n) => {
                    name = core::str::from_utf8(n).ok().and_then(|n| Name::try_from(n).ok());
                }
                _ => {}
            }
        }
        let addr = to_addr(addr);
        self.with(|s| {
            if let Some(peer) = s.peers.iter_mut().find(|p| p.addr == addr) {
                peer.rssi = rssi;
                peer.seen = Instant::now();
                if let Some(name) = name {
                    peer.name = name;
                }
            } else if is_badge {
                // With a full list the weakest badge makes room.
                if s.peers.is_full()
                    && let Some(i) = (0..s.peers.len()).min_by_key(|i| s.peers[*i].rssi)
                {
                    s.peers.swap_remove(i);
                }
                let _ = s.peers.push(Peer {
                    addr,
                    name: name.unwrap_or_default(),
                    rssi,
                    known: false,
                    seen: Instant::now(),
                });
            }
        });
    }
}
