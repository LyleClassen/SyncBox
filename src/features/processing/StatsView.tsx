// The Processing tab's Stats view: how fast each Engine is at each Aspect,
// from Analysis History and its Phase Timings. Refetches as Queue Items
// finish, at most once every few seconds.
import { Badge } from "@astryxdesign/core/Badge";
import { EmptyState } from "@astryxdesign/core/EmptyState";
import { Heading } from "@astryxdesign/core/Heading";
import {
  SegmentedControl,
  SegmentedControlItem,
} from "@astryxdesign/core/SegmentedControl";
import { Text } from "@astryxdesign/core/Text";
import { type ReactNode, useState } from "react";
import type { StatsScope } from "../../analysis/api";
import {
  aspectComparison,
  EMPTY_DESCRIPTION,
  EMPTY_TITLE,
  engineRows,
  isEmpty,
  phaseBars,
} from "../../analysis/statsView";
import { useAnalysisStats } from "../../analysis/useAnalysisStats";

const numbers = new Intl.NumberFormat();

export function StatsView() {
  const [scope, setScope] = useState<StatsScope>("current");
  const { stats, error, isLoading } = useAnalysisStats(scope);

  let body: ReactNode;
  if (error && !stats) {
    body = (
      <div className="sb-table-empty">
        <EmptyState title="Could not read the Stats" description={error} />
      </div>
    );
  } else if (!stats || isEmpty(stats)) {
    body = (
      <div className="sb-table-empty">
        {stats || !isLoading ? (
          <EmptyState title={EMPTY_TITLE} description={EMPTY_DESCRIPTION} />
        ) : (
          <Text type="supporting">Loading…</Text>
        )}
      </div>
    );
  } else {
    const rows = engineRows(stats);
    const aspects = aspectComparison(stats);
    const bars = phaseBars(stats);
    body = (
      <div className="sb-stats">
        <section
          className="sb-stats-section"
          aria-labelledby="sb-stats-engines"
        >
          <Heading level={3} id="sb-stats-engines">
            By Engine
          </Heading>
          {rows.length === 0 ? (
            <Text type="supporting">No Engine has finished a run yet.</Text>
          ) : (
            <div className="sb-stats-table-scroll">
              <table className="sb-stats-table">
                <thead>
                  <tr>
                    <th>Engine</th>
                    <th>Version</th>
                    <th>Aspects</th>
                    <th className="sb-stats-num">Runs</th>
                    <th className="sb-stats-num">Failures</th>
                    <th className="sb-stats-num">Median</th>
                    <th className="sb-stats-num">p95</th>
                    <th className="sb-stats-num">Mean</th>
                    <th className="sb-stats-num">Median / min</th>
                  </tr>
                </thead>
                <tbody>
                  {rows.map((r) => (
                    <tr key={r.key}>
                      <td>{r.engine}</td>
                      <td>
                        {r.version}
                        {r.isCurrent && scope === "every" && (
                          <>
                            {" "}
                            <Badge variant="info" label="Current" />
                          </>
                        )}
                      </td>
                      <td>
                        {r.aspects}
                        {r.isShared && (
                          <>
                            {" "}
                            <Badge variant="neutral" label="Shared" />
                          </>
                        )}
                        {r.note && <Text type="supporting"> ({r.note})</Text>}
                      </td>
                      <td className="sb-stats-num">{numbers.format(r.runs)}</td>
                      <td className="sb-stats-num">
                        {numbers.format(r.failures)}
                      </td>
                      <td className="sb-stats-num">{r.median}</td>
                      <td className="sb-stats-num">{r.p95}</td>
                      <td className="sb-stats-num">{r.mean}</td>
                      <td className="sb-stats-num">{r.perMin}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>

        {aspects.length > 0 && (
          <section
            className="sb-stats-section"
            aria-labelledby="sb-stats-aspects"
          >
            <Heading level={3} id="sb-stats-aspects">
              By Aspect, fastest first
            </Heading>
            <Text type="supporting">Median time per minute of audio.</Text>
            <div className="sb-stats-aspects">
              {aspects.map((a) => (
                <div key={a.aspect} className="sb-stats-aspect">
                  <Text type="label">{a.label}</Text>
                  <ol className="sb-stats-aspect-list">
                    {a.entries.map((e) => (
                      <li key={e.key}>
                        <span>
                          {e.engine}
                          {scope === "every" && ` ${e.version}`}
                        </span>
                        <span className="sb-stats-num">{e.text}</span>
                        {e.sharedText && (
                          <Text type="supporting">{e.sharedText}</Text>
                        )}
                      </li>
                    ))}
                  </ol>
                </div>
              ))}
            </div>
          </section>
        )}

        {bars.length > 0 && (
          <section
            className="sb-stats-section"
            aria-labelledby="sb-stats-phases"
          >
            <Heading level={3} id="sb-stats-phases">
              By Phase
            </Heading>
            <Text type="supporting">
              Over {numbers.format(stats.totalRuns)}{" "}
              {stats.totalRuns === 1 ? "run" : "runs"}.
            </Text>
            <div className="sb-stats-bar" aria-hidden>
              {bars.map((b) => (
                <div
                  key={b.phase}
                  className="sb-stats-bar-part"
                  data-phase={b.phase}
                  style={{ width: `${b.percent}%` }}
                  title={`${b.label}: ${b.text}`}
                />
              ))}
            </div>
            <ul className="sb-stats-legend">
              {bars.map((b) => (
                <li key={b.phase}>
                  <span className="sb-stats-swatch" data-phase={b.phase} />
                  <span>{b.label}</span>
                  <Text type="supporting">{b.text}</Text>
                </li>
              ))}
            </ul>
          </section>
        )}
      </div>
    );
  }

  return (
    <div className="sb-main">
      <div className="sb-toolbar">
        <Heading level={2}>Engine speed</Heading>
        <div className="sb-toolbar-end">
          <SegmentedControl
            label="Versions"
            className="sb-stats-scope"
            size="sm"
            value={scope}
            onChange={(v) => setScope(v as StatsScope)}
          >
            <SegmentedControlItem value="current" label="Current versions" />
            <SegmentedControlItem value="every" label="Every version" />
          </SegmentedControl>
        </div>
      </div>
      {body}
    </div>
  );
}
