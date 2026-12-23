// The Clear Local DB part of the Settings tab: what it deletes and keeps, a
// confirmation, and why it failed.
import { AlertDialog } from "@astryxdesign/core/AlertDialog";
import { Banner } from "@astryxdesign/core/Banner";
import { Button } from "@astryxdesign/core/Button";
import { Heading } from "@astryxdesign/core/Heading";
import { Text } from "@astryxdesign/core/Text";
import { useState } from "react";
import {
  CLEARED,
  clearBlockedReason,
  clearDescription,
  KEPT,
} from "../../library/clearLocalDb";

interface Props {
  isSyncing: boolean;
  isClearing: boolean;
  /** Clears, then Syncs; resolves to why the clear failed, or `null`. */
  onClearLocalDb: () => Promise<string | null>;
}

export function ClearLocalDbSettings({
  isSyncing,
  isClearing,
  onClearLocalDb,
}: Props) {
  const [isConfirming, setIsConfirming] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const blockedReason = clearBlockedReason({ isSyncing, isClearing });
  const clear = async () => {
    setIsConfirming(false);
    setError(null);
    setError(await onClearLocalDb());
  };
  return (
    <section className="sb-settings-group" aria-labelledby="sb-clear">
      <Heading level={3} id="sb-clear">
        Clear Local DB
      </Heading>
      <Text type="supporting">
        Deletes everything SyncBox copied from Rekordbox or computed, keeping
        only Settings, then runs a Sync. Your Rekordbox Library isn't changed.
      </Text>
      <Text type="supporting">Deletes: {CLEARED.join("; ")}.</Text>
      <Text type="supporting">Keeps: {KEPT.join("; ")}.</Text>
      {error && (
        <Banner
          status="error"
          container="section"
          title="Could not clear the Local DB"
          description={error}
          collapsible={false}
        />
      )}
      <div className="sb-settings-actions">
        <Button
          label="Clear Local DB"
          tooltip={blockedReason ?? undefined}
          variant="destructive"
          size="sm"
          isDisabled={blockedReason !== null}
          isLoading={isClearing}
          onClick={() => setIsConfirming(true)}
        />
        {blockedReason && <Text type="supporting">{blockedReason}</Text>}
      </div>
      <AlertDialog
        isOpen={isConfirming}
        onOpenChange={setIsConfirming}
        title="Clear the Local DB?"
        description={clearDescription()}
        actionLabel="Clear Local DB"
        actionVariant="destructive"
        onAction={clear}
        width={480}
      />
    </section>
  );
}
