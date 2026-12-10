// The Processing tab's item list, loaded a page at a time with
// `analysis_snapshot` as it scrolls into view, so no IPC call carries
// thousands of rows. Change events patch loaded rows in place, or, when
// items moved, reload the pages in view.
import { useCallback, useEffect, useRef, useState } from "react";
import {
  analysisSnapshot,
  type QueueChanged,
  type QueueFilter,
  type QueueItem,
  type QueueSummary,
} from "../../analysis/api";
import { needsReload, patchPage } from "../../analysis/queueView";

export const PAGE_SIZE = 100;

interface Page {
  /** The load generation this page was read in. */
  gen: number;
  rows: QueueItem[];
}

/** Rows `first` to `last` (inclusive) are on screen. */
export interface RowRange {
  first: number;
  last: number;
}

export function useQueuePages(
  filter: QueueFilter,
  change: QueueChanged | null,
  range: RowRange,
  /** How many items the filter lists. */
  total: number,
) {
  const [pages, setPages] = useState<Map<number, Page>>(new Map());
  // Bumped whenever loaded pages may be out of order; pages read in an
  // older generation are reloaded when in view.
  const [gen, setGen] = useState(0);
  const genRef = useRef(0);
  // The generation the current filter started in; older pages were read
  // with another filter.
  const filterGen = useRef(0);
  const inFlight = useRef(new Set<string>());
  const prevSummary = useRef<QueueSummary | null>(null);

  const invalidate = useCallback(() => {
    genRef.current += 1;
    setGen(genRef.current);
  }, []);

  // A new filter starts from nothing.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset on filter change only.
  useEffect(() => {
    setPages(new Map());
    invalidate();
    filterGen.current = genRef.current;
  }, [filter, invalidate]);

  useEffect(() => {
    if (!change) return;
    const reload = needsReload(prevSummary.current, change);
    prevSummary.current = change.summary;
    const items = change.items;
    if (items && items.length > 0) {
      const byId = new Map(items.map((i) => [i.id, i]));
      setPages((prev) => {
        let next: Map<number, Page> | null = null;
        for (const [n, page] of prev) {
          const rows = patchPage(page.rows, byId);
          if (rows !== page.rows) {
            next ??= new Map(prev);
            next.set(n, { ...page, rows });
          }
        }
        return next ?? prev;
      });
    }
    if (reload) invalidate();
  }, [change, invalidate]);

  // Load each page in view that's missing or from an older generation.
  useEffect(() => {
    const firstPage = Math.floor(Math.max(0, range.first) / PAGE_SIZE);
    const lastPage = Math.floor(Math.max(0, range.last) / PAGE_SIZE);
    for (let n = firstPage; n <= lastPage; n++) {
      if (n > 0 && n * PAGE_SIZE >= total) break;
      if ((pages.get(n)?.gen ?? -1) >= gen) continue;
      const key = `${filter}:${gen}:${n}`;
      if (inFlight.current.has(key)) continue;
      inFlight.current.add(key);
      const pageGen = gen;
      analysisSnapshot(filter, { offset: n * PAGE_SIZE, limit: PAGE_SIZE })
        .then((snap) => {
          if (pageGen < filterGen.current) return;
          // A newer reload may have overtaken this one: keep the newest.
          setPages((prev) =>
            (prev.get(n)?.gen ?? -1) > pageGen
              ? prev
              : new Map(prev).set(n, { gen: pageGen, rows: snap.items }),
          );
        })
        // The rows stay as placeholders; the next change loads them again.
        .catch(() => {})
        .finally(() => inFlight.current.delete(key));
    }
  }, [filter, gen, pages, range.first, range.last, total]);

  const rowAt = useCallback(
    (index: number): QueueItem | undefined =>
      pages.get(Math.floor(index / PAGE_SIZE))?.rows[index % PAGE_SIZE],
    [pages],
  );

  return rowAt;
}
