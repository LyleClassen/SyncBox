import { describe, expect, test } from "bun:test";
import type { QueueItem, QueueSummary } from "./api";
import {
  averageItemMs,
  badgeCount,
  FILTERS,
  filterTotal,
  formatDuration,
  itemElapsedMs,
  needsReload,
  overallProgress,
  patchPage,
  phaseLabel,
  summaryCounts,
  timeRemainingMs,
} from "./queueView";

function summary(overrides: Partial<QueueSummary> = {}): QueueSummary {
  return {
    running: 1,
    queued: 3,
    done: 5,
    failed: 2,
    batchFinished: 4,
    batchTotal: 8,
    recentMs: [],
    runningStartedAt: [],
    parallelism: 1,
    ...overrides,
  };
}

function item(overrides: Partial<QueueItem> = {}): QueueItem {
  return {
    id: 1,
    trackId: "t1",
    title: "Title",
    artist: "Artist",
    status: "queued",
    phase: null,
    engine: null,
    error: null,
    queuedAt: 0,
    startedAt: null,
    finishedAt: null,
    ...overrides,
  };
}

describe("phaseLabel", () => {
  test("names the Phase of a running item", () => {
    const running = (phase: QueueItem["phase"], engine: string | null = null) =>
      phaseLabel(item({ status: "running", phase, engine }));
    expect(running(null)).toBe("Starting");
    expect(running("decoding")).toBe("Decoding");
    expect(running("analysing", "oximedia")).toBe("Analysing with oximedia");
    expect(running("analysing")).toBe("Analysing");
    expect(running("saving")).toBe("Saving");
  });

  test("names the status of an item that isn't running", () => {
    expect(phaseLabel(item({ status: "queued" }))).toBe("Queued");
    expect(phaseLabel(item({ status: "done" }))).toBe("Done");
    expect(phaseLabel(item({ status: "failed" }))).toBe("Failed");
  });
});

describe("summary counts", () => {
  test("the badge counts queued and running items", () => {
    expect(badgeCount(summary())).toBe(4);
    expect(badgeCount(summary({ running: 0, queued: 0 }))).toBe(0);
    expect(badgeCount(null)).toBe(0);
  });

  test("lists running, queued, done and failed in order", () => {
    expect(
      summaryCounts(summary()).map((c) => `${c.label} ${c.count}`),
    ).toEqual(["Running 1", "Queued 3", "Done 5", "Failed 2"]);
  });
});

describe("status filtering", () => {
  test("each filter counts the items it lists", () => {
    const s = summary();
    expect(FILTERS.map((f) => [f.value, filterTotal(s, f.value)])).toEqual([
      ["all", 11],
      ["running", 1],
      ["queued", 3],
      ["done", 5],
      ["failed", 2],
    ]);
  });
});

describe("overallProgress", () => {
  test("is the share of the current batch that has finished", () => {
    expect(overallProgress(summary())).toBe(0.5);
    expect(overallProgress(summary({ batchFinished: 8 }))).toBe(1);
  });

  test("is zero with no batch", () => {
    expect(overallProgress(summary({ batchFinished: 0, batchTotal: 0 }))).toBe(
      0,
    );
  });
});

describe("timeRemainingMs", () => {
  test("averages recent items over queued and running ones", () => {
    expect(averageItemMs([1000, 3000])).toBe(2000);
    const s = summary({
      queued: 3,
      recentMs: [1000, 3000],
      runningStartedAt: [10_000],
    });
    // 3 queued × 2 s, plus the running item's last 1.5 s.
    expect(timeRemainingMs(s, 10_500)).toBe(7500);
  });

  test("a running item past the average adds nothing", () => {
    const s = summary({
      queued: 1,
      recentMs: [2000],
      runningStartedAt: [0],
    });
    expect(timeRemainingMs(s, 60_000)).toBe(2000);
  });

  test("is divided by the Parallelism", () => {
    const s = summary({
      running: 0,
      queued: 4,
      recentMs: [1000],
      parallelism: 2,
    });
    expect(timeRemainingMs(s, 0)).toBe(2000);
  });

  test("is unknown without recent items, and null when idle", () => {
    expect(timeRemainingMs(summary({ recentMs: [] }), 0)).toBeNull();
    expect(
      timeRemainingMs(summary({ running: 0, queued: 0, recentMs: [1000] }), 0),
    ).toBeNull();
  });
});

describe("durations", () => {
  test("a running item ticks; a finished one shows how long it took", () => {
    const running = item({ status: "running", startedAt: 1000 });
    expect(itemElapsedMs(running, 4000)).toBe(3000);
    const done = item({ status: "done", startedAt: 1000, finishedAt: 1500 });
    expect(itemElapsedMs(done, 99_999)).toBe(500);
    expect(itemElapsedMs(item(), 4000)).toBeNull();
  });

  test("formats short and long durations", () => {
    expect(formatDuration(850)).toBe("850ms");
    expect(formatDuration(45_000)).toBe("45s");
    expect(formatDuration(187_000)).toBe("3m 07s");
    expect(formatDuration(3_900_000)).toBe("1h 05m");
  });
});

describe("keeping loaded pages current", () => {
  test("a Phase change patches the page in place", () => {
    const rows = [item({ id: 1 }), item({ id: 2, status: "running" })];
    const fresh = item({ id: 2, status: "running", phase: "decoding" });
    const patched = patchPage(rows, new Map([[2, fresh]]));
    expect(patched).toEqual([rows[0], fresh]);
    expect(patchPage(rows, new Map([[9, fresh]]))).toBe(rows);
    expect(
      needsReload(summary(), { summary: summary(), items: [fresh] }),
    ).toBeFalse();
  });

  test("a status change, or an event without items, reloads", () => {
    const moved = summary({ running: 0, done: 6 });
    expect(needsReload(summary(), { summary: moved, items: [] })).toBeTrue();
    expect(needsReload(summary(), { summary: summary(), items: null })).toBe(
      true,
    );
  });
});
