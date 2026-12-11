// The Settings tab: which Engines run, which Analysis Aspects are computed,
// and the Parallelism of the Analysis Queue.
import { Banner } from "@astryxdesign/core/Banner";
import { Heading } from "@astryxdesign/core/Heading";
import { NumberInput } from "@astryxdesign/core/NumberInput";
import { Spinner } from "@astryxdesign/core/Spinner";
import { Switch } from "@astryxdesign/core/Switch";
import { Text } from "@astryxdesign/core/Text";
import type { AnalysisSettings, EngineCatalog } from "../../analysis/api";
import {
  aspectAvailability,
  aspectLabel,
  toggled,
} from "../../analysis/settingsView";

interface Props {
  catalog: EngineCatalog | null;
  settings: AnalysisSettings | null;
  loadError: string | null;
  /** Why Analyse is unavailable with these Settings. */
  blockedReason: string | null;
  onChange: (settings: AnalysisSettings) => void;
}

export function SettingsView({
  catalog,
  settings,
  loadError,
  blockedReason,
  onChange,
}: Props) {
  return (
    <div className="sb-main">
      <div className="sb-toolbar">
        <Heading level={2}>Settings</Heading>
      </div>
      <div className="sb-settings">
        {loadError ? (
          <Banner
            status="error"
            container="section"
            title="Could not load Settings"
            description={loadError}
            collapsible={false}
          />
        ) : !catalog || !settings ? (
          <Spinner label="Loading Settings" />
        ) : (
          <Form
            catalog={catalog}
            settings={settings}
            blockedReason={blockedReason}
            onChange={onChange}
          />
        )}
      </div>
    </div>
  );
}

function Form({
  catalog,
  settings,
  blockedReason,
  onChange,
}: {
  catalog: EngineCatalog;
  settings: AnalysisSettings;
  blockedReason: string | null;
  onChange: (settings: AnalysisSettings) => void;
}) {
  const engineIds = catalog.engines.map((e) => e.id);
  return (
    <>
      {blockedReason && (
        <Banner
          status="warning"
          container="section"
          title="Analyse is turned off"
          description={blockedReason}
          collapsible={false}
        />
      )}
      <section className="sb-settings-group" aria-labelledby="sb-engines">
        <Heading level={3} id="sb-engines">
          Engines
        </Heading>
        <Text type="supporting">
          Each Queue Item runs every enabled Engine on a single decode, so their
          results can be compared.
        </Text>
        {catalog.engines.map((e) => (
          <Switch
            key={e.id}
            label={e.id}
            description={[
              `${e.aspects.map(aspectLabel).join(", ")} · version ${e.version}`,
              e.licence,
              e.unavailableReason && `Unavailable: ${e.unavailableReason}`,
            ]
              .filter(Boolean)
              .join(" · ")}
            // Kept on in Settings while unavailable, but shown off: it can't
            // run, and it comes back when its model does.
            value={!e.unavailableReason && settings.engines.includes(e.id)}
            isDisabled={!!e.unavailableReason}
            disabledMessage={e.unavailableReason ?? undefined}
            onChange={(isOn) =>
              onChange({
                ...settings,
                engines: toggled(settings.engines, e.id, isOn, engineIds),
              })
            }
          />
        ))}
      </section>
      <section className="sb-settings-group" aria-labelledby="sb-aspects">
        <Heading level={3} id="sb-aspects">
          Aspects
        </Heading>
        <Text type="supporting">
          What to compute for each Track. Changes apply to Tracks queued from
          now on.
        </Text>
        {aspectAvailability(catalog, settings).map((a) => (
          <Switch
            key={a.aspect}
            label={a.label}
            description={a.reason ?? undefined}
            value={a.isAvailable && settings.aspects.includes(a.aspect)}
            isDisabled={!a.isAvailable}
            disabledMessage={a.reason ?? undefined}
            onChange={(isOn) =>
              onChange({
                ...settings,
                aspects: toggled(
                  settings.aspects,
                  a.aspect,
                  isOn,
                  catalog.aspects,
                ),
              })
            }
          />
        ))}
      </section>
      <section className="sb-settings-group" aria-labelledby="sb-parallelism">
        <Heading level={3} id="sb-parallelism">
          Parallelism
        </Heading>
        <div className="sb-settings-number">
          <NumberInput
            label="Tracks analysed at once"
            description={`1 to ${catalog.cores}, the number of CPU cores. Applies to the running queue straight away.`}
            value={settings.parallelism}
            min={1}
            max={catalog.cores}
            step={1}
            isIntegerOnly
            hasNumberSteppers
            onChange={(n) => {
              const parallelism = Math.min(
                catalog.cores,
                Math.max(1, Math.round(n)),
              );
              if (parallelism !== settings.parallelism)
                onChange({ ...settings, parallelism });
            }}
          />
        </div>
      </section>
    </>
  );
}
