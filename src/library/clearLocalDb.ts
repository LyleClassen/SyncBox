// What Clear Local DB deletes and keeps, as shown in Settings, and when it
// can't run.

/** Everything a Clear Local DB deletes. */
export const CLEARED = [
  "Tracks, Playlists and Cues copied from Rekordbox",
  "Analysis Results, Analysis History and Phase Timings",
  "the Analysis Queue",
  "Peaks and Beat Grids",
  "Reference Lookup matches and Reference Values",
] as const;

/** Everything a Clear Local DB keeps: the Settings. */
export const KEPT = [
  "Engine and Aspect switches",
  "Parallelism",
  "AcoustID User Key and lookup consent",
] as const;

/** The confirmation dialog's text. */
export function clearDescription(): string {
  return [
    `Deletes ${list(CLEARED)}.`,
    `Keeps ${list(KEPT)}.`,
    "A running Reference Lookup and all analysis stop first. Your Rekordbox Library isn't changed, and a Sync runs straight after.",
  ].join(" ");
}

/** Why Clear Local DB can't run now, or `null` when it can. */
export function clearBlockedReason(state: {
  isSyncing: boolean;
  isClearing: boolean;
}): string | null {
  if (state.isClearing) return "Clearing…";
  if (state.isSyncing) return "A Sync is running";
  return null;
}

function list(items: readonly string[]): string {
  if (items.length <= 1) return items.join("");
  return `${items.slice(0, -1).join("; ")}; and ${items[items.length - 1]}`;
}
