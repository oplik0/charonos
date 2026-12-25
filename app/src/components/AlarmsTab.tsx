import { useEffect, useState } from "react";
import { api, type Alarm } from "../api";

interface Props {
  connected: boolean;
  notify: (msg: string, isError?: boolean) => void;
  onChanged: () => void;
}

const WEEKDAYS: { bit: number; label: string }[] = [
  { bit: 1, label: "Mo" },
  { bit: 2, label: "Tu" },
  { bit: 3, label: "We" },
  { bit: 4, label: "Th" },
  { bit: 5, label: "Fr" },
  { bit: 6, label: "Sa" },
  { bit: 0, label: "Su" },
];

export function AlarmsTab({ connected, notify, onChanged }: Props) {
  const [alarms, setAlarms] = useState<Alarm[]>([]);
  const [loading, setLoading] = useState(false);

  const [editingId, setEditingId] = useState<number | null>(null);
  const [time, setTime] = useState("09:00");
  const [label, setLabel] = useState("");
  const [repeatMask, setRepeatMask] = useState(0);

  const loadAlarms = async () => {
    if (!connected) return;
    setLoading(true);
    try {
      setAlarms(await api.listAlarms());
    } catch (e) {
      notify(String(e), true);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (connected) loadAlarms();
  }, [connected]);

  const toggleDay = (bit: number) => {
    setRepeatMask((m) => m ^ (1 << bit));
  };

  const resetForm = () => {
    setEditingId(null);
    setTime("09:00");
    setLabel("");
    setRepeatMask(0);
  };

  const startEdit = (a: Alarm) => {
    setEditingId(a.id);
    setTime(`${String(a.hour).padStart(2, "0")}:${String(a.minute).padStart(2, "0")}`);
    setLabel(a.label);
    setRepeatMask(a.repeatMask);
  };

  const submitAlarm = async () => {
    const [hStr, mStr] = time.split(":");
    const hour = Number(hStr);
    const minute = Number(mStr);
    if (Number.isNaN(hour) || Number.isNaN(minute)) return;

    try {
      if (editingId !== null) {
        await api.editAlarm(editingId, hour, minute, repeatMask, label.trim());
        notify("Alarm updated");
      } else {
        await api.addAlarm(hour, minute, repeatMask, label.trim() || "Alarm");
        notify("Alarm added");
      }
      resetForm();
      await loadAlarms();
      onChanged();
    } catch (e) {
      notify(String(e), true);
    }
  };

  const toggleEnabled = async (a: Alarm) => {
    try {
      await api.setAlarmEnabled(a.id, !a.enabled);
      await loadAlarms();
    } catch (e) {
      notify(String(e), true);
    }
  };

  const removeAlarm = async (id: number) => {
    try {
      await api.deleteAlarm(id);
      await loadAlarms();
      onChanged();
      notify("Alarm deleted");
    } catch (e) {
      notify(String(e), true);
    }
  };

  const clearAll = async () => {
    try {
      const count = await api.clearAlarms();
      await loadAlarms();
      onChanged();
      notify(`Cleared ${count} alarms`);
    } catch (e) {
      notify(String(e), true);
    }
  };

  if (!connected) {
    return (
      <div className="notice">
        Connect to your Charon badge in the <strong>Badge</strong> tab to manage alarms.
      </div>
    );
  }

  return (
    <>
      <section className="card">
        <div className="card-header">
          <h2 className="card-title">{editingId !== null ? "Edit Alarm" : "New Alarm"}</h2>
          {editingId !== null && (
            <button className="small" onClick={resetForm}>
              Cancel
            </button>
          )}
        </div>

        <div className="field-grid">
          <div className="field">
            <label>Time (badge zone)</label>
            <input type="time" value={time} onChange={(e) => setTime(e.target.value)} />
          </div>
          <div className="field">
            <label>Label (max 32 chars)</label>
            <input
              type="text"
              maxLength={32}
              value={label}
              onChange={(e) => setLabel(e.target.value)}
              placeholder="Wake up"
            />
          </div>
        </div>

        <div className="field">
          <label>Repeat</label>
          <div className="row">
            <button
              className={`small ${repeatMask === 0 ? "primary" : ""}`}
              onClick={() => setRepeatMask(0)}
            >
              Once
            </button>
            <button
              className={`small ${repeatMask === 0x7f ? "primary" : ""}`}
              onClick={() => setRepeatMask(0x7f)}
            >
              Daily
            </button>
            <button
              className={`small ${repeatMask === 0x3e ? "primary" : ""}`}
              onClick={() => setRepeatMask(0x3e)}
            >
              Weekdays
            </button>
            <button
              className={`small ${repeatMask === 0x41 ? "primary" : ""}`}
              onClick={() => setRepeatMask(0x41)}
            >
              Weekend
            </button>
          </div>
          <div className="day-chips" style={{ marginTop: 4 }}>
            {WEEKDAYS.map((d) => {
              const on = (repeatMask & (1 << d.bit)) !== 0;
              return (
                <button
                  key={d.bit}
                  className={on ? "active" : ""}
                  onClick={() => toggleDay(d.bit)}
                >
                  {d.label}
                </button>
              );
            })}
          </div>
        </div>

        <button className="primary full" onClick={submitAlarm}>
          {editingId !== null ? "Save Alarm" : "Add Alarm"}
        </button>
      </section>

      <section className="card">
        <div className="card-header">
          <h2 className="card-title">Badge Alarms ({alarms.length})</h2>
          <div className="row">
            <button className="small" disabled={loading} onClick={loadAlarms}>
              Refresh
            </button>
            {alarms.length > 0 && (
              <button className="small danger" onClick={clearAll}>
                Clear all
              </button>
            )}
          </div>
        </div>

        {alarms.length === 0 ? (
          <p className="muted" style={{ margin: 0 }}>
            {loading ? "Loading alarms..." : "No alarms set on the badge."}
          </p>
        ) : (
          <div className="list">
            {alarms.map((a) => (
              <div className="list-item" key={a.id}>
                <div className="row-between">
                  <div>
                    <div className="row" style={{ gap: 6 }}>
                      <span className="mono" style={{ fontSize: 18, fontWeight: 600 }}>
                        {String(a.hour).padStart(2, "0")}:{String(a.minute).padStart(2, "0")}
                      </span>
                      <span className="badge-chip">
                        {a.isTalk ? `Talk (${a.travelMin ?? 0}m)` : a.repeatLabel}
                      </span>
                    </div>
                    <div className="muted" style={{ fontSize: 13 }}>
                      {a.label || "Alarm"}
                    </div>
                  </div>
                  <div className="row">
                    <button
                      className={`small ${a.enabled ? "primary" : ""}`}
                      onClick={() => toggleEnabled(a)}
                    >
                      {a.enabled ? "On" : "Off"}
                    </button>
                    {!a.isTalk && (
                      <button className="small" onClick={() => startEdit(a)}>
                        Edit
                      </button>
                    )}
                    <button className="small danger" onClick={() => removeAlarm(a.id)}>
                      ×
                    </button>
                  </div>
                </div>
              </div>
            ))}
          </div>
        )}
      </section>
    </>
  );
}
