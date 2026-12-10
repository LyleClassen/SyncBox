// The analysis Settings and the Engine registry, loaded once. `update`
// shows a change at once, stores it, then shows what was stored (put in
// range); if storing fails it goes back and reports the error.
import { useCallback, useEffect, useRef, useState } from "react";
import {
  type AnalysisSettings,
  type EngineCatalog,
  getAnalysisEngines,
  getAnalysisSettings,
  setAnalysisSettings,
} from "./api";
import { nothingToAnalyse } from "./settingsView";

export function useAnalysisSettings(onError: (message: string) => void) {
  const [catalog, setCatalog] = useState<EngineCatalog | null>(null);
  const [settings, setSettings] = useState<AnalysisSettings | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  // The latest update; an older one finishing late must not overwrite it.
  const seq = useRef(0);

  useEffect(() => {
    let disposed = false;
    Promise.all([getAnalysisEngines(), getAnalysisSettings()])
      .then(([c, s]) => {
        if (disposed) return;
        setCatalog(c);
        setSettings(s);
      })
      .catch((e) => !disposed && setLoadError(String(e)));
    return () => {
      disposed = true;
    };
  }, []);

  const update = useCallback(
    (next: AnalysisSettings) => {
      const mine = ++seq.current;
      let previous: AnalysisSettings | null = null;
      setSettings((prev) => {
        previous = prev;
        return next;
      });
      setAnalysisSettings(next)
        .then((stored) => mine === seq.current && setSettings(stored))
        .catch((e) => {
          if (mine === seq.current) setSettings(previous);
          onError(`Could not save Settings. ${String(e)}`);
        });
    },
    [onError],
  );

  const blockedReason =
    catalog && settings ? nothingToAnalyse(catalog, settings) : null;

  return { catalog, settings, loadError, update, blockedReason };
}
