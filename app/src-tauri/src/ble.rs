//! BLE companion client built on `tauri-plugin-blec` and `badge-proto::companion`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use badge_proto::companion::{self, Feed, Op, Reassembler, ReplyStatus, encode_abort, encode_packets};
use badge_proto::frame::SERVICE_UUID as BADGE_TRANSFER_UUID;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tauri_plugin_blec::models::{BleDevice, ScanFilter, WriteType};
use tauri_plugin_blec::{Connection, Handler, OnDisconnectHandler};
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

pub const TRANSFER_SERVICE: Uuid = Uuid::from_u128(BADGE_TRANSFER_UUID);
pub const COMPANION_SERVICE: Uuid = Uuid::from_u128(companion::SERVICE_UUID);
pub const COMPANION_RX: Uuid = Uuid::from_u128(companion::RX_UUID);
pub const COMPANION_TX: Uuid = Uuid::from_u128(companion::TX_UUID);

const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(20);
const LARGE_RPC_TIMEOUT: Duration = Duration::from_secs(120);
/// Wait for ATT Write Response on START, every Nth chunk, and the final chunk.
const WRITE_RESPONSE_STRIDE: usize = 4;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedBadge {
    pub address: String,
    pub name: String,
    pub rssi: Option<i16>,
    pub is_bonded: bool,
    pub is_connected: bool,
}

impl From<BleDevice> for ScannedBadge {
    fn from(d: BleDevice) -> Self {
        let name = if d.name.trim().is_empty() { "Charon Badge".to_string() } else { d.name };
        Self { address: d.address, name, rssi: d.rssi, is_bonded: d.is_bonded, is_connected: d.is_connected }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSnapshot {
    pub connected: bool,
    pub address: Option<String>,
    pub name: Option<String>,
    pub mtu: Option<u16>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncProgress {
    pub label: String,
    pub done: usize,
    pub total: usize,
    pub percent: u8,
}

enum RxEvent {
    Complete { seq: u8, status: ReplyStatus, payload: Vec<u8> },
    Progress { seq: u8, received: u32 },
    Error { seq: u8, status: ReplyStatus },
}

struct ActiveLink {
    conn: Connection,
    address: String,
    name: String,
    mtu: u16,
    rx_stream: mpsc::UnboundedReceiver<RxEvent>,
}

pub struct CompanionBle {
    link: Arc<Mutex<Option<ActiveLink>>>,
    rpc_lock: Mutex<()>,
    next_seq: AtomicU8,
}

impl Default for CompanionBle {
    fn default() -> Self {
        Self::new()
    }
}

impl CompanionBle {
    pub fn new() -> Self {
        Self { link: Arc::new(Mutex::new(None)), rpc_lock: Mutex::new(()), next_seq: AtomicU8::new(1) }
    }

    async fn handler(&self) -> Result<&'static Handler, String> {
        for _ in 0..25 {
            match tauri_plugin_blec::get_handler() {
                Ok(h) => return Ok(h),
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        tauri_plugin_blec::get_handler().map_err(|e| format!("Bluetooth unavailable: {e}"))
    }

    pub async fn ensure_ready(&self) -> Result<(), String> {
        let allowed =
            tauri_plugin_blec::check_permissions(true).await.map_err(|e| format!("Bluetooth: {e}"))?;
        if !allowed {
            return Err("Allow Charon to find nearby devices, then try again".into());
        }
        // Without it, scanning fails with its own error.
        let _ = tauri_plugin_blec::enable_bluetooth().await;
        #[cfg(target_os = "android")]
        Handler::set_android_mtu_request(247);
        self.handler().await?;
        Ok(())
    }

    pub async fn status(&self) -> ConnectionSnapshot {
        let guard = self.link.lock().await;
        match guard.as_ref() {
            Some(link) if link.conn.is_connected() => ConnectionSnapshot {
                connected: true,
                address: Some(link.address.clone()),
                name: Some(link.name.clone()),
                mtu: Some(link.mtu),
            },
            _ => ConnectionSnapshot { connected: false, address: None, name: None, mtu: None },
        }
    }

    pub async fn scan(&self, app: AppHandle, duration_ms: u64) -> Result<Vec<ScannedBadge>, String> {
        self.ensure_ready().await?;
        let handler = self.handler().await?;
        let (tx, mut rx) = mpsc::channel::<Vec<BleDevice>>(16);
        let app_clone = app.clone();

        let collector = tokio::spawn(async move {
            let mut latest: Vec<ScannedBadge> = Vec::new();
            while let Some(devices) = rx.recv().await {
                let mut mapped: Vec<ScannedBadge> = devices.into_iter().map(Into::into).collect();
                mapped.sort_by(|a, b| b.rssi.unwrap_or(i16::MIN).cmp(&a.rssi.unwrap_or(i16::MIN)));
                let _ = app_clone.emit("ble-devices", &mapped);
                latest = mapped;
            }
            latest
        });

        handler
            .discover(Some(tx), duration_ms.clamp(1500, 30_000), ScanFilter::Service(TRANSFER_SERVICE), false)
            .await
            .map_err(|e| format!("Scan failed: {e}"))?;

        collector.await.map_err(|e| format!("Scan task failed: {e}"))
    }

    pub async fn stop_scan(&self) -> Result<(), String> {
        let handler = self.handler().await?;
        handler.stop_scan().await.map_err(|e| format!("Stop scan failed: {e}"))
    }

    pub async fn connect(
        &self,
        app: AppHandle,
        address: String,
        name: Option<String>,
    ) -> Result<ConnectionSnapshot, String> {
        self.ensure_ready().await?;
        let handler = self.handler().await?;
        let _ = handler.stop_scan().await;

        // Disconnect any previous link cleanly.
        self.disconnect(app.clone()).await.ok();

        let link_arc = self.link.clone();
        let app_disconnect = app.clone();
        let addr_disconnect = address.clone();

        let on_disconnect = OnDisconnectHandler::from_async(move || {
            let link_arc = link_arc.clone();
            let app_disconnect = app_disconnect.clone();
            let addr_disconnect = addr_disconnect.clone();
            async move {
                let mut guard = link_arc.lock().await;
                if guard.as_ref().is_some_and(|l| l.address == addr_disconnect) {
                    *guard = None;
                }
                let _ = app_disconnect.emit(
                    "ble-state",
                    ConnectionSnapshot { connected: false, address: None, name: None, mtu: None },
                );
            }
        });

        let conn = handler
            .connect(&address, on_disconnect, false)
            .await
            .map_err(|e| format!("Could not connect to badge: {e}"))?;

        let mtu = conn.mtu().await.unwrap_or(23).max(23);
        let resolved_name = match name {
            Some(n) if !n.trim().is_empty() => n,
            _ => conn.device().await.map(|d| d.name).unwrap_or_else(|_| "Charon Badge".to_string()),
        };

        let (tx, rx_stream) = mpsc::unbounded_channel::<RxEvent>();
        let reassembler = Arc::new(std::sync::Mutex::new(Reassembler::new()));

        conn.subscribe(COMPANION_TX, Some(COMPANION_SERVICE), move |data: Vec<u8>| {
            let mut guard = reassembler.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match guard.feed(&data) {
                Feed::Incomplete | Feed::Progress { .. } | Feed::Aborted { .. } => {}
                Feed::PeerProgress { seq, received } => {
                    let _ = tx.send(RxEvent::Progress { seq, received });
                }
                Feed::Complete { seq, tag, payload } => {
                    let _ = tx.send(RxEvent::Complete { seq, status: ReplyStatus::from_wire(tag), payload });
                }
                Feed::Error { seq, status } => {
                    let _ = tx.send(RxEvent::Error { seq, status });
                }
            }
        })
        .await
        .map_err(|e| {
            format!("Badge does not expose the Charon companion service (is Charon firmware updated?): {e}")
        })?;

        let snapshot = ConnectionSnapshot {
            connected: true,
            address: Some(address.clone()),
            name: Some(resolved_name.clone()),
            mtu: Some(mtu),
        };

        {
            let mut guard = self.link.lock().await;
            *guard = Some(ActiveLink { conn, address, name: resolved_name, mtu, rx_stream });
        }

        let _ = app.emit("ble-state", &snapshot);
        Ok(snapshot)
    }

    pub async fn disconnect(&self, app: AppHandle) -> Result<(), String> {
        let taken = { self.link.lock().await.take() };
        if let Some(link) = taken {
            let _ = link.conn.unsubscribe(COMPANION_TX, Some(COMPANION_SERVICE)).await;
            let _ = link.conn.disconnect().await;
        }
        let _ = app
            .emit("ble-state", ConnectionSnapshot { connected: false, address: None, name: None, mtu: None });
        Ok(())
    }

    /// Sends one companion RPC and waits for its reassembled, CRC-checked reply.
    pub async fn call(
        &self,
        app: Option<&AppHandle>,
        progress_label: Option<&str>,
        op: Op,
        payload: &[u8],
    ) -> Result<Vec<u8>, String> {
        let _rpc_guard = self.rpc_lock.lock().await;
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);

        let mut guard = self.link.lock().await;
        let link = guard.as_mut().ok_or_else(|| "Not connected to a badge".to_string())?;
        if !link.conn.is_connected() {
            *guard = None;
            return Err("Badge disconnected".to_string());
        }

        // Discard any stale replies from timed-out requests.
        while link.rx_stream.try_recv().is_ok() {}

        let att_payload = usize::from(link.mtu).saturating_sub(3).clamp(20, 244);
        let packets = encode_packets(seq, op as u8, payload, att_payload);
        let total = payload.len();
        let last_idx = packets.len().saturating_sub(1);

        let emit_progress = |done: usize| {
            if let (Some(app), Some(label)) = (app, progress_label)
                && total > 0
            {
                let percent = ((done * 100) / total).min(100) as u8;
                let _ = app
                    .emit("sync-progress", SyncProgress { label: label.to_string(), done, total, percent });
            }
        };

        emit_progress(0);

        let mut sent_bytes = 0usize;
        for (i, pkt) in packets.iter().enumerate() {
            let write_type = if i == 0 || i == last_idx || i % WRITE_RESPONSE_STRIDE == 0 {
                WriteType::WithResponse
            } else {
                WriteType::WithoutResponse
            };
            if let Err(e) = link.conn.send_data(COMPANION_RX, Some(COMPANION_SERVICE), pkt, write_type).await
            {
                let _ = link
                    .conn
                    .send_data(
                        COMPANION_RX,
                        Some(COMPANION_SERVICE),
                        &encode_abort(seq),
                        WriteType::WithoutResponse,
                    )
                    .await;
                return Err(format!(
                    "BLE write failed (pair the phone in Settings → Phone on the badge first): {e}"
                ));
            }
            let header = if i == 0 { companion::START_HEADER } else { companion::CONT_HEADER };
            sent_bytes = (sent_bytes + pkt.len().saturating_sub(header)).min(total);
            if total > 4096 && (i % 8 == 0 || i == last_idx) {
                emit_progress(sent_bytes);
            }
            // Drain any progress frames already queued.
            while let Ok(RxEvent::Progress { seq: pseq, received }) = link.rx_stream.try_recv() {
                if pseq == seq {
                    emit_progress(received as usize);
                }
            }
        }

        let timeout = if total > 8192 || matches!(op, Op::GetSchedule | Op::ListReceivedCards) {
            LARGE_RPC_TIMEOUT
        } else {
            DEFAULT_RPC_TIMEOUT
        };

        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err("Timed out waiting for badge response".to_string());
            }
            match tokio::time::timeout(remaining, link.rx_stream.recv()).await {
                Ok(Some(RxEvent::Progress { seq: pseq, received })) if pseq == seq => {
                    emit_progress(received as usize);
                }
                Ok(Some(RxEvent::Complete { seq: rseq, status, payload })) if rseq == seq => {
                    if status == ReplyStatus::Ok {
                        emit_progress(total);
                        return Ok(payload);
                    }
                    return Err(format!("Badge rejected request: {}", status.message()));
                }
                Ok(Some(RxEvent::Error { seq: eseq, status })) if eseq == seq => {
                    return Err(format!("Transfer error: {}", status.message()));
                }
                Ok(Some(_)) => {}
                Ok(None) => return Err("Badge notification stream closed".to_string()),
                Err(_) => return Err("Timed out waiting for badge response".to_string()),
            }
        }
    }
}
