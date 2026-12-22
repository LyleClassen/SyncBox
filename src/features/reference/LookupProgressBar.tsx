// A running Reference Lookup's progress, with a button to stop it. Shown above
// every view, as a run can last hours.
import { Button } from "@astryxdesign/core/Button";
import { ProgressBar } from "@astryxdesign/core/ProgressBar";
import type { LookupProgress } from "../../reference/api";
import { lookupProgressLabel } from "../../reference/referenceView";

interface Props {
  progress: LookupProgress;
  onStop: () => void;
}

export function LookupProgressBar({ progress, onStop }: Props) {
  const { done, left, isStopping } = progress;
  return (
    <div className="sb-lookup">
      <ProgressBar
        label={lookupProgressLabel(progress)}
        value={(done / Math.max(1, done + left)) * 100}
        hasValueLabel
      />
      <Button
        label="Stop lookup"
        tooltip="Keep what was found; you can carry on later"
        variant="secondary"
        size="sm"
        isDisabled={isStopping}
        onClick={onStop}
      />
    </div>
  );
}
