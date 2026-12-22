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

const withEssentia = (unavailableReason: string | null): EngineCatalog => ({
  engines: [
    {
      id: "oximedia",
      version: "0.2.1+sb2",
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

const ALL = ["oximedia", "syncbox", "essentia"];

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
        ["BPM", ["oximedia"]],
        ["Key", ["oximedia"]],
        ["Bitrate", ["syncbox"]],
        ["Danceability", []],
        ["Genre", ["oximedia", "essentia"]],
        ["Fingerprint", ["syncbox"]],
      ],
    );
  });

  test("genre stays available with only essentia's pair on", () => {
    const genre = aspect(catalog, settings(ALL, ["essentia/genre"]), "genre");
    expect(genre.isAvailable).toBe(true);
    expect(genre.reason).toBeNull();
    expect(genre.engines.map((s) => [s.engine, s.isOn, s.isDisabled])).toEqual([
      ["oximedia", false, false],
      ["essentia", true, false],
    ]);
  });

  test("an Aspect with every pair off names the Engines that compute it", () => {
    expect(
      aspect(catalog, settings(ALL, ["oximedia/bpm"]), "genre"),
    ).toMatchObject({
      isAvailable: false,
      reason: "Turn on an Engine that computes it: oximedia, essentia.",
    });
    expect(
      aspect(withEssentia(missing), settings(ALL, []), "genre").reason,
    ).toBe(
      "Turn on an Engine that computes it: oximedia, essentia (unavailable).",
    );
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
    const bpm = aspect(catalog, settings(["syncbox"], ["oximedia/bpm"]), "bpm");
    expect(bpm).toMatchObject({ isAvailable: false });
    expect(bpm.engines[0]).toEqual({
      engine: "oximedia",
      isOn: false,
      isDisabled: true,
      disabledReason: "Turn on oximedia to use it.",
    });
  });
});

describe("withEngine", () => {
  test("turning an Engine off and on again restores its switches", () => {
    const before = settings(ALL, [
      "oximedia/bpm",
      "oximedia/genre",
      "essentia/genre",
    ]);
    const switches = (s: AnalysisSettings) =>
      aspectAvailability(catalog, s).flatMap((a) =>
        a.engines.map((p) => [a.aspect, p.engine, p.isOn, p.isDisabled]),
      );

    const off = withEngine(before, catalog, "oximedia", false);
    expect(off.engines).toEqual(["syncbox", "essentia"]);
    expect(off.pairs).toEqual(before.pairs);
    for (const [, engine, isOn, isDisabled] of switches(off))
      if (engine === "oximedia")
        expect([isOn, isDisabled]).toEqual([false, true]);
    // essentia's genre is unaffected.
    expect(aspect(catalog, off, "genre").isAvailable).toBe(true);

    const on = withEngine(off, catalog, "oximedia", true);
    expect(on).toEqual(before);
    expect(switches(on)).toEqual(switches(before));
  });
});

describe("withPair", () => {
  test("adds in Engine then Aspect order and removes", () => {
    const s = settings(ALL, ["essentia/genre"]);
    const added = withPair(s, catalog, "oximedia", "key", true);
    const both = withPair(added, catalog, "oximedia", "bpm", true);
    expect(both.pairs).toEqual([
      { engine: "oximedia", aspect: "bpm" },
      { engine: "oximedia", aspect: "key" },
      { engine: "essentia", aspect: "genre" },
    ]);
    expect(withPair(both, catalog, "essentia", "genre", false).pairs).toEqual([
      { engine: "oximedia", aspect: "bpm" },
      { engine: "oximedia", aspect: "key" },
    ]);
    expect(both.engines).toEqual(ALL);
  });

  test("pairOrder lists every supported pair", () => {
    expect(pairOrder(catalog)).toEqual([
      "oximedia/bpm",
      "oximedia/key",
      "oximedia/genre",
      "syncbox/bitrate",
      "syncbox/fingerprint",
      "essentia/genre",
    ]);
  });
});

describe("nothingToAnalyse", () => {
  test("null when an enabled, available Engine has a pair on", () => {
    expect(
      nothingToAnalyse(catalog, settings(["oximedia"], ["oximedia/bpm"])),
    ).toBeNull();
    expect(
      nothingToAnalyse(catalog, settings(["essentia"], ["essentia/genre"])),
    ).toBeNull();
  });

  test("explains each way there can be nothing to do", () => {
    expect(nothingToAnalyse(catalog, settings([], ["oximedia/bpm"]))).toBe(
      "No Engine is turned on in Settings.",
    );
    expect(nothingToAnalyse(catalog, settings(["oximedia"], []))).toBe(
      "No Aspect is turned on in Settings.",
    );
    // Pairs only for an Engine that is off.
    expect(
      nothingToAnalyse(catalog, settings(["syncbox"], ["oximedia/bpm"])),
    ).toBe("No Aspect is turned on in Settings.");
    expect(
      nothingToAnalyse(
        withEssentia(missing),
        settings(["essentia"], ["essentia/genre"]),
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
