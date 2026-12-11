// Pure helpers for the Settings tab and the Analyse menu items: which
// Aspects can be computed with the enabled Engines, and why Analyse is
// unavailable. Mirrors `AnalysisSettings::nothing_to_analyse` in Rust.
import type { AnalysisSettings, EngineCatalog } from "./api";

const ASPECT_LABELS: Record<string, string> = {
  bpm: "BPM",
  key: "Key",
  bitrate: "Bitrate",
  energy: "Energy",
  loudness: "Loudness",
  dynamics: "Dynamics",
  danceability: "Danceability",
  genre: "Genre",
};

export const aspectLabel = (aspect: string) => ASPECT_LABELS[aspect] ?? aspect;

export interface AspectAvailability {
  aspect: string;
  label: string;
  /** Whether an enabled Engine supports it. */
  isAvailable: boolean;
  /** Why it's unavailable. */
  reason: string | null;
}

/** Each known Aspect, and whether an enabled, available Engine can compute it. */
export function aspectAvailability(
  catalog: EngineCatalog,
  settings: AnalysisSettings,
): AspectAvailability[] {
  return catalog.aspects.map((aspect) => {
    // An Engine that can't run here (its model is missing) supports nothing.
    const supporting = catalog.engines.filter(
      (e) => !e.unavailableReason && e.aspects.includes(aspect),
    );
    const isAvailable = supporting.some((e) => settings.engines.includes(e.id));
    const reason = isAvailable
      ? null
      : supporting.length === 0
        ? "No Engine supports this Aspect."
        : `Turn on an Engine that supports it: ${supporting.map((e) => e.id).join(", ")}.`;
    return { aspect, label: aspectLabel(aspect), isAvailable, reason };
  });
}

/** Why Analyse can't run with these Settings, or null if it can. */
export function nothingToAnalyse(
  catalog: EngineCatalog,
  settings: AnalysisSettings,
): string | null {
  if (settings.engines.length === 0)
    return "No Engine is turned on in Settings.";
  if (settings.aspects.length === 0)
    return "No Aspect is turned on in Settings.";
  const available = aspectAvailability(catalog, settings);
  const canRun = settings.aspects.some(
    (a) => available.find((x) => x.aspect === a)?.isAvailable,
  );
  return canRun
    ? null
    : "No enabled Engine supports the Aspects turned on in Settings.";
}

/** `list` with `item` added or removed, kept in `order`. */
export function toggled(
  list: string[],
  item: string,
  isOn: boolean,
  order: string[],
): string[] {
  const set = new Set(list);
  if (isOn) set.add(item);
  else set.delete(item);
  return order.filter((x) => set.has(x));
}
