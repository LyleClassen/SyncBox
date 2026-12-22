import { describe, expect, test } from "bun:test";
import type { ReferenceMatch, ReferenceStatus } from "./api";
import {
  finishedMessage,
  lookupBlockedReason,
  lookupProgressLabel,
  matchCell,
  rejectedMessage,
  startedMessage,
} from "./referenceView";

const match = (over: Partial<ReferenceMatch>): ReferenceMatch => ({
  trackId: "t",
  status: "matched",
  score: 0.973,
  title: "Song",
  artist: "Artist",
  error: null,
  valuesStatus: null,
  referenceBpm: null,
  referenceKey: null,
  genresStatus: null,
  referenceGenres: null,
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
      matchCell(match({ status: "rejected" })),
      matchCell(match({ status: "noMatch" })),
      matchCell(match({ status: "failed", error: "Busy" })),
      matchCell(undefined),
    ];
    expect(cells.slice(1).map((c) => c.text)).toEqual([
      "Rejected · Song – Artist",
      "No match",
      "Failed",
      "Not looked up",
    ]);
    expect(cells.map((c) => c.rank)).toEqual([0, 1, 2, 3, 4]);
    expect(cells[1].tooltip).toBe("Rejected: Song – Artist");
    expect(cells[1].name).toBe("Song – Artist");
    expect(cells[3].tooltip).toBe("Busy");
  });

  test("a match's tooltip says when AcousticBrainz had nothing or couldn't be reached", () => {
    expect(matchCell(match({ valuesStatus: "found" })).tooltip).toBe(
      "97% · Song – Artist",
    );
    expect(matchCell(match({ valuesStatus: "none" })).tooltip).toBe(
      "97% · Song – Artist\nNo BPM or key published on AcousticBrainz.",
    );
    expect(matchCell(match({ valuesStatus: "failed" })).tooltip).toContain(
      "tried again on the next lookup",
    );
    // The text itself stays the same.
    expect(matchCell(match({ valuesStatus: "none" })).text).toBe(
      "97% · Song – Artist",
    );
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

test("looking up again says so", () => {
  const started = {
    queued: 3,
    withoutFingerprint: 1,
    already: 0,
    answered: 0,
  };
  expect(startedMessage(started, true)).toBe(
    "Looking up 3 Tracks again; skipped 1 Track without a Fingerprint (analyse it first)",
  );
  expect(startedMessage({ ...started, queued: 0 }, true)).toStartWith(
    "Nothing to look up;",
  );
});

test("rejecting says how many matches, and what had none", () => {
  expect(rejectedMessage({ rejected: 1, skipped: 0 })).toBe("Rejected 1 match");
  expect(rejectedMessage({ rejected: 2, skipped: 1 })).toBe(
    "Rejected 2 matches; skipped 1 Track without a match",
  );
  expect(rejectedMessage({ rejected: 0, skipped: 3 })).toBe(
    "Nothing to reject; skipped 3 Tracks without a match",
  );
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
    withValues: 0,
    withoutValues: 0,
    valuesFailed: 0,
    withGenres: 0,
    withoutGenres: 0,
    genresFailed: 0,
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

test("finishing says what AcousticBrainz gave, and never counts its failures as failed matches", () => {
  const counts = {
    matched: 3,
    noMatch: 1,
    failed: 0,
    withValues: 2,
    withoutValues: 1,
    valuesFailed: 0,
    withGenres: 0,
    withoutGenres: 0,
    genresFailed: 0,
    left: 0,
    isCanceled: false,
    stopped: null,
  };
  expect(finishedMessage(counts)).toBe(
    "Lookup finished: 3 matched, 1 without a match. AcousticBrainz: BPM or key for 2 Tracks, none published for 1 Track.",
  );
  const down = finishedMessage({
    ...counts,
    withValues: 0,
    withoutValues: 0,
    valuesFailed: 3,
    withGenres: 0,
    withoutGenres: 0,
    genresFailed: 0,
  });
  expect(down).toBe(
    "Lookup finished: 3 matched, 1 without a match. AcousticBrainz couldn't be reached for 3 Tracks; their values are tried again on the next lookup.",
  );
  expect(down).not.toContain("failed");
  expect(finishedMessage({ ...counts, isCanceled: true, left: 2 })).toBe(
    "Lookup stopped. Before that: 3 matched, 1 without a match. AcousticBrainz: BPM or key for 2 Tracks, none published for 1 Track. 2 Tracks left; look them up again to carry on.",
  );
});

test("finishing says what MusicBrainz gave, and never counts its failures as failed matches", () => {
  const counts = {
    matched: 3,
    noMatch: 0,
    failed: 0,
    withValues: 0,
    withoutValues: 0,
    valuesFailed: 0,
    withGenres: 2,
    withoutGenres: 1,
    genresFailed: 0,
    left: 0,
    isCanceled: false,
    stopped: null,
  };
  expect(finishedMessage(counts)).toBe(
    "Lookup finished: 3 matched, 0 without a match. MusicBrainz: genres for 2 Tracks, none for 1 Track.",
  );
  const down = finishedMessage({
    ...counts,
    withValues: 3,
    withGenres: 0,
    withoutGenres: 0,
    genresFailed: 3,
  });
  expect(down).toBe(
    "Lookup finished: 3 matched, 0 without a match. AcousticBrainz: BPM or key for 3 Tracks. MusicBrainz couldn't be reached for 3 Tracks; their genres are tried again on the next lookup.",
  );
  expect(down).not.toContain("failed");
});

test("a match's tooltip says when MusicBrainz couldn't be reached", () => {
  expect(matchCell(match({ genresStatus: "none" })).tooltip).toBe(
    "97% · Song – Artist",
  );
  expect(
    matchCell(match({ valuesStatus: "none", genresStatus: "failed" })).tooltip,
  ).toBe(
    "97% · Song – Artist\nNo BPM or key published on AcousticBrainz.\nMusicBrainz couldn't be reached; its genres are tried again on the next lookup.",
  );
});
