import { useState } from "react";
import {
  api,
  type BadgeInfo,
  type ConnectionSnapshot,
  type ScannedBadge,
  type ZoneOption,
} from "../api";

interface Props {
  connection: ConnectionSnapshot;
  info: BadgeInfo | null;
  zones: ZoneOption[];
  selectedZone: number | null;
  devices: ScannedBadge[];
  scanning: boolean;
  onScan: () => void;
  onStopScan: () => void;
  onConnect: (device: ScannedBadge) => void;
  onDisconnect: () => void;
  onRefresh: () => void;
  onZoneSynced: (zone: number) => void;
  notify: (msg: string, isError?: boolean) => void;
}

function formatDrift(badgeUnix: number | null): string {
  if (badgeUnix === null) return "Clock unset";
  const now = Math.floor(Date.now() / 1000);
  const diff = now - badgeUnix;
  if (Math.abs(diff) <= 2) return "In sync";
  const abs = Math.abs(diff);
  const label =
    abs < 90
      ? `${abs}s`
      : abs < 3600
        ? `${Math.round(abs / 60)}m`
        : `${(abs / 3600).toFixed(1)}h`;
  return diff > 0 ? `${label} behind` : `${label} ahead`;
}

function formatUnix(unix: number | null): string {
  if (unix === null) return "--:--";
  return new Date(unix * 1000).toLocaleString([], {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

function formatUptime(secs: number): string {
  if (secs < 60) return `${secs}s`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m`;
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  return `${h}h ${m}m`;
}

export function BadgeTab({
  connection,
  info,
  zones,
  selectedZone,
  devices,
  scanning,
  onScan,
  onStopScan,
  onConnect,
  onDisconnect,
  onRefresh,
  onZoneSynced,
  notify,
}: Props) {
  const [zonePick, setZonePick] = useState<string>(
    selectedZone !== null ? String(selectedZone) : "",
  );
  const [busy, setBusy] = useState(false);

  const handleSyncTime = async () => {
    setBusy(true);
    try {
      const z = zonePick === "" ? null : Number(zonePick);
      await api.syncTime(z);
      if (z !== null) onZoneSynced(z);
      notify("Badge time synced");
      onRefresh();
    } catch (e) {
      notify(String(e), true);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {!connection.connected ? (
        <section className="card">
          <div className="card-header">
            <h2 className="card-title">Connect to Badge</h2>
            {scanning ? (
              <button className="small" onClick={onStopScan}>
                Stop
              </button>
            ) : (
              <button className="primary small" onClick={onScan}>
                Scan BLE
              </button>
            )}
          </div>

          <div className="notice">
            <strong>First time pairing:</strong> on your badge, open{" "}
            <span className="mono">8 Settings → Phone → Pair new phone</span>, then tap{" "}
            <strong>Scan BLE</strong> and connect. Confirm the 6-digit code on both screens.
            Once paired, reconnecting works whenever badge Bluetooth is awake.
          </div>

          {devices.length === 0 ? (
            <p className="muted" style={{ margin: 0 }}>
              {scanning
                ? "Listening for nearby Charon badges..."
                : "No badges found yet. Wake your badge and tap Scan BLE."}
            </p>
          ) : (
            <div className="list">
              {devices.map((d) => (
                <div className="list-item" key={d.address}>
                  <div className="row-between">
                    <div>
                      <div style={{ fontWeight: 600 }}>{d.name}</div>
                      <div className="muted mono" style={{ fontSize: 12 }}>
                        {d.address}
                        {d.rssi !== null ? ` · ${d.rssi} dBm` : ""}
                      </div>
                    </div>
                    <div className="row">
                      {d.isBonded && <span className="badge-chip ok">Paired</span>}
                      <button className="primary small" onClick={() => onConnect(d)}>
                        Connect
                      </button>
                    </div>
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>
      ) : (
        <>
          <section className="card">
            <div className="card-header">
              <div>
                <h2 className="card-title">{connection.name ?? "Charon Badge"}</h2>
                <div className="muted mono" style={{ fontSize: 12 }}>
                  {connection.address}
                  {connection.mtu ? ` · MTU ${connection.mtu}` : ""}
                  {info ? ` · v${info.firmwareVersion}` : ""}
                </div>
              </div>
              <div className="row">
                <button className="small" onClick={onRefresh}>
                  Refresh
                </button>
                <button className="small danger" onClick={onDisconnect}>
                  Disconnect
                </button>
              </div>
            </div>

            {info && (
              <div className="stat-grid">
                <div className="stat-box">
                  <div className="stat-label">Battery</div>
                  <div className="stat-value">{info.batteryPercent}%</div>
                  <div className="stat-sub">
                    {(info.batteryMv / 1000).toFixed(2)} V · {info.chargeState}
                  </div>
                </div>
                <div className="stat-box">
                  <div className="stat-label">Badge Clock</div>
                  <div className="stat-value" style={{ fontSize: 15 }}>
                    {formatDrift(info.unixTime)}
                  </div>
                  <div className="stat-sub">{formatUnix(info.unixTime)}</div>
                </div>
                <div className="stat-box">
                  <div className="stat-label">Schedule</div>
                  <div className="stat-value">{info.talkCount} talks</div>
                  <div className="stat-sub">
                    {info.scheduleYear > 0 ? `${info.scheduleYear} · ` : ""}
                    {info.starCount} starred
                  </div>
                </div>
                <div className="stat-box">
                  <div className="stat-label">Cards & Alarms</div>
                  <div className="stat-value">{info.receivedCardsCount} cards</div>
                  <div className="stat-sub">
                    {info.alarmCount} alarms · up {formatUptime(info.uptimeSecs)}
                  </div>
                </div>
              </div>
            )}
          </section>

          <section className="card">
            <div className="card-header">
              <h2 className="card-title">Time Sync</h2>
              <span className="muted" style={{ fontSize: 12 }}>
                Phone clock → Badge RTC
              </span>
            </div>
            <div className="field">
              <label>Badge Time Zone (optional)</label>
              <select value={zonePick} onChange={(e) => setZonePick(e.target.value)}>
                <option value="">Keep badge time zone</option>
                {zones.map((z) => (
                  <option key={z.code} value={String(z.code)}>
                    {z.name}
                  </option>
                ))}
              </select>
            </div>
            <button className="primary full" disabled={busy} onClick={handleSyncTime}>
              {busy ? "Syncing..." : "Sync Phone Time Now"}
            </button>
          </section>

          {info && (
            <section className="card">
              <h2 className="card-title">On-Badge Wi-Fi & Source</h2>
              <div className="muted" style={{ fontSize: 13 }}>
                Wi-Fi:{" "}
                <strong style={{ color: "var(--ink)" }}>
                  {info.wifiSsid || "Not configured"}
                </strong>
              </div>
              <div
                className="muted mono"
                style={{ fontSize: 12, wordBreak: "break-all" }}
              >
                {info.sourceUrl}
              </div>
              <div className="muted" style={{ fontSize: 12 }}>
                Configure Wi-Fi and schedule source in the Settings tab.
              </div>
            </section>
          )}
        </>
      )}
    </>
  );
}
