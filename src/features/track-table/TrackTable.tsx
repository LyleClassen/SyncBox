import {
  ContextMenu,
  ContextMenuDivider,
  ContextMenuItem,
} from "@astryxdesign/core/ContextMenu";
import { EmptyState } from "@astryxdesign/core/EmptyState";
import {
  pixel,
  proportional,
  Table,
  type TableColumn,
  type TablePlugin,
  useTableColumnResize,
  useTableRowsVirtualization,
  useTableSortable,
} from "@astryxdesign/core/Table";
import { type MouseEvent, useEffect, useMemo, useRef, useState } from "react";
import {
  ANALYSIS_COLUMNS,
  isNumericAspect,
  MATCH_COLUMN,
  type OptionalColumnId,
  REFERENCE_COLUMNS,
  type SortEntry,
  sortRows,
  type TrackTableRow,
} from "../../library/trackRows";
import { useRowSelection } from "./useRowSelection";

// Every column uses the default text renderer: a renderCell would switch
// Astryx Table from row windowing to rendering every row.
const BASE_COLUMNS: TableColumn<TrackTableRow>[] = [
  {
    key: "position",
    header: "#",
    width: pixel(56),
    align: "end",
    sortable: true,
  },
  {
    key: "title",
    header: "Title",
    width: proportional(3, { minWidth: 160 }),
    sortable: true,
  },
  {
    key: "artist",
    header: "Artist",
    width: proportional(2, { minWidth: 120 }),
    sortable: true,
  },
  {
    key: "album",
    header: "Album",
    width: proportional(2, { minWidth: 120 }),
    sortable: true,
  },
  { key: "bpm", header: "BPM", width: pixel(72), align: "end", sortable: true },
  { key: "key", header: "Key", width: pixel(64), sortable: true },
  // Visible analysis columns go here, next to Rekordbox's BPM and key.
  {
    key: "length",
    header: "Length",
    width: pixel(76),
    align: "end",
    sortable: true,
  },
  {
    key: "bitrate",
    header: "Bitrate",
    width: pixel(76),
    align: "end",
    sortable: true,
  },
  { key: "rating", header: "Rating", width: pixel(84), sortable: true },
  { key: "status", header: "Status", width: pixel(88), sortable: true },
];

/** The base columns with the visible optional columns after Key. */
function effectiveColumns(
  visible: ReadonlySet<OptionalColumnId>,
): TableColumn<TrackTableRow>[] {
  const analysis = ANALYSIS_COLUMNS.filter((c) => visible.has(c.id)).map(
    (c): TableColumn<TrackTableRow> => ({
      key: c.id,
      header: c.header,
      width: pixel(116),
      // Numbers line up on the right, like Rekordbox's BPM.
      align: isNumericAspect(c.aspect) ? "end" : undefined,
      sortable: true,
    }),
  );
  const reference = REFERENCE_COLUMNS.filter((c) => visible.has(c.id)).map(
    (c): TableColumn<TrackTableRow> => ({
      key: c.id,
      header: c.header,
      width: pixel(136),
      align: isNumericAspect(c.aspect) ? "end" : undefined,
      sortable: true,
    }),
  );
  const afterKey = BASE_COLUMNS.findIndex((c) => c.key === "key") + 1;
  return [
    ...BASE_COLUMNS.slice(0, afterKey),
    ...analysis,
    ...reference,
    ...(visible.has(MATCH_COLUMN.id)
      ? [
          {
            key: MATCH_COLUMN.id,
            header: MATCH_COLUMN.header,
            width: pixel(260),
            sortable: true,
          },
        ]
      : []),
    ...BASE_COLUMNS.slice(afterKey),
  ];
}

interface RowHandlers {
  onLoad: (row: TrackTableRow) => void;
  onClick: (id: string, e: MouseEvent) => void;
  onMouseDown: (e: MouseEvent) => void;
  selectedIds: ReadonlySet<string>;
}

/**
 * Selects rows on click and loads a Track on double-click. Dims unplayable
 * rows and shows their Unplayable Reason as the row tooltip. Marks each row
 * with its id, so a right-click can tell which row it was on.
 */
function rowBehaviour({
  onLoad,
  onClick,
  onMouseDown,
  selectedIds,
}: RowHandlers): TablePlugin<TrackTableRow> {
  return {
    rowModel: "flat",
    transformBodyRow: (props, item) => {
      const className = [
        props.htmlProps.className,
        item.unplayable && "sb-row-unplayable",
        selectedIds.has(item.id) && "sb-row-selected",
      ]
        .filter(Boolean)
        .join(" ");
      const htmlProps: typeof props.htmlProps & { "data-sb-row": string } = {
        ...props.htmlProps,
        "data-sb-row": item.id,
        className: className || undefined,
        onClick: (e) => onClick(item.id, e),
        onMouseDown,
        onDoubleClick: () => onLoad(item),
        ...(item.unplayable && { title: item.unplayable.message }),
      };
      return { ...props, htmlProps };
    },
  };
}

/**
 * The header has its own right-click menu (sorting). Stop the event at the
 * header row, after that menu has opened, so the row menu doesn't open too.
 */
const headerOwnsRightClick: TablePlugin<TrackTableRow> = {
  rowModel: "flat",
  transformHeaderRow: (props) => ({
    ...props,
    htmlProps: {
      ...props.htmlProps,
      onContextMenu: (e) => e.stopPropagation(),
    },
  }),
};

/** Shows the Rekordbox key name when hovering the Camelot key. */
const keyNameTooltip: TablePlugin<TrackTableRow> = {
  rowModel: "flat",
  transformBodyCell: (props, column, item) =>
    column.key === "key" && item.keyName
      ? {
          ...props,
          htmlProps: {
            ...props.htmlProps,
            title: `Rekordbox key: ${item.keyName}`,
          },
        }
      : props,
};

/** Shows the whole match, or why a lookup failed, when hovering its cell. */
const matchTooltip: TablePlugin<TrackTableRow> = {
  rowModel: "flat",
  transformBodyCell: (props, column, item) =>
    column.key === MATCH_COLUMN.id && item.matchTooltip
      ? {
          ...props,
          htmlProps: { ...props.htmlProps, title: item.matchTooltip },
        }
      : props,
};

const WIDTHS_KEY = "syncbox.trackTable.columnWidths";
function readWidths(): Record<string, number> {
  try {
    const parsed = JSON.parse(localStorage.getItem(WIDTHS_KEY) ?? "{}");
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

function writeWidths(widths: Record<string, number>) {
  try {
    localStorage.setItem(WIDTHS_KEY, JSON.stringify(widths));
  } catch {
    // Remembering column widths is a convenience only.
  }
}

/** Compact density row pitch, including the row divider. */
const ROW_HEIGHT = 33;

/** The element that scrolls the table inside `container`. */
function findScroller(container: HTMLElement): HTMLElement | undefined {
  return [container, ...container.querySelectorAll<HTMLElement>("*")].find(
    (el) => {
      const { overflowY } = getComputedStyle(el);
      return (
        (overflowY === "auto" || overflowY === "scroll") &&
        el.scrollHeight > el.clientHeight
      );
    },
  );
}

/**
 * Brings the row at `index` to the middle of the table. A list that has just
 * arrived may not be laid out yet, which clamps the scroll, so keep scrolling
 * for a few frames until the row is rendered.
 */
function scrollToRow(container: HTMLElement, index: number, id: string) {
  let frames = 0;
  const step = () => {
    const row = container.querySelector(`[data-sb-row="${CSS.escape(id)}"]`);
    if (row) {
      row.scrollIntoView({ block: "center" });
      return;
    }
    const scroller = findScroller(container);
    if (scroller) {
      scroller.scrollTop = Math.max(
        0,
        index * ROW_HEIGHT - scroller.clientHeight / 2,
      );
    }
    if (++frames < 30) requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
}

/** A request to select a Track and bring it into view. */
export interface RevealRequest {
  trackId: string;
  /** Distinguishes repeated requests for the same Track. */
  seq: number;
}

interface Props {
  rows: TrackTableRow[];
  isLoading: boolean;
  emptyTitle: string;
  emptyDescription?: string;
  onLoad: (row: TrackTableRow) => void;
  /** Queue these Tracks for analysis; with `force`, ignore stored results. */
  onAnalyse: (trackIds: string[], force: boolean) => void;
  /** Queue the shown Playlist. Absent when no Playlist is shown. */
  onAnalysePlaylist?: () => void;
  /** Why Analyse is unavailable (nothing enabled in Settings), if it is. */
  analyseDisabledReason?: string | null;
  /** Find out which recordings these Tracks are; with `again`, replace the
   * answers they have. */
  onLookUp: (trackIds: string[], again: boolean) => void;
  /** Mark these Tracks' matches as wrong. */
  onReject: (trackIds: string[]) => void;
  /** Why Tracks can't be looked up, if they can't. */
  lookUpDisabledReason?: string | null;
  /** Changes when another list is shown; clears the selection. */
  listKey: string;
  /** The optional columns to show (see ColumnsMenu). */
  optionalColumns: ReadonlySet<OptionalColumnId>;
  /** Select this Track and scroll to it, once it is in `rows`. */
  reveal?: RevealRequest | null;
}

export function TrackTable({
  rows,
  isLoading,
  emptyTitle,
  emptyDescription,
  onLoad,
  onAnalyse,
  onAnalysePlaylist,
  analyseDisabledReason,
  onLookUp,
  onReject,
  lookUpDisabledReason,
  listKey,
  optionalColumns,
  reveal,
}: Props) {
  const [sort, setSort] = useState<SortEntry[]>([]);
  const [columnWidths, setColumnWidths] = useState(readWidths);
  // The Tracks the open right-click menu acts on.
  const [menuIds, setMenuIds] = useState<string[]>([]);
  const columns = useMemo(
    () => effectiveColumns(optionalColumns),
    [optionalColumns],
  );

  const sortable = useTableSortable<TrackTableRow, SortEntry["sortKey"]>({
    sort,
    onSortChange: setSort,
    allowUnsortedState: true,
  });
  const columnResize = useTableColumnResize<TrackTableRow>({
    // The resize config isn't generic over the row type.
    columns: columns as unknown as TableColumn<Record<string, unknown>>[],
    columnWidths,
    onColumnResizeEnd: (updates) =>
      setColumnWidths((prev) => {
        const next = { ...prev, ...updates };
        writeWidths(next);
        return next;
      }),
  });
  const virtualization = useTableRowsVirtualization({
    rowHeight: ROW_HEIGHT,
    initialViewportHeight: 800,
  });

  const sorted = useMemo(() => sortRows(rows, sort), [rows, sort]);
  const rowIds = useMemo(() => sorted.map((r) => r.id), [sorted]);
  const matchedIds = useMemo(
    () =>
      new Set(rows.filter((r) => r.matchStatus === "matched").map((r) => r.id)),
    [rows],
  );
  const menuMatches = menuIds.filter((id) => matchedIds.has(id)).length;
  const selection = useRowSelection(rowIds, listKey);
  const {
    onRowClick,
    onRowMouseDown,
    onRowContextMenu,
    selectedIds,
    selectOnly,
  } = selection;

  // Waits for the Track to arrive: the list may still be loading or filtered.
  const containerRef = useRef<HTMLDivElement>(null);
  const revealed = useRef<number | null>(null);
  useEffect(() => {
    if (!reveal || revealed.current === reveal.seq) return;
    const index = rowIds.indexOf(reveal.trackId);
    if (index === -1) return;
    revealed.current = reveal.seq;
    selectOnly(reveal.trackId);
    if (containerRef.current) {
      scrollToRow(containerRef.current, index, reveal.trackId);
    }
  }, [reveal, rowIds, selectOnly]);
  const behaviour = useMemo(
    () =>
      rowBehaviour({
        onLoad,
        onClick: onRowClick,
        onMouseDown: onRowMouseDown,
        selectedIds,
      }),
    [onLoad, onRowClick, onRowMouseDown, selectedIds],
  );

  // Only a row opens the menu. Anywhere else (the empty space under the
  // rows) the right-click is dropped before the menu sees it.
  const onContextMenuCapture = (e: MouseEvent) => {
    const target = e.target as Element;
    if (!target.closest("[data-sb-row]") && !target.closest("thead")) {
      e.preventDefault();
      e.stopPropagation();
    }
  };

  // Runs as the menu opens, so it shows the rows it acts on.
  const onContextMenu = (e: MouseEvent) => {
    const row = (e.target as Element).closest<HTMLElement>("[data-sb-row]");
    if (row?.dataset.sbRow) setMenuIds(onRowContextMenu(row.dataset.sbRow));
  };

  if (!isLoading && rows.length === 0) {
    return (
      <div className="sb-table-empty">
        <EmptyState title={emptyTitle} description={emptyDescription} />
      </div>
    );
  }

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: keyboard selection for the rows inside.
    <div
      ref={containerRef}
      className="sb-table"
      onKeyDown={selection.onKeyDown}
      onContextMenuCapture={onContextMenuCapture}
    >
      <ContextMenu
        label="Track menu"
        menuWidth={240}
        size="sm"
        menuContent={
          <>
            <ContextMenuItem
              label={
                menuIds.length > 1
                  ? `Analyse ${menuIds.length} Tracks`
                  : "Analyse"
              }
              isDisabled={!!analyseDisabledReason}
              description={analyseDisabledReason ?? undefined}
              onClick={() => onAnalyse(menuIds, false)}
            />
            <ContextMenuItem
              label={
                menuIds.length > 1
                  ? `Re-analyse ${menuIds.length} Tracks`
                  : "Re-analyse"
              }
              isDisabled={!!analyseDisabledReason}
              description={analyseDisabledReason ?? "Ignore stored results"}
              onClick={() => onAnalyse(menuIds, true)}
            />
            <ContextMenuItem
              label={
                menuIds.length > 1
                  ? `Look up ${menuIds.length} recordings`
                  : "Look up recording"
              }
              isDisabled={!!lookUpDisabledReason}
              description={lookUpDisabledReason ?? "Identify it with AcoustID"}
              onClick={() => onLookUp(menuIds, false)}
            />
            <ContextMenuItem
              label={
                menuIds.length > 1
                  ? `Look up ${menuIds.length} recordings again`
                  : "Look up again"
              }
              isDisabled={!!lookUpDisabledReason}
              description={lookUpDisabledReason ?? "Replace the stored answer"}
              onClick={() => onLookUp(menuIds, true)}
            />
            <ContextMenuItem
              label={
                menuMatches > 1
                  ? `Reject ${menuMatches} matches`
                  : "Reject match"
              }
              isDisabled={menuMatches === 0}
              description={
                menuMatches === 0 ? "No match to reject" : "The match is wrong"
              }
              onClick={() => onReject(menuIds)}
            />
            {onAnalysePlaylist && (
              <>
                <ContextMenuDivider />
                <ContextMenuItem
                  label="Analyse Playlist"
                  isDisabled={!!analyseDisabledReason}
                  description={analyseDisabledReason ?? undefined}
                  onClick={onAnalysePlaylist}
                />
              </>
            )}
          </>
        }
        onContextMenu={onContextMenu}
      >
        <Table
          data={sorted}
          columns={columns}
          idKey="id"
          density="compact"
          textOverflow="truncate"
          hasHover
          virtualization={virtualization}
          plugins={{
            sortable,
            columnResize,
            keyNameTooltip,
            matchTooltip,
            behaviour,
            headerOwnsRightClick,
          }}
        />
      </ContextMenu>
    </div>
  );
}
