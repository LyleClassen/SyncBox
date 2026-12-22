// The Processing tab's Accuracy view: how often each Engine version agrees
// with the AcousticBrainz Reference BPM and key and the MusicBrainz genres,
// and the Tracks where it doesn't. Outcomes are worked out in Rust on each
// read, never stored.
import { Badge } from "@astryxdesign/core/Badge";
import { Button } from "@astryxdesign/core/Button";
import { EmptyState } from "@astryxdesign/core/EmptyState";
import { Heading } from "@astryxdesign/core/Heading";
import { Text } from "@astryxdesign/core/Text";
import { type ReactNode, useEffect, useState } from "react";
import {
  type AccuracyRow,
  accuracyRows,
  coverageItems,
  EMPTY_DESCRIPTION,
  EMPTY_TITLE,
  formatValue,
  isEmpty,
  NOTHING_COMPARED_DESCRIPTION,
  NOTHING_COMPARED_TITLE,
  nothingCompared,
  OUTCOME_LABELS,
  OUTCOMES,
  REFERENCE_DISCLAIMER,
  trackTitle,
} from "../../reference/accuracyView";
import {
  type AccuracyTrack,
  getReferenceDisagreements,
} from "../../reference/api";
import { useReferenceAccuracy } from "../../reference/useReferenceAccuracy";

const numbers = new Intl.NumberFormat();

interface Props {
  /** Show this Track in the Library. */
  onReveal: (trackId: string) => void;
}

/** The group whose disagreements are shown. */
type Shown = Pick<AccuracyRow, "key" | "engine" | "version" | "aspect"> & {
  aspectLabel: string;
};

export function AccuracyView({ onReveal }: Props) {
  const { accuracy, error, isLoading, revision } = useReferenceAccuracy();
  const [shown, setShown] = useState<Shown | null>(null);

  let body: ReactNode;
  if (error && !accuracy) {
    body = (
      <div className="sb-table-empty">
        <EmptyState title="Could not read the Accuracy" description={error} />
      </div>
    );
  } else if (!accuracy || isEmpty(accuracy)) {
    body = (
      <div className="sb-table-empty">
        {accuracy || !isLoading ? (
          <EmptyState title={EMPTY_TITLE} description={EMPTY_DESCRIPTION} />
        ) : (
          <Text type="supporting">Loading…</Text>
        )}
      </div>
    );
  } else {
    const rows = accuracyRows(accuracy);
    body = (
      <div className="sb-stats">
        <Text type="supporting">{REFERENCE_DISCLAIMER}</Text>

        <section
          className="sb-stats-section"
          aria-labelledby="sb-accuracy-coverage"
        >
          <Heading level={3} id="sb-accuracy-coverage">
            Coverage
          </Heading>
          <dl className="sb-accuracy-coverage">
            {coverageItems(accuracy).map((c) => (
              <div key={c.label}>
                <dt>{c.label}</dt>
                <dd className="sb-stats-num">{c.text}</dd>
              </div>
            ))}
          </dl>
        </section>

        <section
          className="sb-stats-section"
          aria-labelledby="sb-accuracy-engines"
        >
          <Heading level={3} id="sb-accuracy-engines">
            By Engine
          </Heading>
          {nothingCompared(accuracy) ? (
            <EmptyState
              title={NOTHING_COMPARED_TITLE}
              description={NOTHING_COMPARED_DESCRIPTION}
            />
          ) : (
            <div className="sb-stats-table-scroll">
              <table className="sb-stats-table">
                <thead>
                  <tr>
                    <th>Engine</th>
                    <th>Version</th>
                    <th>Aspect</th>
                    <th className="sb-stats-num">Compared</th>
                    {OUTCOMES.map((o) => (
                      <th key={o} className="sb-stats-num">
                        {OUTCOME_LABELS[o]}
                      </th>
                    ))}
                    <th className="sb-stats-num">
                      {OUTCOME_LABELS.notComparable}
                    </th>
                    <th aria-label="Disagreements" />
                  </tr>
                </thead>
                <tbody>
                  {rows.map((r) => (
                    <tr key={r.key}>
                      <td>{r.engine}</td>
                      <td>
                        {r.version}
                        {r.isCurrent && (
                          <>
                            {" "}
                            <Badge variant="info" label="Current" />
                          </>
                        )}
                      </td>
                      <td>{r.aspectLabel}</td>
                      <td className="sb-stats-num">
                        {numbers.format(r.compared)}
                      </td>
                      {OUTCOMES.map((o) => (
                        <td key={o} className="sb-stats-num">
                          {r.cells[o]}
                        </td>
                      ))}
                      <td className="sb-stats-num">{r.notComparableText}</td>
                      <td>
                        {r.hasDisagreements && (
                          <Button
                            label={
                              shown?.key === r.key
                                ? "Hide disagreements"
                                : "Show disagreements"
                            }
                            variant="ghost"
                            size="sm"
                            onClick={() =>
                              setShown(shown?.key === r.key ? null : r)
                            }
                          />
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>

        {shown && rows.some((r) => r.key === shown.key) && (
          <Disagreements
            shown={shown}
            revision={revision}
            onReveal={onReveal}
          />
        )}
      </div>
    );
  }

  return (
    <div className="sb-main">
      <div className="sb-toolbar">
        <Heading level={2}>Engine accuracy</Heading>
      </div>
      {body}
    </div>
  );
}

function Disagreements({
  shown,
  revision,
  onReveal,
}: {
  shown: Shown;
  /** Changes whenever the figures were read again. */
  revision: number;
  onReveal: (trackId: string) => void;
}) {
  const [tracks, setTracks] = useState<AccuracyTrack[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { engine, version, aspect } = shown;
  // Genre labels are text lists: aligned to the start and wrapped.
  const valueClass = aspect === "genre" ? "sb-accuracy-labels" : "sb-stats-num";

  // biome-ignore lint/correctness/useExhaustiveDependencies: revision only triggers a reload
  useEffect(() => {
    let disposed = false;
    getReferenceDisagreements(engine, version, aspect)
      .then((t) => {
        if (disposed) return;
        setTracks(t);
        setError(null);
      })
      .catch((e) => {
        if (!disposed) setError(String(e));
      });
    return () => {
      disposed = true;
    };
  }, [engine, version, aspect, revision]);

  let content: ReactNode;
  if (error && !tracks) {
    content = <Text type="supporting">Could not read them: {error}</Text>;
  } else if (!tracks) {
    content = <Text type="supporting">Loading…</Text>;
  } else if (tracks.length === 0) {
    content = <Text type="supporting">This Engine agrees on every Track.</Text>;
  } else {
    content = (
      <div className="sb-stats-table-scroll">
        <table className="sb-stats-table">
          <thead>
            <tr>
              <th>Title</th>
              <th>Artist</th>
              <th>Outcome</th>
              <th className={valueClass}>Engine</th>
              <th className={valueClass}>Reference</th>
            </tr>
          </thead>
          <tbody>
            {tracks.map((t) => (
              <tr key={t.trackId}>
                <td className="sb-accuracy-name">
                  <button
                    type="button"
                    className="sb-accuracy-track"
                    title="Show this Track in the Library"
                    onClick={() => onReveal(t.trackId)}
                  >
                    {trackTitle(t)}
                  </button>
                </td>
                <td className="sb-accuracy-name">{t.artist ?? ""}</td>
                <td>{OUTCOME_LABELS[t.outcome]}</td>
                <td className={valueClass}>
                  {formatValue(aspect, t.engineValue)}
                </td>
                <td className={valueClass}>
                  {formatValue(aspect, t.referenceValue)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    );
  }

  return (
    <section
      className="sb-stats-section"
      aria-labelledby="sb-accuracy-disagreements"
    >
      <Heading level={3} id="sb-accuracy-disagreements">
        Where {engine} {version} disagrees on {shown.aspectLabel}
      </Heading>
      {content}
    </section>
  );
}
