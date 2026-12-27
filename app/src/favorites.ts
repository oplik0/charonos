import type { ScheduleView, TalkView } from "./api";

interface Lecture {
  id: string;
  title: string;
  start: number | null;
  room: string;
}

export interface FavoritesFile {
  name: string;
  lectures: Lecture[];
}

// EventFahrplan's Chaosflix export contains favorites, not a conference feed.
export function parseFavorites(text: string): Lecture[] {
  const data = JSON.parse(text);
  if (!Array.isArray(data?.lectures) || !data.lectures.length) {
    throw new Error("Choose a Chaosflix JSON export with at least one lecture.");
  }
  return data.lectures.map((entry: unknown, index: number) => {
    const invalid = `Invalid lecture ${index + 1} in Chaosflix export.`;
    if (!entry || typeof entry !== "object") throw new Error(invalid);
    const { lecture_id, title, starts_at, room } = entry as Record<string, unknown>;
    const id = typeof lecture_id === "string" ? lecture_id.trim() :
      Number.isSafeInteger(lecture_id) ? String(lecture_id) : "";
    if (!id || (title != null && typeof title !== "string") || (room != null && typeof room !== "string")) {
      throw new Error(invalid);
    }
    let start = null;
    if (starts_at != null) {
      if (typeof starts_at !== "string" || !/(Z|[+-]\d\d:?\d\d)$/i.test(starts_at)) throw new Error(invalid);
      start = Math.floor(Date.parse(starts_at) / 1000);
      if (!Number.isFinite(start)) throw new Error(invalid);
    }
    return { id, title: title?.trim() ?? "", start, room: room?.trim() ?? "" };
  });
}

function normalized(text: string) {
  return text.trim().replace(/\s+/g, " ").toLowerCase();
}

function sameTitle(talk: TalkView, title: string) {
  const stored = normalized(talk.title);
  if (stored === title) return true;
  // The badge cuts titles at the last UTF-8 boundary within TITLE_MAX (120 bytes).
  if (!title.startsWith(stored)) return false;
  const next = title.codePointAt(stored.length)!;
  return new TextEncoder().encode(talk.title + String.fromCodePoint(next)).length > 120;
}

export function matchFavorites(lectures: Lecture[], schedule: ScheduleView) {
  const byUid = new Map<string, TalkView>();
  const byStart = new Map<number, TalkView[]>();
  for (const day of schedule.days) {
    for (const talk of day.talks) {
      if (talk.uid) byUid.set(talk.uid, talk);
      const slot = byStart.get(talk.start);
      if (slot) slot.push(talk);
      else byStart.set(talk.start, [talk]);
    }
  }

  const matches = new Map<string, TalkView>();
  const missing: string[] = [];
  for (const lecture of lectures) {
    let talk = byUid.get(lecture.id);
    // Congress iCal uses GUIDs, while lecture_id can be a different session ID.
    if (!talk && lecture.title && lecture.start !== null) {
      const title = normalized(lecture.title);
      let candidates = byStart.get(lecture.start)?.filter((t) => sameTitle(t, title)) ?? [];
      if (candidates.length > 1 && lecture.room) {
        const room = normalized(lecture.room);
        candidates = candidates.filter((t) => normalized(t.room) === room);
      }
      if (candidates.length === 1) talk = candidates[0];
    }
    if (talk) matches.set(talk.key, talk);
    else missing.push(lecture.title || lecture.id);
  }
  return { matches, missing };
}
