import { describe, expect, test } from "bun:test";
import {
  click,
  contextClick,
  EMPTY_SELECTION,
  move,
  only,
  range,
  type Selection,
  selectAll,
  selectedInOrder,
} from "./selection";

const rows = ["a", "b", "c", "d", "e"];
const plain = { shift: false, toggle: false };
const shift = { shift: true, toggle: false };
const toggle = { shift: false, toggle: true };
const ids = (s: Selection) => [...s.ids].sort();

describe("click", () => {
  test("a plain click selects only that row", () => {
    const s = click(selectAll(rows), rows, "c", plain);
    expect(ids(s)).toEqual(["c"]);
    expect(s.anchor).toBe("c");
  });

  test("ctrl-click toggles a row and moves the anchor", () => {
    let s = click(only("a"), rows, "c", toggle);
    expect(ids(s)).toEqual(["a", "c"]);
    s = click(s, rows, "a", toggle);
    expect(ids(s)).toEqual(["c"]);
    expect(s.anchor).toBe("a");
  });

  test("shift-click selects from the anchor, in either direction", () => {
    expect(ids(click(only("b"), rows, "d", shift))).toEqual(["b", "c", "d"]);
    expect(ids(click(only("d"), rows, "b", shift))).toEqual(["b", "c", "d"]);
  });

  test("shift-click without an anchor is a plain click", () => {
    expect(ids(click(EMPTY_SELECTION, rows, "c", shift))).toEqual(["c"]);
  });

  test("shift-click keeps the anchor for the next range", () => {
    const s = click(click(only("b"), rows, "d", shift), rows, "a", shift);
    expect(ids(s)).toEqual(["a", "b"]);
  });
});

describe("contextClick", () => {
  test("a row inside the selection keeps it", () => {
    const sel = click(only("a"), rows, "c", shift);
    expect(contextClick(sel, "b")).toBe(sel);
  });

  test("a row outside the selection replaces it", () => {
    const sel = click(only("a"), rows, "c", shift);
    expect(ids(contextClick(sel, "e"))).toEqual(["e"]);
  });
});

describe("keyboard", () => {
  test("arrows move a single selection and stop at the ends", () => {
    expect(ids(move(EMPTY_SELECTION, rows, 1, false))).toEqual(["a"]);
    expect(ids(move(only("e"), rows, 1, false))).toEqual(["e"]);
    expect(ids(move(only("c"), rows, -1, false))).toEqual(["b"]);
  });

  test("shift-arrows extend from the anchor", () => {
    const s = move(move(only("b"), rows, 1, true), rows, 1, true);
    expect(ids(s)).toEqual(["b", "c", "d"]);
    expect(ids(move(s, rows, -1, true))).toEqual(["b", "c"]);
  });

  test("select all", () => {
    expect(ids(selectAll(rows))).toEqual(rows);
  });
});

describe("helpers", () => {
  test("range of unknown ids is empty", () => {
    expect(range(rows, "a", "z")).toEqual([]);
  });

  test("selected rows come back in visible order, hidden ones dropped", () => {
    const sel = { ...EMPTY_SELECTION, ids: new Set(["d", "a", "gone"]) };
    expect(selectedInOrder(sel, rows)).toEqual(["a", "d"]);
  });
});
