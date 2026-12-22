// Turns Local DB Tracks into the rows the track table shows, and filters and
// sorts them. Every column value is a ready-made string so the table can use
// its default cell renderer, which keeps row virtualization on.
import {
  type RankedLabel,
  type ResultsByTrack,
  resultKey,
  type TrackResults,
} from "../analysis/api";
import type { MatchesByTrack, ReferenceMatch } from "../reference/api";
import { matchCell } from "../reference/referenceView";
import type {
  Track,
  UnplayableKind,
  UnplayableReason,
  UnplayableReasons,
} from "./api";
import { toCamelot } from "./camelot";

/**
 * Optional columns showing an Engine's Analysis Results next to Rekordbox's
 * own values. Hidden until the user turns them on.
 */
export const ANALYSIS_COLUMNS = [
  {
    id: "oximediaBpm",
    engine: "oximedia",
    aspect: "bpm",
    header: "BPM · oximedia",
  },
  {
    id: "essentiaBpm",
    engine: "essentia",
    aspect: "bpm",
    header: "BPM · essentia",
  },
  {
    id: "oximediaKey",
    engine: "oximedia",
    aspect: "key",
    header: "Key · oximedia",
  },
  {
    id: "essentiaKey",
    engine: "essentia",
    aspect: "key",
    header: "Key · essentia",
  },
  {
    id: "syncboxBitrate",
    engine: "syncbox",
    aspect: "bitrate",
    header: "Bitrate · syncbox",
  },
  {
    id: "oximediaEnergy",
    engine: "oximedia",
    aspect: "energy",
    header: "Energy · oximedia",
  },
  {
    id: "essentiaEnergy",
    engine: "essentia",
    aspect: "energy",
    header: "Energy · essentia",
  },
  {
    id: "oximediaLoudness",
    engine: "oximedia",
    aspect: "loudness",
    header: "Loudness · oximedia",
  },
  {
    id: "oximediaDynamics",
    engine: "oximedia",
    aspect: "dynamics",
    header: "Dynamics · oximedia",
  },
  {
    id: "oximediaGenre",
    engine: "oximedia",
    aspect: "genre",
    header: "Genre · oximedia",
  },
  {
    id: "essentiaGenre",
    engine: "essentia",
    aspect: "genre",
    header: "Genre · essentia",
  },
] as const;

/**
 * Aspects whose values are ranked labels, sorted by their top label
 * (alphabetically), then its confidence, rather than as numbers.
 */
const TEXT_ASPECTS = new Set<string>(["genre"]);

/** Whether an analysis column holds numbers, which line up on the right. */
export const isNumericAspect = (aspect: string) =>
  aspect !== "key" && !TEXT_ASPECTS.has(aspect);

export type AnalysisColumnId = (typeof ANALYSIS_COLUMNS)[number]["id"];

/** The recording a Reference Lookup matched the Track to. */
export const MATCH_COLUMN = {
  id: "referenceMatch",
  header: "Match · AcoustID",
} as const;

/**
 * Reference Values AcousticBrainz and MusicBrainz publish for the matched
 * recording. Published by others, not the truth, and not Analysis Results.
 */
export const REFERENCE_COLUMNS = [
  { id: "acousticbrainzBpm", aspect: "bpm", header: "BPM · AcousticBrainz" },
  { id: "acousticbrainzKey", aspect: "key", header: "Key · AcousticBrainz" },
  {
    id: "musicbrainzGenre",
    aspect: "genre",
    header: "Genre · MusicBrainz",
  },
] as const;

export type ReferenceColumnId = (typeof REFERENCE_COLUMNS)[number]["id"];

/** Every column that is hidden until the user turns it on. */
export const OPTIONAL_COLUMNS = [
  ...ANALYSIS_COLUMNS,
  ...REFERENCE_COLUMNS,
  MATCH_COLUMN,
] as const;
export type OptionalColumnId = (typeof OPTIONAL_COLUMNS)[number]["id"];

/**
 * Analysed values by column, formatted like the Rekordbox ones (BPM as BPM,
 * key in Camelot); "" when the Track has no result.
 */
type AnalysisCells = Record<AnalysisColumnId, string>;

/** Reference Values by column, formatted the same way; "" without one. */
type ReferenceCells = Record<ReferenceColumnId, string>;

export interface TrackTableRow
  extends Record<string, unknown>,
    AnalysisCells,
    ReferenceCells {
  id: string;
  /** Position in the current list (playlist order), 1-based, as text. */
  position: string;
  title: string;
  artist: string;
  album: string;
  bpm: string;
  /** Camelot notation. */
  key: string;
  /** Rekordbox key name, for the tooltip. */
  keyName: string;
  length: string;
  bitrate: string;
  rating: string;
  /** Short Unplayable Reason label, or "" when playable. */
  status: string;
  unplayable: UnplayableReason | null;
  /** The matched recording, or how the last lookup ended. */
  referenceMatch: string;
  /** The matched recording's name, for sorting. */
  matchName: string;
  /** The whole match, or why the last lookup failed. */
  matchTooltip: string | null;
  /** How the last lookup ended, or null if never looked up. */
  matchStatus: ReferenceMatch["status"] | null;
  /** The top label as shown, for sorting ranked (genre) columns. */
  sortLabels: Partial<Record<AnalysisColumnId | ReferenceColumnId, string>>;
  /**
   * Raw values, for sorting. Analysed keys sort in Camelot order; a ranked
   * column holds its top label's confidence (or, from MusicBrainz, votes).
   */
  sortValues: Record<AnalysisColumnId | ReferenceColumnId, number | null> & {
    position: number;
    bpm: number | null;
    length: number | null;
    bitrate: number | null;
    rating: number | null;
    /** Camelot wheel order: 1A, 1B, 2A ... */
    key: number | null;
    /** Matches first, then the other outcomes. */
    referenceMatch: number;
  };
}

export function formatLength(seconds: number | null): string {
  if (seconds == null || seconds < 0) return "";
  const s = Math.round(seconds);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

export function formatBpm(bpm: number | null): string {
  if (bpm == null || bpm <= 0) return "";
  return Number.isInteger(bpm) ? String(bpm) : bpm.toFixed(2);
}

/** Rekordbox stores a 0-5 star rating. */
export function formatRating(rating: number | null): string {
  if (rating == null || rating <= 0) return "";
  return "★".repeat(Math.min(5, Math.round(rating)));
}

const STATUS_LABELS: Record<UnplayableKind, string> = {
  streaming: "Streaming",
  volumeOffline: "Offline",
  missing: "Missing",
  noPath: "No file",
};

export function statusLabel(reason: UnplayableReason | null): string {
  return reason ? STATUS_LABELS[reason.kind] : "";
}

function camelotOrder(camelot: string): number | null {
  const m = /^(\d{1,2})([AB])$/.exec(camelot);
  if (!m) return null;
  return Number(m[1]) * 2 + (m[2] === "B" ? 1 : 0);
}

/**
 * A `Genre---Style` label (Discogs style) shows only the style; any other
 * label as it is.
 */
export function genreLabel(label: string): string {
  const i = label.lastIndexOf("---");
  return i < 0 ? label : label.slice(i + 3);
}

/**
 * A ranked value as a list. A bare string (a label from before genre was
 * ranked) becomes one label with no known confidence (NaN).
 */
export function toRanked(
  value: TrackResults[string] | undefined,
): RankedLabel[] | null {
  if (Array.isArray(value)) return value.length > 0 ? value : null;
  if (typeof value === "string" && value !== "") {
    return [{ label: value, confidence: Number.NaN }];
  }
  return null;
}

/**
 * Labels in rank order, each with a whole percentage when its confidence is
 * known: "Drum n Bass 62%, Jungle 21%".
 */
export function formatRanked(labels: RankedLabel[]): string {
  return labels
    .map((l) => {
      const name = genreLabel(l.label);
      return Number.isFinite(l.confidence)
        ? `${name} ${Math.round(l.confidence * 100)}%`
        : name;
    })
    .join(", ");
}

/**
 * An analysed value as shown, its sort value and, for ranked Aspects, the top
 * label as shown (sorted on first).
 */
function analysed(
  aspect: string,
  value: TrackResults[string] | undefined,
): [string, number | null, string?] {
  if (aspect === "bpm" && typeof value === "number") {
    return [formatBpm(value), value];
  }
  if (aspect === "key" && typeof value === "string") {
    const camelot = toCamelot(value);
    return [camelot, camelotOrder(camelot)];
  }
  if (TEXT_ASPECTS.has(aspect)) {
    const labels = toRanked(value);
    if (!labels) return ["", null];
    const top = labels[0].confidence;
    return [
      formatRanked(labels),
      Number.isFinite(top) ? top : null,
      genreLabel(labels[0].label),
    ];
  }
  if (typeof value !== "number" || !Number.isFinite(value)) return ["", null];
  switch (aspect) {
    case "bitrate":
      return [value > 0 ? String(Math.round(value)) : "", value];
    case "energy":
      // 0–1, shown 1–10 as mixxxa did.
      return [String(Math.round(value * 9 + 1)), value];
    case "loudness":
    case "dynamics":
      return [`${value.toFixed(1)} dB`, value];
    default:
      return ["", null];
  }
}

/**
 * A Track's Reference Values as shown and sorted. Empty unless the Track is
 * matched now: a rejected match's values aren't shown.
 */
function referenceCells(match: ReferenceMatch | undefined): {
  cells: ReferenceCells;
  sorts: Record<ReferenceColumnId, number | null>;
  sortLabels: Partial<Record<ReferenceColumnId, string>>;
} {
  const matched = match?.status === "matched" ? match : undefined;
  const cells = {} as ReferenceCells;
  const sorts = {} as Record<ReferenceColumnId, number | null>;
  const sortLabels: Partial<Record<ReferenceColumnId, string>> = {};
  for (const c of REFERENCE_COLUMNS) {
    if (c.aspect === "genre") {
      // Votes aren't a confidence, so no percentages; the top label's votes
      // break ties when sorting.
      const genres = matched?.referenceGenres ?? [];
      const [cell, , label] = analysed(
        c.aspect,
        genres.map((g) => ({ label: g.label, confidence: Number.NaN })),
      );
      cells[c.id] = cell;
      sorts[c.id] = genres[0]?.votes ?? null;
      if (label) sortLabels[c.id] = label;
      continue;
    }
    const value =
      c.aspect === "bpm" ? matched?.referenceBpm : matched?.referenceKey;
    [cells[c.id], sorts[c.id]] = analysed(c.aspect, value ?? undefined);
  }
  return { cells, sorts, sortLabels };
}

export function toTableRows(
  tracks: Track[],
  reasons: UnplayableReasons = {},
  results: ResultsByTrack = {},
  matches: MatchesByTrack = {},
): TrackTableRow[] {
  return tracks.map((t, i) => {
    const key = toCamelot(t.key);
    const unplayable = reasons[t.id] ?? null;
    const trackResults = results[t.id] ?? {};
    const match = matchCell(matches[t.id]);
    const cells = {} as AnalysisCells;
    const sorts = {} as Record<AnalysisColumnId, number | null>;
    const sortLabels: TrackTableRow["sortLabels"] = {};
    for (const c of ANALYSIS_COLUMNS) {
      const [cell, sort, label] = analysed(
        c.aspect,
        trackResults[resultKey(c.engine, c.aspect)],
      );
      cells[c.id] = cell;
      sorts[c.id] = sort;
      if (label) sortLabels[c.id] = label;
    }
    const reference = referenceCells(matches[t.id]);
    return {
      id: t.id,
      position: String(i + 1),
      title: t.title,
      artist: t.artist,
      album: t.album ?? "",
      bpm: formatBpm(t.bpm),
      key,
      keyName: t.key,
      length: formatLength(t.length),
      bitrate: t.bitrate != null && t.bitrate > 0 ? String(t.bitrate) : "",
      rating: formatRating(t.rating),
      status: statusLabel(unplayable),
      unplayable,
      referenceMatch: match.text,
      matchName: match.name,
      matchTooltip: match.tooltip,
      matchStatus: matches[t.id]?.status ?? null,
      ...cells,
      ...reference.cells,
      sortLabels: { ...sortLabels, ...reference.sortLabels },
      sortValues: {
        ...sorts,
        ...reference.sorts,
        position: i + 1,
        bpm: t.bpm,
        length: t.length,
        bitrate: t.bitrate,
        rating: t.rating,
        key: camelotOrder(key),
        referenceMatch: match.rank,
      },
    };
  });
}

/**
 * Keeps rows where every word of `query` appears in the title, artist or
 * album (case-insensitive).
 */
export function filterRows(
  rows: TrackTableRow[],
  query: string,
): TrackTableRow[] {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) return rows;
  return rows.filter((r) => {
    const haystack = `${r.title}\n${r.artist}\n${r.album}`.toLowerCase();
    return terms.every((term) => haystack.includes(term));
  });
}

export type SortKey =
  | "position"
  | "title"
  | "artist"
  | "album"
  | "bpm"
  | "key"
  | "length"
  | "bitrate"
  | "rating"
  | "status"
  | OptionalColumnId;

export interface SortEntry {
  sortKey: SortKey;
  direction: "ascending" | "descending";
}

const collator = new Intl.Collator(undefined, {
  sensitivity: "base",
  numeric: true,
});

type NumericKey = keyof TrackTableRow["sortValues"];
const NUMERIC_KEYS = new Set<string>([
  "position",
  "bpm",
  "length",
  "bitrate",
  "rating",
  "key",
  ...ANALYSIS_COLUMNS.filter((c) => !TEXT_ASPECTS.has(c.aspect)).map(
    (c) => c.id,
  ),
  ...REFERENCE_COLUMNS.filter((c) => !TEXT_ASPECTS.has(c.aspect)).map(
    (c) => c.id,
  ),
]);

const RANKED_KEYS = new Set<string>(
  [...ANALYSIS_COLUMNS, ...REFERENCE_COLUMNS]
    .filter((c) => TEXT_ASPECTS.has(c.aspect))
    .map((c) => c.id),
);

/** Numbers; empty values sort last in ascending order. */
function compareNumbers(av: number | null, bv: number | null): number {
  if (av == null && bv == null) return 0;
  if (av == null) return 1;
  if (bv == null) return -1;
  return av - bv;
}

/** Text, ignoring case; empty values sort last in ascending order. */
function compareText(av: string | undefined, bv: string | undefined): number {
  if (!av && !bv) return 0;
  if (!av) return 1;
  if (!bv) return -1;
  return collator.compare(av, bv);
}

function compare(a: TrackTableRow, b: TrackTableRow, key: SortKey): number {
  if (NUMERIC_KEYS.has(key)) {
    return compareNumbers(
      a.sortValues[key as NumericKey],
      b.sortValues[key as NumericKey],
    );
  }
  if (RANKED_KEYS.has(key)) {
    // The top label, then its confidence.
    const k = key as AnalysisColumnId | ReferenceColumnId;
    return (
      compareText(a.sortLabels[k], b.sortLabels[k]) ||
      compareNumbers(a.sortValues[k], b.sortValues[k])
    );
  }
  if (key === MATCH_COLUMN.id) {
    return (
      a.sortValues.referenceMatch - b.sortValues.referenceMatch ||
      compareText(a.matchName, b.matchName)
    );
  }
  type TextKey = "title" | "artist" | "album" | "status";
  return compareText(a[key as TextKey], b[key as TextKey]);
}

/** Sorts a copy of `rows`; ties fall back to list position. */
export function sortRows(
  rows: TrackTableRow[],
  sort: SortEntry[],
): TrackTableRow[] {
  if (sort.length === 0) return rows;
  return [...rows].sort((a, b) => {
    for (const { sortKey, direction } of sort) {
      const c = compare(a, b, sortKey);
      if (c !== 0) return direction === "ascending" ? c : -c;
    }
    return a.sortValues.position - b.sortValues.position;
  });
}
