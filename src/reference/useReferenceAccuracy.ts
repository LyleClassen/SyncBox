// The Accuracy view's figures: fetched on mount, and again as lookups and
// Queue Items finish, at most once every STATS_REFRESH_MS, and after a Clear
// Local DB.
import { useEffect, useState } from "react";
import { onAnalysisItemFinished } from "../analysis/api";
import { refetchDelay } from "../analysis/statsView";
import { onLocalDbCleared } from "../library/api";
import {
  getReferenceAccuracy,
  onReferenceLookup,
  type ReferenceAccuracy,
} from "./api";

export function useReferenceAccuracy() {
  const [accuracy, setAccuracy] = useState<ReferenceAccuracy | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  // Bumped on every fetch, so a shown disagreement list can reload too.
  const [revision, setRevision] = useState(0);

  useEffect(() => {
    let disposed = false;
    // Only the latest request's answer is kept.
    let latest = 0;
    let lastFetchAt: number | null = null;
    let timer: number | null = null;

    const fetchNow = () => {
      timer = null;
      lastFetchAt = Date.now();
      const request = ++latest;
      setIsLoading(true);
      getReferenceAccuracy()
        .then((a) => {
          if (disposed || request !== latest) return;
          setAccuracy(a);
          setError(null);
          setRevision((r) => r + 1);
        })
        .catch((e) => {
          if (disposed || request !== latest) return;
          setError(String(e));
        })
        .finally(() => {
          if (!disposed && request === latest) setIsLoading(false);
        });
    };

    const schedule = () => {
      if (disposed || timer !== null) return;
      const wait = refetchDelay(lastFetchAt, Date.now());
      if (wait === 0) fetchNow();
      else timer = window.setTimeout(fetchNow, wait);
    };

    const unlistenAnalysis = onAnalysisItemFinished(schedule);
    const unlistenLookup = onReferenceLookup((event) => {
      if (event.kind === "track" || event.kind === "finished") schedule();
    });
    const unlistenCleared = onLocalDbCleared(() => {
      if (!disposed) fetchNow();
    });
    fetchNow();

    return () => {
      disposed = true;
      if (timer !== null) window.clearTimeout(timer);
      unlistenAnalysis.then((u) => u());
      unlistenLookup.then((u) => u());
      unlistenCleared.then((u) => u());
    };
  }, []);

  return { accuracy, error, isLoading, revision };
}
