import { describe, expect, test } from "bun:test";
import {
  accuracyRows,
  coverageItems,
  formatValue,
  isEmpty,
  nothingCompared,
  percentText,
} from "./accuracyView";
import type { AccuracyGroup, ReferenceAccuracy } from "./api";

const COVERAGE = {
  lookedUp: 0,
  matched: 0,
  rejected: 0,
  withBpm: 0,
  withKey: 0,
};

function group(over: Partial<AccuracyGroup>): AccuracyGroup {
  return {
    engine: "syncbox",
    version: "2",
    isCurrent: true,
    aspect: "bpm",
    compared: 10,
    outcomes: [
      { outcome: "match", count: 7 },
      { outcome: "halfOrDouble", count: 2 },
      { outcome: "different", count: 1 },
    ],
    ...over,
  };
}

const acc = (
  groups: AccuracyGroup[],
  lookedUp = groups.length ? 5 : 0,
): ReferenceAccuracy => ({
  coverage: { ...COVERAGE, lookedUp },
  groups,
});

describe("percentText", () => {
  test.each([
    [4, 10, "4 (40%)"],
    [0, 10, "0 (0%)"],
    [10, 10, "10 (100%)"],
    [1, 3, "1 (33%)"],
    [2, 3, "2 (67%)"],
    [1, 500, "1 (<1%)"],
    [499, 500, "499 (>99%)"],
    [0, 0, "—"],
  ])("%i of %i", (count, compared, expected) => {
    expect(percentText(count, compared)).toBe(expected);
  });
});

describe("empty states", () => {
  test("nothing looked up", () => {
    expect(isEmpty(acc([]))).toBe(true);
    expect(nothingCompared(acc([]))).toBe(false);
  });

  test("looked up, but nothing to compare", () => {
    const a = acc([], 3);
    expect(isEmpty(a)).toBe(false);
    expect(nothingCompared(a)).toBe(true);
  });

  test("something compared", () => {
    const a = acc([group({})]);
    expect(isEmpty(a)).toBe(false);
    expect(nothingCompared(a)).toBe(false);
  });
});

describe("accuracyRows", () => {
  test("each outcome with its count, and — for one the Aspect can't have", () => {
    const [row] = accuracyRows(acc([group({})]));
    expect(row.aspectLabel).toBe("BPM");
    expect(row.cells).toEqual({
      match: "7 (70%)",
      halfOrDouble: "2 (20%)",
      related: "—",
      different: "1 (10%)",
    });
    expect(row.hasDisagreements).toBe(true);
  });

  test("a key row has Related but no Half or double", () => {
    const [row] = accuracyRows(
      acc([
        group({
          aspect: "key",
          compared: 2,
          outcomes: [
            { outcome: "match", count: 2 },
            { outcome: "related", count: 0 },
            { outcome: "different", count: 0 },
          ],
        }),
      ]),
    );
    expect(row.cells.halfOrDouble).toBe("—");
    expect(row.cells.related).toBe("0 (0%)");
    expect(row.hasDisagreements).toBe(false);
  });

  test("by Engine, newest version first, then BPM before key", () => {
    const rows = accuracyRows(
      acc([
        group({ engine: "syncbox", version: "2", aspect: "key" }),
        group({ engine: "essentia", version: "1" }),
        group({ engine: "syncbox", version: "10", isCurrent: false }),
        group({ engine: "syncbox", version: "2", aspect: "bpm" }),
      ]),
    );
    expect(rows.map((r) => r.key)).toEqual([
      "essentia|1|bpm",
      "syncbox|10|bpm",
      "syncbox|2|bpm",
      "syncbox|2|key",
    ]);
  });
});

test("coverageItems", () => {
  const items = coverageItems({
    coverage: { lookedUp: 5, matched: 1, rejected: 0, withBpm: 3, withKey: 2 },
    groups: [],
  });
  expect(items.map((i) => `${i.label}: ${i.text}`)).toEqual([
    "Looked up: 5 Tracks",
    "Matched: 1 Track",
    "Rejected, left out: 0 Tracks",
    "With a Reference BPM: 3 Tracks",
    "With a Reference key: 2 Tracks",
  ]);
});

test("formatValue", () => {
  expect(formatValue("bpm", 127.96)).toBe("128.0");
  expect(formatValue("key", "Am")).toBe("8A (Am)");
  expect(formatValue("key", "??")).toBe("??");
  expect(formatValue("key", null)).toBe("—");
});
