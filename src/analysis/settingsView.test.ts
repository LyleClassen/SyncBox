import { describe, expect, test } from "bun:test";
import type { AnalysisSettings, EngineCatalog } from "./api";
import {
  aspectAvailability,
  nothingToAnalyse,
  pairOrder,
  toggled,
  withEngine,
  withPair,
} from "./settingsView";

/** `fake` stands in for any Engine that shares an Aspect (genre) with
 * essentia, which can become unavailable. */
const withEssentia = (unavailableReason: string | null): EngineCatalog => ({
  engines: [
    {
      id: "fake",
      version: "1",
      aspects: ["bpm", "key", "genre"],
      unavailableReason: null,
      licence: null,
    },
    {
      id: "syncbox",
      version: "1",
      aspects: ["bitrate", "fingerprint"],
      unavailableReason: null,
      licence: null,
    },
    {
      id: "essentia",
      version: "discogs-effnet-bsdynamic-1+2",
      aspects: ["genre"],
      unavailableReason,
      licence: "MTG Discogs-EffNet · CC BY-NC-SA 4.0 (non-commercial)",
    },
  ],
  aspects: ["bpm", "key", "bitrate", "danceability", "genre", "fingerprint"],
  cores: 8,
});

const catalog = withEssentia(null);
const missing = "The model is missing";

/** `pairs` as `engine/aspect`. */
const settings = (engines: string[], pairs: string[]): AnalysisSettings => ({
  engines,
  pairs: pairs.map((p) => {
    const [engine, aspect] = p.split("/");
    return { engine, aspect };
  }),
  parallelism: 2,
});

const ALL = ["fake", "syncbox", "essentia"];

const aspect = (
  c: EngineCatalog,
  s: AnalysisSettings,
  name: string,
): ReturnType<typeof aspectAvailability>[number] => {
  const found = aspectAvailability(c, s).find((a) => a.aspect === name);
  if (!found) throw new Error(`no ${name}`);
  return found;
};

describe("aspectAvailability", () => {
  test("shows a switch for each Engine that supports the Aspect", () => {
    const shown = aspectAvailability(catalog, settings(ALL, []));
    expect(shown.map((a) => [a.label, a.engines.map((s) => s.engine)])).toEqual(
      [
        ["BPM", ["fake"]],
        ["Key", ["fake"]],
        ["Bitrate", ["syncbox"]],
        ["Danceability", []],
        ["Genre", ["fake", "essentia"]],
        ["Fingerprint", ["syncbox"]],
      ],
    );
  });

  test("genre stays available with only essentia's pair on", () => {
    const genre = aspect(catalog, settings(ALL, ["essentia/genre"]), "genre");
    expect(genre.isAvailable).toBe(true);
    expect(genre.reason).toBeNull();
    expect(genre.engines.map((s) => [s.engine, s.isOn, s.isDisabled])).toEqual([
      ["fake", false, false],
      ["essentia", true, false],
    ]);
  });

  test("an Aspect with every pair off names the Engines that compute it", () => {
    expect(aspect(catalog, settings(ALL, ["fake/bpm"]), "genre")).toMatchObject(
      {
        isAvailable: false,
        reason: "Turn on an Engine that computes it: fake, essentia.",
      },
    );
    expect(
      aspect(withEssentia(missing), settings(ALL, []), "genre").reason,
    ).toBe("Turn on an Engine that computes it: fake, essentia (unavailable).");
  });

  test("an Aspect no Engine computes", () => {
    expect(aspect(catalog, settings(ALL, []), "danceability")).toMatchObject({
      isAvailable: false,
      reason: "No Engine supports this Aspect.",
      engines: [],
    });
  });

  test("an unavailable Engine's switches are off and disabled, with its reason", () => {
    const genre = aspect(
      withEssentia(missing),
      settings(ALL, ["essentia/genre"]),
      "genre",
    );
    expect(genre.isAvailable).toBe(false);
    expect(genre.engines[1]).toEqual({
      engine: "essentia",
      isOn: false,
      isDisabled: true,
      disabledReason: missing,
    });
  });

  test("an Engine turned off disables its switches", () => {
    const bpm = aspect(catalog, settings(["syncbox"], ["fake/bpm"]), "bpm");
    expect(bpm).toMatchObject({ isAvailable: false });
    expect(bpm.engines[0]).toEqual({
      engine: "fake",
      isOn: false,
      isDisabled: true,
      disabledReason: "Turn on fake to use it.",
    });
  });
});

describe("withEngine", () => {
  test("turning an Engine off and on again restores its switches", () => {
    const before = settings(ALL, ["fake/bpm", "fake/genre", "essentia/genre"]);
    const switches = (s: AnalysisSettings) =>
      aspectAvailability(catalog, s).flatMap((a) =>
        a.engines.map((p) => [a.aspect, p.engine, p.isOn, p.isDisabled]),
      );

    const off = withEngine(before, catalog, "fake", false);
    expect(off.engines).toEqual(["syncbox", "essentia"]);
    expect(off.pairs).toEqual(before.pairs);
    for (const [, engine, isOn, isDisabled] of switches(off))
      if (engine === "fake") expect([isOn, isDisabled]).toEqual([false, true]);
    // essentia's genre is unaffected.
    expect(aspect(catalog, off, "genre").isAvailable).toBe(true);

    const on = withEngine(off, catalog, "fake", true);
    expect(on).toEqual(before);
    expect(switches(on)).toEqual(switches(before));
  });
});

describe("withPair", () => {
  test("adds in Engine then Aspect order and removes", () => {
    const s = settings(ALL, ["essentia/genre"]);
    const added = withPair(s, catalog, "fake", "key", true);
    const both = withPair(added, catalog, "fake", "bpm", true);
    expect(both.pairs).toEqual([
      { engine: "fake", aspect: "bpm" },
      { engine: "fake", aspect: "key" },
      { engine: "essentia", aspect: "genre" },
    ]);
    expect(withPair(both, catalog, "essentia", "genre", false).pairs).toEqual([
      { engine: "fake", aspect: "bpm" },
      { engine: "fake", aspect: "key" },
    ]);
    expect(both.engines).toEqual(ALL);
  });

  test("pairOrder lists every supported pair", () => {
    expect(pairOrder(catalog)).toEqual([
      "fake/bpm",
      "fake/key",
      "fake/genre",
      "syncbox/bitrate",
      "syncbox/fingerprint",
      "essentia/genre",
    ]);
  });
});

describe("nothingToAnalyse", () => {
  test("null when an enabled, available Engine has a pair on", () => {
    expect(
      nothingToAnalyse(catalog, settings(["fake"], ["fake/bpm"])),
    ).toBeNull();
    expect(
      nothingToAnalyse(catalog, settings(["essentia"], ["essentia/genre"])),
    ).toBeNull();
  });

  test("explains each way there can be nothing to do", () => {
    expect(nothingToAnalyse(catalog, settings([], ["fake/bpm"]))).toBe(
      "No Engine is turned on in Settings.",
    );
    expect(nothingToAnalyse(catalog, settings(["fake"], []))).toBe(
      "No Aspect is turned on in Settings.",
    );
    // Pairs only for an Engine that is off.
    expect(nothingToAnalyse(catalog, settings(["syncbox"], ["fake/bpm"]))).toBe(
      "No Aspect is turned on in Settings.",
    );
    expect(
      nothingToAnalyse(
        withEssentia(missing),
        settings(["essentia"], ["essentia/genre"]),
      ),
    ).toBe("No enabled Engine supports the Aspects turned on in Settings.");
  });

  test("Settings that had only oximedia on can't analyse", () => {
    // The backend drops the removed Engine and its pairs when it reads them.
    expect(nothingToAnalyse(catalog, settings([], []))).toBe(
      "No Engine is turned on in Settings.",
    );
    // Even a copy that still names it can't run: no Engine in the catalog
    // computes its pairs.
    expect(
      nothingToAnalyse(
        catalog,
        settings(["oximedia"], ["oximedia/bpm", "oximedia/loudness"]),
      ),
    ).toBe("No enabled Engine supports the Aspects turned on in Settings.");
  });
});

describe("toggled", () => {
  const order = ["bpm", "key", "bitrate"];
  test("adds in display order and removes", () => {
    expect(toggled(["bitrate"], "bpm", true, order)).toEqual([
      "bpm",
      "bitrate",
    ]);
    expect(toggled(["bpm", "key"], "bpm", false, order)).toEqual(["key"]);
    expect(toggled(["key"], "key", true, order)).toEqual(["key"]);
  });
});
