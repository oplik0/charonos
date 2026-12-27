import { useMemo, useState } from "react";
import type { ScheduleView } from "../api";
import { matchFavorites, parseFavorites, type FavoritesFile } from "../favorites";

interface Props {
  file: FavoritesFile | null;
  onFile: (file: FavoritesFile | null) => void;
  schedule: ScheduleView | null;
  busy: boolean;
  onSync: (keys: string[], replace: boolean) => void;
}

export function MyScheduleImport({ file, onFile, schedule, busy, onSync }: Props) {
  const [replace, setReplace] = useState(false);
  const [error, setError] = useState("");
  const [reading, setReading] = useState(false);
  const offline = useMemo(() => {
    if (!file || schedule) return null;
    const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
    const time = new Intl.DateTimeFormat(undefined, { timeStyle: "short" });
    return [...file.lectures]
      .sort((a, b) => (a.start ?? Infinity) - (b.start ?? Infinity))
      .map(({ id, title, room, start }) => ({
        title: title || id,
        room,
        day: start === null ? "Time unknown" : date.format(start * 1000),
        time: start === null ? "" : time.format(start * 1000),
      }));
  }, [file, schedule]);
  const preview = useMemo(
    () => file && schedule && matchFavorites(file.lectures, schedule),
    [file, schedule],
  );

  const chooseFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const selected = e.target.files?.[0];
    if (!selected) return;
    e.target.value = "";
    onFile(null);
    setError("");
    setReplace(false);
    setReading(true);
    try {
      onFile({ name: selected.name, lectures: parseFavorites(await selected.text()) });
    } catch (err) {
      setError(err instanceof SyntaxError ? "This file is not valid JSON." : String(err));
    } finally {
      setReading(false);
    }
  };

  return (
    <section className="card">
      <h2 className="card-title">My schedule</h2>
      <p className="muted" style={{ margin: 0 }}>
        Export your favorites from 40C3 Schedule as Chaosflix JSON. Importing changes your
        stars across all days, not the conference timetable.
      </p>
      <div className="row">
        <label className="file-btn">
          {reading ? "Reading…" : file ? "Choose another file" : "Choose JSON file"}
          <input type="file" accept=".json,application/json" hidden disabled={busy || reading} onChange={chooseFile} />
        </label>
        {file && <button disabled={busy} onClick={() => onFile(null)}>Cancel</button>}
      </div>
      {error && <div role="alert" style={{ color: "var(--danger)" }}>{error}</div>}
      {file && (
        <div style={{ overflowWrap: "anywhere" }}>
          <strong>{file.name}</strong> · {file.lectures.length} in file
        </div>
      )}
      {offline && (
        <div className="list">
          {offline.map((talk, i) => (
            <div className="list-item" key={i}>
              {talk.day !== offline[i - 1]?.day && <strong>{talk.day}</strong>}
              <div className="row">
                <span className="mono">{talk.time}</span>
                {talk.room && <span className="badge-chip">{talk.room}</span>}
              </div>
              {talk.title}
            </div>
          ))}
        </div>
      )}
      {preview && (
        <>
          <details>
            <summary>Matched talks: {preview.matches.size}</summary>
            <div className="list">
              {Array.from(preview.matches.values(), (talk) => (
                <div className="list-item" key={talk.key}>
                  <span className="muted">{talk.dayLabel} · {talk.startLocal}</span>
                  {talk.title}
                </div>
              ))}
            </div>
          </details>
          {preview.missing.length > 0 && (
            <details className="notice" open>
              <summary>{preview.missing.length} not matched, will be skipped</summary>
              <p>Check that the badge has the latest conference schedule.</p>
              <ul>{preview.missing.map((title, i) => <li key={i}>{title}</li>)}</ul>
            </details>
          )}
          {preview.matches.size > 0 && (
            <>
              <select aria-label="Import mode" disabled={busy} value={replace ? "replace" : "add"}
                onChange={(e) => setReplace(e.target.value === "replace")}>
                <option value="add">Add to my schedule</option>
                <option value="replace">Replace my schedule</option>
              </select>
              {replace && (
                <div className="notice">
                  Only matched talks will remain. All other stars and their talk alarms will be removed,
                  including on days missing from this file.
                </div>
              )}
              <button className={replace ? "danger" : "primary"} disabled={busy}
                onClick={() => onSync([...preview.matches.keys()], replace)}>
                {busy ? "Syncing…" : replace ? "Replace my schedule on badge" : "Add to my schedule on badge"}
              </button>
            </>
          )}
        </>
      )}
    </section>
  );
}
