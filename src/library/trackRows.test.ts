import { describe, expect, test } from "bun:test";
import type { ReferenceMatch } from "../reference/api";
import type { Track } from "./api";
import {
  filterRows,
  formatBpm,
  formatLength,
  formatRating,
  isNumericAspect,
  type SortKey,
  sortRows,
  statusLabel,
  toTableRows,
} from "./trackRows";

function track(overrides: Partial<Track>): Track {
  return {
    id: "1",
    title: "",
    artist: "",
    album: null,
    bpm: null,
    key: "",
    length: null,
    bitrate: null,
    rating: null,
    filePath: null,
    ...overrides,
  };
}

describe("formatting", () => {
  test("length as m:ss", () => {
    expect(formatLength(null)).toBe("");
    expect(formatLength(0)).toBe("0:00");
    expect(formatLength(65)).toBe("1:05");
    expect(formatLength(3600)).toBe("60:00");
  });

  test("bpm keeps decimals only when present", () => {
    expect(formatBpm(128)).toBe("128");
    expect(formatBpm(127.5)).toBe("127.50");
    expect(formatBpm(null)).toBe("");
    expect(formatBpm(0)).toBe("");
  });

  test("rating as stars", () => {
    expect(formatRating(null)).toBe("");
    expect(formatRating(0)).toBe("");
    expect(formatRating(3)).toBe("★★★");
    expect(formatRating(9)).toBe("★★★★★");
  });

  test("rows carry Camelot key and the Rekordbox key name", () => {
    const [row] = toTableRows([track({ key: "Am", album: null })]);
    expect(row.key).toBe("8A");
    expect(row.keyName).toBe("Am");
    expect(row.album).toBe("");
    expect(row.position).toBe("1");
  });
});

describe("filterRows", () => {
  const rows = toTableRows([
    track({ id: "a", title: "Strobe", artist: "deadmau5", album: "For Lack" }),
    track({ id: "b", title: "Opus", artist: "Eric Prydz", album: "Opus" }),
    track({ id: "c", title: "Ghosts", artist: "deadmau5", album: "4x4=12" }),
  ]);
  const ids = (r: typeof rows) => r.map((x) => x.id);

  test("empty query keeps everything", () => {
    expect(ids(filterRows(rows, "  "))).toEqual(["a", "b", "c"]);
  });

  test("matches title, artist or album, case-insensitively", () => {
    expect(ids(filterRows(rows, "DEADMAU5"))).toEqual(["a", "c"]);
    expect(ids(filterRows(rows, "lack"))).toEqual(["a"]);
    expect(ids(filterRows(rows, "opus"))).toEqual(["b"]);
  });

  test("every word must match", () => {
    expect(ids(filterRows(rows, "deadmau5 ghosts"))).toEqual(["c"]);
    expect(ids(filterRows(rows, "deadmau5 opus"))).toEqual([]);
  });
});

describe("sortRows", () => {
  const rows = toTableRows([
    track({ id: "a", title: "beta", bpm: 128, key: "Am", length: 300 }),
    track({ id: "b", title: "Alpha", bpm: null, key: "C", length: 200 }),
    track({ id: "c", title: "gamma", bpm: 90, key: "", length: 400 }),
  ]);
  const ids = (r: typeof rows) => r.map((x) => x.id);

  test("no sort keeps list order", () => {
    expect(ids(sortRows(rows, []))).toEqual(["a", "b", "c"]);
  });

  test("text sorts ignore case", () => {
    expect(
      ids(sortRows(rows, [{ sortKey: "title", direction: "ascending" }])),
    ).toEqual(["b", "a", "c"]);
  });

  test("numbers sort numerically, empty values last when ascending", () => {
    expect(
      ids(sortRows(rows, [{ sortKey: "bpm", direction: "ascending" }])),
    ).toEqual(["c", "a", "b"]);
    expect(
      ids(sortRows(rows, [{ sortKey: "bpm", direction: "descending" }])),
    ).toEqual(["b", "a", "c"]);
  });

  test("key sorts by Camelot wheel order", () => {
    // 8A (Am) before 8B (C); no key last.
    expect(
      ids(sortRows(rows, [{ sortKey: "key", direction: "ascending" }])),
    ).toEqual(["a", "b", "c"]);
  });

  test("does not mutate its input", () => {
    sortRows(rows, [{ sortKey: "length", direction: "descending" }]);
    expect(ids(rows)).toEqual(["a", "b", "c"]);
  });
});

describe("Unplayable Reasons", () => {
  const offline = {
    kind: "volumeOffline" as const,
    detail: "E:/",
    message: "Drive not connected: E:/",
  };

  test("rows carry the reason and a short status label", () => {
    const [bad, good] = toTableRows([track({ id: "x" }), track({ id: "y" })], {
      x: offline,
    });
    expect(bad.status).toBe("Offline");
    expect(bad.unplayable).toEqual(offline);
    expect(good.status).toBe("");
    expect(good.unplayable).toBeNull();
  });

  test("each kind has its own label", () => {
    const labels = (
      ["streaming", "volumeOffline", "missing", "noPath"] as const
    ).map((kind) => statusLabel({ kind, detail: null, message: "" }));
    expect(new Set(labels).size).toBe(4);
    expect(statusLabel(null)).toBe("");
  });

  test("playable rows sort after unplayable ones by status", () => {
    const rows = toTableRows([track({ id: "ok" }), track({ id: "x" })], {
      x: offline,
    });
    expect(
      sortRows(rows, [{ sortKey: "status", direction: "ascending" }]).map(
        (r) => r.id,
      ),
    ).toEqual(["x", "ok"]);
  });
});

describe("Analysis Results", () => {
  const results = {
    a: {
      "oximedia:bpm": 124.03,
      "oximedia:key": "Am",
      "essentia:bpm": 174,
      "essentia:key": "C",
    },
    b: {
      "oximedia:bpm": 90,
      "oximedia:key": "C",
      "essentia:bpm": 87.5,
      "essentia:key": "Am",
    },
  };
  const rows = toTableRows(
    [track({ id: "a" }), track({ id: "b" }), track({ id: "c" })],
    {},
    results,
  );

  test("analysed values are formatted like Rekordbox's", () => {
    expect(rows[0].oximediaBpm).toBe("124.03");
    expect(rows[0].oximediaKey).toBe("8A");
    expect(rows[1].oximediaBpm).toBe("90");
    expect(rows[1].oximediaKey).toBe("8B");
  });

  test("essentia's BPM is its own column, formatted like oximedia's", () => {
    expect(rows[0].essentiaBpm).toBe("174");
    expect(rows[1].essentiaBpm).toBe("87.50");
    // oximedia's BPM next to it is unchanged.
    expect(rows[0].oximediaBpm).toBe("124.03");
    expect(rows[1].oximediaBpm).toBe("90");
  });

  test("essentia's key is its own column, in Camelot like oximedia's", () => {
    expect(rows[0].essentiaKey).toBe("8B");
    expect(rows[1].essentiaKey).toBe("8A");
    // oximedia's key next to it is unchanged.
    expect(rows[0].oximediaKey).toBe("8A");
    expect(rows[1].oximediaKey).toBe("8B");
  });

  test("a missing result shows as empty", () => {
    expect(rows[2].oximediaBpm).toBe("");
    expect(rows[2].oximediaKey).toBe("");
    expect(rows[2].essentiaBpm).toBe("");
    expect(rows[2].essentiaKey).toBe("");
  });

  test("analysed columns sort numerically and in Camelot order", () => {
    const ids = (
      sortKey: "oximediaBpm" | "essentiaBpm" | "oximediaKey" | "essentiaKey",
    ) => sortRows(rows, [{ sortKey, direction: "ascending" }]).map((r) => r.id);
    expect(ids("oximediaBpm")).toEqual(["b", "a", "c"]);
    expect(ids("essentiaBpm")).toEqual(["b", "a", "c"]);
    expect(ids("oximediaKey")).toEqual(["a", "b", "c"]);
    expect(ids("essentiaKey")).toEqual(["b", "a", "c"]);
  });
});

describe("More Aspects", () => {
  const results = {
    a: {
      "syncbox:bitrate": 320,
      "oximedia:energy": 0.95,
      "oximedia:loudness": -8.04,
      "oximedia:dynamics": 9.25,
      "oximedia:genre": [
        { label: "Electronic---Drum n Bass", confidence: 0.62 },
        { label: "Electronic---Jungle", confidence: 0.214 },
      ],
      "essentia:genre": [
        { label: "Electronic---Liquid Funk", confidence: 0.48 },
        { label: "Electronic---Drum n Bass", confidence: 0.31 },
      ],
      "essentia:energy": 0.3,
    },
    b: {
      "syncbox:bitrate": 128,
      "oximedia:energy": 0,
      "essentia:energy": 1,
      "oximedia:loudness": -20,
      "oximedia:dynamics": 14,
      "oximedia:genre": [{ label: "Rock", confidence: 0.5 }],
      "essentia:genre": [{ label: "Rock", confidence: 0.5 }],
    },
  };
  const rows = toTableRows(
    [track({ id: "a" }), track({ id: "b" }), track({ id: "c" })],
    {},
    results,
  );

  test("each Aspect is formatted", () => {
    expect(rows[0].syncboxBitrate).toBe("320");
    expect(rows[0].oximediaEnergy).toBe("10");
    expect(rows[1].oximediaEnergy).toBe("1");
    // Essentia's energy is its own column, next to oximedia's.
    expect(rows[0].essentiaEnergy).toBe("4");
    expect(rows[1].essentiaEnergy).toBe("10");
    expect(rows[2].essentiaEnergy).toBe("");
    expect(rows[0].oximediaLoudness).toBe("-8.0 dB");
    expect(rows[0].oximediaDynamics).toBe("9.3 dB");
    expect(rows[1].oximediaGenre).toBe("Rock 50%");
    expect(rows[2].oximediaGenre).toBe("");
    expect(rows[2].syncboxBitrate).toBe("");
  });

  test("genre shows ranked labels with whole percentages, styles only", () => {
    expect(rows[0].oximediaGenre).toBe("Drum n Bass 62%, Jungle 21%");
    expect(rows[0].essentiaGenre).toBe("Liquid Funk 48%, Drum n Bass 31%");
    expect(rows[1].essentiaGenre).toBe("Rock 50%");
    expect(rows[2].essentiaGenre).toBe("");
  });

  test("a legacy single genre label still shows", () => {
    const [bare, one] = toTableRows(
      [track({ id: "x" }), track({ id: "y" })],
      {},
      {
        // A bare string has no confidence to show.
        x: { "essentia:genre": "rock" },
        // The backend turns a legacy row into a one-label list.
        y: { "essentia:genre": [{ label: "rock", confidence: 0.4 }] },
      },
    );
    expect(bare.essentiaGenre).toBe("rock");
    expect(one.essentiaGenre).toBe("rock 40%");
  });

  test("numbers sort as numbers and genre by its top label", () => {
    const ids = (sortKey: SortKey) =>
      sortRows(rows, [{ sortKey, direction: "ascending" }]).map((r) => r.id);
    expect(ids("syncboxBitrate")).toEqual(["b", "a", "c"]);
    expect(ids("oximediaLoudness")).toEqual(["b", "a", "c"]);
    expect(ids("oximediaDynamics")).toEqual(["a", "b", "c"]);
    // The reverse of oximedia's energy, with no result last.
    expect(ids("oximediaEnergy")).toEqual(["b", "a", "c"]);
    expect(ids("essentiaEnergy")).toEqual(["a", "b", "c"]);
    // "Liquid Funk" (the style shown), then "Rock", then no genre.
    expect(ids("essentiaGenre")).toEqual(["a", "b", "c"]);
  });

  test("genre ties on the top label sort by its confidence", () => {
    const same = toTableRows(
      [track({ id: "hi" }), track({ id: "none" }), track({ id: "lo" })],
      {},
      {
        hi: {
          "essentia:genre": [
            { label: "House", confidence: 0.9 },
            { label: "Acid", confidence: 0.05 },
          ],
        },
        lo: {
          "essentia:genre": [
            { label: "Electronic---House", confidence: 0.3 },
            { label: "Zouk", confidence: 0.2 },
          ],
        },
      },
    );
    const ids = (direction: "ascending" | "descending") =>
      sortRows(same, [{ sortKey: "essentiaGenre", direction }]).map(
        (r) => r.id,
      );
    expect(ids("ascending")).toEqual(["lo", "hi", "none"]);
    expect(ids("descending")).toEqual(["none", "hi", "lo"]);
  });

  test("numeric columns line up on the right", () => {
    expect(isNumericAspect("bitrate")).toBe(true);
    expect(isNumericAspect("loudness")).toBe(true);
    expect(isNumericAspect("key")).toBe(false);
    expect(isNumericAspect("genre")).toBe(false);
  });
});

describe("the match column", () => {
  const match = (
    trackId: string,
    over: Partial<ReferenceMatch>,
  ): ReferenceMatch => ({
    trackId,
    status: "matched",
    score: 0.9,
    title: "Song",
    artist: null,
    error: null,
    valuesStatus: null,
    referenceBpm: null,
    referenceKey: null,
    genresStatus: null,
    referenceGenres: null,
    ...over,
  });
  const rows = toTableRows(
    ["never", "failed", "b", "none", "rejected", "a"].map((id) =>
      track({ id }),
    ),
    {},
    {},
    {
      failed: match("failed", { status: "failed", error: "Busy" }),
      none: match("none", { status: "noMatch" }),
      rejected: match("rejected", { status: "rejected", title: "Gamma" }),
      a: match("a", { title: "Alpha", score: 0.95 }),
      b: match("b", { title: "Beta" }),
    },
  );

  test("shows how each Track's last lookup ended", () => {
    expect(rows.map((r) => r.referenceMatch)).toEqual([
      "Not looked up",
      "Failed",
      "90% · Beta",
      "No match",
      "Rejected · Gamma",
      "95% · Alpha",
    ]);
    expect(rows[1].matchTooltip).toBe("Busy");
    expect(rows.map((r) => r.matchStatus)).toEqual([
      null,
      "failed",
      "matched",
      "noMatch",
      "rejected",
      "matched",
    ]);
  });

  test("sorts matches by title, then rejected ones, then the other outcomes", () => {
    const sorted = sortRows(rows, [
      { sortKey: "referenceMatch", direction: "ascending" },
    ]);
    expect(sorted.map((r) => r.id)).toEqual([
      "a",
      "b",
      "rejected",
      "none",
      "failed",
      "never",
    ]);
  });
});

describe("the AcousticBrainz columns", () => {
  const match = (
    trackId: string,
    over: Partial<ReferenceMatch>,
  ): ReferenceMatch => ({
    trackId,
    status: "matched",
    score: 0.9,
    title: "Song",
    artist: null,
    error: null,
    valuesStatus: "found",
    referenceBpm: null,
    referenceKey: null,
    genresStatus: null,
    referenceGenres: null,
    ...over,
  });
  const rows = toTableRows(
    ["fast", "never", "rejected", "slow", "none", "keyOnly"].map((id) =>
      track({ id, bpm: 120, key: "Am" }),
    ),
    {},
    {},
    {
      fast: match("fast", { referenceBpm: 174.25, referenceKey: "F#m" }),
      rejected: match("rejected", {
        status: "rejected",
        referenceBpm: 100,
        referenceKey: "C",
      }),
      slow: match("slow", { referenceBpm: 90, referenceKey: "C" }),
      none: match("none", { valuesStatus: "none" }),
      keyOnly: match("keyOnly", { referenceKey: "Am" }),
    },
  );

  test("show published values like the Rekordbox ones, and nothing for a rejected match", () => {
    expect(rows.map((r) => r.acousticbrainzBpm)).toEqual([
      "174.25",
      "",
      "",
      "90",
      "",
      "",
    ]);
    expect(rows.map((r) => r.acousticbrainzKey)).toEqual([
      "11A",
      "",
      "",
      "8B",
      "",
      "8A",
    ]);
  });

  test("are kept apart from Rekordbox's own values", () => {
    expect(rows[0].bpm).toBe("120");
    expect(rows[0].key).toBe("8A");
  });

  test("sort by value, empty ones last", () => {
    const bpm = sortRows(rows, [
      { sortKey: "acousticbrainzBpm", direction: "ascending" },
    ]);
    expect(bpm.map((r) => r.id)).toEqual([
      "slow",
      "fast",
      "never",
      "rejected",
      "none",
      "keyOnly",
    ]);
    const key = sortRows(rows, [
      { sortKey: "acousticbrainzKey", direction: "ascending" },
    ]);
    expect(key.map((r) => r.id)).toEqual([
      "keyOnly",
      "slow",
      "fast",
      "never",
      "rejected",
      "none",
    ]);
  });
});

describe("the MusicBrainz genre column", () => {
  const match = (
    trackId: string,
    over: Partial<ReferenceMatch>,
  ): ReferenceMatch => ({
    trackId,
    status: "matched",
    score: 0.9,
    title: "Song",
    artist: null,
    error: null,
    valuesStatus: "none",
    referenceBpm: null,
    referenceKey: null,
    genresStatus: "found",
    referenceGenres: null,
    ...over,
  });
  const rows = toTableRows(
    ["techno", "never", "rejected", "house", "none", "houseFew"].map((id) =>
      track({ id }),
    ),
    {},
    {},
    {
      techno: match("techno", {
        referenceGenres: [{ label: "techno", votes: 2 }],
      }),
      rejected: match("rejected", {
        status: "rejected",
        referenceGenres: [{ label: "ambient", votes: 9 }],
      }),
      house: match("house", {
        referenceGenres: [
          { label: "house", votes: 3 },
          { label: "deep house", votes: 1 },
        ],
      }),
      none: match("none", { genresStatus: "none" }),
      houseFew: match("houseFew", {
        referenceGenres: [{ label: "House", votes: 1 }],
      }),
    },
  );

  test("shows genres most votes first, like Engine genres but without percentages", () => {
    expect(rows.map((r) => r.musicbrainzGenre)).toEqual([
      "techno",
      "",
      "",
      "house, deep house",
      "",
      "House",
    ]);
  });

  test("sorts by the top genre, then its votes, empty ones last", () => {
    const sorted = sortRows(rows, [
      { sortKey: "musicbrainzGenre", direction: "ascending" },
    ]);
    expect(sorted.map((r) => r.id)).toEqual([
      "houseFew",
      "house",
      "techno",
      "never",
      "rejected",
      "none",
    ]);
  });
});
