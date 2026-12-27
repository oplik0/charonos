import { useCallback, useEffect, useState } from "react";
import {
  api,
  type BadgeInfo,
  type ConnectionSnapshot,
  type ScannedBadge,
  type Settings,
  type SyncProgress,
  type ZoneOption,
} from "./api";
import { AlarmsTab } from "./components/AlarmsTab";
import { BadgeTab } from "./components/BadgeTab";
import { CardTab } from "./components/CardTab";
import { ScheduleTab } from "./components/ScheduleTab";
import type { FavoritesFile } from "./favorites";
import { SettingsTab } from "./components/SettingsTab";

type Tab = "badge" | "card" | "schedule" | "alarms" | "settings";

function PlutoRimIcon({ connected }: { connected: boolean }) {
  return (
    <svg width="30" height="30" viewBox="0 0 32 32" fill="none" aria-hidden="true">
      <defs>
        <linearGradient id="pluto-dawn" x1="22" y1="2" x2="10" y2="30" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#f9fcff" />
          <stop offset="22%" stopColor="#e1eeff" />
          <stop offset="52%" stopColor="#96b7f4" />
          <stop offset="80%" stopColor="#4d73b4" />
          <stop offset="100%" stopColor="#293f6b" />
        </linearGradient>
        <radialGradient id="pluto-haze" cx="56%" cy="40%" r="54%">
          <stop offset="68%" stopColor="#9abdff" stopOpacity="0" />
          <stop offset="85%" stopColor="#577ecb" stopOpacity={connected ? "0.45" : "0.22"} />
          <stop offset="100%" stopColor="#253d69" stopOpacity="0" />
        </radialGradient>
      </defs>
      <circle cx="16" cy="16" r="15" fill="url(#pluto-haze)" />
      <circle cx="16" cy="16" r="10.5" stroke="url(#pluto-dawn)" strokeWidth="2.1" />
    </svg>
  );
}

export default function App() {
  const [tab, setTab] = useState<Tab>("badge");
  const [favoritesFile, setFavoritesFile] = useState<FavoritesFile | null>(null);
  const [connection, setConnection] = useState<ConnectionSnapshot>({
    connected: false,
    address: null,
    name: null,
    mtu: null,
  });
  const [devices, setDevices] = useState<ScannedBadge[]>([]);
  const [scanning, setScanning] = useState(false);
  const [info, setInfo] = useState<BadgeInfo | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [zones, setZones] = useState<ZoneOption[]>([]);
  const [progress, setProgress] = useState<SyncProgress | null>(null);
  const [toast, setToast] = useState<{ msg: string; error: boolean } | null>(null);

  const notify = useCallback((msg: string, isError = false) => {
    setToast({ msg, error: isError });
  }, []);

  useEffect(() => {
    if (!toast) return;
    const t = setTimeout(() => setToast(null), toast.error ? 5000 : 2800);
    return () => clearTimeout(t);
  }, [toast]);

  const refreshBadge = useCallback(async () => {
    try {
      const [badgeInfo, badgeSettings] = await Promise.all([
        api.getBadgeInfo(),
        api.getSettings(),
      ]);
      setInfo(badgeInfo);
      setSettings(badgeSettings);
    } catch (e) {
      notify(String(e), true);
    }
  }, [notify]);

  useEffect(() => {
    api.listZones().then(setZones).catch(() => {});
    api.bleStatus().then((st) => {
      setConnection(st);
      if (st.connected) refreshBadge();
    });

    const unlisteners: Promise<() => void>[] = [
      api.onBleDevices((list) => setDevices(list)),
      api.onBleState((st) => {
        setConnection(st);
        if (!st.connected) {
          setInfo(null);
          setSettings(null);
        }
      }),
      api.onSyncProgress((p) => {
        setProgress(p.percent >= 100 ? null : p);
      }),
    ];

    return () => {
      unlisteners.forEach((p) => p.then((fn) => fn()));
    };
  }, [refreshBadge]);

  const handleScan = async () => {
    setScanning(true);
    try {
      const found = await api.bleScan(6000);
      setDevices(found);
      if (found.length === 0) {
        notify("No Charon badges found nearby");
      }
    } catch (e) {
      notify(String(e), true);
    } finally {
      setScanning(false);
    }
  };

  const handleStopScan = async () => {
    await api.bleStopScan().catch(() => {});
    setScanning(false);
  };

  const handleConnect = async (device: ScannedBadge) => {
    setScanning(false);
    try {
      const snap = await api.bleConnect(device.address, device.name);
      setConnection(snap);
      notify(`Connected to ${snap.name ?? "Charon"}`);
      await refreshBadge();
    } catch (e) {
      notify(String(e), true);
    }
  };

  const handleDisconnect = async () => {
    await api.bleDisconnect().catch(() => {});
    setInfo(null);
    setSettings(null);
    notify("Disconnected");
  };

  return (
    <div className="app-shell">
      <header className="top-bar">
        <div className="brand">
          <PlutoRimIcon connected={connection.connected} />
          <div>
            <div className="brand-title">Charon</div>
            <div className="brand-sub">
              {connection.connected
                ? connection.name ?? "Badge connected"
                : "CDC Badge Companion"}
            </div>
          </div>
        </div>
        <div className={`status-pill ${connection.connected ? "connected" : ""}`}>
          <span className={`dot ${connection.connected ? "on" : ""}`} />
          {connection.connected
            ? info
              ? `${info.batteryPercent}%`
              : "Connected"
            : "Offline"}
        </div>
      </header>

      {progress && (
        <div className="progress-banner">
          <div className="progress-row">
            <span>{progress.label}</span>
            <span className="mono">{progress.percent}%</span>
          </div>
          <div className="progress-track">
            <div className="progress-fill" style={{ width: `${progress.percent}%` }} />
          </div>
        </div>
      )}

      <main className="main-content">
        {tab === "badge" && (
          <BadgeTab
            connection={connection}
            info={info}
            zones={zones}
            selectedZone={settings?.zone ?? null}
            devices={devices}
            scanning={scanning}
            onScan={handleScan}
            onStopScan={handleStopScan}
            onConnect={handleConnect}
            onDisconnect={handleDisconnect}
            onRefresh={refreshBadge}
            onZoneSynced={(z) => setSettings((s) => (s ? { ...s, zone: z } : s))}
            notify={notify}
          />
        )}

        {tab === "card" && (
          <CardTab
            connected={connection.connected}
            notify={notify}
            onChanged={refreshBadge}
          />
        )}

        {tab === "schedule" && (
          <ScheduleTab
            favoritesFile={favoritesFile}
            onFavoritesFile={setFavoritesFile}
            connected={connection.connected}
            defaultSourceUrl={
              info?.sourceUrl ??
              "https://api.events.ccc.de/congress/{year}/ical/events/"
            }
            defaultLeadMin={settings?.leadMinutes ?? 10}
            notify={notify}
            onChanged={refreshBadge}
          />
        )}

        {tab === "alarms" && (
          <AlarmsTab
            connected={connection.connected}
            notify={notify}
            onChanged={refreshBadge}
          />
        )}

        {tab === "settings" && (
          <SettingsTab
            connected={connection.connected}
            info={info}
            zones={zones}
            settings={settings}
            onSettingsLoaded={setSettings}
            notify={notify}
            onChanged={refreshBadge}
          />
        )}
      </main>

      {toast && <div className={`toast ${toast.error ? "error" : ""}`}>{toast.msg}</div>}

      <nav className="bottom-nav" aria-label="Primary navigation">
        <button
          className={`nav-btn ${tab === "badge" ? "active" : ""}`}
          onClick={() => setTab("badge")}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
            <circle cx="12" cy="12" r="8" />
            <circle cx="12" cy="12" r="2.5" />
          </svg>
          Badge
        </button>

        <button
          className={`nav-btn ${tab === "card" ? "active" : ""}`}
          onClick={() => setTab("card")}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
            <rect x="3" y="5" width="18" height="14" rx="2" />
            <path d="M7 10h4M7 14h6" />
          </svg>
          Card
        </button>

        <button
          className={`nav-btn ${tab === "schedule" ? "active" : ""}`}
          onClick={() => setTab("schedule")}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
            <rect x="3" y="4" width="18" height="17" rx="2" />
            <path d="M8 2v4M16 2v4M3 10h18" />
          </svg>
          Schedule
        </button>

        <button
          className={`nav-btn ${tab === "alarms" ? "active" : ""}`}
          onClick={() => setTab("alarms")}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
            <circle cx="12" cy="13" r="8" />
            <path d="M12 9v4l2.5 2M5 3L2 6M22 6l-3-3" />
          </svg>
          Alarms
        </button>

        <button
          className={`nav-btn ${tab === "settings" ? "active" : ""}`}
          onClick={() => setTab("settings")}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
            <path d="M4 6h16M4 12h16M4 18h16" />
            <circle cx="9" cy="6" r="2" fill="var(--ground)" />
            <circle cx="15" cy="12" r="2" fill="var(--ground)" />
            <circle cx="10" cy="18" r="2" fill="var(--ground)" />
          </svg>
          Settings
        </button>
      </nav>
    </div>
  );
}
