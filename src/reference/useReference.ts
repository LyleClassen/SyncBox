// Reference Lookup for the main window: whether it can run, the shown
// Tracks' matches (kept current as a lookup runs), and starting one.
import { useCallback, useEffect, useRef, useState } from "react";
import type { EnqueueTarget } from "../analysis/api";
import { onLocalDbCleared, type Track } from "../library/api";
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
  rejectReferenceMatches,
  setReferenceUserKey,
  stopReferenceLookup,
} from "./api";
import {
  lookupBlockedReason,
  rejectedMessage,
  startedMessage,
} from "./referenceView";

/** How often a running lookup's new matches are shown. */
const REFRESH_MS = 1000;

interface Options {
  tracks: Track[];
  onStarted: (message: string) => void;
  onFinished: (summary: LookupSummary) => void;
  onRejected: (message: string) => void;
  onError: (message: string) => void;
}

/** Tracks to look up, and whether to replace the answers they have. */
interface LookupRequest {
  target: EnqueueTarget;
  again: boolean;
}

export function useReference({
  tracks,
  onStarted,
  onFinished,
  onRejected,
  onError,
}: Options) {
  const [status, setStatus] = useState<ReferenceStatus | null>(null);
  const [matches, setMatches] = useState<MatchesByTrack>({});
  // The Tracks waiting for the user to confirm the first lookup.
  const [unconfirmed, setUnconfirmed] = useState<LookupRequest | null>(null);
  const [progress, setProgress] = useState<LookupProgress | null>(null);
  const finished = useRef(onFinished);
  finished.current = onFinished;
  const shown = useRef(tracks);
  shown.current = tracks;

  useEffect(() => {
    getReferenceStatus()
      .then((s) => {
        setStatus(s);
        // An event may have brought newer progress meanwhile.
        setProgress((newer) => newer ?? s.progress);
      })
      .catch((e) => onError(String(e)));
  }, [onError]);

  // A Clear Local DB deletes every match and stops a running lookup. The
  // event also comes after a failed clear, which deleted nothing, so the
  // shown Tracks' matches are read again.
  useEffect(() => {
    let disposed = false;
    const unlisten = onLocalDbCleared(() => {
      if (disposed) return;
      setMatches({});
      const reloading = shown.current;
      if (reloading.length > 0) {
        getReferenceMatches(reloading.map((t) => t.id))
          .then((found) => {
            // Another list loads its own.
            if (disposed || shown.current !== reloading) return;
            setMatches((newer) => ({
              ...Object.fromEntries(found.map((m) => [m.trackId, m])),
              ...newer,
            }));
          })
          .catch(() => {});
      }
      getReferenceStatus()
        .then((s) => {
          if (disposed) return;
          setStatus(s);
          setProgress(s.progress);
        })
        .catch(() => {});
    });
    return () => {
      disposed = true;
      unlisten.then((u) => u());
    };
  }, []);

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
    async ({ target, again }: LookupRequest) => {
      try {
        onStarted(startedMessage(await referenceLookUp(target, again), again));
      } catch (e) {
        onError(String(e));
      }
    },
    [onStarted, onError],
  );

  /** Looks Tracks up, asking first if the user hasn't agreed yet. With
   * `again`, those that have an answer are looked up too. */
  const lookUp = useCallback(
    (target: EnqueueTarget, again = false) => {
      if (status?.isConfirmed) start({ target, again });
      else setUnconfirmed({ target, again });
    },
    [status, start],
  );

  const confirm = useCallback(async () => {
    const request = unconfirmed;
    setUnconfirmed(null);
    if (!request) return;
    try {
      setStatus(await confirmReferenceLookup());
      await start(request);
    } catch (e) {
      onError(String(e));
    }
  }, [unconfirmed, start, onError]);

  /** Marks these Tracks' matches as wrong, and shows them as rejected. */
  const reject = useCallback(
    async (trackIds: string[]) => {
      try {
        onRejected(rejectedMessage(await rejectReferenceMatches(trackIds)));
        const found = await getReferenceMatches(trackIds);
        setMatches((prev) => ({
          ...prev,
          ...Object.fromEntries(found.map((m) => [m.trackId, m])),
        }));
      } catch (e) {
        onError(String(e));
      }
    },
    [onRejected, onError],
  );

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
    reject,
    progress,
    stop,
    isConfirming: unconfirmed !== null,
    confirm,
    cancelConfirm: useCallback(() => setUnconfirmed(null), []),
    saveUserKey,
  };
}
