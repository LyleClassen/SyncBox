import { AppShell } from "@astryxdesign/core/AppShell";
import { Banner } from "@astryxdesign/core/Banner";
import { Button } from "@astryxdesign/core/Button";
import { Heading } from "@astryxdesign/core/Heading";
import { ProgressBar } from "@astryxdesign/core/ProgressBar";
import { Text } from "@astryxdesign/core/Text";
import { TextInput } from "@astryxdesign/core/TextInput";
import { useToast } from "@astryxdesign/core/Toast";
import { TopNav } from "@astryxdesign/core/TopNav";
import {
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useState,
} from "react";
import { analyseTracks } from "./analysis/api";
import { PlayerBar } from "./features/player/PlayerBar";
import { PlaylistSidebar } from "./features/sidebar/PlaylistSidebar";
import {
  ColumnsMenu,
  useOptionalColumns,
} from "./features/track-table/ColumnsMenu";
import { TrackTable } from "./features/track-table/TrackTable";
import type { PlaylistNode } from "./library/api";
import { overallProgress, progressLabel } from "./library/syncProgress";
import {
  filterRows,
  type TrackTableRow,
  toTableRows,
} from "./library/trackRows";
import { ALL_TRACKS_ID, useLibrary } from "./library/useLibrary";
import type { PlaybackError } from "./playback/api";
import { usePlayback } from "./playback/usePlayback";
import "./App.css";

function findName(nodes: PlaylistNode[], id: string): string | null {
  for (const n of nodes) {
    if (n.id === id) return n.name;
    const inner = findName(n.children, id);
    if (inner) return inner;
  }
  return null;
}

export default function App() {
  const library = useLibrary();
  const { sync, selectedId, tree, noteReason } = library;
  const toast = useToast();
  const playback = usePlayback((e) =>
    toast({ type: "error", uniqueID: "playback", body: e.message }),
  );
  // The latest Track asked for. Only the latest load can win, so when the
  // engine reports a loaded Track it's this one.
  const [requested, setRequested] = useState<TrackTableRow | null>(null);
  const loaded =
    requested && requested.id === playback.state.trackId ? requested : null;
  // Why the latest load failed. A failed load leaves the engine idle with no
  // Track, so this can't be read from playback state.
  const [loadError, setLoadError] = useState<{
    trackId: string;
    title: string;
    message: string;
  } | null>(null);
  const shownLoadError =
    loadError && loadError.trackId === requested?.id ? loadError : null;
  const isSyncing = sync.status === "running";

  const optionalColumns = useOptionalColumns();
  const [filter, setFilter] = useState("");
  const deferredFilter = useDeferredValue(filter);
  // A new list starts unfiltered.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset on selection change only.
  useEffect(() => setFilter(""), [selectedId]);

  const allRows = useMemo(
    () => toTableRows(library.tracks, library.reasons, library.results),
    [library.tracks, library.reasons, library.results],
  );

  // Loading checks the file again, so the row's reason is updated either way.
  const { load } = playback;
  const loadTrack = useCallback(
    async (row: TrackTableRow) => {
      setRequested(row);
      setLoadError(null);
      try {
        if (await load(row.id)) noteReason(row.id, null);
      } catch (e) {
        const err = e as PlaybackError;
        if (err.reason) noteReason(row.id, err.reason);
        setLoadError({
          trackId: row.id,
          title: "Can't load this Track",
          message: err.reason?.message ?? err.message,
        });
        toast({
          type: "error",
          uniqueID: "track-load",
          body: `Can't load “${row.title || "Untitled"}”. ${err.message}`,
        });
      }
    },
    [load, noteReason, toast],
  );
  const analyse = useCallback(
    async (trackIds: string[]) => {
      try {
        const { queued, already } = await analyseTracks(trackIds);
        const tracks = (n: number) => (n === 1 ? "1 Track" : `${n} Tracks`);
        const body =
          queued === 0
            ? `${tracks(already)} already queued for analysis`
            : already === 0
              ? `Queued ${tracks(queued)} for analysis`
              : `Queued ${tracks(queued)} for analysis; ${tracks(already)} already queued`;
        toast({ type: "info", uniqueID: "analysis-queued", body });
      } catch (e) {
        toast({
          type: "error",
          uniqueID: "analysis-queued",
          body: `Could not queue analysis. ${String(e)}`,
        });
      }
    },
    [toast],
  );

  const rows = useMemo(
    () => filterRows(allRows, deferredFilter),
    [allRows, deferredFilter],
  );

  const listName =
    selectedId === ALL_TRACKS_ID
      ? "All Tracks"
      : (findName(tree, selectedId) ?? "Playlist");
  const count = new Intl.NumberFormat().format(rows.length);
  const isFiltered = deferredFilter.trim() !== "";

  const topNav = (
    <div className="sb-top">
      <TopNav
        label="SyncBox"
        heading={<Heading level={1}>SyncBox</Heading>}
        endContent={
          <Button
            label="Sync"
            tooltip="Sync the Rekordbox Library into SyncBox"
            variant="secondary"
            size="sm"
            isLoading={isSyncing}
            onClick={library.startSync}
          />
        }
      />
      {isSyncing && (
        <ProgressBar
          label={progressLabel(sync.progress)}
          value={overallProgress(sync.progress) * 100}
          hasValueLabel
        />
      )}
      <PlayerBar
        playback={playback}
        title={loaded?.title ?? null}
        artist={loaded?.artist ?? null}
        loadError={shownLoadError}
      />
    </div>
  );

  const banner =
    sync.status === "error" ? (
      <Banner
        status="error"
        container="section"
        title="Sync failed"
        description={sync.error.message}
        collapsible={false}
        isDismissable
        onDismiss={library.dismissSyncError}
      />
    ) : library.loadError ? (
      <Banner
        status="error"
        container="section"
        title="Could not read the Local DB"
        description={library.loadError}
        collapsible={false}
      />
    ) : undefined;

  return (
    <AppShell
      height="fill"
      contentPadding={0}
      topNav={topNav}
      banner={banner}
      mobileNav={false}
      sideNav={
        <PlaylistSidebar
          tree={tree}
          selectedId={selectedId}
          onSelect={library.select}
          isSyncing={isSyncing}
        />
      }
    >
      <div className="sb-main">
        <div className="sb-toolbar">
          <Heading level={2}>{listName}</Heading>
          <div className="sb-toolbar-end">
            <Text type="supporting">
              {count} {rows.length === 1 ? "Track" : "Tracks"}
            </Text>
            <ColumnsMenu
              visible={optionalColumns.visible}
              onToggle={optionalColumns.toggle}
            />
            <TextInput
              label="Filter"
              isLabelHidden
              placeholder="Filter by title, artist or album"
              value={filter}
              onChange={setFilter}
              hasClear
              size="sm"
              startIcon="search"
            />
          </div>
        </div>
        <TrackTable
          rows={rows}
          isLoading={library.isLoadingTracks}
          onLoad={loadTrack}
          onAnalyse={analyse}
          listKey={selectedId}
          optionalColumns={optionalColumns.visible}
          emptyTitle={
            isFiltered
              ? "No Tracks match the filter"
              : isSyncing
                ? "Syncing…"
                : "No Tracks here"
          }
          emptyDescription={
            isFiltered
              ? "Try fewer or different words."
              : tree.length === 0 && !isSyncing
                ? "Sync to bring in your Rekordbox Library."
                : undefined
          }
        />
      </div>
    </AppShell>
  );
}
