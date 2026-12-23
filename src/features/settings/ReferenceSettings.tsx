// The Reference Lookup part of the Settings tab: the user's AcoustID key,
// where to get one, what a lookup sends, and credit to the service.
import { Banner } from "@astryxdesign/core/Banner";
import { Button } from "@astryxdesign/core/Button";
import { Heading } from "@astryxdesign/core/Heading";
import { Link } from "@astryxdesign/core/Link";
import { Text } from "@astryxdesign/core/Text";
import { TextInput } from "@astryxdesign/core/TextInput";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useState } from "react";
import type { ReferenceStatus } from "../../reference/api";

interface Props {
  status: ReferenceStatus | null;
  /** Stores the key (blank removes it); resolves to whether it worked. */
  onSaveUserKey: (key: string) => Promise<boolean>;
}

const open = (url: string) => () => {
  openUrl(url).catch(() => {});
};

export function ReferenceSettings({ status, onSaveUserKey }: Props) {
  const [key, setKey] = useState("");
  const save = async () => {
    if (await onSaveUserKey(key)) setKey("");
  };
  return (
    <section className="sb-settings-group" aria-labelledby="sb-reference">
      <Heading level={3} id="sb-reference">
        Reference Lookup
      </Heading>
      <Text type="supporting">
        Finds out which recording a Track is from its Fingerprint. It runs only
        when you choose Look up recording, and sends the Fingerprint and the
        Track's length, never file names or Playlists.
      </Text>
      {status?.unavailableReason ? (
        <Banner
          status="info"
          container="section"
          title="Reference Lookup is unavailable"
          description={status.unavailableReason}
          collapsible={false}
        />
      ) : (
        <>
          <div className="sb-settings-field">
            <TextInput
              label="AcoustID user key"
              type="password"
              description={
                status?.hasUserKey
                  ? "A key is saved. Paste another to replace it."
                  : "Free, and your own: sign in to AcoustID and copy it from the API key page."
              }
              value={key}
              onChange={setKey}
            />
          </div>
          <div className="sb-settings-actions">
            <Button
              label="Save key"
              variant="secondary"
              size="sm"
              isDisabled={key.trim() === ""}
              onClick={save}
            />
            {status?.hasUserKey && (
              <Button
                label="Remove key"
                variant="ghost"
                size="sm"
                onClick={() => onSaveUserKey("")}
              />
            )}
            <Button
              label="Get a key"
              variant="ghost"
              size="sm"
              onClick={open("https://acoustid.org/api-key")}
            />
          </div>
        </>
      )}
      <Text type="supporting">
        Recordings are identified by{" "}
        <Link onClick={open("https://acoustid.org/")}>AcoustID</Link>, a free
        service for non-commercial use. Its data is licensed under CC BY-SA 3.0.
      </Text>
      <Text type="supporting">
        BPM and key are published values from{" "}
        <Link onClick={open("https://acousticbrainz.org/")}>AcousticBrainz</Link>,
        whose data is CC0. It stopped taking submissions in 2022, so many
        recordings have none.
      </Text>
      <Text type="supporting">
        Genres come from{" "}
        <Link onClick={open("https://musicbrainz.org/")}>MusicBrainz</Link>,
        voted on by its users. They are licensed under CC BY-NC-SA 3.0.
      </Text>
    </section>
  );
}
