import { describe, expect, test } from "bun:test";
import type { AnalysisSettings, EngineCatalog } from "./api";
import { aspectAvailability, nothingToAnalyse, toggled } from "./settingsView";

const catalog: EngineCatalog = {
  engines: [
    { id: "oximedia", version: "0.2.1+sb1", aspects: ["bpm", "key"] },
    { id: "syncbox", version: "1", aspects: ["bitrate"] },
  ],
  aspects: ["bpm", "key", "bitrate", "danceability"],
  cores: 8,
};

const settings = (engines: string[], aspects: string[]): AnalysisSettings => ({
  engines,
  aspects,
  parallelism: 2,
});

describe("aspectAvailability", () => {
  test("an Aspect is available when an enabled Engine supports it", () => {
    const shown = aspectAvailability(catalog, settings(["oximedia"], []));
    expect(shown.map((a) => [a.label, a.isAvailable, a.reason])).toEqual([
      ["BPM", true, null],
      ["Key", true, null],
      ["Bitrate", false, "Turn on an Engine that supports it: syncbox."],
      ["Danceability", false, "No Engine supports this Aspect."],
    ]);
  });
});

describe("nothingToAnalyse", () => {
  test("null when an enabled Engine supports an enabled Aspect", () => {
    expect(
      nothingToAnalyse(catalog, settings(["oximedia"], ["bpm"])),
    ).toBeNull();
  });

  test("explains each way there can be nothing to do", () => {
    expect(nothingToAnalyse(catalog, settings([], ["bpm"]))).toBe(
      "No Engine is turned on in Settings.",
    );
    expect(nothingToAnalyse(catalog, settings(["oximedia"], []))).toBe(
      "No Aspect is turned on in Settings.",
    );
    expect(
      nothingToAnalyse(catalog, settings(["syncbox"], ["bpm", "key"])),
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
