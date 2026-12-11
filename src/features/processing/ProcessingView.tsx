// The Processing tab: a Queue view of the Analysis Queue and a Stats view of
// how fast each Engine is, under a two-item tab control.
import { Tab, TabList } from "@astryxdesign/core/TabList";
import type {
  QueueAction,
  QueueChanged,
  QueueFilter,
  QueueSummary,
} from "../../analysis/api";
import { QueueView } from "./QueueView";
import { StatsView } from "./StatsView";

export type ProcessingTab = "queue" | "stats";

interface Props {
  tab: ProcessingTab;
  onTabChange: (tab: ProcessingTab) => void;
  summary: QueueSummary | null;
  lastChange: QueueChanged | null;
  filter: QueueFilter;
  onFilterChange: (filter: QueueFilter) => void;
  /** Show this Track in the Library. */
  onReveal: (trackId: string) => void;
  /** Run a queue control. */
  onControl: (action: QueueAction) => void;
}

export function ProcessingView({ tab, onTabChange, ...queue }: Props) {
  return (
    <div className="sb-main sb-processing">
      <TabList
        className="sb-processing-tabs"
        aria-label="Processing views"
        value={tab}
        onChange={(v) => onTabChange(v as ProcessingTab)}
      >
        <Tab value="queue" label="Queue" />
        <Tab value="stats" label="Stats" />
      </TabList>
      {tab === "queue" ? <QueueView {...queue} /> : <StatsView />}
    </div>
  );
}
