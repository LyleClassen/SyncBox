// Typed wrappers for the Rust Reference Lookup commands (src-tauri/src/reference/commands.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { EnqueueTarget } from "../analysis/api";

/** What a Reference Lookup still needs before it can run. */
export interface ReferenceStatus {
  /** Why this build can't look Tracks up at all. */
  unavailableReason: string | null;
  /** Whether a user key is stored. The key itself is never sent here. */
  hasUserKey: boolean;
  /** Whether the user agreed to what a lookup sends. */
  isConfirmed: boolean;
  /** The run going on now, if any. */
  progress: LookupProgress | null;
}

/** How far the current run is. */
export interface LookupProgress {
  done: number;
  /** Includes those waiting for a Fingerprint. */
  left: number;
  /** Tracks waiting for the Analysis Queue to fingerprint them. */
  fingerprinting: number;
  /** Set while waiting to try a Track again. */
  waiting: {
    reason: string;
    /** The whole wait, not what is left of it. */
    seconds: number;
  } | null;
  /** The user stopped it, and the last request is still ending. */
  isStopping: boolean;
  /**
   * The Analysis Queue is paused while Tracks wait for their Fingerprint,
   * so they wait until it is resumed.
   */
  queuePaused: boolean;
}

/** What starting a lookup did. */
export interface LookupStarted {
  queued: number;
  /** To be looked up once the Analysis Queue has fingerprinted them. */
  fingerprintFirst: number;
  /** Already waiting in the current run. */
  already: number;
  /** Left out: looked up before, with an answer. */
  answered: number;
}

/** How a run went. */
export interface LookupSummary {
  matched: number;
  noMatch: number;
  failed: number;
  /** Matches that got a BPM or key from AcousticBrainz. */
  withValues: number;
  /** Matches AcousticBrainz publishes nothing for. */
  withoutValues: number;
  /** Matches whose values couldn't be fetched, or weren't asked for because
   * AcousticBrainz was down; tried again next lookup. The match is kept, so
   * these never count as failed. */
  valuesFailed: number;
  /** Matches that got genres from MusicBrainz. */
  withGenres: number;
  /** Matches MusicBrainz has no genres for. */
  withoutGenres: number;
  /** Matches whose genres couldn't be fetched, or weren't asked for because
   * MusicBrainz was down; tried again next lookup. */
  genresFailed: number;
  /** Not looked up because their Fingerprint didn't arrive: its Queue Item
   * failed, or was killed, removed or canceled. Tried again next lookup. */
  notFingerprinted: number;
  /** Not looked up because the run ended early. */
  left: number;
  /** The user stopped it. */
  isCanceled: boolean;
  /** The problem that ended it early. */
  stopped: string | null;
}

export type LookupEvent =
  | { kind: "track"; trackId: string }
  | { kind: "progress"; progress: LookupProgress }
  | { kind: "finished"; summary: LookupSummary };

/** A Track's last lookup. Tracks never looked up have none. */
export interface ReferenceMatch {
  trackId: string;
  /** "rejected": matched, but the user said the match is wrong. */
  status: "matched" | "noMatch" | "failed" | "rejected";
  /** 0–1. */
  score: number | null;
  title: string | null;
  artist: string | null;
  /** Why it failed. */
  error: string | null;
  /** How fetching the matched recording's Reference Values last ended:
   * "none" when AcousticBrainz publishes nothing for it. Null if never
   * fetched. */
  valuesStatus: "found" | "none" | "failed" | null;
  /** Published by AcousticBrainz, not the truth. */
  referenceBpm: number | null;
  /** Canonical, as Analysis Results store keys. */
  referenceKey: string | null;
  /** How fetching the matched recording's MusicBrainz genres last ended:
   * "none" when it and its release group have none. Null if never fetched. */
  genresStatus: "found" | "none" | "failed" | null;
  /** Tagged on MusicBrainz, most votes first. */
  referenceGenres: GenreVotes[] | null;
}

/** A genre and how many MusicBrainz users voted for it. */
export interface GenreVotes {
  label: string;
  votes: number;
}

/** What rejecting matches did. */
export interface Rejected {
  rejected: number;
  /** Left alone: they had no match to reject. */
  skipped: number;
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

/** Looks Tracks up in the background, except those with an answer unless
 * `again`. Looking up again replaces an answer, but a failure keeps it. */
export const referenceLookUp = (target: EnqueueTarget, again = false) =>
  invoke<LookupStarted>("reference_look_up", { target, again });

/** Marks these Tracks' matches as wrong; those without one are skipped. */
export const rejectReferenceMatches = (trackIds: string[]) =>
  invoke<Rejected>("reference_reject", { trackIds });

/** Ends the current run, keeping what it found. */
export const stopReferenceLookup = () => invoke<void>("reference_stop");

export const getReferenceMatches = (trackIds: string[]) =>
  invoke<ReferenceMatch[]>("get_reference_matches", { trackIds });

export const onReferenceLookup = (
  handler: (event: LookupEvent) => void,
): Promise<UnlistenFn> =>
  listen<LookupEvent>("reference-lookup", (e) => handler(e.payload));

/** How an Engine's value compares with the Reference Value. */
export type AccuracyOutcome =
  | "match"
  | "halfOrDouble"
  | "related"
  | "different"
  /** Genre only: one side has no label mapped to a family. */
  | "notComparable";

/** What the Tracks the Accuracy tab covers have. */
export interface AccuracyCoverage {
  /** Answered lookups: matched, no match or rejected. Failures aren't. */
  lookedUp: number;
  matched: number;
  /** Never compared: the user said the match is wrong. */
  rejected: number;
  /** Matched, with a Reference BPM. */
  withBpm: number;
  /** Matched, with a Reference key. */
  withKey: number;
  /** Matched, with MusicBrainz genres. */
  withGenre: number;
}

/** One Engine version's agreement for one Aspect. */
export interface AccuracyGroup {
  engine: string;
  version: string;
  isCurrent: boolean;
  aspect: string;
  /** Tracks compared: the sum of every outcome's count. Not comparable
   * Tracks aren't included. */
  compared: number;
  /** Every outcome the Aspect can have, zeros included. */
  outcomes: { outcome: AccuracyOutcome; count: number }[];
  /** Genre only: Tracks left out because one side has no mapped label. */
  notComparable: number;
}

export interface ReferenceAccuracy {
  coverage: AccuracyCoverage;
  groups: AccuracyGroup[];
}

/** A Track where an Engine doesn't match the Reference Value. */
export interface AccuracyTrack {
  trackId: string;
  title: string | null;
  artist: string | null;
  outcome: AccuracyOutcome;
  /** A number for BPM, canonical text for key, and labels for genre: those
   * the Engine is judged on, by rank. */
  engineValue: number | string | string[] | null;
  /** As engineValue; for genre, MusicBrainz's genres by votes. */
  referenceValue: number | string | string[] | null;
}

/** How often each Engine version agrees with the Reference BPM, key and genre. */
export const getReferenceAccuracy = () =>
  invoke<ReferenceAccuracy>("get_reference_accuracy");

/** The Tracks where an Engine version's Aspect doesn't match. */
export const getReferenceDisagreements = (
  engine: string,
  version: string,
  aspect: string,
) =>
  invoke<AccuracyTrack[]>("get_reference_disagreements", {
    engine,
    version,
    aspect,
  });
