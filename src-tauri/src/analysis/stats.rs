//! The Stats tab: how fast each Engine is at each Aspect, worked out from
//! Analysis History and its Phase Timings.
//!
//! An "Aspect group" is the Aspects of one analysing Phase Timing. A group of
//! more than one Aspect is shared: its time covers all of them together.
//! Runs saved before Phase Timings (no run id) still count: each Engine row
//! as one group covering the Aspects that Engine supports, timed by its
//! `analyse_ms`, and the run's `decode_ms` towards decoding. They have no
//! audio length, so they never count towards per-minute figures.
//!
//! Failed Engine runs are counted as failures only: their time is left out
//! of every timing figure, since an Engine that stops partway looks faster
//! than it is.

use std::collections::{BTreeMap, HashMap};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::Aspect;
use crate::library::local_db::{self, StatsHistoryRow, StatsTimingRow};

/// Which Engine versions to include.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatsScope {
    /// Only each registered Engine's current version.
    Current,
    /// Every version, each one listed on its own.
    Every,
}

/// One Engine in the registry, as the stats need it.
#[derive(Debug, Clone, Copy)]
pub struct KnownEngine<'a> {
    pub id: &'a str,
    pub version: &'a str,
    pub aspects: &'a [Aspect],
}

/// The Stats tab's figures.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisStats {
    pub engines: Vec<EngineGroupStats>,
    pub phases: Vec<PhaseStats>,
    pub aspects: Vec<AspectStats>,
    /// The runs the Phase breakdown covers.
    pub total_runs: u32,
}

/// One Engine version's timings for one Aspect group.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineGroupStats {
    pub engine: String,
    pub version: String,
    /// Whether this is the registry's version of the Engine.
    pub is_current: bool,
    /// Empty when the group is from older history of an Engine no longer
    /// registered: all its Aspects, unknown now.
    pub aspects: Vec<String>,
    pub shared: bool,
    /// Made only from rows saved before Phase Timings.
    pub from_history_only: bool,
    /// Done runs, which the timing figures cover.
    pub runs: u32,
    pub failures: u32,
    pub median_ms: Option<f64>,
    pub p95_ms: Option<u64>,
    pub mean_ms: Option<f64>,
    /// Done runs with a known audio length.
    pub per_minute_runs: u32,
    /// Median ms per minute of audio.
    pub median_ms_per_min: Option<f64>,
}

/// One Phase's share of the time.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseStats {
    pub phase: String,
    /// Runs with time in this Phase.
    pub runs: u32,
    pub total_ms: u64,
    /// 0–1 of every Phase's total.
    pub share: f64,
    /// The median of this Phase's time per run.
    pub median_ms: Option<f64>,
}

/// Each Engine group that timed one Aspect.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AspectStats {
    pub aspect: String,
    pub entries: Vec<AspectEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AspectEntry {
    pub engine: String,
    pub version: String,
    pub median_ms_per_min: Option<f64>,
    pub per_minute_runs: u32,
    pub runs: u32,
    pub shared: bool,
    /// The group's other Aspects.
    pub shared_with: Vec<String>,
}

const PHASES: [&str; 4] = ["checking", "decoding", "analysing", "saving"];
const ANALYSING: &str = "analysing";
const DECODING: &str = "decoding";

/// The Stats tab's figures from the Local DB.
pub fn analysis_stats(
    conn: &Connection,
    scope: StatsScope,
    registry: &[KnownEngine],
) -> rusqlite::Result<AnalysisStats> {
    let history = local_db::analysis_history_for_stats(conn)?;
    let timings = local_db::analysis_phase_timings(conn)?;
    Ok(aggregate(&history, &timings, scope, registry))
}

/// Where an Aspect sorts: [`Aspect::ALL`] order, then unknown ones by name.
fn aspect_order(a: &str) -> (usize, &str) {
    let i = Aspect::ALL
        .iter()
        .position(|x| x.as_str() == a)
        .unwrap_or(Aspect::ALL.len());
    (i, a)
}

fn sorted_aspects(mut aspects: Vec<String>) -> Vec<String> {
    aspects.sort_by(|a, b| aspect_order(a).cmp(&aspect_order(b)));
    aspects.dedup();
    aspects
}

type GroupKey = (String, String, Vec<String>);

#[derive(Default)]
struct Bucket {
    samples: Vec<u64>,
    per_min: Vec<f64>,
    failures: u32,
    /// Any contribution from a run with Phase Timings.
    has_timings: bool,
}

/// One run: its history rows, by run id or, for rows saved before run ids,
/// by what every row of one run shares.
#[derive(PartialEq, Eq, Hash, Clone)]
enum RunKey {
    Id(i64),
    Legacy(String, Option<i64>, i64),
}

fn run_key(h: &StatsHistoryRow) -> RunKey {
    match h.run_id {
        Some(id) => RunKey::Id(id),
        None => RunKey::Legacy(h.track_id.clone(), h.queue_item_id, h.finished_at),
    }
}

fn aggregate(
    history: &[StatsHistoryRow],
    timings: &[StatsTimingRow],
    scope: StatsScope,
    registry: &[KnownEngine],
) -> AnalysisStats {
    let known = |id: &str| registry.iter().find(|e| e.id == id);
    let is_current = |id: &str, version: &str| known(id).is_some_and(|e| e.version == version);
    let include = |id: &str, version: &str| match scope {
        StatsScope::Current => is_current(id, version),
        StatsScope::Every => true,
    };

    // Runs with Phase Timings: audio length, and each Engine's status.
    let mut runs_by_id: HashMap<i64, (Option<f64>, HashMap<&str, &str>)> = HashMap::new();
    for h in history {
        if let Some(id) = h.run_id {
            let run = runs_by_id.entry(id).or_default();
            run.0 = run.0.or(h.audio_sec);
            if let Some(engine) = &h.engine {
                run.1.insert(engine, &h.status);
            }
        }
    }

    let mut buckets: BTreeMap<GroupKey, Bucket> = BTreeMap::new();
    for t in timings.iter().filter(|t| t.phase == ANALYSING) {
        let (Some(engine), Some(version)) = (&t.engine, &t.engine_version) else {
            continue;
        };
        if !include(engine, version) {
            continue;
        }
        let key = (
            engine.clone(),
            version.clone(),
            sorted_aspects(t.aspects.clone()),
        );
        let bucket = buckets.entry(key).or_default();
        bucket.has_timings = true;
        let run = runs_by_id.get(&t.run_id);
        let failed = run.and_then(|r| r.1.get(engine.as_str())) == Some(&"failed");
        if failed {
            bucket.failures += 1;
            continue;
        }
        bucket.samples.push(t.ms);
        if let Some(sec) = run.and_then(|r| r.0).filter(|&s| s > 0.0) {
            bucket.per_min.push(t.ms as f64 / (sec / 60.0));
        }
    }
    // Engine rows saved before Phase Timings: one group per Engine.
    for h in history.iter().filter(|h| h.run_id.is_none()) {
        let (Some(engine), Some(version)) = (&h.engine, &h.engine_version) else {
            continue;
        };
        if !include(engine, version) {
            continue;
        }
        let aspects = known(engine)
            .map(|e| e.aspects.iter().map(|a| a.as_str().to_string()).collect())
            .unwrap_or_default();
        let bucket = buckets
            .entry((engine.clone(), version.clone(), sorted_aspects(aspects)))
            .or_default();
        if h.status == "failed" {
            bucket.failures += 1;
        } else if let Some(ms) = h.analyse_ms {
            bucket.samples.push(ms);
        }
    }

    let engines: Vec<EngineGroupStats> = buckets
        .into_iter()
        .map(|((engine, version, aspects), mut b)| {
            b.samples.sort_unstable();
            b.per_min.sort_by(f64::total_cmp);
            EngineGroupStats {
                is_current: is_current(&engine, &version),
                shared: aspects.len() > 1,
                from_history_only: !b.has_timings,
                runs: b.samples.len() as u32,
                failures: b.failures,
                median_ms: median(&b.samples),
                p95_ms: p95(&b.samples),
                mean_ms: mean(&b.samples),
                per_minute_runs: b.per_min.len() as u32,
                median_ms_per_min: median_f64(&b.per_min),
                engine,
                version,
                aspects,
            }
        })
        .collect();

    let (phases, total_runs) = phase_stats(history, timings, |e, v| match scope {
        StatsScope::Current => is_current(e, v),
        StatsScope::Every => true,
    });

    let mut aspects: BTreeMap<(usize, String), Vec<AspectEntry>> = BTreeMap::new();
    for g in &engines {
        for a in &g.aspects {
            aspects
                .entry((aspect_order(a).0, a.clone()))
                .or_default()
                .push(AspectEntry {
                    engine: g.engine.clone(),
                    version: g.version.clone(),
                    median_ms_per_min: g.median_ms_per_min,
                    per_minute_runs: g.per_minute_runs,
                    runs: g.runs,
                    shared: g.shared,
                    shared_with: g.aspects.iter().filter(|x| *x != a).cloned().collect(),
                });
        }
    }

    AnalysisStats {
        engines,
        phases,
        aspects: aspects
            .into_iter()
            .map(|((_, aspect), entries)| AspectStats { aspect, entries })
            .collect(),
        total_runs,
    }
}

/// The Phase breakdown and how many runs it covers. A run counts when every
/// Engine row in it passes `include`; a run where no Engine ran always does.
fn phase_stats(
    history: &[StatsHistoryRow],
    timings: &[StatsTimingRow],
    include: impl Fn(&str, &str) -> bool,
) -> (Vec<PhaseStats>, u32) {
    let mut runs: Vec<(RunKey, Vec<&StatsHistoryRow>)> = Vec::new();
    let mut index: HashMap<RunKey, usize> = HashMap::new();
    for h in history {
        let key = run_key(h);
        let i = *index.entry(key.clone()).or_insert_with(|| {
            runs.push((key, Vec::new()));
            runs.len() - 1
        });
        runs[i].1.push(h);
    }
    let mut timings_by_run: HashMap<i64, Vec<&StatsTimingRow>> = HashMap::new();
    for t in timings {
        timings_by_run.entry(t.run_id).or_default().push(t);
    }

    let mut samples: [Vec<u64>; 4] = Default::default();
    let mut total_runs = 0u32;
    for (key, rows) in &runs {
        let counts = rows.iter().all(|h| match (&h.engine, &h.engine_version) {
            (Some(e), Some(v)) => include(e, v),
            (Some(_), None) => false,
            (None, _) => true,
        });
        if !counts {
            continue;
        }
        total_runs += 1;
        match key {
            RunKey::Id(id) => {
                let mut sums: [Option<u64>; 4] = [None; 4];
                for t in timings_by_run.get(id).into_iter().flatten() {
                    if let Some(i) = PHASES.iter().position(|p| *p == t.phase) {
                        *sums[i].get_or_insert(0) += t.ms;
                    }
                }
                for (i, sum) in sums.into_iter().enumerate() {
                    samples[i].extend(sum);
                }
            }
            RunKey::Legacy(..) => {
                // Every row of a run holds the same decode time; a run
                // that needed no decode stored about 0.
                if let Some(ms) = rows
                    .iter()
                    .filter_map(|h| h.decode_ms)
                    .max()
                    .filter(|&ms| ms > 0)
                {
                    samples[phase_index(DECODING)].push(ms);
                }
                let analysed: Vec<u64> = rows
                    .iter()
                    .filter(|h| h.engine.is_some())
                    .filter_map(|h| h.analyse_ms)
                    .collect();
                if !analysed.is_empty() {
                    samples[phase_index(ANALYSING)].push(analysed.iter().sum());
                }
            }
        }
    }
    if total_runs == 0 {
        return (Vec::new(), 0);
    }

    let grand: u64 = samples.iter().flatten().sum();
    let phases = PHASES
        .iter()
        .zip(samples.iter_mut())
        .map(|(phase, s)| {
            s.sort_unstable();
            let total_ms: u64 = s.iter().sum();
            PhaseStats {
                phase: (*phase).to_string(),
                runs: s.len() as u32,
                total_ms,
                share: if grand == 0 {
                    0.0
                } else {
                    total_ms as f64 / grand as f64
                },
                median_ms: median(s),
            }
        })
        .collect();
    (phases, total_runs)
}

fn phase_index(phase: &str) -> usize {
    PHASES
        .iter()
        .position(|p| *p == phase)
        .expect("a known Phase")
}

/// The middle value of a sorted sample; the mean of the two middle values
/// when the count is even.
fn median(sorted: &[u64]) -> Option<f64> {
    let n = sorted.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(sorted[n / 2] as f64),
        _ => Some((sorted[n / 2 - 1] as f64 + sorted[n / 2] as f64) / 2.0),
    }
}

fn median_f64(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(sorted[n / 2]),
        _ => Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2.0),
    }
}

/// Nearest-rank 95th percentile of a sorted sample: `sorted[ceil(0.95·n) − 1]`.
fn p95(sorted: &[u64]) -> Option<u64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    // ceil(0.95·n) in integers: ceil(95n / 100).
    let rank = (95 * n).div_ceil(100);
    Some(sorted[rank.max(1) - 1])
}

fn mean(sample: &[u64]) -> Option<f64> {
    (!sample.is_empty()).then(|| sample.iter().sum::<u64>() as f64 / sample.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::local_db::test_support::synced_db;
    use crate::library::local_db::{FinishedItem, NewHistory, NewPhaseTiming, finish_analysis};

    const OXI: &[Aspect] = &[Aspect::Bpm, Aspect::Key];
    const SB: &[Aspect] = &[Aspect::Bitrate];

    fn registry() -> Vec<KnownEngine<'static>> {
        vec![
            KnownEngine {
                id: "oxi",
                version: "v2",
                aspects: OXI,
            },
            KnownEngine {
                id: "sb",
                version: "1",
                aspects: SB,
            },
        ]
    }

    /// One Engine's part in a run: its version, status and Aspect groups.
    struct EngineRun {
        engine: &'static str,
        version: &'static str,
        failed: bool,
        groups: Vec<(Vec<Aspect>, u64)>,
    }

    fn ran(
        engine: &'static str,
        version: &'static str,
        groups: Vec<(Vec<Aspect>, u64)>,
    ) -> EngineRun {
        EngineRun {
            engine,
            version,
            failed: false,
            groups,
        }
    }

    /// Stores a run with Phase Timings, the way the queue does.
    fn run(conn: &mut Connection, audio_sec: Option<f64>, decode_ms: u64, engines: Vec<EngineRun>) {
        let mut timings = vec![NewPhaseTiming {
            phase: "checking",
            engine: None,
            engine_version: None,
            aspects: None,
            ms: 1,
        }];
        if audio_sec.is_some() {
            timings.push(NewPhaseTiming {
                phase: "decoding",
                engine: None,
                engine_version: None,
                aspects: None,
                ms: decode_ms,
            });
        }
        let mut history = Vec::new();
        for e in &engines {
            for (aspects, ms) in &e.groups {
                timings.push(NewPhaseTiming {
                    phase: "analysing",
                    engine: Some(e.engine.into()),
                    engine_version: Some(e.version.into()),
                    aspects: Some(aspects.clone()),
                    ms: *ms,
                });
            }
            history.push(NewHistory {
                engine: Some(e.engine.into()),
                engine_version: Some(e.version.into()),
                status: if e.failed { "failed" } else { "done" },
                decode_ms: Some(decode_ms),
                analyse_ms: Some(e.groups.iter().map(|g| g.1).sum()),
                total_ms: Some(0),
                ..Default::default()
            });
        }
        timings.push(NewPhaseTiming {
            phase: "saving",
            engine: None,
            engine_version: None,
            aspects: None,
            ms: 2,
        });
        let item = FinishedItem {
            item_id: 1,
            track_id: "t1".into(),
            status: "done",
            error: None,
            results: Vec::new(),
            history,
            audio_sec,
            timings,
            now: 1,
        };
        assert!(finish_analysis(conn, &item).unwrap());
    }

    /// Stores an Analysis History row from before run ids.
    fn legacy(
        conn: &Connection,
        item: i64,
        engine: &str,
        version: &str,
        status: &str,
        decode_ms: i64,
        analyse_ms: i64,
    ) {
        conn.execute(
            "INSERT INTO sb_analysis_history
             (track_id, queue_item_id, engine, engine_version, status, decode_ms, analyse_ms,
              total_ms, finished_at)
             VALUES ('t1', ?1, ?2, ?3, ?4, ?5, ?6, 0, ?1)",
            rusqlite::params![item, engine, version, status, decode_ms, analyse_ms],
        )
        .unwrap();
    }

    fn stats(conn: &Connection, scope: StatsScope) -> AnalysisStats {
        analysis_stats(conn, scope, &registry()).unwrap()
    }

    fn group<'a>(
        s: &'a AnalysisStats,
        engine: &str,
        version: &str,
        aspects: &[&str],
    ) -> &'a EngineGroupStats {
        s.engines
            .iter()
            .find(|g| g.engine == engine && g.version == version && g.aspects == aspects)
            .unwrap_or_else(|| panic!("no {engine} {version} {aspects:?} in {:?}", s.engines))
    }

    fn phase<'a>(s: &'a AnalysisStats, name: &str) -> &'a PhaseStats {
        s.phases.iter().find(|p| p.phase == name).unwrap()
    }

    #[test]
    fn statistics_helpers() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[5]), Some(5.0));
        assert_eq!(median(&[10, 20, 30, 40]), Some(25.0));
        assert_eq!(p95(&[]), None);
        assert_eq!(p95(&[7]), Some(7));
        // ceil(0.95 × 20) = 19: the 19th value.
        let twenty: Vec<u64> = (1..=20).collect();
        assert_eq!(p95(&twenty), Some(19));
        // ceil(0.95 × 21) = 20.
        let twenty_one: Vec<u64> = (1..=21).collect();
        assert_eq!(p95(&twenty_one), Some(20));
        assert_eq!(mean(&[1, 2]), Some(1.5));
        assert_eq!(mean(&[]), None);
    }

    #[test]
    fn medians_and_p95() {
        let mut conn = synced_db(&["t1"]);
        for ms in [40, 10, 1000, 30, 20] {
            run(
                &mut conn,
                Some(60.0),
                5,
                vec![ran("oxi", "v2", vec![(vec![Aspect::Bpm], ms)])],
            );
        }
        let s = stats(&conn, StatsScope::Current);
        let g = group(&s, "oxi", "v2", &["bpm"]);
        assert_eq!(g.runs, 5);
        assert_eq!(g.failures, 0);
        assert_eq!(g.median_ms, Some(30.0));
        assert_eq!(g.p95_ms, Some(1000));
        assert_eq!(g.mean_ms, Some(220.0));
        assert!(!g.shared && !g.from_history_only && g.is_current);

        run(
            &mut conn,
            Some(60.0),
            5,
            vec![ran("oxi", "v2", vec![(vec![Aspect::Bpm], 50)])],
        );
        let s = stats(&conn, StatsScope::Current);
        assert_eq!(
            group(&s, "oxi", "v2", &["bpm"]).median_ms,
            Some(35.0),
            "even count"
        );
        assert_eq!(s.total_runs, 6);
    }

    #[test]
    fn per_minute_figures_need_the_audio_length() {
        let mut conn = synced_db(&["t1"]);
        // 1200 ms over 2 minutes and 900 ms over 1 minute: 600 and 900 ms/min.
        run(
            &mut conn,
            Some(120.0),
            5,
            vec![ran("oxi", "v2", vec![(vec![Aspect::Bpm], 1200)])],
        );
        run(
            &mut conn,
            Some(60.0),
            5,
            vec![ran("oxi", "v2", vec![(vec![Aspect::Bpm], 900)])],
        );
        // Not decoded: no audio length.
        run(
            &mut conn,
            None,
            0,
            vec![ran("oxi", "v2", vec![(vec![Aspect::Bpm], 10)])],
        );
        let s = stats(&conn, StatsScope::Current);
        let g = group(&s, "oxi", "v2", &["bpm"]);
        assert_eq!(g.runs, 3);
        assert_eq!(g.per_minute_runs, 2);
        assert_eq!(g.median_ms_per_min, Some(750.0));
        let entry = &s
            .aspects
            .iter()
            .find(|a| a.aspect == "bpm")
            .unwrap()
            .entries[0];
        assert_eq!(entry.median_ms_per_min, Some(750.0));
        assert_eq!(entry.per_minute_runs, 2);
    }

    #[test]
    fn current_version_only_or_every_version() {
        let mut conn = synced_db(&["t1"]);
        run(
            &mut conn,
            Some(60.0),
            5,
            vec![ran("oxi", "v1", vec![(vec![Aspect::Bpm], 100)])],
        );
        run(
            &mut conn,
            Some(60.0),
            7,
            vec![ran("oxi", "v2", vec![(vec![Aspect::Bpm], 50)])],
        );
        // No longer registered.
        run(
            &mut conn,
            Some(60.0),
            9,
            vec![ran("gone", "1", vec![(vec![Aspect::Key], 5)])],
        );

        let current = stats(&conn, StatsScope::Current);
        assert_eq!(current.engines.len(), 1, "{:?}", current.engines);
        assert_eq!(current.engines[0].version, "v2");
        assert!(current.engines[0].is_current);
        assert_eq!(current.total_runs, 1);
        assert_eq!(phase(&current, "decoding").total_ms, 7);

        let every = stats(&conn, StatsScope::Every);
        assert_eq!(every.engines.len(), 3);
        assert!(!group(&every, "oxi", "v1", &["bpm"]).is_current);
        assert!(group(&every, "oxi", "v2", &["bpm"]).is_current);
        assert!(!group(&every, "gone", "1", &["key"]).is_current);
        assert_eq!(every.total_runs, 3);
        assert_eq!(phase(&every, "decoding").total_ms, 21);
        let bpm = &every
            .aspects
            .iter()
            .find(|a| a.aspect == "bpm")
            .unwrap()
            .entries;
        assert_eq!(bpm.len(), 2, "each version listed separately");
    }

    #[test]
    fn marks_shared_groups() {
        let mut conn = synced_db(&["t1"]);
        run(
            &mut conn,
            Some(60.0),
            5,
            vec![
                // Stored in the Engine's order; grouped in Aspect order.
                ran("oxi", "v2", vec![(vec![Aspect::Key, Aspect::Bpm], 80)]),
                ran("sb", "1", vec![(vec![Aspect::Bitrate], 3)]),
            ],
        );
        let s = stats(&conn, StatsScope::Current);
        assert!(group(&s, "oxi", "v2", &["bpm", "key"]).shared);
        assert!(!group(&s, "sb", "1", &["bitrate"]).shared);
        let names: Vec<&str> = s.aspects.iter().map(|a| a.aspect.as_str()).collect();
        assert_eq!(names, ["bpm", "key", "bitrate"], "Aspect order");
        let entry = |aspect: &str| {
            &s.aspects
                .iter()
                .find(|a| a.aspect == aspect)
                .unwrap()
                .entries[0]
        };
        assert!(entry("bpm").shared);
        assert_eq!(entry("bpm").shared_with, ["key"]);
        assert_eq!(entry("key").shared_with, ["bpm"]);
        assert!(!entry("bitrate").shared);
        assert!(entry("bitrate").shared_with.is_empty());
    }

    #[test]
    fn history_from_before_phase_timings_still_counts() {
        let mut conn = synced_db(&["t1"]);
        // One run with two Engine rows, decoded once in 40 ms.
        legacy(&conn, 1, "oxi", "v2", "done", 40, 100);
        legacy(&conn, 1, "sb", "1", "done", 40, 2);
        // A run that needed no decode.
        legacy(&conn, 2, "sb", "1", "done", 0, 4);
        // A newer run with a group of its own.
        run(
            &mut conn,
            Some(60.0),
            30,
            vec![ran("oxi", "v2", vec![(vec![Aspect::Bpm], 20)])],
        );

        let s = stats(&conn, StatsScope::Current);
        let old = group(&s, "oxi", "v2", &["bpm", "key"]);
        assert!(old.from_history_only);
        assert_eq!(old.runs, 1);
        assert_eq!(old.median_ms, Some(100.0));
        assert_eq!(old.per_minute_runs, 0);
        assert_eq!(old.median_ms_per_min, None);
        assert!(!group(&s, "oxi", "v2", &["bpm"]).from_history_only);
        let sb = group(&s, "sb", "1", &["bitrate"]);
        assert_eq!((sb.runs, sb.median_ms), (2, Some(3.0)));

        let decoding = phase(&s, "decoding");
        assert_eq!(
            decoding.runs, 2,
            "once per run, not per Engine row; 0 dropped"
        );
        assert_eq!(decoding.total_ms, 70);
        let analysing = phase(&s, "analysing");
        assert_eq!(analysing.runs, 3);
        assert_eq!(analysing.total_ms, 102 + 4 + 20);
        assert_eq!(phase(&s, "checking").runs, 1);
        assert_eq!(s.total_runs, 3);
        let share: f64 = s.phases.iter().map(|p| p.share).sum();
        assert!((share - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_newer_run_with_the_same_group_shares_the_bucket() {
        let mut conn = synced_db(&["t1"]);
        legacy(&conn, 1, "sb", "1", "done", 0, 4);
        run(
            &mut conn,
            None,
            0,
            vec![ran("sb", "1", vec![(vec![Aspect::Bitrate], 2)])],
        );
        let s = stats(&conn, StatsScope::Current);
        assert_eq!(s.engines.len(), 1);
        let g = &s.engines[0];
        assert_eq!(g.runs, 2);
        assert!(!g.from_history_only);
    }

    #[test]
    fn older_history_of_an_unregistered_engine_covers_all_aspects() {
        let conn = synced_db(&["t1"]);
        legacy(&conn, 1, "gone", "0.1", "done", 10, 50);
        assert!(stats(&conn, StatsScope::Current).engines.is_empty());
        let s = stats(&conn, StatsScope::Every);
        let g = group(&s, "gone", "0.1", &[]);
        assert!(g.from_history_only && !g.shared);
        assert!(s.aspects.is_empty());
    }

    #[test]
    fn failures_are_counted_but_not_timed() {
        let mut conn = synced_db(&["t1"]);
        run(
            &mut conn,
            Some(60.0),
            5,
            vec![ran("oxi", "v2", vec![(vec![Aspect::Bpm], 100)])],
        );
        run(
            &mut conn,
            Some(60.0),
            5,
            vec![EngineRun {
                failed: true,
                ..ran("oxi", "v2", vec![(vec![Aspect::Bpm], 1)])
            }],
        );
        legacy(&conn, 9, "oxi", "v2", "failed", 0, 1);
        let s = stats(&conn, StatsScope::Current);
        let g = group(&s, "oxi", "v2", &["bpm"]);
        assert_eq!((g.runs, g.failures), (1, 1));
        assert_eq!(g.median_ms, Some(100.0));
        assert_eq!(g.median_ms_per_min, Some(100.0));
        assert_eq!(group(&s, "oxi", "v2", &["bpm", "key"]).failures, 1);
    }

    #[test]
    fn an_empty_local_db_has_no_stats() {
        let conn = synced_db(&["t1"]);
        for scope in [StatsScope::Current, StatsScope::Every] {
            let s = stats(&conn, scope);
            assert!(s.engines.is_empty() && s.phases.is_empty() && s.aspects.is_empty());
            assert_eq!(s.total_runs, 0);
        }
    }
}
