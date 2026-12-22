// Reference Lookup for the main window: whether it can run, the shown
// Tracks' matches (kept current as a lookup runs), and starting one.
import { useCallback, useEffect, useRef, useState } from "react";
import type { Track } from "../library/api";
import {
  confirmReferenceLookup,
  getReferenceMatches,
  getReferenceStatus,
  type LookupSummary,
  type MatchesByTrack,
  onReferenceLookup,
  type ReferenceStatus,
  referenceLookUp,
  setReferenceUserKey,
} from "./api";
import { lookupBlockedReason, startedMessage } from "./referenceView";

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
  const [unconfirmed, setUnconfirmed] = useState<string[] | null>(null);
  const finished = useRef(onFinished);
  finished.current = onFinished;

  useEffect(() => {
    getReferenceStatus()
      .then(setStatus)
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
    const unlisten = onReferenceLookup((event) => {
      if (event.kind === "finished") {
        if (!disposed) finished.current(event.summary);
        return;
      }
      getReferenceMatches([event.trackId])
        .then(([match]) => {
          if (!disposed && match)
            setMatches((prev) => ({ ...prev, [match.trackId]: match }));
        })
        .catch(() => {});
    });
    return () => {
      disposed = true;
      unlisten.then((u) => u());
    };
  }, []);

  const start = useCallback(
    async (trackIds: string[]) => {
      try {
        onStarted(startedMessage(await referenceLookUp(trackIds)));
      } catch (e) {
        onError(String(e));
      }
    },
    [onStarted, onError],
  );

  /** Looks Tracks up, asking first if the user hasn't agreed yet. */
  const lookUp = useCallback(
    (trackIds: string[]) => {
      if (status?.isConfirmed) start(trackIds);
      else setUnconfirmed(trackIds);
    },
    [status, start],
  );

  const confirm = useCallback(async () => {
    const trackIds = unconfirmed;
    setUnconfirmed(null);
    if (!trackIds) return;
    try {
      setStatus(await confirmReferenceLookup());
      await start(trackIds);
    } catch (e) {
      onError(String(e));
    }
  }, [unconfirmed, start, onError]);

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
    isConfirming: unconfirmed !== null,
    confirm,
    cancelConfirm: useCallback(() => setUnconfirmed(null), []),
    saveUserKey,
  };
}
