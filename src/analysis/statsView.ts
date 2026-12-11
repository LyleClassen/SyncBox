// The Processing tab's Stats view, as pure functions: formatting the speed
// figures, the per-Engine table rows, each Aspect's Engines fastest first,
// the Phase breakdown and the refetch throttle.
import type { AnalysisStats, AspectEntry, StatsPhase } from "./api";
import { formatDuration } from "./queueView";
import { aspectLabel } from "./settingsView";

/** While the queue runs, Stats refetch at most this often. */
export const STATS_REFRESH_MS = 3000;

export const EMPTY_TITLE = "No timings yet";
export const EMPTY_DESCRIPTION =
  "Analyse some Tracks to see how fast each Engine is.";

const NONE = "—";

/** A duration: "850 ms", "1.2 s", or "1m 05s" from a minute up. */
export function formatMs(ms: number | null): string {
  if (ms === null) return NONE;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} s`;
  return formatDuration(ms);
}

/** A time per minute of audio, such as "1.4 s / min". */
export function formatPerMin(ms: number | null): string {
  return ms === null ? NONE : `${formatMs(ms)} / min`;
}

/** A figure with the run count it's worked out from: "1.2 s (n=37)". */
export function withRuns(text: string, runs: number): string {
  return `${text} (n=${runs})`;
}

/** An Aspect group's label: "BPM + Key", or "all Aspects" when unknown. */
export function groupLabel(aspects: string[]): string {
  return aspects.length === 0
    ? "all Aspects"
    : aspects.map(aspectLabel).join(" + ");
}

/** "shared with Key, Bitrate", or null for a group of one Aspect. */
export function sharedText(sharedWith: string[]): string | null {
  return sharedWith.length === 0
    ? null
    : `shared with ${sharedWith.map(aspectLabel).join(", ")}`;
}

export interface EngineRow {
  key: string;
  engine: string;
  version: string;
  isCurrent: boolean;
  aspects: string;
  isShared: boolean;
  /** Why the row looks different, such as it being from older history. */
  note: string | null;
  runs: number;
  failures: number;
  median: string;
  p95: string;
  mean: string;
  perMin: string;
}

const byText = (a: string, b: string) =>
  a.localeCompare(b, undefined, { numeric: true });

/** The per-Engine table: by Engine, newest version first, then by group. */
export function engineRows(stats: AnalysisStats): EngineRow[] {
  return stats.engines
    .map((g) => ({
      key: `${g.engine}|${g.version}|${g.aspects.join(",")}`,
      engine: g.engine,
      version: g.version,
      isCurrent: g.isCurrent,
      aspects: groupLabel(g.aspects),
      isShared: g.shared,
      note: g.fromHistoryOnly ? "from older history" : null,
      runs: g.runs,
      failures: g.failures,
      median: withRuns(formatMs(g.medianMs), g.runs),
      p95: withRuns(formatMs(g.p95Ms), g.runs),
      mean: withRuns(formatMs(g.meanMs), g.runs),
      perMin: withRuns(formatPerMin(g.medianMsPerMin), g.perMinuteRuns),
    }))
    .sort(
      (a, b) =>
        byText(a.engine, b.engine) ||
        byText(b.version, a.version) ||
        byText(a.aspects, b.aspects),
    );
}

export interface AspectComparisonEntry {
  key: string;
  engine: string;
  version: string;
  /** Median time per minute of audio, with its run count. */
  text: string;
  sharedText: string | null;
}

export interface AspectComparison {
  aspect: string;
  label: string;
  entries: AspectComparisonEntry[];
}

/**
 * Fastest first by median time per minute of audio. Entries without one go
 * last, the most runs first.
 */
function fastestFirst(a: AspectEntry, b: AspectEntry): number {
  if (a.medianMsPerMin !== null && b.medianMsPerMin !== null)
    return a.medianMsPerMin - b.medianMsPerMin;
  if (a.medianMsPerMin !== null) return -1;
  if (b.medianMsPerMin !== null) return 1;
  return b.runs - a.runs;
}

/** Each Aspect's Engines, fastest first. */
export function aspectComparison(stats: AnalysisStats): AspectComparison[] {
  return stats.aspects.map((a) => ({
    aspect: a.aspect,
    label: aspectLabel(a.aspect),
    entries: [...a.entries].sort(fastestFirst).map((e) => ({
      key: `${e.engine}|${e.version}|${e.sharedWith.join(",")}`,
      engine: e.engine,
      version: e.version,
      text: withRuns(formatPerMin(e.medianMsPerMin), e.perMinuteRuns),
      sharedText: sharedText(e.sharedWith),
    })),
  }));
}

export const PHASE_LABELS: Record<StatsPhase, string> = {
  checking: "Checking",
  decoding: "Decoding",
  analysing: "Analysing",
  saving: "Saving",
};

const PHASE_ORDER: StatsPhase[] = [
  "checking",
  "decoding",
  "analysing",
  "saving",
];

export interface PhaseBar {
  phase: StatsPhase;
  label: string;
  /** 0–100. */
  percent: number;
  text: string;
}

/** The Phase breakdown in Phase order, leaving out Phases with no runs. */
export function phaseBars(stats: AnalysisStats): PhaseBar[] {
  return PHASE_ORDER.flatMap((phase) => {
    const p = stats.phases.find((x) => x.phase === phase);
    if (!p || p.runs === 0) return [];
    const percent = p.share * 100;
    return [
      {
        phase,
        label: PHASE_LABELS[phase],
        percent,
        text: `${Math.round(percent)}% · median ${withRuns(formatMs(p.medianMs), p.runs)}`,
      },
    ];
  });
}

/** Whether there is nothing to show yet. */
export function isEmpty(stats: AnalysisStats | null): boolean {
  return (
    !stats ||
    (stats.engines.length === 0 &&
      stats.aspects.length === 0 &&
      stats.totalRuns === 0)
  );
}

/**
 * How long to wait before refetching: 0 to fetch now, or what's left of
 * `minGapMs` since the last fetch.
 */
export function refetchDelay(
  lastFetchAt: number | null,
  now: number,
  minGapMs = STATS_REFRESH_MS,
): number {
  if (lastFetchAt === null) return 0;
  return Math.max(0, lastFetchAt + minGapMs - now);
}
