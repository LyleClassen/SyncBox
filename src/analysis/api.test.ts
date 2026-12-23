import { describe, expect, test } from "bun:test";
import { groupResults } from "./api";

describe("groupResults", () => {
  test("keys each Track's results by engine and aspect", () => {
    expect(
      groupResults([
        {
          trackId: "t1",
          engine: "essentia",
          aspect: "bpm",
          value: 124,
          confidence: 0.8,
        },
        {
          trackId: "t1",
          engine: "essentia",
          aspect: "key",
          value: "Am",
          confidence: null,
        },
        {
          trackId: "t2",
          engine: "essentia",
          aspect: "bpm",
          value: 90,
          confidence: null,
        },
      ]),
    ).toEqual({
      t1: { "essentia:bpm": 124, "essentia:key": "Am" },
      t2: { "essentia:bpm": 90 },
    });
  });
});
