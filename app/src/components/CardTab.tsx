import { useEffect, useState } from "react";
import {
  api,
  downloadTextFile,
  EMPTY_CONTACT,
  type Contact,
  type QrSlot,
  type ReceivedCard,
} from "../api";

interface Props {
  connected: boolean;
  notify: (msg: string, isError?: boolean) => void;
  onChanged: () => void;
}

type SubTab = "own" | "qr" | "received";

const QR_KEYS = [4, 5, 6, 7, 8, 9];

export function CardTab({ connected, notify, onChanged }: Props) {
  const [sub, setSub] = useState<SubTab>("own");
  const [contact, setContact] = useState<Contact>(EMPTY_CONTACT);
  const [rawMode, setRawMode] = useState(false);
  const [rawText, setRawText] = useState("");
  const [saving, setSaving] = useState(false);

  const [qrSlots, setQrSlots] = useState<Record<number, QrSlot>>({});
  const [received, setReceived] = useState<ReceivedCard[]>([]);
  const [filter, setFilter] = useState("");
  const [expandedSlot, setExpandedSlot] = useState<number | null>(null);
  const [loading, setLoading] = useState(false);

  const loadOwn = async () => {
    if (!connected) return;
    setLoading(true);
    try {
      const c = await api.getOwnCard();
      setContact(c);
      setRawText(c.raw);
    } catch (e) {
      notify(String(e), true);
    } finally {
      setLoading(false);
    }
  };

  const loadQr = async () => {
    if (!connected) return;
    setLoading(true);
    try {
      const list = await api.getQrSlots();
      const map: Record<number, QrSlot> = {};
      for (const k of QR_KEYS) {
        map[k] = { slot: k, label: "", text: "" };
      }
      for (const item of list) {
        map[item.slot] = item;
      }
      setQrSlots(map);
    } catch (e) {
      notify(String(e), true);
    } finally {
      setLoading(false);
    }
  };

  const loadReceived = async () => {
    if (!connected) return;
    setLoading(true);
    try {
      const list = await api.listReceivedCards();
      setReceived(list);
    } catch (e) {
      notify(String(e), true);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (!connected) return;
    if (sub === "own") loadOwn();
    if (sub === "qr") loadQr();
    if (sub === "received") loadReceived();
  }, [connected, sub]);

  const setField = (key: keyof Contact, value: string) => {
    setContact((prev) => ({ ...prev, [key]: value }));
  };

  const toggleRawMode = async () => {
    if (!rawMode) {
      try {
        const preview = await api.previewVcard(contact, contact.raw || undefined);
        setRawText(preview.raw);
        setContact(preview);
      } catch {
        // Keep current raw text if card has no display name yet
      }
      setRawMode(true);
    } else {
      if (rawText.trim()) {
        try {
          const parsed = await api.parseRawVcard(rawText);
          setContact(parsed);
        } catch (e) {
          notify(`Invalid vCard: ${e}`, true);
          return;
        }
      }
      setRawMode(false);
    }
  };

  const saveOwnCard = async () => {
    setSaving(true);
    try {
      const saved = rawMode
        ? await api.setOwnCard(null, rawText)
        : await api.setOwnCard(contact, null);
      setContact(saved);
      setRawText(saved.raw);
      notify("Own vCard saved to badge");
      onChanged();
    } catch (e) {
      notify(String(e), true);
    } finally {
      setSaving(false);
    }
  };

  const handleImportOwnFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const text = await file.text();
    try {
      const parsed = await api.parseRawVcard(text);
      setContact(parsed);
      setRawText(parsed.raw);
      notify(`Loaded ${file.name} (${parsed.byteLen} B)`);
    } catch (err) {
      notify(String(err), true);
    }
    e.target.value = "";
  };

  const handleImportReceivedFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const text = await file.text();
    try {
      await api.addReceivedCard(text);
      notify("Added card to badge");
      loadReceived();
      onChanged();
    } catch (err) {
      notify(String(err), true);
    }
    e.target.value = "";
  };

  const saveQrSlot = async (slot: number) => {
    const item = qrSlots[slot];
    if (!item) return;
    try {
      await api.setQrSlot(slot, item.label, item.text);
      notify(
        item.label.trim() || item.text.trim()
          ? `Key ${slot} QR saved`
          : `Key ${slot} QR cleared`,
      );
    } catch (e) {
      notify(String(e), true);
    }
  };

  const deleteReceived = async (slot: number) => {
    try {
      await api.deleteReceivedCard(slot);
      setReceived((prev) => prev.filter((c) => c.slot !== slot));
      notify("Received card deleted");
      onChanged();
    } catch (e) {
      notify(String(e), true);
    }
  };

  const filteredReceived = received.filter((c) => {
    const q = filter.trim().toLowerCase();
    if (!q) return true;
    return (
      c.label.toLowerCase().includes(q) ||
      c.contact.organization.toLowerCase().includes(q) ||
      c.contact.email.toLowerCase().includes(q) ||
      c.contact.raw.toLowerCase().includes(q)
    );
  });

  if (!connected) {
    return (
      <div className="notice">
        Connect to your Charon badge in the <strong>Badge</strong> tab to edit your vCard,
        custom QR codes, and received contacts.
      </div>
    );
  }

  return (
    <>
      <div className="segmented">
        <button className={sub === "own" ? "active" : ""} onClick={() => setSub("own")}>
          My Card
        </button>
        <button className={sub === "qr" ? "active" : ""} onClick={() => setSub("qr")}>
          QR 4–9
        </button>
        <button
          className={sub === "received" ? "active" : ""}
          onClick={() => setSub("received")}
        >
          Received ({received.length})
        </button>
      </div>

      {sub === "own" && (
        <section className="card">
          <div className="card-header">
            <div>
              <h2 className="card-title">Own vCard 4.0</h2>
              <span className="muted mono" style={{ fontSize: 12 }}>
                {contact.byteLen} / {contact.maxLen} bytes
              </span>
            </div>
            <div className="row">
              <button className="small" onClick={toggleRawMode}>
                {rawMode ? "Form" : "Raw .vcf"}
              </button>
              <label className="file-btn small" style={{ minHeight: 34, padding: "6px 10px" }}>
                Import
                <input
                  type="file"
                  accept=".vcf,text/vcard"
                  hidden
                  onChange={handleImportOwnFile}
                />
              </label>
            </div>
          </div>

          {rawMode ? (
            <div className="field">
              <label>Raw vCard 4.0 (max 768 bytes)</label>
              <textarea
                value={rawText}
                onChange={(e) => setRawText(e.target.value)}
                placeholder={"BEGIN:VCARD\nVERSION:4.0\nFN:Your Name\nEND:VCARD"}
              />
            </div>
          ) : (
            <>
              <div className="field">
                <label>Display Name (FN, required)</label>
                <input
                  type="text"
                  value={contact.displayName}
                  onChange={(e) => setField("displayName", e.target.value)}
                  placeholder="Ada Lovelace"
                />
              </div>

              <div className="field-grid">
                <div className="field">
                  <label>Given Name</label>
                  <input
                    type="text"
                    value={contact.givenName}
                    onChange={(e) => setField("givenName", e.target.value)}
                  />
                </div>
                <div className="field">
                  <label>Family Name</label>
                  <input
                    type="text"
                    value={contact.familyName}
                    onChange={(e) => setField("familyName", e.target.value)}
                  />
                </div>
                <div className="field">
                  <label>Organization</label>
                  <input
                    type="text"
                    value={contact.organization}
                    onChange={(e) => setField("organization", e.target.value)}
                  />
                </div>
                <div className="field">
                  <label>Title</label>
                  <input
                    type="text"
                    value={contact.title}
                    onChange={(e) => setField("title", e.target.value)}
                  />
                </div>
                <div className="field">
                  <label>Email</label>
                  <input
                    type="email"
                    value={contact.email}
                    onChange={(e) => setField("email", e.target.value)}
                    placeholder="you@example.org"
                  />
                </div>
                <div className="field">
                  <label>Website (Key 2 QR)</label>
                  <input
                    type="url"
                    value={contact.url}
                    onChange={(e) => setField("url", e.target.value)}
                    placeholder="https://opliko.dev"
                  />
                </div>
                <div className="field">
                  <label>Signal (Key 3 QR)</label>
                  <input
                    type="text"
                    value={contact.signal}
                    onChange={(e) => setField("signal", e.target.value)}
                    placeholder="https://signal.me/#eu/... or +48..."
                  />
                </div>
                <div className="field">
                  <label>Matrix</label>
                  <input
                    type="text"
                    value={contact.matrix}
                    onChange={(e) => setField("matrix", e.target.value)}
                    placeholder="@handle:server.org"
                  />
                </div>
                <div className="field">
                  <label>Telegram</label>
                  <input
                    type="text"
                    value={contact.telegram}
                    onChange={(e) => setField("telegram", e.target.value)}
                    placeholder="username"
                  />
                </div>
                <div className="field">
                  <label>Threema</label>
                  <input
                    type="text"
                    value={contact.threema}
                    onChange={(e) => setField("threema", e.target.value)}
                    placeholder="ABCD1234"
                  />
                </div>
                <div className="field">
                  <label>Mobile</label>
                  <input
                    type="tel"
                    value={contact.mobile}
                    onChange={(e) => setField("mobile", e.target.value)}
                  />
                </div>
                <div className="field">
                  <label>Social Profile URL</label>
                  <input
                    type="url"
                    value={contact.social}
                    onChange={(e) => setField("social", e.target.value)}
                    placeholder="https://mastodon.social/@you"
                  />
                </div>
              </div>

              <div className="field">
                <label>Note</label>
                <input
                  type="text"
                  value={contact.note}
                  onChange={(e) => setField("note", e.target.value)}
                />
              </div>
            </>
          )}

          <div className="row">
            <button
              className="primary"
              style={{ flex: 1 }}
              disabled={saving || loading}
              onClick={saveOwnCard}
            >
              {saving ? "Saving..." : "Save Card to Badge"}
            </button>
            {contact.raw && (
              <button
                onClick={() =>
                  downloadTextFile(`${contact.displayName || "charon-card"}.vcf`, contact.raw)
                }
              >
                Export .vcf
              </button>
            )}
          </div>
        </section>
      )}

      {sub === "qr" && (
        <section className="card">
          <div className="card-header">
            <h2 className="card-title">Custom QR Codes (Keys 4–9)</h2>
            <button className="small" onClick={loadQr}>
              Reload
            </button>
          </div>
          <p className="muted" style={{ margin: 0 }}>
            Keys 1–3 show your contact, website, and Signal. Assign any URL, Fediverse link,
            PGP fingerprint, or text to keys 4–9. Leave both fields blank to clear a key.
          </p>
          <div className="list">
            {QR_KEYS.map((k) => {
              const slot = qrSlots[k] ?? { slot: k, label: "", text: "" };
              return (
                <div className="list-item" key={k}>
                  <div className="row-between">
                    <strong>Key {k}</strong>
                    <button className="small primary" onClick={() => saveQrSlot(k)}>
                      Save
                    </button>
                  </div>
                  <div className="field-grid">
                    <input
                      type="text"
                      placeholder="Label (e.g. Mastodon)"
                      value={slot.label}
                      onChange={(e) =>
                        setQrSlots((prev) => ({
                          ...prev,
                          [k]: { ...slot, label: e.target.value },
                        }))
                      }
                    />
                    <input
                      type="text"
                      placeholder="Payload / URL"
                      value={slot.text}
                      onChange={(e) =>
                        setQrSlots((prev) => ({
                          ...prev,
                          [k]: { ...slot, text: e.target.value },
                        }))
                      }
                    />
                  </div>
                </div>
              );
            })}
          </div>
        </section>
      )}

      {sub === "received" && (
        <section className="card">
          <div className="card-header">
            <h2 className="card-title">Received Cards</h2>
            <div className="row">
              <label className="file-btn small" style={{ minHeight: 34, padding: "6px 10px" }}>
                Add .vcf
                <input
                  type="file"
                  accept=".vcf,text/vcard"
                  hidden
                  onChange={handleImportReceivedFile}
                />
              </label>
              <button className="small" onClick={loadReceived}>
                Pull
              </button>
            </div>
          </div>

          <input
            type="search"
            placeholder="Search received cards..."
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          />

          {filteredReceived.length === 0 ? (
            <p className="muted" style={{ margin: 0 }}>
              {loading ? "Loading cards from badge..." : "No received cards."}
            </p>
          ) : (
            <div className="list">
              {filteredReceived.map((card) => {
                const open = expandedSlot === card.slot;
                return (
                  <div className="list-item" key={card.slot}>
                    <div
                      className="row-between"
                      style={{ cursor: "pointer" }}
                      onClick={() => setExpandedSlot(open ? null : card.slot)}
                    >
                      <div>
                        <div style={{ fontWeight: 600 }}>{card.label}</div>
                        <div className="muted" style={{ fontSize: 12 }}>
                          {[card.contact.organization, card.contact.email, card.contact.url]
                            .filter(Boolean)
                            .join(" · ") || `Slot #${card.slot}`}
                        </div>
                      </div>
                      <span className="badge-chip">#{card.slot}</span>
                    </div>

                    {open && (
                      <>
                        <div className="muted" style={{ fontSize: 13 }}>
                          {card.contact.title && <div>Title: {card.contact.title}</div>}
                          {card.contact.mobile && <div>Mobile: {card.contact.mobile}</div>}
                          {card.contact.signal && <div>Signal: {card.contact.signal}</div>}
                          {card.contact.matrix && <div>Matrix: {card.contact.matrix}</div>}
                          {card.contact.telegram && <div>Telegram: {card.contact.telegram}</div>}
                          {card.contact.social && <div>Social: {card.contact.social}</div>}
                          {card.contact.note && <div>Note: {card.contact.note}</div>}
                        </div>
                        <div className="row">
                          <button
                            className="small primary"
                            onClick={() =>
                              downloadTextFile(`${card.label}.vcf`, card.contact.raw)
                            }
                          >
                            Save to Contacts (.vcf)
                          </button>
                          <button
                            className="small danger"
                            onClick={() => deleteReceived(card.slot)}
                          >
                            Delete
                          </button>
                        </div>
                      </>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}
    </>
  );
}
