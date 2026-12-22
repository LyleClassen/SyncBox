// Typed wrappers for the Rust Reference Lookup commands (src-tauri/src/reference/commands.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** What a Reference Lookup still needs before it can run. */
export interface ReferenceStatus {
  /** Why this build can't look Tracks up at all. */
  unavailableReason: string | null;
  /** Whether a user key is stored. The key itself is never sent here. */
  hasUserKey: boolean;
  /** Whether the user agreed to what a lookup sends. */
  isConfirmed: boolean;
}

/** What starting a lookup did. */
export interface LookupStarted {
  queued: number;
  /** Left out: they have to be analysed first. */
  withoutFingerprint: number;
  /** Already waiting in the current run. */
  already: number;
}

/** How a run went. */
export interface LookupSummary {
  matched: number;
  noMatch: number;
  failed: number;
  /** Why it ended before every Track was looked up. */
  stopped: string | null;
}

export type LookupEvent =
  | { kind: "track"; trackId: string }
  | { kind: "finished"; summary: LookupSummary };

/** A Track's last lookup. Tracks never looked up have none. */
export interface ReferenceMatch {
  trackId: string;
  status: "matched" | "noMatch" | "failed";
  /** 0–1. */
  score: number | null;
  title: string | null;
  artist: string | null;
  /** Why it failed. */
  error: string | null;
}

/** Last lookups by Track id. */
export type MatchesByTrack = Record<string, ReferenceMatch>;

export const getReferenceStatus = () =>
  invoke<ReferenceStatus>("reference_status");

/** Stores the user's AcoustID key; a blank one removes it. */
export const setReferenceUserKey = (key: string) =>
  invoke<ReferenceStatus>("reference_set_user_key", { key });

export const confirmReferenceLookup = () =>
  invoke<ReferenceStatus>("reference_confirm");

/** Looks these Tracks up in the background. */
export const referenceLookUp = (trackIds: string[]) =>
  invoke<LookupStarted>("reference_look_up", { trackIds });

export const getReferenceMatches = (trackIds: string[]) =>
  invoke<ReferenceMatch[]>("get_reference_matches", { trackIds });

export const onReferenceLookup = (
  handler: (event: LookupEvent) => void,
): Promise<UnlistenFn> =>
  listen<LookupEvent>("reference-lookup", (e) => handler(e.payload));
