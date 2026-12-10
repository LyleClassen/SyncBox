// The Processing tab's view of the Analysis Queue, as pure functions: labels,
// counts, progress and time remaining from a QueueSummary, and keeping a
// loaded page of Queue Items current as change events arrive.
import type {
  QueueAction,
  QueueChanged,
  QueueFilter,
  QueueItem,
  QueueItemStatus,
  QueueRunState,
  QueueSummary,
} from "./api";
import { aspectLabel } from "./settingsView";

export const STATUS_LABELS: Record<QueueItemStatus, string> = {
  running: "Running",
  queued: "Queued",
  done: "Done",
  failed: "Failed",
  canceled: "Canceled",
  killed: "Killed",
};

export const FILTER_LABELS: Record<QueueFilter, string> = {
  all: "All",
  running: STATUS_LABELS.running,
  queued: STATUS_LABELS.queued,
  done: STATUS_LABELS.done,
  failed: STATUS_LABELS.failed,
  stopped: "Stopped",
};

/** The status filter's choices, in the order the tab shows them. */
export const FILTERS: { value: QueueFilter; label: string }[] = (
  ["all", "running", "queued", "done", "failed", "stopped"] as const
).map((value) => ({ value, label: FILTER_LABELS[value] }));

export const RUN_STATE_LABELS: Record<QueueRunState, string> = {
  running: "Running",
  paused: "Paused",
  idle: "Idle",
};

/** Clear queue asks first when more items than this are queued. */
export const CLEAR_QUEUE_CONFIRM_ABOVE = 20;

/** Which queue-wide controls make sense now. */
export interface QueueControls {
  pause: boolean;
  resume: boolean;
  stop: boolean;
  kill: boolean;
  clearFinished: boolean;
  clearQueue: boolean;
  retryFailed: boolean;
}

export function queueControls(s: QueueSummary | null): QueueControls {
  if (!s) {
    return {
      pause: false,
      resume: false,
      stop: false,
      kill: false,
      clearFinished: false,
      clearQueue: false,
      retryFailed: false,
    };
  }
  return {
    pause: s.state === "running",
    resume: s.state === "paused",
    stop: s.queued > 0,
    kill: s.running + s.queued > 0,
    clearFinished: s.done + s.failed + s.canceled + s.killed > 0,
    clearQueue: s.queued > 0,
    retryFailed: s.failed > 0,
  };
}

/** A control for one Queue Item, as its menu offers it. */
export interface ItemAction {
  label: string;
  action: QueueAction;
}

/**
 * What can be done to one item: a running item can be killed; a queued one
 * moved or removed. Finished items have none.
 */
export function itemActions(item: QueueItem): ItemAction[] {
  const itemId = item.id;
  switch (item.status) {
    case "running":
      return [{ label: "Kill", action: { kind: "killItem", itemId } }];
    case "queued":
      return [
        {
          label: "Move to front",
          action: { kind: "moveItem", itemId, to: "front" },
        },
        { label: "Move up", action: { kind: "moveItem", itemId, to: "up" } },
        {
          label: "Move down",
          action: { kind: "moveItem", itemId, to: "down" },
        },
        { label: "Remove", action: { kind: "removeItem", itemId } },
      ];
    default:
      return [];
  }
}

/** What a Queue Item is doing, in words: its Phase while it runs. */
export function phaseLabel(
  item: Pick<QueueItem, "status" | "phase" | "engine" | "aspects">,
): string {
  if (item.status !== "running") return STATUS_LABELS[item.status];
  switch (item.phase) {
    case "decoding":
      return "Decoding";
    case "analysing": {
      const what = item.aspects?.length
        ? `Analysing ${item.aspects.map(aspectLabel).join(", ")}`
        : "Analysing";
      return item.engine ? `${what} with ${item.engine}` : what;
    }
    case "saving":
      return "Saving";
    default:
      return "Starting";
  }
}

/** The number on the Processing tab: items queued or running. */
export const badgeCount = (s: QueueSummary | null): number =>
  s ? s.running + s.queued : 0;

/** Counts for the summary header, in the order shown. Stopped items are
 * shown only when there are some. */
export function summaryCounts(
  s: QueueSummary,
): { status: QueueFilter; label: string; count: number }[] {
  const counts = (["running", "queued", "done", "failed"] as const).map(
    (status) => ({ status, label: FILTER_LABELS[status], count: s[status] }),
  );
  const stopped = filterTotal(s, "stopped");
  return stopped > 0
    ? [
        ...counts,
        { status: "stopped", label: FILTER_LABELS.stopped, count: stopped },
      ]
    : counts;
}

/** How many items `filter` lists, as the filter's choices show. */
export function filterTotal(s: QueueSummary, filter: QueueFilter): number {
  switch (filter) {
    case "all":
      return s.running + s.queued + s.done + s.failed + s.canceled + s.killed;
    case "stopped":
      return s.canceled + s.killed;
    default:
      return s[filter];
  }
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
    prev.failed !== next.failed ||
    prev.canceled !== next.canceled ||
    prev.killed !== next.killed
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
