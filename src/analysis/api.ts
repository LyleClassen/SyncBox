// Typed wrappers for the Rust analysis commands (src-tauri/src/analysis/commands.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** What adding Tracks to the Analysis Queue did. */
export interface Enqueued {
  /** Newly queued. */
  queued: number;
  /** Left out: every result they need is stored at the current Engine version. */
  skipped: number;
  /** Already queued or running, so left alone. */
  already: number;
}

/** What to queue for analysis. */
export type EnqueueTarget =
  | { kind: "tracks"; trackIds: string[] }
  | { kind: "playlist"; playlistId: string }
  | { kind: "all" };

/** One entry of a ranked label list, such as a genre. */
export interface RankedLabel {
  label: string;
  /** 0–1. */
  confidence: number;
}

/** One stored Analysis Result: one Engine's value of one Aspect. */
export interface AnalysisResult {
  trackId: string;
  engine: string;
  aspect: string;
  /**
   * BPM is a number; key is a canonical key name such as "Am" or "F#";
   * genre is up to five ranked labels, highest confidence first.
   */
  value: number | string | RankedLabel[] | null;
  confidence: number | null;
}

export interface ItemFinished {
  trackId: string;
  status: "done" | "failed";
}

/**
 * Queues a target's Tracks. Stored results at the current Engine version are
 * skipped unless `force` is set. Resolves as soon as the items are stored.
 */
export const analysisEnqueue = (target: EnqueueTarget, force = false) =>
  invoke<Enqueued>("analysis_enqueue", { target, force });

export const getAnalysisResults = (trackIds: string[]) =>
  invoke<AnalysisResult[]>("get_analysis_results", { trackIds });

export const onAnalysisItemFinished = (
  handler: (finished: ItemFinished) => void,
): Promise<UnlistenFn> =>
  listen<ItemFinished>("analysis-item-finished", (e) => handler(e.payload));

/** A Track's results, keyed by `engine:aspect`. */
export type TrackResults = Record<string, AnalysisResult["value"]>;
/** Results by Track id. */
export type ResultsByTrack = Record<string, TrackResults>;

export const resultKey = (engine: string, aspect: string) =>
  `${engine}:${aspect}`;

/** Groups results by Track. Tracks without results are absent. */
export function groupResults(results: AnalysisResult[]): ResultsByTrack {
  const out: ResultsByTrack = {};
  for (const r of results) {
    out[r.trackId] ??= {};
    out[r.trackId][resultKey(r.engine, r.aspect)] = r.value;
  }
  return out;
}

// ── Analysis Queue (the Processing tab) ──────────────────────────────────────

/** Whether the queue is working through items, held by Pause, or empty. */
export type QueueRunState = "running" | "paused" | "idle";

/** The Analysis Queue at a glance. */
export interface QueueSummary {
  running: number;
  queued: number;
  done: number;
  failed: number;
  canceled: number;
  killed: number;
  state: QueueRunState;
  /** Items finished in the current batch. 0 when the queue is idle. */
  batchFinished: number;
  /** Finished, running and queued items in the current batch. */
  batchTotal: number;
  /** How long the most recent done items took, newest first, in ms. */
  recentMs: number[];
  /** When each running item started, ms since the UNIX epoch. */
  runningStartedAt: number[];
  /** How many items may run at once. */
  parallelism: number;
}

export type QueueItemStatus =
  | "queued"
  | "running"
  | "done"
  | "failed"
  | "canceled"
  | "killed";
/** `stopped` lists canceled and killed items. */
export type QueueFilter =
  | "all"
  | "running"
  | "queued"
  | "done"
  | "failed"
  | "stopped";
export type PhaseName = "decoding" | "analysing" | "saving";

/** One Queue Item as the Processing tab shows it. */
export interface QueueItem {
  id: number;
  trackId: string;
  title: string;
  artist: string;
  status: QueueItemStatus;
  /** While running. */
  phase: PhaseName | null;
  /** The Engine, while analysing. */
  engine: string | null;
  /** The Aspects the Engine is computing, while analysing. */
  aspects: string[] | null;
  error: string | null;
  queuedAt: number;
  startedAt: number | null;
  finishedAt: number | null;
}

export interface QueueSnapshot {
  summary: QueueSummary;
  /** How many items match the filter. */
  total: number;
  offset: number;
  items: QueueItem[];
}

export interface QueueChanged {
  summary: QueueSummary;
  /** The changed items, or null when the shown pages should be reloaded. */
  items: QueueItem[] | null;
}

/** The queue's summary and the items in `range` of the filtered list. */
export const analysisSnapshot = (
  filter: QueueFilter,
  range: { offset: number; limit: number },
) => invoke<QueueSnapshot>("analysis_snapshot", { filter, range });

/** Where to move a queued item. */
export type QueueMove = "up" | "down" | "front";

/** One of the Processing tab's queue controls. */
export type QueueAction =
  | { kind: "pause" }
  | { kind: "resume" }
  | { kind: "stop" }
  | { kind: "kill" }
  | { kind: "killItem"; itemId: number }
  | { kind: "removeItem"; itemId: number }
  | { kind: "moveItem"; itemId: number; to: QueueMove }
  | { kind: "clearFinished" }
  | { kind: "clearQueue" }
  | { kind: "retryFailed" };

/** Runs a queue control; resolves with how many Queue Items it changed. */
export const analysisControl = (action: QueueAction) =>
  invoke<number>("analysis_control", { action });

/** Sent at most about ten times a second while the queue changes. */
export const onAnalysisQueueChanged = (
  handler: (changed: QueueChanged) => void,
): Promise<UnlistenFn> =>
  listen<QueueChanged>("analysis-queue-changed", (e) => handler(e.payload));

// ── Settings ─────────────────────────────────────────────────────────────────

/** One Aspect as computed by one Engine. */
export interface AspectPair {
  engine: string;
  aspect: string;
}

/** Which Engines run, which (Engine, Aspect) pairs are computed, and the Parallelism. */
export interface AnalysisSettings {
  /** Enabled Engine ids. */
  engines: string[];
  /**
   * Enabled pairs, in Engine then Aspect order. Kept while their Engine is
   * off; a pair is computed only when its Engine is on too.
   */
  pairs: AspectPair[];
  /** How many Queue Items may run at once: 1 up to the cores. */
  parallelism: number;
}

/** One Engine in the registry. */
export interface EngineInfo {
  id: string;
  version: string;
  /** The Aspects it can compute. */
  aspects: string[];
  /** Why it can't run on this machine (a missing model); it can't be turned on then. */
  unavailableReason: string | null;
  /** The licence of what it runs, when Settings should show it. */
  licence: string | null;
}

/** What the Settings tab offers. */
export interface EngineCatalog {
  engines: EngineInfo[];
  /** Every Aspect SyncBox knows, in display order. */
  aspects: string[];
  /** The most Parallelism allowed. */
  cores: number;
}

export const getAnalysisSettings = () =>
  invoke<AnalysisSettings>("analysis_settings_get");

/** Stores Settings; resolves with them as stored (put in range). */
export const setAnalysisSettings = (settings: AnalysisSettings) =>
  invoke<AnalysisSettings>("analysis_settings_set", { settings });

export const getAnalysisEngines = () =>
  invoke<EngineCatalog>("analysis_engines");

// ── Stats (the Processing tab's Stats view) ─────────────────────────────────

/** Only each Engine's current version, or every version listed separately. */
export type StatsScope = "current" | "every";

/** One Engine version's timings for one Aspect group. */
export interface EngineGroupStats {
  engine: string;
  version: string;
  /** Whether this is the registry's version of the Engine. */
  isCurrent: boolean;
  /** Empty for older history of an Engine no longer registered: all its Aspects. */
  aspects: string[];
  /** More than one Aspect, timed together. */
  shared: boolean;
  /** Made only from history saved before Phase Timings. */
  fromHistoryOnly: boolean;
  /** Done runs, which the timing figures cover. */
  runs: number;
  failures: number;
  medianMs: number | null;
  p95Ms: number | null;
  meanMs: number | null;
  /** Done runs with a known audio length. */
  perMinuteRuns: number;
  /** Median ms per minute of audio. */
  medianMsPerMin: number | null;
}

export type StatsPhase = "checking" | "decoding" | "analysing" | "saving";

/** One Phase's share of the time. */
export interface PhaseStats {
  phase: StatsPhase;
  /** Runs with time in this Phase. */
  runs: number;
  totalMs: number;
  /** 0–1 of every Phase's total. */
  share: number;
  /** Median time per run. */
  medianMs: number | null;
}

/** One Engine group that timed an Aspect. */
export interface AspectEntry {
  engine: string;
  version: string;
  medianMsPerMin: number | null;
  perMinuteRuns: number;
  runs: number;
  shared: boolean;
  /** The group's other Aspects. */
  sharedWith: string[];
}

export interface AspectStats {
  aspect: string;
  entries: AspectEntry[];
}

export interface AnalysisStats {
  engines: EngineGroupStats[];
  phases: PhaseStats[];
  aspects: AspectStats[];
  /** The runs the Phase breakdown covers. */
  totalRuns: number;
}

/** How fast each Engine is at each Aspect, from Analysis History. */
export const getAnalysisStats = (scope: StatsScope) =>
  invoke<AnalysisStats>("analysis_stats", { scope });
