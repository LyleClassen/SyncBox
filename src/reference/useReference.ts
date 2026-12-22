// Reference Lookup for the main window: whether it can run, the shown
// Tracks' matches (kept current as a lookup runs), and starting one.
import { useCallback, useEffect, useRef, useState } from "react";
import type { EnqueueTarget } from "../analysis/api";
import type { Track } from "../library/api";
import {
  confirmReferenceLookup,
  getReferenceMatches,
  getReferenceStatus,
  type LookupProgress,
  type LookupSummary,
  type MatchesByTrack,
  onReferenceLookup,
  type ReferenceStatus,
  referenceLookUp,
  setReferenceUserKey,
  stopReferenceLookup,
} from "./api";
import { lookupBlockedReason, startedMessage } from "./referenceView";

/** How often a running lookup's new matches are shown. */
const REFRESH_MS = 1000;

interface Options {
  tracks: Track[];
  onStarted: (message: string) => void;
  onFinished: (summary: LookupSummary) => void;
  onError: (message: string) => void;
}

export function useReference({
  tracks,
  onStarted,
  onFinished,
  onError,
}: Options) {
  const [status, setStatus] = useState<ReferenceStatus | null>(null);
  const [matches, setMatches] = useState<MatchesByTrack>({});
  // The Tracks waiting for the user to confirm the first lookup.
  const [unconfirmed, setUnconfirmed] = useState<EnqueueTarget | null>(null);
  const [progress, setProgress] = useState<LookupProgress | null>(null);
  const finished = useRef(onFinished);
  finished.current = onFinished;

  useEffect(() => {
    getReferenceStatus()
      .then((s) => {
        setStatus(s);
        // An event may have brought newer progress meanwhile.
        setProgress((newer) => newer ?? s.progress);
      })
      .catch((e) => onError(String(e)));
  }, [onError]);

  useEffect(() => {
    let cancelled = false;
    setMatches({});
    if (tracks.length === 0) return;
    getReferenceMatches(tracks.map((t) => t.id))
      .then((found) => {
        if (cancelled) return;
        // A lookup may have stored newer ones while this was loading.
        setMatches((newer) => ({
          ...Object.fromEntries(found.map((m) => [m.trackId, m])),
          ...newer,
        }));
      })
      // Missing matches only mean an empty column.
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [tracks]);

  useEffect(() => {
    let disposed = false;
    // Shown together, as each change rebuilds the whole table.
    let changed: string[] = [];
    let timer: number | undefined;
    const refresh = () => {
      timer = undefined;
      const ids = changed;
      changed = [];
      getReferenceMatches(ids)
        .then((found) => {
          if (disposed) return;
          setMatches((prev) => ({
            ...prev,
            ...Object.fromEntries(found.map((m) => [m.trackId, m])),
          }));
        })
        .catch(() => {});
    };
    const unlisten = onReferenceLookup((event) => {
      if (disposed) return;
      if (event.kind === "finished") {
        setProgress(null);
        finished.current(event.summary);
      } else if (event.kind === "progress") {
        setProgress(event.progress);
      } else {
        changed.push(event.trackId);
        timer ??= window.setTimeout(refresh, REFRESH_MS);
      }
    });
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      unlisten.then((u) => u());
    };
  }, []);

  const start = useCallback(
    async (target: EnqueueTarget) => {
      try {
        onStarted(startedMessage(await referenceLookUp(target)));
      } catch (e) {
        onError(String(e));
      }
    },
    [onStarted, onError],
  );

  /** Looks Tracks up, asking first if the user hasn't agreed yet. */
  const lookUp = useCallback(
    (target: EnqueueTarget) => {
      if (status?.isConfirmed) start(target);
      else setUnconfirmed(target);
    },
    [status, start],
  );

  const confirm = useCallback(async () => {
    const target = unconfirmed;
    setUnconfirmed(null);
    if (!target) return;
    try {
      setStatus(await confirmReferenceLookup());
      await start(target);
    } catch (e) {
      onError(String(e));
    }
  }, [unconfirmed, start, onError]);

  const stop = useCallback(() => {
    stopReferenceLookup().catch((e) => onError(String(e)));
  }, [onError]);

  /** Saves the user key; resolves to whether it was stored. */
  const saveUserKey = useCallback(
    async (key: string) => {
      try {
        setStatus(await setReferenceUserKey(key));
        return true;
      } catch (e) {
        onError(String(e));
        return false;
      }
    },
    [onError],
  );

  return {
    status,
    matches,
    blockedReason: lookupBlockedReason(status),
    lookUp,
    progress,
    stop,
    isConfirming: unconfirmed !== null,
    confirm,
    cancelConfirm: useCallback(() => setUnconfirmed(null), []),
    saveUserKey,
  };
}
