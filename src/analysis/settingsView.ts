// Pure helpers for the Settings tab and the Analyse menu items: which
// (Engine, Aspect) pairs are on and can run, and why Analyse is
// unavailable. Mirrors `AnalysisSettings::nothing_to_analyse` in Rust.
import type {
  AnalysisSettings,
  AspectPair,
  EngineCatalog,
  EngineInfo,
} from "./api";

const ASPECT_LABELS: Record<string, string> = {
  bpm: "BPM",
  key: "Key",
  bitrate: "Bitrate",
  energy: "Energy",
  loudness: "Loudness",
  dynamics: "Dynamics",
  danceability: "Danceability",
  genre: "Genre",
  fingerprint: "Fingerprint",
};

export const aspectLabel = (aspect: string) => ASPECT_LABELS[aspect] ?? aspect;

const pairKey = (engine: string, aspect: string) => `${engine}/${aspect}`;

/** Every pair the catalog supports, as `engine/aspect`, in Engine then Aspect order. */
export function pairOrder(catalog: EngineCatalog): string[] {
  return catalog.engines.flatMap((e) =>
    catalog.aspects
      .filter((a) => e.aspects.includes(a))
      .map((a) => pairKey(e.id, a)),
  );
}

/** Whether this pair is turned on (whether or not its Engine is). */
export const hasPair = (
  settings: AnalysisSettings,
  engine: string,
  aspect: string,
) => settings.pairs.some((p) => p.engine === engine && p.aspect === aspect);

/** Settings with this pair turned on or off, pairs kept in order. */
export function withPair(
  settings: AnalysisSettings,
  catalog: EngineCatalog,
  engine: string,
  aspect: string,
  isOn: boolean,
): AnalysisSettings {
  const keys = toggled(
    settings.pairs.map((p) => pairKey(p.engine, p.aspect)),
    pairKey(engine, aspect),
    isOn,
    pairOrder(catalog),
  );
  const pairs: AspectPair[] = keys.map((k) => {
    const [e, a] = k.split("/");
    return { engine: e, aspect: a };
  });
  return { ...settings, pairs };
}

/**
 * Settings with this Engine turned on or off. Its pairs are left alone, so
 * turning it back on restores them.
 */
export function withEngine(
  settings: AnalysisSettings,
  catalog: EngineCatalog,
  id: string,
  isOn: boolean,
): AnalysisSettings {
  return {
    ...settings,
    engines: toggled(
      settings.engines,
      id,
      isOn,
      catalog.engines.map((e) => e.id),
    ),
  };
}

/** One Engine's switch under an Aspect. */
export interface PairSwitch {
  engine: string;
  /** On: the Engine is available and on, and the pair is on. */
  isOn: boolean;
  isDisabled: boolean;
  /** Why it's disabled. */
  disabledReason: string | null;
}

export interface AspectAvailability {
  aspect: string;
  label: string;
  /** Whether an enabled, available Engine has this pair on. */
  isAvailable: boolean;
  /** Why it's unavailable. */
  reason: string | null;
  /** A switch for each Engine that supports the Aspect, in catalog order. */
  engines: PairSwitch[];
}

const isEngineOn = (settings: AnalysisSettings, e: EngineInfo) =>
  !e.unavailableReason && settings.engines.includes(e.id);

/** Each known Aspect, its per-Engine switches, and whether any of them is on. */
export function aspectAvailability(
  catalog: EngineCatalog,
  settings: AnalysisSettings,
): AspectAvailability[] {
  return catalog.aspects.map((aspect) => {
    const supporting = catalog.engines.filter((e) =>
      e.aspects.includes(aspect),
    );
    const engines: PairSwitch[] = supporting.map((e) => {
      const disabledReason =
        e.unavailableReason ??
        (settings.engines.includes(e.id) ? null : `Turn on ${e.id} to use it.`);
      return {
        engine: e.id,
        isOn: isEngineOn(settings, e) && hasPair(settings, e.id, aspect),
        isDisabled: disabledReason !== null,
        disabledReason,
      };
    });
    const isAvailable = engines.some((s) => s.isOn);
    const reason = isAvailable
      ? null
      : supporting.length === 0
        ? "No Engine supports this Aspect."
        : `Turn on an Engine that computes it: ${supporting
            .map((e) => (e.unavailableReason ? `${e.id} (unavailable)` : e.id))
            .join(", ")}.`;
    return { aspect, label: aspectLabel(aspect), isAvailable, reason, engines };
  });
}

/** Why Analyse can't run with these Settings, or null if it can. */
export function nothingToAnalyse(
  catalog: EngineCatalog,
  settings: AnalysisSettings,
): string | null {
  if (settings.engines.length === 0)
    return "No Engine is turned on in Settings.";
  const active = settings.pairs.filter((p) =>
    settings.engines.includes(p.engine),
  );
  if (active.length === 0) return "No Aspect is turned on in Settings.";
  const canRun = active.some((p) =>
    catalog.engines.some(
      (e) =>
        e.id === p.engine &&
        !e.unavailableReason &&
        e.aspects.includes(p.aspect),
    ),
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
