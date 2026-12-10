// Row selection in the track table, as pure functions over row ids in their
// visible order. Ported from mixxxa's `useRowSelection`.

export interface Selection {
  ids: ReadonlySet<string>;
  /** Where a shift-click or shift-arrow range starts. */
  anchor: string | null;
  /** The row the arrow keys move from. */
  focus: string | null;
}

export const EMPTY_SELECTION: Selection = {
  ids: new Set(),
  anchor: null,
  focus: null,
};

export interface Modifiers {
  shift: boolean;
  /** Ctrl, or Cmd on macOS. */
  toggle: boolean;
}

/** The ids from `from` to `to` inclusive, in visible order. */
export function range(
  rowIds: readonly string[],
  from: string,
  to: string,
): string[] {
  const a = rowIds.indexOf(from);
  const b = rowIds.indexOf(to);
  if (a === -1 || b === -1) return [];
  return rowIds.slice(Math.min(a, b), Math.max(a, b) + 1);
}

export function only(id: string): Selection {
  return { ids: new Set([id]), anchor: id, focus: id };
}

/** Click selects one row, ctrl-click toggles one, shift-click a range. */
export function click(
  sel: Selection,
  rowIds: readonly string[],
  id: string,
  mods: Modifiers,
): Selection {
  if (mods.shift && sel.anchor) {
    return { ...sel, ids: new Set(range(rowIds, sel.anchor, id)), focus: id };
  }
  if (mods.toggle) {
    const ids = new Set(sel.ids);
    if (ids.has(id)) ids.delete(id);
    else ids.add(id);
    return { ids, anchor: id, focus: id };
  }
  return only(id);
}

/**
 * Right-click: a row inside the selection keeps it; a row outside replaces
 * it (the Explorer/Finder convention), so the menu acts on what was clicked.
 */
export function contextClick(sel: Selection, id: string): Selection {
  return sel.ids.has(id) ? sel : only(id);
}

export function selectAll(rowIds: readonly string[]): Selection {
  return {
    ids: new Set(rowIds),
    anchor: rowIds[0] ?? null,
    focus: rowIds[rowIds.length - 1] ?? null,
  };
}

/** Arrow up (-1) or down (+1); with shift, extends the range from the anchor. */
export function move(
  sel: Selection,
  rowIds: readonly string[],
  step: 1 | -1,
  shift: boolean,
): Selection {
  if (rowIds.length === 0) return sel;
  const from = sel.focus ? rowIds.indexOf(sel.focus) : -1;
  const next =
    rowIds[Math.min(Math.max(from + step, 0), rowIds.length - 1)] ?? null;
  if (next === null) return sel;
  if (shift) {
    const anchor = sel.anchor ?? sel.focus ?? next;
    return { ids: new Set(range(rowIds, anchor, next)), anchor, focus: next };
  }
  return only(next);
}

/** The selected rows that are visible, in visible order. */
export function selectedInOrder(
  sel: Selection,
  rowIds: readonly string[],
): string[] {
  return rowIds.filter((id) => sel.ids.has(id));
}
