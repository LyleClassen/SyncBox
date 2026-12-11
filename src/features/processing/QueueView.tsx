// The Processing tab's Queue view: the Analysis Queue's summary and
// controls, a status filter and a virtualised list of its Queue Items,
// loaded a page at a time. Right-clicking an item offers what can be done
// to it.
import { AlertDialog } from "@astryxdesign/core/AlertDialog";
import { Badge, type BadgeVariant } from "@astryxdesign/core/Badge";
import { Button } from "@astryxdesign/core/Button";
import { ContextMenu, ContextMenuItem } from "@astryxdesign/core/ContextMenu";
import { EmptyState } from "@astryxdesign/core/EmptyState";
import { Heading } from "@astryxdesign/core/Heading";
import { ProgressBar } from "@astryxdesign/core/ProgressBar";
import {
  SegmentedControl,
  SegmentedControlItem,
} from "@astryxdesign/core/SegmentedControl";
import { Text } from "@astryxdesign/core/Text";
import {
  type KeyboardEvent,
  type MouseEvent,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type {
  QueueAction,
  QueueChanged,
  QueueFilter,
  QueueItem,
  QueueItemStatus,
  QueueRunState,
  QueueSummary,
} from "../../analysis/api";
import {
  CLEAR_QUEUE_CONFIRM_ABOVE,
  FILTER_LABELS,
  FILTERS,
  filterTotal,
  formatDuration,
  type ItemAction,
  itemActions,
  itemElapsedMs,
  overallProgress,
  phaseLabel,
  queueControls,
  RUN_STATE_LABELS,
  STATUS_LABELS,
  summaryCounts,
  timeRemainingMs,
} from "../../analysis/queueView";
import { useQueuePages } from "./useQueuePages";

const ROW_HEIGHT = 33;
/** Rows rendered beyond each edge of the viewport. */
const OVERSCAN = 10;

const STATUS_BADGES: Record<QueueItemStatus, BadgeVariant> = {
  running: "info",
  queued: "neutral",
  done: "success",
  failed: "error",
  canceled: "neutral",
  killed: "warning",
};

const RUN_STATE_BADGES: Record<QueueRunState, BadgeVariant> = {
  running: "info",
  paused: "warning",
  idle: "neutral",
};

const numbers = new Intl.NumberFormat();

/** The current time, ticking each second while `isTicking`. */
function useNow(isTicking: boolean): number {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!isTicking) return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [isTicking]);
  return now;
}

function SummaryHeader({
  summary,
  now,
}: {
  summary: QueueSummary;
  now: number;
}) {
  const isActive = summary.running + summary.queued > 0;
  const remaining = timeRemainingMs(summary, now);
  return (
    <div className="sb-queue-summary">
      <div className="sb-queue-counts">
        {summaryCounts(summary).map((c) => (
          <Text key={c.status} type="supporting">
            {c.label}{" "}
            <span className="sb-queue-count">{numbers.format(c.count)}</span>
          </Text>
        ))}
      </div>
      {isActive && (
        <div className="sb-queue-progress">
          <ProgressBar
            label={`${numbers.format(summary.batchFinished)} of ${numbers.format(summary.batchTotal)} analysed`}
            value={overallProgress(summary) * 100}
            hasValueLabel
          />
          <Text type="supporting">
            {remaining === null
              ? "Estimating time left…"
              : `About ${formatDuration(remaining)} left`}
          </Text>
        </div>
      )}
    </div>
  );
}

/** Pause or Resume, Stop and Kill, then the list's clean-up controls. */
function ControlBar({
  summary,
  onControl,
}: {
  summary: QueueSummary | null;
  onControl: (action: QueueAction) => void;
}) {
  const [isConfirmingClear, setIsConfirmingClear] = useState(false);
  const can = queueControls(summary);
  const queued = summary?.queued ?? 0;
  const clearQueue = () => {
    if (queued > CLEAR_QUEUE_CONFIRM_ABOVE) setIsConfirmingClear(true);
    else onControl({ kind: "clearQueue" });
  };
  return (
    <div className="sb-queue-controls">
      <div className="sb-queue-controls-group">
        {summary && (
          <Badge
            variant={RUN_STATE_BADGES[summary.state]}
            label={RUN_STATE_LABELS[summary.state]}
          />
        )}
        {can.resume ? (
          <Button
            label="Resume"
            tooltip="Carry on in queue order"
            variant="primary"
            size="sm"
            onClick={() => onControl({ kind: "resume" })}
          />
        ) : (
          <Button
            label="Pause"
            tooltip="Start nothing new; running items finish"
            variant="secondary"
            size="sm"
            isDisabled={!can.pause}
            onClick={() => onControl({ kind: "pause" })}
          />
        )}
        <Button
          label="Stop"
          tooltip="Cancel every queued item; running items finish"
          variant="secondary"
          size="sm"
          isDisabled={!can.stop}
          onClick={() => onControl({ kind: "stop" })}
        />
        <Button
          label="Kill"
          tooltip="Stop running items at once (nothing is saved) and cancel every queued item"
          variant="destructive"
          size="sm"
          isDisabled={!can.kill}
          onClick={() => onControl({ kind: "kill" })}
        />
      </div>
      <div className="sb-queue-controls-group">
        <Button
          label="Retry failed"
          tooltip="Put every failed item back in the queue"
          variant="secondary"
          size="sm"
          isDisabled={!can.retryFailed}
          onClick={() => onControl({ kind: "retryFailed" })}
        />
        <Button
          label="Clear finished"
          tooltip="Remove done, failed, canceled and killed items from the list"
          variant="secondary"
          size="sm"
          isDisabled={!can.clearFinished}
          onClick={() => onControl({ kind: "clearFinished" })}
        />
        <Button
          label="Clear queue"
          tooltip="Remove every queued item"
          variant="secondary"
          size="sm"
          isDisabled={!can.clearQueue}
          onClick={clearQueue}
        />
      </div>
      <AlertDialog
        isOpen={isConfirmingClear}
        onOpenChange={setIsConfirmingClear}
        title={`Clear ${numbers.format(queued)} queued items?`}
        description="They are removed from the Analysis Queue. Running items carry on."
        actionLabel="Clear queue"
        actionVariant="destructive"
        onAction={() => {
          setIsConfirmingClear(false);
          onControl({ kind: "clearQueue" });
        }}
      />
    </div>
  );
}

function QueueRow({
  item,
  index,
  top,
  now,
  onReveal,
}: {
  item: QueueItem | undefined;
  index: number;
  top: number;
  now: number;
  onReveal: (trackId: string) => void;
}) {
  if (!item) {
    return (
      <div className="sb-queue-row is-placeholder" style={{ top }}>
        <span />
        <Text type="supporting">Loading…</Text>
      </div>
    );
  }
  const elapsed = itemElapsedMs(item, now);
  const reveal = () => onReveal(item.trackId);
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Enter") {
      e.preventDefault();
      reveal();
    }
  };
  return (
    <button
      type="button"
      className="sb-queue-row"
      style={{ top }}
      data-sb-index={index}
      title="Double-click to show this Track in the Library. Right-click for more."
      onDoubleClick={reveal}
      onKeyDown={onKeyDown}
    >
      <span>
        <Badge
          variant={STATUS_BADGES[item.status]}
          label={STATUS_LABELS[item.status]}
        />
      </span>
      <span className="sb-queue-cell">{item.title || "Untitled"}</span>
      <span className="sb-queue-cell">{item.artist}</span>
      <span className="sb-queue-cell">{item.engine ?? ""}</span>
      <span className="sb-queue-cell">{phaseLabel(item)}</span>
      <span className="sb-queue-cell sb-queue-time">
        {elapsed === null ? "" : formatDuration(elapsed)}
      </span>
      <span
        className="sb-queue-cell sb-queue-error"
        title={item.error ?? undefined}
      >
        {item.error ?? ""}
      </span>
    </button>
  );
}

interface Props {
  summary: QueueSummary | null;
  lastChange: QueueChanged | null;
  filter: QueueFilter;
  onFilterChange: (filter: QueueFilter) => void;
  /** Show this Track in the Library. */
  onReveal: (trackId: string) => void;
  /** Run a queue control. */
  onControl: (action: QueueAction) => void;
}

export function QueueView({
  summary,
  lastChange,
  filter,
  onFilterChange,
  onReveal,
  onControl,
}: Props) {
  const [menuActions, setMenuActions] = useState<ItemAction[]>([]);
  const scrollRef = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(600);
  const now = useNow((summary?.running ?? 0) > 0);

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const observer = new ResizeObserver(() =>
      setViewportHeight(el.clientHeight),
    );
    observer.observe(el);
    setViewportHeight(el.clientHeight);
    return () => observer.disconnect();
  }, []);

  // A new filter starts at the top.
  // biome-ignore lint/correctness/useExhaustiveDependencies: scroll on filter change only.
  useEffect(() => {
    scrollRef.current?.scrollTo({ top: 0 });
    setScrollTop(0);
  }, [filter]);

  const total = summary ? filterTotal(summary, filter) : 0;
  const first = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN);
  const last = Math.min(
    total - 1,
    Math.ceil((scrollTop + viewportHeight) / ROW_HEIGHT) + OVERSCAN,
  );
  const rowAt = useQueuePages(filter, lastChange, { first, last }, total);

  const rows = [];
  for (let i = first; i <= last; i++) {
    const item = rowAt(i);
    rows.push(
      <QueueRow
        key={item ? item.id : `slot-${i}`}
        item={item}
        index={i}
        top={i * ROW_HEIGHT}
        now={now}
        onReveal={onReveal}
      />,
    );
  }

  const actionsAt = (target: EventTarget): ItemAction[] => {
    const row = (target as Element).closest<HTMLElement>("[data-sb-index]");
    const item = row ? rowAt(Number(row.dataset.sbIndex)) : undefined;
    return item ? itemActions(item) : [];
  };
  // Only an item with something to do opens the menu.
  const onContextMenuCapture = (e: MouseEvent) => {
    if (actionsAt(e.target).length === 0) {
      e.preventDefault();
      e.stopPropagation();
    }
  };
  // Runs as the menu opens, so it shows that item's actions.
  const onContextMenu = (e: MouseEvent) => setMenuActions(actionsAt(e.target));

  return (
    <div className="sb-main">
      <div className="sb-toolbar">
        <Heading level={2}>Analysis Queue</Heading>
        <div className="sb-toolbar-end">
          <SegmentedControl
            label="Show"
            className="sb-queue-filter"
            size="sm"
            value={filter}
            onChange={(v) => onFilterChange(v as QueueFilter)}
          >
            {FILTERS.map((f) => (
              <SegmentedControlItem
                key={f.value}
                value={f.value}
                label={
                  summary
                    ? `${f.label} (${numbers.format(filterTotal(summary, f.value))})`
                    : f.label
                }
              />
            ))}
          </SegmentedControl>
        </div>
      </div>
      <ControlBar summary={summary} onControl={onControl} />
      {summary && <SummaryHeader summary={summary} now={now} />}
      <div className="sb-queue">
        <div className="sb-queue-row sb-queue-header">
          <span>Status</span>
          <span>Title</span>
          <span>Artist</span>
          <span>Engine</span>
          <span>Phase</span>
          <span className="sb-queue-time">Time</span>
          <span>Error</span>
        </div>
        <ContextMenu
          label="Queue Item menu"
          menuWidth={200}
          size="sm"
          className="sb-queue-menu"
          menuContent={menuActions.map((a) => (
            <ContextMenuItem
              key={a.label}
              label={a.label}
              onClick={() => onControl(a.action)}
            />
          ))}
          onContextMenu={onContextMenu}
        >
          <div
            className="sb-queue-scroll"
            ref={scrollRef}
            onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
            onContextMenuCapture={onContextMenuCapture}
          >
            {total === 0 ? (
              <div className="sb-table-empty">
                <EmptyState
                  title={
                    filter === "all"
                      ? "Nothing in the Analysis Queue"
                      : `No ${FILTER_LABELS[filter].toLowerCase()} items`
                  }
                  description={
                    filter === "all"
                      ? "Right-click Tracks in the Library and choose Analyse."
                      : undefined
                  }
                />
              </div>
            ) : (
              <div
                className="sb-queue-rows"
                style={{ height: total * ROW_HEIGHT }}
              >
                {rows}
              </div>
            )}
          </div>
        </ContextMenu>
      </div>
    </div>
  );
}
