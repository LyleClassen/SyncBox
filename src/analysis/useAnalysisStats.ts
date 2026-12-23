// The Stats view's figures: fetched on mount and when the scope changes,
// and again as Queue Items finish, at most once every STATS_REFRESH_MS, and
// after a Clear Local DB.
import { useEffect, useState } from "react";
import { onLocalDbCleared } from "../library/api";
import {
  type AnalysisStats,
  getAnalysisStats,
  onAnalysisItemFinished,
  type StatsScope,
} from "./api";
import { refetchDelay } from "./statsView";

export function useAnalysisStats(scope: StatsScope) {
  const [stats, setStats] = useState<AnalysisStats | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState(true);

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
      getAnalysisStats(scope)
        .then((s) => {
          if (disposed || request !== latest) return;
          setStats(s);
          setError(null);
        })
        .catch((e) => {
          if (disposed || request !== latest) return;
          setError(String(e));
        })
        .finally(() => {
          if (!disposed && request === latest) setIsLoading(false);
        });
    };

    const unlisten = onAnalysisItemFinished(() => {
      if (disposed || timer !== null) return;
      const wait = refetchDelay(lastFetchAt, Date.now());
      if (wait === 0) fetchNow();
      else timer = window.setTimeout(fetchNow, wait);
    });
    const unlistenCleared = onLocalDbCleared(() => {
      if (!disposed) fetchNow();
    });
    fetchNow();

    return () => {
      disposed = true;
      if (timer !== null) window.clearTimeout(timer);
      unlisten.then((u) => u());
      unlistenCleared.then((u) => u());
    };
  }, [scope]);

  return { stats, error, isLoading };
}
