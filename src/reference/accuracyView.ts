// The Processing tab's Accuracy view, as pure functions: outcome labels,
// percentages with their counts, the per-Engine table rows, coverage lines,
// the empty states and how BPM, key and genre values are shown.
import { aspectLabel } from "../analysis/settingsView";
import { toCamelot } from "../library/camelot";
import { genreLabel } from "../library/trackRows";
import type { AccuracyOutcome, AccuracyTrack, ReferenceAccuracy } from "./api";

/** An outcome shown with its share of the Tracks compared. */
export type PercentOutcome = Exclude<AccuracyOutcome, "notComparable">;

/** The outcomes with a percentage, in column order. BPM has no Related, key
 * and genre no Half or double. Not comparable is a column of its own. */
export const OUTCOMES: PercentOutcome[] = [
  "match",
  "halfOrDouble",
  "related",
  "different",
];

export const OUTCOME_LABELS: Record<AccuracyOutcome, string> = {
  match: "Match",
  halfOrDouble: "Half or double",
  related: "Related",
  different: "Different",
  notComparable: "Not comparable",
};

export const EMPTY_TITLE = "Nothing looked up yet";
export const EMPTY_DESCRIPTION =
  "Look Tracks up from the Library to compare each Engine with published BPM, key and genre.";

export const NOTHING_COMPARED_TITLE = "Nothing to compare yet";
export const NOTHING_COMPARED_DESCRIPTION =
  "No matched Track has both a Reference Value and an Analysis Result for BPM, key or genre. Analyse the matched Tracks, or look more Tracks up.";

export const REFERENCE_DISCLAIMER =
  "Reference Values are published by AcousticBrainz and MusicBrainz users and can be wrong; a disagreement doesn't mean the Engine is.";

const NONE = "—";

/** A count with its share of those compared: "12 (40%)", or "—" when none were. */
export function percentText(count: number, compared: number): string {
  if (compared <= 0) return NONE;
  const percent = Math.round((count / compared) * 100);
  let shown = `${percent}%`;
  if (percent === 0 && count > 0) shown = "<1%";
  else if (percent === 100 && count < compared) shown = ">99%";
  return `${count} (${shown})`;
}

/** Nothing has been looked up, so there is nothing to show. */
export const isEmpty = (acc: ReferenceAccuracy) => acc.coverage.lookedUp === 0;

/** Looked up, but no Track has both values for any Aspect yet. */
export const nothingCompared = (acc: ReferenceAccuracy) =>
  !isEmpty(acc) && acc.groups.length === 0;

export interface AccuracyRow {
  key: string;
  engine: string;
  version: string;
  isCurrent: boolean;
  aspect: string;
  aspectLabel: string;
  compared: number;
  /** Count and percentage per outcome; "—" for one the Aspect can't have. */
  cells: Record<PercentOutcome, string>;
  /** Genre: the count left out of the percentages, as a bare number. "—"
   * for an Aspect that is always comparable. */
  notComparableText: string;
  /** Whether any Track doesn't match, so there is a list to show. */
  hasDisagreements: boolean;
}

const byText = (a: string, b: string) =>
  a.localeCompare(b, undefined, { numeric: true });

const ASPECT_ORDER = ["bpm", "key", "genre"];
const aspectRank = (a: string) => {
  const i = ASPECT_ORDER.indexOf(a);
  return i < 0 ? ASPECT_ORDER.length : i;
};

/** The per-Engine table: by Engine, newest version first, then by Aspect. */
export function accuracyRows(acc: ReferenceAccuracy): AccuracyRow[] {
  return acc.groups
    .map((g) => {
      const cells = Object.fromEntries(
        OUTCOMES.map((o) => [o, NONE]),
      ) as Record<PercentOutcome, string>;
      let matched = 0;
      for (const { outcome, count } of g.outcomes) {
        if (outcome === "notComparable") continue;
        cells[outcome] = percentText(count, g.compared);
        if (outcome === "match") matched = count;
      }
      return {
        key: `${g.engine}|${g.version}|${g.aspect}`,
        engine: g.engine,
        version: g.version,
        isCurrent: g.isCurrent,
        aspect: g.aspect,
        aspectLabel: aspectLabel(g.aspect),
        compared: g.compared,
        cells,
        notComparableText:
          g.aspect === "genre" ? String(g.notComparable ?? 0) : NONE,
        hasDisagreements: matched < g.compared,
      };
    })
    .sort(
      (a, b) =>
        byText(a.engine, b.engine) ||
        byText(b.version, a.version) ||
        aspectRank(a.aspect) - aspectRank(b.aspect),
    );
}

const tracks = (n: number) => `${n} ${n === 1 ? "Track" : "Tracks"}`;

export interface CoverageItem {
  label: string;
  text: string;
}

/** The coverage lines, such as "Matched: 3 Tracks". */
export function coverageItems(acc: ReferenceAccuracy): CoverageItem[] {
  const c = acc.coverage;
  return [
    { label: "Looked up", text: tracks(c.lookedUp) },
    { label: "Matched", text: tracks(c.matched) },
    { label: "Rejected, left out", text: tracks(c.rejected) },
    { label: "With a Reference BPM", text: tracks(c.withBpm) },
    { label: "With a Reference key", text: tracks(c.withKey) },
    { label: "With a Reference genre", text: tracks(c.withGenre) },
  ];
}

/** A BPM to one decimal, a key in Camelot with its name: "8A (Am)", or
 * genre labels without their Discogs genre: "Drum n Bass, Jungle". */
export function formatValue(
  aspect: string,
  value: AccuracyTrack["engineValue"],
): string {
  if (value === null || value === undefined) return NONE;
  if (Array.isArray(value)) {
    return value.length ? value.map(genreLabel).join(", ") : NONE;
  }
  if (aspect === "bpm" && typeof value === "number") return value.toFixed(1);
  if (aspect === "key" && typeof value === "string") {
    const camelot = toCamelot(value);
    return camelot && camelot !== value ? `${camelot} (${value})` : value;
  }
  return String(value);
}

/** A disagreeing Track's title, or a stand-in when it has none. */
export const trackTitle = (t: AccuracyTrack) => t.title || "Untitled";
