// Typed wrappers for the Rust analysis commands (src-tauri/src/analysis/commands.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** What adding Tracks to the Analysis Queue did. */
export interface Enqueued {
  /** Newly queued. */
  queued: number;
  /** Already queued or running, so left alone. */
  already: number;
}

/** One stored Analysis Result: one Engine's value of one Aspect. */
export interface AnalysisResult {
  trackId: string;
  engine: string;
  aspect: string;
  /** BPM is a number; key is a canonical key name such as "Am" or "F#". */
  value: number | string | null;
  confidence: number | null;
}

export interface ItemFinished {
  trackId: string;
  status: "done" | "failed";
}

export const analyseTracks = (trackIds: string[]) =>
  invoke<Enqueued>("analyse_tracks", { trackIds });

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
