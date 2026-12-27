import assert from "node:assert/strict";
import test from "node:test";
import { matchFavorites, parseFavorites } from "../src/favorites.ts";

const opening = {
  lecture_id: "2576", title: "40C3: Opening Ceremony", day: 1, room: "access",
  starts_at: "2026-12-27T10:00:00Z", recorded: true,
};
const first = {
  uid: "67fc59ed-a487-5e7c-97bf-1a508a460e10", key: "14721126659743329049",
  title: opening.title, start: Date.parse(opening.starts_at) / 1000, room: opening.room,
};
const second = { ...first, uid: "next", key: "2", start: first.start + 86400 };
const schedule = { days: [{ talks: [first] }, { talks: [second] }] };

test("matches the same local start across offsets, keeps full keys and deduplicates all days", () => {
  const lectures = parseFavorites(JSON.stringify({ lectures: [
    opening,
    { ...opening, lecture_id: 2576, starts_at: "2026-12-27T11:00:00+01:00" },
    { ...opening, lecture_id: second.uid, title: "Old title" },
    { ...opening, lecture_id: "unknown", title: "Missing" },
  ] }));
  const { matches, missing } = matchFavorites(lectures, schedule);
  assert.deepEqual([...matches.keys()], [first.key, second.key]);
  assert.deepEqual(missing, ["Missing"]);
});

test("room breaks ties but an ambiguous or wrong-day title is not a match", () => {
  const other = { ...first, uid: "other", key: "3", room: "fork" };
  const lectures = parseFavorites(JSON.stringify({ lectures: [
    { ...opening, room: null }, { ...opening, room: "Fork" },
    { ...opening, starts_at: "2026-12-29T10:00:00Z" },
  ] }));
  const { matches, missing } = matchFavorites(lectures, { days: [{ talks: [first, other] }] });
  assert.deepEqual([...matches.keys()], [other.key]);
  assert.deepEqual(missing, [opening.title, opening.title]);
});

test("matches a title clipped at a UTF-8 boundary without accepting arbitrary prefixes", () => {
  const title = "a".repeat(119);
  const lectures = parseFavorites(JSON.stringify({ lectures: [
    { ...opening, title: title + "ö" }, { ...opening, title: opening.title + " extra" },
  ] }));
  const { matches, missing } = matchFavorites(lectures, { days: [{ talks: [{ ...first, title }, first] }] });
  assert.deepEqual([...matches.keys()], [first.key]);
  assert.deepEqual(missing, [opening.title + " extra"]);
});

test("malformed, empty and non-favorites files cannot clear stars", () => {
  for (const data of [{ schedule: {} }, { lectures: [] }, { lectures: [opening, {}] },
    { lectures: [{ ...opening, starts_at: "not a date" }] }]) {
    assert.throws(() => parseFavorites(JSON.stringify(data)), /Chaosflix/);
  }
});
