// The Analysis Queue's summary, kept live from `analysis-queue-changed`
// events, for the Processing tab and its badge. The latest event is passed
// on too, so the open Processing tab can update the items it shows.
import { useEffect, useState } from "react";
import {
  analysisSnapshot,
  onAnalysisQueueChanged,
  type QueueChanged,
  type QueueSummary,
} from "./api";

export function useAnalysisQueue() {
  const [summary, setSummary] = useState<QueueSummary | null>(null);
  const [lastChange, setLastChange] = useState<QueueChanged | null>(null);

  useEffect(() => {
    let disposed = false;
    const unlisten = onAnalysisQueueChanged((changed) => {
      if (disposed) return;
      setSummary(changed.summary);
      setLastChange(changed);
    });
    analysisSnapshot("all", { offset: 0, limit: 0 })
      // An event that arrived first is newer.
      .then((s) => !disposed && setSummary((prev) => prev ?? s.summary))
      // Without a summary the badge stays empty until the next event.
      .catch(() => {});
    return () => {
      disposed = true;
      unlisten.then((u) => u());
    };
  }, []);

  return { summary, lastChange };
}
