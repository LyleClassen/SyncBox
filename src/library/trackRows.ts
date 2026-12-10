// Turns Local DB Tracks into the rows the track table shows, and filters and
// sorts them. Every column value is a ready-made string so the table can use
// its default cell renderer, which keeps row virtualization on.
import {
  type ResultsByTrack,
  resultKey,
  type TrackResults,
} from "../analysis/api";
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
    id: "oximediaKey",
    engine: "oximedia",
    aspect: "key",
    header: "Key · oximedia",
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
] as const;

/** Aspects whose values are text, sorted alphabetically rather than as numbers. */
const TEXT_ASPECTS = new Set<string>(["genre"]);

/** Whether an analysis column holds numbers, which line up on the right. */
export const isNumericAspect = (aspect: string) =>
  aspect !== "key" && !TEXT_ASPECTS.has(aspect);

export type AnalysisColumnId = (typeof ANALYSIS_COLUMNS)[number]["id"];

/**
 * Analysed values by column, formatted like the Rekordbox ones (BPM as BPM,
 * key in Camelot); "" when the Track has no result.
 */
type AnalysisCells = Record<AnalysisColumnId, string>;

export interface TrackTableRow extends Record<string, unknown>, AnalysisCells {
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
  /** Raw values, for sorting. Analysed keys sort in Camelot order. */
  sortValues: Record<AnalysisColumnId, number | null> & {
    position: number;
    bpm: number | null;
    length: number | null;
    bitrate: number | null;
    rating: number | null;
    /** Camelot wheel order: 1A, 1B, 2A ... */
    key: number | null;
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

/** An analysed value as shown, and its sort value. */
function analysed(
  aspect: string,
  value: TrackResults[string] | undefined,
): [string, number | null] {
  if (aspect === "bpm" && typeof value === "number") {
    return [formatBpm(value), value];
  }
  if (aspect === "key" && typeof value === "string") {
    const camelot = toCamelot(value);
    return [camelot, camelotOrder(camelot)];
  }
  if (aspect === "genre" && typeof value === "string") {
    // Sorted by its text, so no sort value.
    return [value, null];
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

export function toTableRows(
  tracks: Track[],
  reasons: UnplayableReasons = {},
  results: ResultsByTrack = {},
): TrackTableRow[] {
  return tracks.map((t, i) => {
    const key = toCamelot(t.key);
    const unplayable = reasons[t.id] ?? null;
    const trackResults = results[t.id] ?? {};
    const cells = {} as AnalysisCells;
    const sorts = {} as Record<AnalysisColumnId, number | null>;
    for (const c of ANALYSIS_COLUMNS) {
      [cells[c.id], sorts[c.id]] = analysed(
        c.aspect,
        trackResults[resultKey(c.engine, c.aspect)],
      );
    }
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
      ...cells,
      sortValues: {
        ...sorts,
        position: i + 1,
        bpm: t.bpm,
        length: t.length,
        bitrate: t.bitrate,
        rating: t.rating,
        key: camelotOrder(key),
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
  | AnalysisColumnId;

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
]);

function compare(a: TrackTableRow, b: TrackTableRow, key: SortKey): number {
  if (NUMERIC_KEYS.has(key)) {
    const av = a.sortValues[key as NumericKey];
    const bv = b.sortValues[key as NumericKey];
    if (av == null && bv == null) return 0;
    // Empty values sort last in ascending order.
    if (av == null) return 1;
    if (bv == null) return -1;
    return av - bv;
  }
  type TextKey = "title" | "artist" | "album" | "status" | "oximediaGenre";
  const av = a[key as TextKey];
  const bv = b[key as TextKey];
  if (!av && !bv) return 0;
  if (!av) return 1;
  if (!bv) return -1;
  return collator.compare(av, bv);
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
