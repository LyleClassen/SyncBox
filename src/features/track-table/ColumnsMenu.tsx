// The track table's optional columns: which are shown, remembered across
// launches, and the toolbar menu that turns them on and off. All are hidden
// by default.
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
} from "@astryxdesign/core/DropdownMenu";
import { useCallback, useState } from "react";
import {
  ANALYSIS_COLUMNS,
  type AnalysisColumnId,
} from "../../library/trackRows";

const OPTIONAL_KEY = "syncbox.trackTable.optionalColumns";

function readOptional(): Set<AnalysisColumnId> {
  try {
    const parsed = JSON.parse(localStorage.getItem(OPTIONAL_KEY) ?? "[]");
    const known = new Set<string>(ANALYSIS_COLUMNS.map((c) => c.id));
    return new Set(
      Array.isArray(parsed)
        ? parsed.filter((id): id is AnalysisColumnId => known.has(id))
        : [],
    );
  } catch {
    return new Set();
  }
}

function writeOptional(visible: ReadonlySet<AnalysisColumnId>) {
  try {
    localStorage.setItem(OPTIONAL_KEY, JSON.stringify([...visible]));
  } catch {
    // Remembering the columns is a convenience only.
  }
}

export function useOptionalColumns() {
  const [visible, setVisible] = useState(readOptional);
  const toggle = useCallback((id: AnalysisColumnId, on: boolean) => {
    setVisible((prev) => {
      const next = new Set(prev);
      if (on) next.add(id);
      else next.delete(id);
      writeOptional(next);
      return next;
    });
  }, []);
  return { visible, toggle };
}

interface Props {
  visible: ReadonlySet<AnalysisColumnId>;
  onToggle: (id: AnalysisColumnId, on: boolean) => void;
}

export function ColumnsMenu({ visible, onToggle }: Props) {
  return (
    <DropdownMenu
      button={{ label: "Columns", variant: "secondary", size: "sm" }}
      menuWidth={180}
    >
      {ANALYSIS_COLUMNS.map((c) => (
        <DropdownMenuCheckboxItem
          key={c.id}
          label={c.header}
          value={visible.has(c.id)}
          onChange={(on) => onToggle(c.id, on)}
        />
      ))}
    </DropdownMenu>
  );
}
