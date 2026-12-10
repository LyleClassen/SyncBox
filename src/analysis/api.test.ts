import { describe, expect, test } from "bun:test";
import { groupResults } from "./api";

describe("groupResults", () => {
  test("keys each Track's results by engine and aspect", () => {
    expect(
      groupResults([
        {
          trackId: "t1",
          engine: "oximedia",
          aspect: "bpm",
          value: 124,
          confidence: 0.8,
        },
        {
          trackId: "t1",
          engine: "oximedia",
          aspect: "key",
          value: "Am",
          confidence: null,
        },
        {
          trackId: "t2",
          engine: "oximedia",
          aspect: "bpm",
          value: 90,
          confidence: null,
        },
      ]),
    ).toEqual({
      t1: { "oximedia:bpm": 124, "oximedia:key": "Am" },
      t2: { "oximedia:bpm": 90 },
    });
  });
});
