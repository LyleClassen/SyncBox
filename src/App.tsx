import { AlertDialog } from "@astryxdesign/core/AlertDialog";
import { AppShell } from "@astryxdesign/core/AppShell";
import { Badge } from "@astryxdesign/core/Badge";
import { Banner } from "@astryxdesign/core/Banner";
import { Button } from "@astryxdesign/core/Button";
import { Heading } from "@astryxdesign/core/Heading";
import { ProgressBar } from "@astryxdesign/core/ProgressBar";
import { Tab, TabList } from "@astryxdesign/core/TabList";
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
import {
  analysisControl,
  analysisEnqueue,
  type EnqueueTarget,
  type QueueAction,
  type QueueFilter,
} from "./analysis/api";
import { enqueuedMessage } from "./analysis/enqueued";
import { badgeCount } from "./analysis/queueView";
import { useAnalysisQueue } from "./analysis/useAnalysisQueue";
import { useAnalysisSettings } from "./analysis/useAnalysisSettings";
import { PlayerBar } from "./features/player/PlayerBar";
import {
  type ProcessingTab,
  ProcessingView,
} from "./features/processing/ProcessingView";
import { LookupProgressBar } from "./features/reference/LookupProgressBar";
import { SettingsView } from "./features/settings/SettingsView";
import { PlaylistSidebar } from "./features/sidebar/PlaylistSidebar";
import {
  ColumnsMenu,
  useOptionalColumns,
} from "./features/track-table/ColumnsMenu";
import {
  type RevealRequest,
  TrackTable,
} from "./features/track-table/TrackTable";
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
import type { LookupSummary } from "./reference/api";
import { finishedMessage } from "./reference/referenceView";
import { useReference } from "./reference/useReference";
import "./App.css";

function findName(nodes: PlaylistNode[], id: string): string | null {
  for (const n of nodes) {
    if (n.id === id) return n.name;
    const inner = findName(n.children, id);
    if (inner) return inner;
  }
  return null;
}

type AppTab = "library" | "processing" | "settings";

export default function App() {
  const library = useLibrary();
  const queue = useAnalysisQueue();
  const [tab, setTab] = useState<AppTab>("library");
  const [queueFilter, setQueueFilter] = useState<QueueFilter>("all");
  const [processingTab, setProcessingTab] = useState<ProcessingTab>("queue");
  const [reveal, setReveal] = useState<RevealRequest | null>(null);
  const { sync, selectedId, tree, noteReason } = library;
  const toast = useToast();
  const playback = usePlayback((e) =>
    toast({ type: "error", uniqueID: "playback", body: e.message }),
  );
  const settingsError = useCallback(
    (body: string) => toast({ type: "error", uniqueID: "settings", body }),
    [toast],
  );
  const analysisSettings = useAnalysisSettings(settingsError);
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
  const { toggle: toggleColumn } = optionalColumns;
  const lookupToast = useCallback(
    (type: "info" | "error", body: string) =>
      toast({ type, uniqueID: "reference-lookup", body }),
    [toast],
  );
  const reference = useReference({
    tracks: library.tracks,
    onStarted: useCallback(
      (body: string) => {
        // So the answers have somewhere to show.
        toggleColumn("referenceMatch", true);
        lookupToast("info", body);
      },
      [toggleColumn, lookupToast],
    ),
    onFinished: useCallback(
      (summary: LookupSummary) =>
        lookupToast(
          summary.stopped ? "error" : "info",
          finishedMessage(summary),
        ),
      [lookupToast],
    ),
    onRejected: useCallback(
      (body: string) => lookupToast("info", body),
      [lookupToast],
    ),
    onError: useCallback(
      (body: string) => lookupToast("error", body),
      [lookupToast],
    ),
  });
  const [filter, setFilter] = useState("");
  const deferredFilter = useDeferredValue(filter);
  // A new list starts unfiltered.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset on selection change only.
  useEffect(() => setFilter(""), [selectedId]);

  const allRows = useMemo(
    () =>
      toTableRows(
        library.tracks,
        library.reasons,
        library.results,
        reference.matches,
      ),
    [library.tracks, library.reasons, library.results, reference.matches],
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
    async (target: EnqueueTarget, force: boolean) => {
      try {
        const body = enqueuedMessage(await analysisEnqueue(target, force));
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
  const controlQueue = useCallback(
    (action: QueueAction) => {
      analysisControl(action).catch((e) =>
        toast({
          type: "error",
          uniqueID: "analysis-control",
          body: `Could not change the Analysis Queue. ${String(e)}`,
        }),
      );
    },
    [toast],
  );
  const analyseTracks = useCallback(
    (trackIds: string[], force: boolean) =>
      analyse({ kind: "tracks", trackIds }, force),
    [analyse],
  );
  const { lookUp } = reference;
  const lookUpTracks = useCallback(
    (trackIds: string[], again: boolean) =>
      lookUp({ kind: "tracks", trackIds }, again),
    [lookUp],
  );
  const analysePlaylist = useCallback(
    () => analyse({ kind: "playlist", playlistId: selectedId }, false),
    [analyse, selectedId],
  );

  const rows = useMemo(
    () => filterRows(allRows, deferredFilter),
    [allRows, deferredFilter],
  );

  // From the Processing tab: show the Track in the Library, in the current
  // list if it's there, otherwise in All Tracks, with the filter cleared.
  const { tracks, select } = library;
  const revealTrack = useCallback(
    (trackId: string) => {
      setTab("library");
      setFilter("");
      if (!tracks.some((t) => t.id === trackId)) select(ALL_TRACKS_ID);
      setReveal((prev) => ({ trackId, seq: (prev?.seq ?? 0) + 1 }));
    },
    [tracks, select],
  );
  const queued = badgeCount(queue.summary);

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
        startContent={
          <TabList
            className="sb-tabs"
            aria-label="Views"
            value={tab}
            onChange={(v) => setTab(v as AppTab)}
          >
            <Tab value="library" label="Library" />
            <Tab
              value="processing"
              label="Processing"
              endContent={
                queued > 0 && (
                  <Badge
                    variant="info"
                    label={new Intl.NumberFormat().format(queued)}
                    aria-label={`${queued} queued or running`}
                  />
                )
              }
            />
            <Tab value="settings" label="Settings" />
          </TabList>
        }
        endContent={
          <Button
            label="Sync"
            tooltip="Sync the Rekordbox Library into SyncBox"
            variant="secondary"
            size="sm"
            isLoading={isSyncing}
            isDisabled={library.isClearing}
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
      {reference.progress && (
        <LookupProgressBar
          progress={reference.progress}
          onStop={reference.stop}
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
        tab === "library" && (
          <PlaylistSidebar
            tree={tree}
            selectedId={selectedId}
            onSelect={library.select}
            isSyncing={isSyncing}
            onAnalyse={analyse}
            analyseDisabledReason={analysisSettings.blockedReason}
            onLookUp={reference.lookUp}
            lookUpDisabledReason={reference.blockedReason}
          />
        )
      }
    >
      <AlertDialog
        isOpen={reference.isConfirming}
        onOpenChange={(isOpen) => !isOpen && reference.cancelConfirm()}
        title="Look up recordings online?"
        description="SyncBox sends each Track's Fingerprint and length to AcoustID to find out which recording it is. Published details of that recording may then be fetched from AcousticBrainz and MusicBrainz, using only its public id. File names, paths and Playlists are never sent. You won't be asked again."
        actionLabel="Look up"
        actionVariant="primary"
        onAction={reference.confirm}
        width={480}
      />
      {tab === "processing" && (
        <ProcessingView
          tab={processingTab}
          onTabChange={setProcessingTab}
          summary={queue.summary}
          lastChange={queue.lastChange}
          filter={queueFilter}
          onFilterChange={setQueueFilter}
          onReveal={revealTrack}
          onControl={controlQueue}
        />
      )}
      {tab === "settings" && (
        <SettingsView
          catalog={analysisSettings.catalog}
          settings={analysisSettings.settings}
          loadError={analysisSettings.loadError}
          blockedReason={analysisSettings.blockedReason}
          onChange={analysisSettings.update}
          referenceStatus={reference.status}
          onSaveUserKey={reference.saveUserKey}
          isSyncing={isSyncing}
          isClearing={library.isClearing}
          onClearLocalDb={library.clearLocalDb}
        />
      )}
      <div className="sb-main" hidden={tab !== "library"}>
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
          onAnalyse={analyseTracks}
          onAnalysePlaylist={
            selectedId === ALL_TRACKS_ID ? undefined : analysePlaylist
          }
          analyseDisabledReason={analysisSettings.blockedReason}
          onLookUp={lookUpTracks}
          onReject={reference.reject}
          lookUpDisabledReason={reference.blockedReason}
          listKey={selectedId}
          optionalColumns={optionalColumns.visible}
          reveal={reveal}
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
