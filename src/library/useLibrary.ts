// Library state for the main window: the Playlist tree, the selected list and
// its Tracks, and Sync (manual, plus one automatic Sync when the Local DB is
// empty), and the list's Analysis Results, kept current as analysis runs.
import { useCallback, useEffect, useRef, useState } from "react";
import {
  getAnalysisResults,
  groupResults,
  onAnalysisItemFinished,
  type ResultsByTrack,
} from "../analysis/api";
import {
  checkTrackFiles,
  clearLocalDb as clearLocalDbCommand,
  getAllTracks,
  getPlaylistTracks,
  getPlaylistTree,
  onSyncProgress,
  type PlaylistNode,
  type SyncError,
  type SyncOutcome,
  type SyncProgress,
  syncFromRekordbox,
  syncIfEmpty,
  type Track,
  type UnplayableReason,
  type UnplayableReasons,
} from "./api";

/** Sidebar id for the All Tracks entry. Never a Rekordbox playlist id. */
export const ALL_TRACKS_ID = "syncbox:all-tracks";

const SELECTED_KEY = "syncbox.selectedList";

function readSelected(): string {
  try {
    return localStorage.getItem(SELECTED_KEY) ?? ALL_TRACKS_ID;
  } catch {
    return ALL_TRACKS_ID;
  }
}

function writeSelected(id: string) {
  try {
    localStorage.setItem(SELECTED_KEY, id);
  } catch {
    // Remembering the selection is a convenience only.
  }
}

function containsList(nodes: PlaylistNode[], id: string): boolean {
  return nodes.some(
    (n) => (n.id === id && n.kind !== "folder") || containsList(n.children, id),
  );
}

function asSyncError(err: unknown): SyncError {
  if (err && typeof err === "object" && "kind" in err && "message" in err) {
    return err as SyncError;
  }
  return { kind: "unreadable", message: String(err) };
}

function errorMessage(err: unknown): string {
  if (err && typeof err === "object" && "message" in err) {
    return String(err.message);
  }
  return String(err);
}

export type SyncState =
  | { status: "idle" }
  | { status: "running"; progress: SyncProgress | null }
  | { status: "error"; error: SyncError };

export function useLibrary() {
  const [tree, setTree] = useState<PlaylistNode[]>([]);
  const [selectedId, setSelectedId] = useState(readSelected);
  const [tracks, setTracks] = useState<Track[]>([]);
  const [reasons, setReasons] = useState<UnplayableReasons>({});
  const [results, setResults] = useState<ResultsByTrack>({});
  const [isLoadingTracks, setIsLoadingTracks] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [sync, setSync] = useState<SyncState>({ status: "idle" });
  // Bumped after each Sync so the selected list reloads.
  const [generation, setGeneration] = useState(0);
  const isSyncing = useRef(false);
  const [isClearing, setIsClearing] = useState(false);
  const isClearingRef = useRef(false);

  const select = useCallback((id: string) => {
    setSelectedId(id);
    writeSelected(id);
  }, []);

  const applyOutcome = useCallback((outcome: SyncOutcome) => {
    setTree(outcome.tree);
    setSelectedId((current) => {
      if (current === ALL_TRACKS_ID || containsList(outcome.tree, current)) {
        return current;
      }
      writeSelected(ALL_TRACKS_ID);
      return ALL_TRACKS_ID;
    });
    setGeneration((g) => g + 1);
  }, []);

  const runSync = useCallback(
    async (start: () => Promise<SyncOutcome | null>) => {
      if (isSyncing.current) return;
      isSyncing.current = true;
      setSync({ status: "running", progress: null });
      const unlisten = await onSyncProgress((progress) =>
        setSync({ status: "running", progress }),
      );
      try {
        const outcome = await start();
        if (outcome) applyOutcome(outcome);
        setSync({ status: "idle" });
      } catch (err) {
        setSync({ status: "error", error: asSyncError(err) });
      } finally {
        unlisten();
        isSyncing.current = false;
      }
    },
    [applyOutcome],
  );

  const startSync = useCallback(() => runSync(syncFromRekordbox), [runSync]);

  const dismissSyncError = useCallback(() => setSync({ status: "idle" }), []);

  /**
   * Clear Local DB, then Sync. Returns why the clear failed, or `null`. Does
   * nothing while a Sync or another clear runs.
   */
  const clearLocalDb = useCallback(async (): Promise<string | null> => {
    if (isSyncing.current || isClearingRef.current) return null;
    isClearingRef.current = true;
    setIsClearing(true);
    try {
      await clearLocalDbCommand();
    } catch (err) {
      return errorMessage(err);
    } finally {
      isClearingRef.current = false;
      setIsClearing(false);
    }
    setTree([]);
    setTracks([]);
    setResults({});
    setGeneration((g) => g + 1);
    runSync(syncFromRekordbox);
    return null;
  }, [runSync]);

  // On launch: show what the Local DB has, then Sync once if it's empty.
  useEffect(() => {
    getPlaylistTree()
      .then(setTree)
      .catch((e) => setLoadError(String(e)));
    runSync(syncIfEmpty);
  }, [runSync]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `generation` reloads the list after a Sync.
  useEffect(() => {
    let cancelled = false;
    setIsLoadingTracks(true);
    const load =
      selectedId === ALL_TRACKS_ID
        ? getAllTracks()
        : getPlaylistTracks(selectedId);
    load
      .then((result) => {
        if (cancelled) return;
        setTracks(result);
        setLoadError(null);
      })
      .catch((e) => {
        if (cancelled) return;
        setTracks([]);
        setLoadError(String(e));
      })
      .finally(() => {
        if (!cancelled) setIsLoadingTracks(false);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedId, generation]);

  // Check the list's files once it has loaded, and again whenever the window
  // regains focus, since drives may have been plugged in or removed meanwhile.
  // The table shows straight away; reasons fill in when the check finishes.
  useEffect(() => {
    let cancelled = false;
    setReasons({});
    if (tracks.length === 0) return;
    const ids = tracks.map((t) => t.id);
    const check = () =>
      checkTrackFiles(ids)
        .then((result) => {
          if (!cancelled) setReasons(result);
        })
        // A failed check only means rows show no reason; loading checks again.
        .catch(() => {});
    check();
    window.addEventListener("focus", check);
    return () => {
      cancelled = true;
      window.removeEventListener("focus", check);
    };
  }, [tracks]);

  // The list's Analysis Results. The table shows straight away; results fill
  // in when loaded, and each Track's again as its analysis finishes.
  useEffect(() => {
    let cancelled = false;
    setResults({});
    if (tracks.length === 0) return;
    getAnalysisResults(tracks.map((t) => t.id))
      .then((r) => {
        if (!cancelled) setResults(groupResults(r));
      })
      // Missing results only mean empty analysis columns.
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [tracks]);

  useEffect(() => {
    let disposed = false;
    const unlisten = onAnalysisItemFinished(({ trackId }) => {
      getAnalysisResults([trackId])
        .then((r) => {
          if (disposed) return;
          const fresh = groupResults(r)[trackId];
          setResults((prev) => {
            if (!fresh && !prev[trackId]) return prev;
            const next = { ...prev };
            if (fresh) next[trackId] = fresh;
            else delete next[trackId];
            return next;
          });
        })
        .catch(() => {});
    });
    return () => {
      disposed = true;
      unlisten.then((u) => u());
    };
  }, []);

  /**
   * Records what a load found out about a Track's file: its Unplayable
   * Reason, or `null` once it has loaded.
   */
  const noteReason = useCallback(
    (trackId: string, reason: UnplayableReason | null) => {
      setReasons((prev) => {
        if (prev[trackId]?.message === reason?.message) return prev;
        const next = { ...prev };
        if (reason) next[trackId] = reason;
        else delete next[trackId];
        return next;
      });
    },
    [],
  );

  return {
    tree,
    selectedId,
    select,
    tracks,
    reasons,
    results,
    noteReason,
    isLoadingTracks,
    loadError,
    sync,
    startSync,
    dismissSyncError,
    isClearing,
    clearLocalDb,
  };
}
