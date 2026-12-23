// Pure helpers for Reference Lookup: when it can run, what its messages say,
// and how a Track's match reads in the table.
import type {
  LookupProgress,
  LookupStarted,
  LookupSummary,
  ReferenceMatch,
  ReferenceStatus,
  Rejected,
} from "./api";

const count = (n: number) => new Intl.NumberFormat("en").format(n);
const tracks = (n: number) => (n === 1 ? "1 Track" : `${count(n)} Tracks`);

/** Why Tracks can't be looked up yet, or null if they can. */
export function lookupBlockedReason(
  status: ReferenceStatus | null,
): string | null {
  if (!status) return "Reference Lookup isn't ready yet.";
  if (status.unavailableReason) return status.unavailableReason;
  return status.hasUserKey ? null : "Add your AcoustID user key in Settings.";
}

export function startedMessage(
  { queued, fingerprintFirst, already, answered }: LookupStarted,
  again = false,
): string {
  const notes = [
    fingerprintFirst > 0 && `${count(fingerprintFirst)} fingerprinted first`,
    answered > 0 && `skipped ${tracks(answered)} already looked up`,
    already > 0 && `${tracks(already)} already waiting`,
  ].filter(Boolean);
  const looking = queued + fingerprintFirst;
  const head =
    looking > 0
      ? `Looking up ${tracks(looking)}${again ? " again" : ""}`
      : "Nothing to look up";
  return [head, ...notes].join("; ");
}

export function rejectedMessage({ rejected, skipped }: Rejected): string {
  const head =
    rejected > 0
      ? `Rejected ${rejected === 1 ? "1 match" : `${count(rejected)} matches`}`
      : "Nothing to reject";
  return [head, skipped > 0 && `skipped ${tracks(skipped)} without a match`]
    .filter(Boolean)
    .join("; ");
}

/** What AcousticBrainz gave for the matches, or null if nothing was fetched. */
function valuesMessage({
  withValues,
  withoutValues,
  valuesFailed,
}: LookupSummary): string | null {
  const notes = [
    withValues > 0 && `BPM or key for ${tracks(withValues)}`,
    withoutValues > 0 && `none published for ${tracks(withoutValues)}`,
  ].filter(Boolean);
  const head = notes.length > 0 ? `AcousticBrainz: ${notes.join(", ")}.` : "";
  const down =
    valuesFailed > 0
      ? `AcousticBrainz couldn't be reached for ${tracks(valuesFailed)}; their values are tried again on the next lookup.`
      : "";
  return [head, down].filter(Boolean).join(" ") || null;
}

/** What MusicBrainz gave for the matches, or null if nothing was fetched. */
function genresMessage({
  withGenres,
  withoutGenres,
  genresFailed,
}: LookupSummary): string | null {
  const notes = [
    withGenres > 0 && `genres for ${tracks(withGenres)}`,
    withoutGenres > 0 && `none for ${tracks(withoutGenres)}`,
  ].filter(Boolean);
  const head = notes.length > 0 ? `MusicBrainz: ${notes.join(", ")}.` : "";
  const down =
    genresFailed > 0
      ? `MusicBrainz couldn't be reached for ${tracks(genresFailed)}; their genres are tried again on the next lookup.`
      : "";
  return [head, down].filter(Boolean).join(" ") || null;
}

export function finishedMessage(summary: LookupSummary): string {
  const {
    matched,
    noMatch,
    failed,
    notFingerprinted,
    left,
    isCanceled,
    stopped,
  } = summary;
  const counts = [
    `${count(matched)} matched`,
    `${count(noMatch)} without a match`,
    failed > 0 && `${count(failed)} failed`,
    notFingerprinted > 0 &&
      `${count(notFingerprinted)} couldn't be fingerprinted`,
  ]
    .filter(Boolean)
    .join(", ");
  const values =
    [valuesMessage(summary), genresMessage(summary)]
      .filter(Boolean)
      .join(" ") || null;
  if (!stopped && !isCanceled) {
    return values
      ? `Lookup finished: ${counts}. ${values}`
      : `Lookup finished: ${counts}`;
  }
  return [
    stopped ? `Lookup stopped: ${stopped}` : "Lookup stopped.",
    matched + noMatch + failed + notFingerprinted > 0 &&
      `Before that: ${counts}.`,
    values,
    left > 0 && `${tracks(left)} left.`,
  ]
    .filter(Boolean)
    .join(" ");
}

/** The progress bar's label. */
export function lookupProgressLabel({
  done,
  left,
  fingerprinting,
  waiting,
  isStopping,
  queuePaused,
}: LookupProgress): string {
  const head = `Looking up recordings: ${count(done)} done, ${count(left)} left${
    fingerprinting > 0
      ? `, ${count(fingerprinting)} waiting for a Fingerprint`
      : ""
  }`;
  if (isStopping) return `${head}. Stopping…`;
  return [
    `${head}${queuePaused || waiting ? "." : ""}`,
    queuePaused &&
      "The Analysis Queue is paused; resume it to fingerprint the rest.",
    waiting &&
      `${waiting.reason} Waiting ${count(waiting.seconds)} seconds before the next try.`,
  ]
    .filter(Boolean)
    .join(" ");
}

/** A match as the track table shows it. */
export interface MatchCell {
  text: string;
  /** The recording, for sorting; "" when there is none. */
  name: string;
  /** Sorts matches first, then the other outcomes in a fixed order. */
  rank: number;
  /** The whole match, or why the lookup failed. */
  tooltip: string | null;
}

const recordingName = (match: ReferenceMatch) =>
  [match.title ?? "Untitled recording", match.artist]
    .filter(Boolean)
    .join(" – ");

/** What a match's tooltip adds about its Reference Values. */
const VALUES_NOTES: Record<string, string> = {
  none: "No BPM or key published on AcousticBrainz.",
  failed:
    "AcousticBrainz couldn't be reached; its BPM and key are tried again on the next lookup.",
};

/** What a match's tooltip adds about its genres. */
const GENRES_NOTES: Record<string, string> = {
  failed:
    "MusicBrainz couldn't be reached; its genres are tried again on the next lookup.",
};

export function matchCell(match: ReferenceMatch | undefined): MatchCell {
  switch (match?.status) {
    case "matched": {
      const name = recordingName(match);
      // The score first, so a long name can't push it out of sight.
      const text =
        match.score == null
          ? name
          : `${Math.round(match.score * 100)}% · ${name}`;
      const notes = [
        VALUES_NOTES[match.valuesStatus ?? ""],
        GENRES_NOTES[match.genresStatus ?? ""],
      ].filter(Boolean);
      return {
        text,
        name,
        rank: 0,
        tooltip: [text, ...notes].join("\n"),
      };
    }
    case "rejected": {
      const name = recordingName(match);
      return {
        text: `Rejected · ${name}`,
        name,
        rank: 1,
        tooltip: `Rejected: ${name}`,
      };
    }
    case "noMatch":
      return { text: "No match", name: "", rank: 2, tooltip: null };
    case "failed":
      return { text: "Failed", name: "", rank: 3, tooltip: match.error };
    default:
      return { text: "Not looked up", name: "", rank: 4, tooltip: null };
  }
}
