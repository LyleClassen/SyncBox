import { describe, expect, test } from "bun:test";
import type { AnalysisStats, AspectEntry, EngineGroupStats } from "./api";
import {
  aspectComparison,
  EMPTY_DESCRIPTION,
  EMPTY_TITLE,
  engineRows,
  formatMs,
  formatPerMin,
  isEmpty,
  phaseBars,
  refetchDelay,
  STATS_REFRESH_MS,
  sharedText,
  withRuns,
} from "./statsView";

const EMPTY: AnalysisStats = {
  engines: [],
  phases: [],
  aspects: [],
  totalRuns: 0,
};

function group(over: Partial<EngineGroupStats>): EngineGroupStats {
  return {
    engine: "oximedia",
    version: "1",
    isCurrent: true,
    aspects: ["bpm"],
    shared: false,
    fromHistoryOnly: false,
    runs: 3,
    failures: 0,
    medianMs: 850,
    p95Ms: 1200,
    meanMs: 900,
    perMinuteRuns: 2,
    medianMsPerMin: 1400,
    ...over,
  };
}

function entry(over: Partial<AspectEntry>): AspectEntry {
  return {
    engine: "oximedia",
    version: "1",
    medianMsPerMin: 1000,
    perMinuteRuns: 4,
    runs: 4,
    shared: false,
    sharedWith: [],
    ...over,
  };
}

describe("formatting", () => {
  test("durations", () => {
    expect(formatMs(null)).toBe("—");
    expect(formatMs(850)).toBe("850 ms");
    expect(formatMs(1234)).toBe("1.2 s");
    expect(formatMs(65_000)).toBe("1m 05s");
  });

  test("per minute and run counts", () => {
    expect(formatPerMin(1400)).toBe("1.4 s / min");
    expect(formatPerMin(null)).toBe("—");
    expect(withRuns("1.2 s", 37)).toBe("1.2 s (n=37)");
  });

  test("every figure in the per-Engine table carries its run count", () => {
    const [row] = engineRows({
      ...EMPTY,
      engines: [group({ aspects: ["bpm", "key"], shared: true })],
    });
    expect(row.aspects).toBe("BPM + Key");
    expect(row.isShared).toBe(true);
    expect(row.median).toBe("850 ms (n=3)");
    expect(row.p95).toBe("1.2 s (n=3)");
    expect(row.mean).toBe("900 ms (n=3)");
    expect(row.perMin).toBe("1.4 s / min (n=2)");
    expect(row.note).toBeNull();
  });

  test("older history and unknown groups", () => {
    const [row] = engineRows({
      ...EMPTY,
      engines: [
        group({
          aspects: [],
          fromHistoryOnly: true,
          perMinuteRuns: 0,
          medianMsPerMin: null,
        }),
      ],
    });
    expect(row.aspects).toBe("all Aspects");
    expect(row.note).toBe("from older history");
    expect(row.perMin).toBe("— (n=0)");
  });

  test("rows go by Engine, then newest version first", () => {
    const rows = engineRows({
      ...EMPTY,
      engines: [
        group({ engine: "syncbox", version: "1" }),
        group({ engine: "oximedia", version: "2" }),
        group({ engine: "oximedia", version: "10" }),
      ],
    });
    expect(rows.map((r) => `${r.engine} ${r.version}`)).toEqual([
      "oximedia 10",
      "oximedia 2",
      "syncbox 1",
    ]);
  });
});

describe("aspectComparison", () => {
  test("fastest first, then entries without a per-minute figure by runs", () => {
    const [genre] = aspectComparison({
      ...EMPTY,
      aspects: [
        {
          aspect: "genre",
          entries: [
            entry({ engine: "slow", medianMsPerMin: 5000 }),
            entry({
              engine: "few",
              medianMsPerMin: null,
              perMinuteRuns: 0,
              runs: 1,
            }),
            entry({ engine: "fast", medianMsPerMin: 300 }),
            entry({
              engine: "many",
              medianMsPerMin: null,
              perMinuteRuns: 0,
              runs: 9,
            }),
          ],
        },
      ],
    });
    expect(genre.label).toBe("Genre");
    expect(genre.entries.map((e) => e.engine)).toEqual([
      "fast",
      "slow",
      "many",
      "few",
    ]);
    expect(genre.entries[0].text).toBe("300 ms / min (n=4)");
  });

  test("shared with text", () => {
    expect(sharedText([])).toBeNull();
    expect(sharedText(["key"])).toBe("shared with Key");
    expect(sharedText(["key", "bitrate"])).toBe("shared with Key, Bitrate");
    const [bpm] = aspectComparison({
      ...EMPTY,
      aspects: [
        {
          aspect: "bpm",
          entries: [entry({ shared: true, sharedWith: ["key"] }), entry({})],
        },
      ],
    });
    expect(bpm.entries.map((e) => e.sharedText)).toEqual([
      "shared with Key",
      null,
    ]);
  });
});

describe("phaseBars", () => {
  test("in Phase order, without Phases that never ran", () => {
    const bars = phaseBars({
      ...EMPTY,
      totalRuns: 2,
      phases: [
        {
          phase: "saving",
          runs: 2,
          totalMs: 10,
          share: 0.1,
          medianMs: 5,
        },
        {
          phase: "checking",
          runs: 0,
          totalMs: 0,
          share: 0,
          medianMs: null,
        },
        {
          phase: "analysing",
          runs: 2,
          totalMs: 90,
          share: 0.9,
          medianMs: 45,
        },
      ],
    });
    expect(bars.map((b) => b.phase)).toEqual(["analysing", "saving"]);
    expect(bars[0].percent).toBeCloseTo(90);
    expect(bars[0].text).toBe("90% · median 45 ms (n=2)");
  });
});

describe("empty state", () => {
  test("no stats, or stats with nothing in them", () => {
    expect(isEmpty(null)).toBe(true);
    expect(isEmpty(EMPTY)).toBe(true);
    expect(isEmpty({ ...EMPTY, engines: [group({})], totalRuns: 1 })).toBe(
      false,
    );
    expect(EMPTY_TITLE).toBe("No timings yet");
    expect(EMPTY_DESCRIPTION).toContain("Analyse some Tracks");
  });
});

describe("refetchDelay", () => {
  test("fetches at once the first time, then at most every few seconds", () => {
    expect(refetchDelay(null, 1000)).toBe(0);
    expect(refetchDelay(1000, 1000)).toBe(STATS_REFRESH_MS);
    expect(refetchDelay(1000, 2500)).toBe(STATS_REFRESH_MS - 1500);
    expect(refetchDelay(1000, 1000 + STATS_REFRESH_MS)).toBe(0);
    expect(refetchDelay(1000, 99_999)).toBe(0);
    expect(refetchDelay(0, 500, 1000)).toBe(500);
  });
});
