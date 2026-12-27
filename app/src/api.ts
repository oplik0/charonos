import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface ScannedBadge {
  address: string;
  name: string;
  rssi: number | null;
  isBonded: boolean;
  isConnected: boolean;
}

export interface ConnectionSnapshot {
  connected: boolean;
  address: string | null;
  name: string | null;
  mtu: number | null;
}

export interface SyncProgress {
  label: string;
  done: number;
  total: number;
  percent: number;
}

export interface BadgeInfo {
  protoVersion: number;
  firmwareVersion: string;
  batteryMv: number;
  batteryPercent: number;
  chargeState: string;
  usbConnected: boolean;
  unixTime: number | null;
  uptimeSecs: number;
  talkCount: number;
  scheduleYear: number;
  starCount: number;
  alarmCount: number;
  receivedCardsCount: number;
  wifiSsid: string;
  sourceUrl: string;
}

export interface Settings {
  light: number;
  lightSeconds: number;
  bluetooth: number;
  leadMinutes: number;
  snoozeMinutes: number;
  blink: number;
  zone: number;
  use24h: boolean;
  idle: number;
  idleSeconds: number;
  blackGround: boolean;
  qrFields: number;
  bluetoothFields: number;
}

export interface Contact {
  familyName: string;
  givenName: string;
  displayName: string;
  organization: string;
  title: string;
  email: string;
  mobile: string;
  homePhone: string;
  workPhone: string;
  url: string;
  telegram: string;
  signal: string;
  matrix: string;
  threema: string;
  social: string;
  note: string;
  raw: string;
  byteLen: number;
  maxLen: number;
}

export interface QrSlot {
  slot: number;
  label: string;
  text: string;
}

export interface ReceivedCard {
  slot: number;
  receivedAt: number;
  label: string;
  contact: Contact;
}

export interface TalkView {
  index: number;
  key: string;
  uid: string;
  title: string;
  room: string;
  track: string;
  description: string;
  start: number;
  end: number;
  startLocal: string;
  endLocal: string;
  dayLabel: string;
  starred: boolean;
  alarmLeadMin: number | null;
  conflicts: string[];
}

export interface DayView {
  index: number;
  label: string;
  talks: TalkView[];
}

export interface ScheduleView {
  year: number;
  totalTalks: number;
  dropped: number;
  blobBytes: number;
  days: DayView[];
}

export interface ScheduleUploadResult {
  talkCount: number;
  dropped: number;
  blobBytes: number;
  changes: { kind: string; title: string }[];
}

export interface Alarm {
  id: number;
  label: string;
  hour: number;
  minute: number;
  repeatMask: number;
  repeatLabel: string;
  enabled: boolean;
  isTalk: boolean;
  talkKey: string | null;
  travelMin: number | null;
  nextUnix: number | null;
}

export interface ZoneOption {
  code: number;
  name: string;
}

export const EMPTY_CONTACT: Contact = {
  familyName: "",
  givenName: "",
  displayName: "",
  organization: "",
  title: "",
  email: "",
  mobile: "",
  homePhone: "",
  workPhone: "",
  url: "",
  telegram: "",
  signal: "",
  matrix: "",
  threema: "",
  social: "",
  note: "",
  raw: "",
  byteLen: 0,
  maxLen: 768,
};

export const api = {
  bleStatus: () => invoke<ConnectionSnapshot>("ble_status"),
  bleScan: (durationMs = 6000) => invoke<ScannedBadge[]>("ble_scan", { durationMs }),
  bleStopScan: () => invoke<void>("ble_stop_scan"),
  bleConnect: (address: string, name?: string) =>
    invoke<ConnectionSnapshot>("ble_connect", { address, name: name ?? null }),
  bleDisconnect: () => invoke<void>("ble_disconnect"),

  listZones: () => invoke<ZoneOption[]>("list_zones"),
  getBadgeInfo: () => invoke<BadgeInfo>("get_badge_info"),
  syncTime: (zone?: number | null) =>
    invoke<number>("sync_time", { unixTime: null, zone: zone ?? null }),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<Settings>("save_settings", { settings }),
  setWifi: (ssid: string, password: string) => invoke<void>("set_wifi", { ssid, password }),
  setSourceUrl: (url: string) => invoke<string>("set_source_url", { url }),

  previewVcard: (contact: Contact, preserveRaw?: string) =>
    invoke<Contact>("preview_vcard", { contact, preserveRaw: preserveRaw ?? null }),
  parseRawVcard: (raw: string) => invoke<Contact>("parse_raw_vcard", { raw }),
  getOwnCard: () => invoke<Contact>("get_own_card"),
  setOwnCard: (contact: Contact | null, rawOverride?: string | null) =>
    invoke<Contact>("set_own_card", { contact, rawOverride: rawOverride ?? null }),
  getQrSlots: () => invoke<QrSlot[]>("get_qr_slots"),
  setQrSlot: (slot: number, label: string, text: string) =>
    invoke<void>("set_qr_slot", { slot, label, text }),
  listReceivedCards: () => invoke<ReceivedCard[]>("list_received_cards"),
  deleteReceivedCard: (slot: number) => invoke<void>("delete_received_card", { slot }),
  addReceivedCard: (rawVcard: string) => invoke<number>("add_received_card", { rawVcard }),

  uploadScheduleFromUrl: (url: string) =>
    invoke<ScheduleUploadResult>("upload_schedule_from_url", { url }),
  uploadScheduleFromText: (content: string) =>
    invoke<ScheduleUploadResult>("upload_schedule_from_text", { content }),
  loadBadgeSchedule: (forcePull = false) =>
    invoke<ScheduleView | null>("load_badge_schedule", { forcePull }),
  setTalkStar: (eventKey: string, starred: boolean, leadMin: number | null) =>
    invoke<void>("set_talk_star", { eventKey, starred, leadMin }),
  syncMySchedule: (keys: string[], replace: boolean) =>
    invoke<number>("sync_my_schedule", { keys, replace }),

  listAlarms: () => invoke<Alarm[]>("list_alarms"),
  addAlarm: (hour: number, minute: number, repeatMask: number, label: string) =>
    invoke<number>("add_alarm", { hour, minute, repeatMask, label }),
  editAlarm: (id: number, hour: number, minute: number, repeatMask: number, label: string) =>
    invoke<void>("edit_alarm", { id, hour, minute, repeatMask, label }),
  setAlarmEnabled: (id: number, enabled: boolean) =>
    invoke<void>("set_alarm_enabled", { id, enabled }),
  deleteAlarm: (id: number) => invoke<void>("delete_alarm", { id }),
  clearAlarms: () => invoke<number>("clear_alarms"),

  onBleDevices: (cb: (devices: ScannedBadge[]) => void): Promise<UnlistenFn> =>
    listen<ScannedBadge[]>("ble-devices", (e) => cb(e.payload)),
  onBleState: (cb: (state: ConnectionSnapshot) => void): Promise<UnlistenFn> =>
    listen<ConnectionSnapshot>("ble-state", (e) => cb(e.payload)),
  onSyncProgress: (cb: (progress: SyncProgress) => void): Promise<UnlistenFn> =>
    listen<SyncProgress>("sync-progress", (e) => cb(e.payload)),
};

export function downloadTextFile(filename: string, content: string, mime = "text/vcard;charset=utf-8") {
  const blob = new Blob([content], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
