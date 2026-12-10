// The Processing tab's view of the Analysis Queue, as pure functions: labels,
// counts, progress and time remaining from a QueueSummary, and keeping a
// loaded page of Queue Items current as change events arrive.
import type {
  QueueChanged,
  QueueFilter,
  QueueItem,
  QueueItemStatus,
  QueueSummary,
} from "./api";

export const STATUS_LABELS: Record<QueueItemStatus, string> = {
  running: "Running",
  queued: "Queued",
  done: "Done",
  failed: "Failed",
};

/** The status filter's choices, in the order the tab shows them. */
export const FILTERS: { value: QueueFilter; label: string }[] = [
  { value: "all", label: "All" },
  { value: "running", label: STATUS_LABELS.running },
  { value: "queued", label: STATUS_LABELS.queued },
  { value: "done", label: STATUS_LABELS.done },
  { value: "failed", label: STATUS_LABELS.failed },
];

/** What a Queue Item is doing, in words: its Phase while it runs. */
export function phaseLabel(
  item: Pick<QueueItem, "status" | "phase" | "engine">,
): string {
  if (item.status !== "running") return STATUS_LABELS[item.status];
  switch (item.phase) {
    case "decoding":
      return "Decoding";
    case "analysing":
      return item.engine ? `Analysing with ${item.engine}` : "Analysing";
    case "saving":
      return "Saving";
    default:
      return "Starting";
  }
}

/** The number on the Processing tab: items queued or running. */
export const badgeCount = (s: QueueSummary | null): number =>
  s ? s.running + s.queued : 0;

/** Counts for the summary header, in the order shown. */
export function summaryCounts(
  s: QueueSummary,
): { status: QueueItemStatus; label: string; count: number }[] {
  return (["running", "queued", "done", "failed"] as const).map((status) => ({
    status,
    label: STATUS_LABELS[status],
    count: s[status],
  }));
}

/** How many items `filter` lists, as the filter's choices show. */
export function filterTotal(s: QueueSummary, filter: QueueFilter): number {
  return filter === "all"
    ? s.running + s.queued + s.done + s.failed
    : s[filter];
}

/** How far through the current batch the queue is, 0-1. */
export function overallProgress(s: QueueSummary): number {
  return s.batchTotal > 0 ? Math.min(1, s.batchFinished / s.batchTotal) : 0;
}

/** The mean of the recent items' times, or null with none to go by. */
export function averageItemMs(recentMs: readonly number[]): number | null {
  if (recentMs.length === 0) return null;
  return recentMs.reduce((a, b) => a + b, 0) / recentMs.length;
}

/**
 * Estimated time until the queue is empty, in ms: each queued item takes the
 * recent average, each running item the rest of it, spread over Parallelism.
 * Null when the queue is idle or there's no recent item to go by.
 */
export function timeRemainingMs(s: QueueSummary, now: number): number | null {
  if (s.running + s.queued === 0) return null;
  const avg = averageItemMs(s.recentMs);
  if (avg === null) return null;
  const running = s.runningStartedAt.reduce(
    (sum, started) => sum + Math.max(0, avg - (now - started)),
    0,
  );
  return (s.queued * avg + running) / Math.max(1, s.parallelism);
}

/** How long an item has run (while running) or took (once finished). */
export function itemElapsedMs(item: QueueItem, now: number): number | null {
  if (item.startedAt === null) return null;
  if (item.status === "running") return Math.max(0, now - item.startedAt);
  return item.finishedAt === null ? null : item.finishedAt - item.startedAt;
}

/** `850ms`, `45s`, `3m 07s` or `1h 05m`. */
export function formatDuration(ms: number): string {
  if (ms < 1000) return `${Math.max(0, Math.round(ms))}ms`;
  const totalSec = Math.floor(ms / 1000);
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  if (h > 0) return `${h}h ${pad(m)}m`;
  if (m > 0) return `${m}m ${pad(s)}s`;
  return `${s}s`;
}

/**
 * Whether the loaded pages must be reloaded after `changed`: when the event
 * carries no items, or when an item changed status, since that moves it in
 * the list (running items first, then queued, then finished).
 */
export function needsReload(
  prev: QueueSummary | null,
  changed: QueueChanged,
): boolean {
  if (changed.items === null || prev === null) return true;
  const next = changed.summary;
  return (
    prev.running !== next.running ||
    prev.queued !== next.queued ||
    prev.done !== next.done ||
    prev.failed !== next.failed
  );
}

/**
 * Puts changed items into a loaded page, in place. Returns the same array
 * when nothing on the page changed.
 */
export function patchPage(
  rows: QueueItem[],
  changed: ReadonlyMap<number, QueueItem>,
): QueueItem[] {
  let out: QueueItem[] | null = null;
  rows.forEach((row, i) => {
    const fresh = changed.get(row.id);
    if (fresh && fresh !== row) {
      out ??= rows.slice();
      out[i] = fresh;
    }
  });
  return out ?? rows;
}
