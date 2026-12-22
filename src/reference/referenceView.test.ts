import { describe, expect, test } from "bun:test";
import type { ReferenceMatch, ReferenceStatus } from "./api";
import {
  finishedMessage,
  lookupBlockedReason,
  matchCell,
  startedMessage,
} from "./referenceView";

const match = (over: Partial<ReferenceMatch>): ReferenceMatch => ({
  trackId: "t",
  status: "matched",
  score: 0.973,
  title: "Song",
  artist: "Artist",
  error: null,
  ...over,
});

test("a lookup is blocked until its keys are there", () => {
  const ready: ReferenceStatus = {
    unavailableReason: null,
    hasUserKey: true,
    isConfirmed: false,
  };
  expect(lookupBlockedReason(null)).not.toBeNull();
  // Confirming is asked for on the way, so it doesn't block.
  expect(lookupBlockedReason(ready)).toBeNull();
  expect(lookupBlockedReason({ ...ready, hasUserKey: false })).toContain(
    "Settings",
  );
  expect(
    lookupBlockedReason({
      ...ready,
      unavailableReason: "No application key",
      hasUserKey: false,
    }),
  ).toBe("No application key");
});

describe("matchCell", () => {
  test("a match shows title, artist and score", () => {
    expect(matchCell(match({})).text).toBe("97% · Song – Artist");
    expect(matchCell(match({ title: null, artist: null })).text).toBe(
      "97% · Untitled recording",
    );
  });

  test("the other outcomes read differently and sort after matches", () => {
    const cells = [
      matchCell(match({})),
      matchCell(match({ status: "noMatch" })),
      matchCell(match({ status: "failed", error: "Busy" })),
      matchCell(undefined),
    ];
    expect(cells.slice(1).map((c) => c.text)).toEqual([
      "No match",
      "Failed",
      "Not looked up",
    ]);
    expect(cells.map((c) => c.rank)).toEqual([0, 1, 2, 3]);
    expect(cells[2].tooltip).toBe("Busy");
  });
});

test("starting says what was left out", () => {
  expect(
    startedMessage({ queued: 2, withoutFingerprint: 0, already: 0 }),
  ).toBe("Looking up 2 Tracks");
  expect(
    startedMessage({ queued: 1, withoutFingerprint: 3, already: 1 }),
  ).toBe(
    "Looking up 1 Track; skipped 3 Tracks without a Fingerprint (analyse them first); 1 Track already waiting",
  );
  expect(
    startedMessage({ queued: 0, withoutFingerprint: 1, already: 0 }),
  ).toBe(
    "Nothing to look up; skipped 1 Track without a Fingerprint (analyse it first)",
  );
});

test("finishing counts each outcome, and says why it stopped", () => {
  const counts = { matched: 3, noMatch: 1, failed: 0, stopped: null };
  expect(finishedMessage(counts)).toBe(
    "Lookup finished: 3 matched, 1 without a match",
  );
  expect(finishedMessage({ ...counts, failed: 2 })).toContain("2 failed");
  const stopped = "AcoustID refused your user key.";
  expect(finishedMessage({ ...counts, stopped })).toBe(
    `Lookup stopped: ${stopped} Before that: 3 matched, 1 without a match.`,
  );
  expect(
    finishedMessage({ matched: 0, noMatch: 0, failed: 0, stopped }),
  ).toBe(`Lookup stopped: ${stopped}`);
});
