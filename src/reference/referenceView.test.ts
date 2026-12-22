import { describe, expect, test } from "bun:test";
import type { ReferenceMatch, ReferenceStatus } from "./api";
import {
  finishedMessage,
  lookupBlockedReason,
  lookupProgressLabel,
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
    progress: null,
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
    startedMessage({
      queued: 2,
      withoutFingerprint: 0,
      already: 0,
      answered: 0,
    }),
  ).toBe("Looking up 2 Tracks");
  expect(
    startedMessage({
      queued: 1,
      withoutFingerprint: 3,
      already: 1,
      answered: 0,
    }),
  ).toBe(
    "Looking up 1 Track; skipped 3 Tracks without a Fingerprint (analyse them first); 1 Track already waiting",
  );
  expect(
    startedMessage({
      queued: 0,
      withoutFingerprint: 1,
      already: 0,
      answered: 0,
    }),
  ).toBe(
    "Nothing to look up; skipped 1 Track without a Fingerprint (analyse it first)",
  );
});

test("starting again says how many already have an answer", () => {
  expect(
    startedMessage({
      queued: 1200,
      withoutFingerprint: 0,
      already: 0,
      answered: 30,
    }),
  ).toBe("Looking up 1,200 Tracks; skipped 30 Tracks already looked up");
});

test("progress says what is done and left, and why it waits", () => {
  const progress = { done: 1200, left: 34, waiting: null, isStopping: false };
  const head = "Looking up recordings: 1,200 done, 34 left";
  expect(lookupProgressLabel(progress)).toBe(head);
  const waiting = { reason: "AcoustID is busy.", seconds: 20 };
  expect(lookupProgressLabel({ ...progress, waiting })).toBe(
    `${head}. AcoustID is busy. Waiting 20 seconds before the next try.`,
  );
  expect(lookupProgressLabel({ ...progress, waiting, isStopping: true })).toBe(
    `${head}. Stopping…`,
  );
});

test("finishing counts each outcome, and says why it stopped", () => {
  const counts = {
    matched: 3,
    noMatch: 1,
    failed: 0,
    left: 0,
    isCanceled: false,
    stopped: null,
  };
  expect(finishedMessage(counts)).toBe(
    "Lookup finished: 3 matched, 1 without a match",
  );
  expect(finishedMessage({ ...counts, failed: 2 })).toContain("2 failed");
  const stopped = "AcoustID refused your user key.";
  expect(finishedMessage({ ...counts, stopped })).toBe(
    `Lookup stopped: ${stopped} Before that: 3 matched, 1 without a match.`,
  );
  expect(finishedMessage({ ...counts, matched: 0, noMatch: 0, stopped })).toBe(
    `Lookup stopped: ${stopped}`,
  );
  expect(finishedMessage({ ...counts, isCanceled: true, left: 5 })).toBe(
    "Lookup stopped. Before that: 3 matched, 1 without a match. 5 Tracks left; look them up again to carry on.",
  );
});
