// Row selection state for the track table: click, shift/ctrl-click, Escape,
// Ctrl+A and the arrow keys. Tracked by row id, not position, and cleared
// whenever `clearKey` (the selected list) changes.
import {
  type KeyboardEvent,
  type MouseEvent,
  useCallback,
  useEffect,
  useState,
} from "react";
import {
  click,
  contextClick,
  EMPTY_SELECTION,
  move,
  only,
  type Selection,
  selectAll,
  selectedInOrder,
} from "./selection";

/** Brings the focused row into view, if it's rendered. */
function reveal(id: string) {
  document
    .querySelector(`[data-sb-row="${CSS.escape(id)}"]`)
    ?.scrollIntoView({ block: "nearest" });
}

export function useRowSelection(rowIds: readonly string[], clearKey: string) {
  const [selection, setSelection] = useState<Selection>(EMPTY_SELECTION);

  // biome-ignore lint/correctness/useExhaustiveDependencies: reset when the list changes.
  useEffect(() => setSelection(EMPTY_SELECTION), [clearKey]);

  const onRowClick = useCallback(
    (id: string, e: MouseEvent) =>
      setSelection((s) =>
        click(s, rowIds, id, {
          shift: e.shiftKey,
          toggle: e.ctrlKey || e.metaKey,
        }),
      ),
    [rowIds],
  );

  /** Shift-click shouldn't also select the page's text. */
  const onRowMouseDown = useCallback((e: MouseEvent) => {
    if (e.shiftKey) e.preventDefault();
  }, []);

  /**
   * Applies the right-click rule and returns the rows the menu acts on, in
   * visible order.
   */
  const onRowContextMenu = useCallback(
    (id: string): string[] => {
      const next = contextClick(selection, id);
      setSelection(next);
      return selectedInOrder(next, rowIds);
    },
    [selection, rowIds],
  );

  const onKeyDown = useCallback(
    (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setSelection(EMPTY_SELECTION);
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
        e.preventDefault();
        setSelection(selectAll(rowIds));
      } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const next = move(
          selection,
          rowIds,
          e.key === "ArrowDown" ? 1 : -1,
          e.shiftKey,
        );
        setSelection(next);
        if (next.focus) reveal(next.focus);
      }
    },
    [selection, rowIds],
  );

  /** Selects just this row, as a click would. */
  const selectOnly = useCallback((id: string) => setSelection(only(id)), []);

  return {
    selectedIds: selection.ids,
    selectOnly,
    onRowClick,
    onRowMouseDown,
    onRowContextMenu,
    onKeyDown,
  };
}
