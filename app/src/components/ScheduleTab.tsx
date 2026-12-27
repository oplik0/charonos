import { useEffect, useState } from "react";
import {
  api,
  type ScheduleUploadResult,
  type ScheduleView,
  type TalkView,
} from "../api";
import type { FavoritesFile } from "../favorites";
import { MyScheduleImport } from "./MyScheduleImport";

interface Props {
  favoritesFile: FavoritesFile | null;
  onFavoritesFile: (file: FavoritesFile | null) => void;
  connected: boolean;
  defaultSourceUrl: string;
  defaultLeadMin: number;
  notify: (msg: string, isError?: boolean) => void;
  onChanged: () => void;
}

const LEAD_OPTIONS = [0, 5, 10, 15, 20, 30];

export function ScheduleTab({
  favoritesFile,
  onFavoritesFile,
  connected,
  defaultSourceUrl,
  defaultLeadMin,
  notify,
  onChanged,
}: Props) {
  const [sub, setSub] = useState<"browse" | "mine" | "import">(
    favoritesFile || !connected ? "mine" : "browse",
  );
  const [schedule, setSchedule] = useState<ScheduleView | null>(null);
  const [dayIdx, setDayIdx] = useState(0);
  const [queryText, setQueryText] = useState("");
  const [expandedKey, setExpandedKey] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const [url, setUrl] = useState(
    defaultSourceUrl.replace("{year}", String(new Date().getFullYear())),
  );
  const [uploading, setUploading] = useState(false);
  const [lastUpload, setLastUpload] = useState<ScheduleUploadResult | null>(null);

  useEffect(() => {
    if (defaultSourceUrl) {
      setUrl(defaultSourceUrl.replace("{year}", String(new Date().getFullYear())));
    }
  }, [defaultSourceUrl]);

  const loadSchedule = async (forcePull = false) => {
    if (!connected) return;
    setLoading(true);
    try {
      const view = await api.loadBadgeSchedule(forcePull);
      setSchedule(view);
      if (view && dayIdx >= view.days.length) setDayIdx(0);
    } catch (e) {
      notify(String(e), true);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (connected) loadSchedule(false);
    else setSchedule(null);
  }, [connected]);

  const handleUploadUrl = async () => {
    if (!url.trim()) return;
    setUploading(true);
    try {
      const res = await api.uploadScheduleFromUrl(url.trim());
      setLastUpload(res);
      notify(`Uploaded ${res.talkCount} talks (${(res.blobBytes / 1024).toFixed(1)} KB)`);
      onChanged();
      await loadSchedule(false);
    } catch (e) {
      notify(String(e), true);
    } finally {
      setUploading(false);
    }
  };

  const handleUploadFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    setUploading(true);
    try {
      const content = await file.text();
      const res = await api.uploadScheduleFromText(content);
      setLastUpload(res);
      notify(`Uploaded ${res.talkCount} talks from ${file.name}`);
      onChanged();
      await loadSchedule(false);
    } catch (err) {
      notify(String(err), true);
    } finally {
      setUploading(false);
      e.target.value = "";
    }
  };

  const updateStar = async (talk: TalkView, starred: boolean, leadMin: number | null) => {
    try {
      await api.setTalkStar(talk.key, starred, leadMin);
      await loadSchedule(false);
      onChanged();
      notify(
        starred
          ? leadMin !== null
            ? `Starred (${leadMin}m alarm)`
            : "Starred"
          : "Removed star",
      );
    } catch (e) {
      notify(String(e), true);
    }
  };

  const syncFavorites = async (keys: string[], replace: boolean) => {
    setUploading(true);
    try {
      const total = await api.syncMySchedule(keys, replace);
      onFavoritesFile(null);
      setQueryText("");
      notify(`My schedule synced · ${total} starred ${total === 1 ? "talk" : "talks"}`);
    } catch (e) {
      notify(String(e), true);
    } finally {
      await loadSchedule(false);
      onChanged();
      setUploading(false);
    }
  };

  const mine = sub === "mine";
  const talks = (mine
    ? schedule?.days.flatMap((day) => day.talks.filter((talk) => talk.starred))
    : schedule?.days[dayIdx]?.talks) ?? [];
  const q = queryText.trim().toLowerCase();
  const visibleTalks = !q ? talks : talks.filter((t) => {
    return (
      t.title.toLowerCase().includes(q) ||
      t.room.toLowerCase().includes(q) ||
      t.track.toLowerCase().includes(q) ||
      t.description.toLowerCase().includes(q)
    );
  });

  return (
    <>
      <div className="segmented">
        <button className={sub === "browse" ? "active" : ""} disabled={!connected || uploading}
          onClick={() => { setSub("browse"); setQueryText(""); }}>
          Browse
        </button>
        <button className={mine ? "active" : ""} disabled={uploading}
          onClick={() => { setSub("mine"); setQueryText(""); }}>
          My schedule
        </button>
        <button className={sub === "import" ? "active" : ""} disabled={!connected || uploading}
          onClick={() => setSub("import")}>
          Import / Sync
        </button>
      </div>

      {!connected && (
        <div className="notice">
          Connect in the <strong>Badge</strong> tab to see badge favorites or sync your file.
        </div>
      )}

      {mine && (
        <MyScheduleImport
          file={favoritesFile}
          onFile={onFavoritesFile}
          schedule={connected ? schedule : null}
          busy={loading || uploading}
          onSync={syncFavorites}
        />
      )}

      {connected && sub === "import" && (
        <section className="card">
          <h2 className="card-title">Load Conference Schedule</h2>
          <p className="muted" style={{ margin: 0 }}>
            Supports iCal (`.ics`), frab `schedule.json`, and pretalx JSON. Your phone parses
            and packs it into Charon&apos;s compact binary format before sending over BLE.
          </p>

          <div className="field">
            <label>Schedule URL</label>
            <input
              type="url"
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              placeholder="https://api.events.ccc.de/congress/2026/ical/events/"
            />
          </div>

          <div className="row">
            <button
              className="primary"
              style={{ flex: 1 }}
              disabled={uploading}
              onClick={handleUploadUrl}
            >
              {uploading ? "Syncing..." : "Fetch & Push to Badge"}
            </button>
            <label className="file-btn">
              Import File
              <input
                type="file"
                accept=".ics,.ical,.json,text/calendar,application/json"
                hidden
                disabled={uploading}
                onChange={handleUploadFile}
              />
            </label>
          </div>

          {lastUpload && (
            <div className="list-item">
              <div className="row-between">
                <strong>Last upload</strong>
                <span className="badge-chip ok">{lastUpload.talkCount} talks</span>
              </div>
              <div className="muted" style={{ fontSize: 12 }}>
                Packed size: {(lastUpload.blobBytes / 1024).toFixed(1)} KB
                {lastUpload.dropped > 0 ? ` · ${lastUpload.dropped} dropped` : ""}
              </div>
              {lastUpload.changes.length > 0 && (
                <div className="list" style={{ marginTop: 4 }}>
                  {lastUpload.changes.map((c, idx) => (
                    <div key={idx} className="row-between" style={{ fontSize: 13 }}>
                      <span>{c.title}</span>
                      <span
                        className={`badge-chip ${c.kind === "Overlap" ? "warn" : ""}`}
                      >
                        {c.kind}
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}
        </section>
      )}

      {connected && sub !== "import" && (
        <section className="card">
          <div className="card-header">
            <div>
              <h2 className="card-title">
                {mine ? "Badge favorites" : schedule ? `Schedule ${schedule.year}` : "Badge Schedule"}
              </h2>
              {schedule && (
                <div className="muted" style={{ fontSize: 12 }}>
                  {mine
                    ? `${talks.length} starred ${talks.length === 1 ? "talk" : "talks"}`
                    : `${schedule.totalTalks} talks · ${(schedule.blobBytes / 1024).toFixed(1)} KB`}
                </div>
              )}
            </div>
            <div className="row">
              <button className="small" disabled={loading || uploading} onClick={() => loadSchedule(true)}>
                {loading ? "..." : "Pull"}
              </button>
            </div>
          </div>

          {!schedule ? (
            <div className="notice">
              {loading
                ? "Pulling schedule from badge..."
                : "No schedule loaded on the badge yet. Switch to Import / Sync to push one."}
            </div>
          ) : (
            <>
              {!mine && <div className="pill-scroll">
                {schedule.days.map((d) => (
                  <button
                    key={d.index}
                    className={d.index === dayIdx ? "active" : ""}
                    onClick={() => setDayIdx(d.index)}
                  >
                    {d.label}
                  </button>
                ))}
              </div>}

              <input
                type="search"
                placeholder="Filter by title, room, track..."
                value={queryText}
                onChange={(e) => setQueryText(e.target.value)}
              />

              <div className="list">
                {visibleTalks.length === 0 ? (
                  <p className="muted" style={{ margin: 0 }}>
                    {mine && !talks.length
                      ? "No favorites yet. Star talks in Browse or choose a JSON file above."
                      : "No talks match this filter."}
                  </p>
                ) : (
                  visibleTalks.map((talk, index) => {
                    const open = expandedKey === talk.key;
                    return (
                      <div className="list-item" key={talk.key}>
                        {mine && talk.dayLabel !== visibleTalks[index - 1]?.dayLabel && (
                          <strong>{talk.dayLabel}</strong>
                        )}
                        <div className="row-between">
                          <div
                            style={{ flex: 1, cursor: "pointer" }}
                            onClick={() => setExpandedKey(open ? null : talk.key)}
                          >
                            <div className="row" style={{ gap: 6, marginBottom: 2 }}>
                              <span className="mono" style={{ fontSize: 12, color: "var(--ink-dim)" }}>
                                {talk.startLocal}–{talk.endLocal}
                              </span>
                              {talk.room && <span className="badge-chip">{talk.room}</span>}
                              {talk.alarmLeadMin !== null && (
                                <span className="badge-chip ok">
                                  ⏰ {talk.alarmLeadMin}m
                                </span>
                              )}
                              {talk.conflicts.length > 0 && (
                                <span className="badge-chip warn">Overlap</span>
                              )}
                            </div>
                            <div style={{ fontWeight: 600 }}>{talk.title}</div>
                          </div>

                          <button
                            className={`small ${talk.starred ? "primary" : ""}`}
                            onClick={() =>
                              updateStar(
                                talk,
                                !talk.starred,
                                !talk.starred ? defaultLeadMin : null,
                              )
                            }
                            aria-label="Toggle star"
                            disabled={uploading || loading}
                          >
                            {talk.starred ? "★" : "☆"}
                          </button>
                        </div>

                        {open && (
                          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                            {talk.track && (
                              <div className="muted" style={{ fontSize: 12 }}>
                                Track: {talk.track}
                              </div>
                            )}
                            {talk.conflicts.length > 0 && (
                              <div
                                style={{ fontSize: 12, color: "var(--warn)" }}
                              >
                                Overlaps: {talk.conflicts.join(", ")}
                              </div>
                            )}
                            {talk.description && (
                              <p
                                className="muted"
                                style={{ margin: 0, whiteSpace: "pre-wrap", fontSize: 13 }}
                              >
                                {talk.description}
                              </p>
                            )}
                            <div className="row">
                              <span className="muted" style={{ fontSize: 12 }}>
                                Talk alarm:
                              </span>
                              <button
                                className={`small ${talk.starred && talk.alarmLeadMin === null ? "primary" : ""}`}
                                disabled={uploading || loading}
                                onClick={() => updateStar(talk, true, null)}
                              >
                                None
                              </button>
                              {LEAD_OPTIONS.map((m) => (
                                <button
                                  key={m}
                                  className={`small ${talk.alarmLeadMin === m ? "primary" : ""}`}
                                  disabled={uploading || loading}
                                  onClick={() => updateStar(talk, true, m)}
                                >
                                  {m === 0 ? "Start" : `${m}m`}
                                </button>
                              ))}
                            </div>
                          </div>
                        )}
                      </div>
                    );
                  })
                )}
              </div>
            </>
          )}
        </section>
      )}
    </>
  );
}
