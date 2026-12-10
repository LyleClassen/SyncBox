// The Processing tab: the Analysis Queue's summary, a status filter and a
// virtualised list of its Queue Items, loaded a page at a time.
import { Badge, type BadgeVariant } from "@astryxdesign/core/Badge";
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
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type {
  QueueChanged,
  QueueFilter,
  QueueItem,
  QueueItemStatus,
  QueueSummary,
} from "../../analysis/api";
import {
  FILTERS,
  filterTotal,
  formatDuration,
  itemElapsedMs,
  overallProgress,
  phaseLabel,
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

function QueueRow({
  item,
  top,
  now,
  onReveal,
}: {
  item: QueueItem | undefined;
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
      title="Double-click to show this Track in the Library"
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
}

export function ProcessingView({
  summary,
  lastChange,
  filter,
  onFilterChange,
  onReveal,
}: Props) {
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
        top={i * ROW_HEIGHT}
        now={now}
        onReveal={onReveal}
      />,
    );
  }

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
        <div
          className="sb-queue-scroll"
          ref={scrollRef}
          onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
        >
          {total === 0 ? (
            <div className="sb-table-empty">
              <EmptyState
                title={
                  filter === "all"
                    ? "Nothing in the Analysis Queue"
                    : `No ${STATUS_LABELS[filter as QueueItemStatus].toLowerCase()} items`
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
      </div>
    </div>
  );
}
