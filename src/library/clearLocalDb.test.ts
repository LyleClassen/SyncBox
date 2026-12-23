import { expect, test } from "bun:test";
import {
  CLEARED,
  clearBlockedReason,
  clearDescription,
  KEPT,
} from "./clearLocalDb";

test("the dialog lists everything deleted and kept", () => {
  const text = clearDescription();
  for (const item of [...CLEARED, ...KEPT]) expect(text).toContain(item);
  expect(text).toContain("Rekordbox Library isn't changed");
  expect(text).toContain("a Sync runs");
});

test("the dialog says what goes before what stays", () => {
  const text = clearDescription();
  expect(text.indexOf("Deletes")).toBeLessThan(text.indexOf("Keeps"));
  expect(text).toContain(
    "Deletes Tracks, Playlists and Cues copied from Rekordbox; Analysis Results",
  );
  expect(text).toContain(
    "; and Reference Lookup matches and Reference Values.",
  );
});

test("it can't run during a Sync or another clear", () => {
  expect(clearBlockedReason({ isSyncing: false, isClearing: false })).toBe(
    null,
  );
  expect(clearBlockedReason({ isSyncing: true, isClearing: false })).toBe(
    "A Sync is running",
  );
  expect(clearBlockedReason({ isSyncing: false, isClearing: true })).toBe(
    "Clearing…",
  );
});
