import { ContextMenu, ContextMenuItem } from "@astryxdesign/core/ContextMenu";
import { SideNav } from "@astryxdesign/core/SideNav";
import { Text } from "@astryxdesign/core/Text";
import { TreeList, type TreeListItemData } from "@astryxdesign/core/TreeList";
import { type MouseEvent, useMemo, useState } from "react";
import type { EnqueueTarget } from "../../analysis/api";
import type { PlaylistNode } from "../../library/api";
import { ALL_TRACKS_ID } from "../../library/useLibrary";

interface Props {
  tree: PlaylistNode[];
  selectedId: string;
  onSelect: (id: string) => void;
  isSyncing: boolean;
  /** Queue a Playlist or All Tracks; with `force`, ignore stored results. */
  onAnalyse: (target: EnqueueTarget, force: boolean) => void;
  /** Why Analyse is unavailable (nothing enabled in Settings), if it is. */
  analyseDisabledReason?: string | null;
  /** Start a Reference Lookup of a Playlist or All Tracks. */
  onLookUp: (target: EnqueueTarget) => void;
  /** Why Tracks can't be looked up, if they can't. */
  lookUpDisabledReason?: string | null;
}

function toItems(
  nodes: PlaylistNode[],
  selectedId: string,
  onSelect: (id: string) => void,
): TreeListItemData[] {
  return nodes.map((node) =>
    node.kind === "folder"
      ? {
          id: node.id,
          label: node.name,
          // A folder row toggles itself when it has no onClick.
          children: toItems(node.children, selectedId, onSelect),
        }
      : {
          id: node.id,
          label: node.name,
          description: node.kind === "smart" ? "Smart playlist" : undefined,
          isSelected: node.id === selectedId,
          onClick: () => onSelect(node.id),
        },
  );
}

/** The ids of every Playlist (not folder) in the tree. */
function playlistIds(nodes: PlaylistNode[], into = new Set<string>()) {
  for (const n of nodes) {
    if (n.kind === "folder") playlistIds(n.children, into);
    else into.add(n.id);
  }
  return into;
}

/** The sidebar row under a right-click, if it's All Tracks or a Playlist. */
function rowId(e: MouseEvent, playlists: Set<string>): string | null {
  const id = (e.target as Element)
    .closest<HTMLElement>("[data-tree-id]")
    ?.getAttribute("data-tree-id");
  return id && (id === ALL_TRACKS_ID || playlists.has(id)) ? id : null;
}

export function PlaylistSidebar({
  tree,
  selectedId,
  onSelect,
  isSyncing,
  onAnalyse,
  analyseDisabledReason,
  onLookUp,
  lookUpDisabledReason,
}: Props) {
  const items = useMemo<TreeListItemData[]>(
    () => [
      {
        id: ALL_TRACKS_ID,
        label: "All Tracks",
        isSelected: selectedId === ALL_TRACKS_ID,
        onClick: () => onSelect(ALL_TRACKS_ID),
      },
      ...toItems(tree, selectedId, onSelect),
    ],
    [tree, selectedId, onSelect],
  );
  const playlists = useMemo(() => playlistIds(tree), [tree]);
  // The row the open right-click menu acts on.
  const [menuId, setMenuId] = useState<string | null>(null);

  // Only All Tracks and Playlists open the menu; folders and empty space
  // drop the right-click before the menu sees it.
  const onContextMenuCapture = (e: MouseEvent) => {
    if (!rowId(e, playlists)) {
      e.preventDefault();
      e.stopPropagation();
    }
  };
  const onContextMenu = (e: MouseEvent) => setMenuId(rowId(e, playlists));

  const isAll = menuId === ALL_TRACKS_ID;
  const noun = isAll ? "All Tracks" : "Playlist";
  const target: EnqueueTarget | null = !menuId
    ? null
    : isAll
      ? { kind: "all" }
      : { kind: "playlist", playlistId: menuId };

  return (
    <SideNav
      aria-label="Playlists"
      resizable={{
        defaultWidth: 260,
        minWidth: 180,
        maxWidth: 480,
        autoSaveId: "syncbox.sidebar",
      }}
    >
      <div className="sb-sidebar" onContextMenuCapture={onContextMenuCapture}>
        <ContextMenu
          label="Playlist menu"
          menuWidth={240}
          size="sm"
          onContextMenu={onContextMenu}
          menuContent={
            target && (
              <>
                <ContextMenuItem
                  label={`Analyse ${noun}`}
                  isDisabled={!!analyseDisabledReason}
                  description={analyseDisabledReason ?? undefined}
                  onClick={() => onAnalyse(target, false)}
                />
                <ContextMenuItem
                  label={`Re-analyse ${noun}`}
                  isDisabled={!!analyseDisabledReason}
                  description={analyseDisabledReason ?? "Ignore stored results"}
                  onClick={() => onAnalyse(target, true)}
                />
                <ContextMenuItem
                  label={`Look up ${noun}`}
                  isDisabled={!!lookUpDisabledReason}
                  description={
                    lookUpDisabledReason ?? "Identify them with AcoustID"
                  }
                  onClick={() => onLookUp(target)}
                />
              </>
            )
          }
        >
          <TreeList items={items} density="compact" />
        </ContextMenu>
        {tree.length === 0 && (
          <Text type="supporting" className="sb-sidebar-hint">
            {isSyncing
              ? "Syncing your Rekordbox Library…"
              : "No Playlists yet. Sync to bring in your Rekordbox Library."}
          </Text>
        )}
      </div>
    </SideNav>
  );
}
