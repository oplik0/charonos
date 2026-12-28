import { useEffect, useState } from "react";
import { api, type BadgeInfo, type Settings, type ZoneOption } from "../api";

interface Props {
  connected: boolean;
  info: BadgeInfo | null;
  zones: ZoneOption[];
  settings: Settings | null;
  onSettingsLoaded: (s: Settings) => void;
  notify: (msg: string, isError?: boolean) => void;
  onChanged: () => void;
}

const LIGHT_TIMES = [5, 10, 20, 30, 60, 300, 600, 1800, 3600, 7200];
const IDLE_TIMES = [15, 30, 60, 120, 300, 600];
const LEADS = [0, 5, 10, 15, 20, 30];
const SNOOZES = [1, 3, 5, 10, 15];

const OPTIONAL_FIELDS: { bit: number; label: string }[] = [
  { bit: 1, label: "Organization" },
  { bit: 2, label: "Title" },
  { bit: 3, label: "Email" },
  { bit: 4, label: "Mobile" },
  { bit: 5, label: "Home phone" },
  { bit: 6, label: "Work phone" },
  { bit: 7, label: "Website" },
  { bit: 8, label: "Telegram" },
  { bit: 9, label: "Signal" },
  { bit: 10, label: "Matrix" },
  { bit: 11, label: "Threema" },
  { bit: 12, label: "Social" },
  { bit: 13, label: "Note" },
];

export function SettingsTab({
  connected,
  info,
  zones,
  settings,
  onSettingsLoaded,
  notify,
  onChanged,
}: Props) {
  const [draft, setDraft] = useState<Settings | null>(settings);
  const [saving, setSaving] = useState(false);

  const [ssid, setSsid] = useState(info?.wifiSsid ?? "");
  const [password, setPassword] = useState("");
  const [sourceUrl, setSourceUrl] = useState(info?.sourceUrl ?? "");

  useEffect(() => {
    setDraft(settings);
  }, [settings]);

  useEffect(() => {
    if (info) {
      setSsid(info.wifiSsid);
      setSourceUrl(info.sourceUrl);
    }
  }, [info]);

  const reload = async () => {
    if (!connected) return;
    try {
      const s = await api.getSettings();
      setDraft(s);
      onSettingsLoaded(s);
    } catch (e) {
      notify(String(e), true);
    }
  };

  useEffect(() => {
    if (connected && !draft) reload();
  }, [connected]);

  const saveSettings = async () => {
    if (!draft) return;
    setSaving(true);
    try {
      const saved = await api.saveSettings(draft);
      setDraft(saved);
      onSettingsLoaded(saved);
      notify("Badge settings saved");
      onChanged();
    } catch (e) {
      notify(String(e), true);
    } finally {
      setSaving(false);
    }
  };

  const toggleMaskBit = (field: "qrFields" | "bluetoothFields", bit: number) => {
    if (!draft) return;
    setDraft({ ...draft, [field]: draft[field] ^ (1 << bit) });
  };

  const saveWifi = async () => {
    try {
      await api.setWifi(ssid.trim(), password);
      setPassword("");
      notify(ssid.trim() ? `Wi-Fi "${ssid.trim()}" saved` : "Wi-Fi cleared");
      onChanged();
    } catch (e) {
      notify(String(e), true);
    }
  };

  const saveSource = async () => {
    try {
      const effective = await api.setSourceUrl(sourceUrl.trim());
      setSourceUrl(effective);
      notify("Schedule source URL updated");
      onChanged();
    } catch (e) {
      notify(String(e), true);
    }
  };

  if (!connected) {
    return (
      <div className="notice">
        Connect to your Charon badge in the <strong>Badge</strong> tab to configure badge
        settings, card field filters, Wi-Fi, and schedule source.
      </div>
    );
  }

  return (
    <>
      {draft && (
        <>
          <section className="card">
            <div className="card-header">
              <h2 className="card-title">Display & Light</h2>
              <button className="small" onClick={reload}>
                Reload
              </button>
            </div>

            <div className="field">
              <div className="row-between">
                <label>Frontlight level</label>
                <span className="mono">{draft.light === 0 ? "Off" : draft.light}</span>
              </div>
              <input
                type="range"
                min={0}
                max={10}
                value={draft.light}
                onChange={(e) => setDraft({ ...draft, light: Number(e.target.value) })}
              />
            </div>

            <div className="field-grid">
              <div className="field">
                <label>Light stays on</label>
                <select
                  value={draft.lightSeconds}
                  onChange={(e) =>
                    setDraft({ ...draft, lightSeconds: Number(e.target.value) })
                  }
                >
                  {LIGHT_TIMES.map((s) => (
                    <option key={s} value={s}>
                      {s < 60 ? `${s} s` : `${s / 60} min`}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label>E-paper ground</label>
                <select
                  value={draft.blackGround ? "black" : "white"}
                  onChange={(e) =>
                    setDraft({ ...draft, blackGround: e.target.value === "black" })
                  }
                >
                  <option value="black">Black</option>
                  <option value="white">White</option>
                </select>
              </div>
              <div className="field">
                <label>Idle screen</label>
                <select
                  value={draft.idle}
                  onChange={(e) => setDraft({ ...draft, idle: Number(e.target.value) })}
                >
                  <option value={0}>Name</option>
                  <option value={1}>Clock</option>
                  <option value={2}>Card</option>
                </select>
              </div>
              <div className="field">
                <label>Idle after</label>
                <select
                  value={draft.idleSeconds}
                  onChange={(e) =>
                    setDraft({ ...draft, idleSeconds: Number(e.target.value) })
                  }
                >
                  {IDLE_TIMES.map((s) => (
                    <option key={s} value={s}>
                      {s < 60 ? `${s} s` : `${s / 60} min`}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          </section>

          <section className="card">
            <h2 className="card-title">Radio, Time & Alarms</h2>
            <div className="field-grid">
              <div className="field">
                <label>Bluetooth policy</label>
                <select
                  value={draft.bluetooth}
                  onChange={(e) =>
                    setDraft({ ...draft, bluetooth: Number(e.target.value) })
                  }
                >
                  <option value={0}>Off</option>
                  <option value={1}>Card screens</option>
                  <option value={2}>While awake</option>
                </select>
              </div>
              <div className="field">
                <label>Time zone</label>
                <select
                  value={draft.zone}
                  onChange={(e) => setDraft({ ...draft, zone: Number(e.target.value) })}
                >
                  {zones.map((z) => (
                    <option key={z.code} value={z.code}>
                      {z.name}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label>Clock format</label>
                <select
                  value={draft.use24h ? "24" : "12"}
                  onChange={(e) => setDraft({ ...draft, use24h: e.target.value === "24" })}
                >
                  <option value="24">24 hours</option>
                  <option value="12">12 hours</option>
                </select>
              </div>
              <div className="field">
                <label>Default talk alarm</label>
                <select
                  value={draft.leadMinutes}
                  onChange={(e) =>
                    setDraft({ ...draft, leadMinutes: Number(e.target.value) })
                  }
                >
                  {LEADS.map((m) => (
                    <option key={m} value={m}>
                      {m === 0 ? "At start" : `${m} min before`}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label>Snooze</label>
                <select
                  value={draft.snoozeMinutes}
                  onChange={(e) =>
                    setDraft({ ...draft, snoozeMinutes: Number(e.target.value) })
                  }
                >
                  {SNOOZES.map((m) => (
                    <option key={m} value={m}>
                      {m} min
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label>Alarm blink level ({draft.blink})</label>
                <input
                  type="range"
                  min={1}
                  max={10}
                  value={draft.blink}
                  onChange={(e) => setDraft({ ...draft, blink: Number(e.target.value) })}
                />
              </div>
            </div>
          </section>

          <section className="card">
            <h2 className="card-title">Card Field Visibility</h2>
            <p className="muted" style={{ margin: 0 }}>
              Name is always included. Keeping the QR card minimal produces a faster-scanning
              code on the 296×128 panel.
            </p>
            <div className="field-matrix">
              <div className="matrix-row matrix-head">
                <span>Field</span>
                <span style={{ textAlign: "center" }}>QR</span>
                <span style={{ textAlign: "center" }}>Bluetooth</span>
              </div>
              {OPTIONAL_FIELDS.map((f) => (
                <div className="matrix-row" key={f.bit}>
                  <span>{f.label}</span>
                  <div className="matrix-cell">
                    <input
                      type="checkbox"
                      checked={(draft.qrFields & (1 << f.bit)) !== 0}
                      onChange={() => toggleMaskBit("qrFields", f.bit)}
                    />
                  </div>
                  <div className="matrix-cell">
                    <input
                      type="checkbox"
                      checked={(draft.bluetoothFields & (1 << f.bit)) !== 0}
                      onChange={() => toggleMaskBit("bluetoothFields", f.bit)}
                    />
                  </div>
                </div>
              ))}
            </div>
            <button className="primary full" disabled={saving} onClick={saveSettings}>
              {saving ? "Saving..." : "Save Settings to Badge"}
            </button>
          </section>
        </>
      )}

      <section className="card">
        <h2 className="card-title">On-Badge Wi-Fi</h2>
        <div className="field-grid">
          <div className="field">
            <label>SSID (leave empty to clear)</label>
            <input
              type="text"
              maxLength={32}
              value={ssid}
              onChange={(e) => setSsid(e.target.value)}
              placeholder="Congress Wi-Fi"
            />
          </div>
          <div className="field">
            <label>Password</label>
            <input
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              placeholder="Empty for open network"
            />
          </div>
        </div>
        <button onClick={saveWifi}>Save Wi-Fi Credentials</button>
      </section>

      <section className="card">
        <h2 className="card-title">On-Badge Schedule Source</h2>
        <div className="field">
          <label>HTTPS URL (supports {"{year}"}; leave empty to reset default)</label>
          <input
            type="url"
            value={sourceUrl}
            onChange={(e) => setSourceUrl(e.target.value)}
          />
        </div>
        <button onClick={saveSource}>Save Source URL</button>
      </section>
    </>
  );
}
