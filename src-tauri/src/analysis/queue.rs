//! The Analysis Queue: a stored list of Queue Items in `sb_analysis_queue`,
//! up to Parallelism of them running at once.
//!
//! Each Queue Item carries the Engines and Aspects that were enabled in
//! Settings when it was queued. The queue checks each Track's file, hands
//! playable ones to a [`WorkerSpawner`] (in the app, an Analysis Worker
//! process), stores each Phase the worker reports, and writes the
//! [`Outcome`] when it is done. It holds the Local DB lock only for the short
//! claim and finish transactions; decoding and analysing hold no lock, so
//! reads (and playback, which never touches the Local DB) stay responsive.
//!
//! Parallelism is read from Settings each time a slot could be filled, so a
//! change applies to the running queue: raising it starts more items at
//! once; lowering it lets the extra running items finish without refilling
//! their slots.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::Connection;
use serde::Serialize;

use super::engine::engines;
use super::events::QueueChange;
use super::settings::{self, AnalysisSettings};
use super::worker::{Job, Outcome};
use super::{Aspect, Phase, now_ms};
use crate::library::local_db::{
    self, ClaimedItem, Enqueued, FinishedItem, NewHistory, NewResult, WantedEngine,
};
use crate::library::track_file::FileCheck;

/// Event sent with an [`ItemFinished`] payload when a Queue Item ends.
pub const ITEM_FINISHED_EVENT: &str = "analysis-item-finished";

pub type SharedDb = Arc<Mutex<Connection>>;

/// Called with each Phase a worker reports.
pub type PhaseFn = Box<dyn FnMut(Phase) + Send>;
/// Called with a worker's outcome.
pub type DoneFn = Box<dyn FnOnce(Outcome) + Send>;

/// Runs a Queue Item somewhere other than the caller's thread.
pub trait WorkerSpawner: Send + Sync {
    /// Starts `job`. Calls `on_phase` as each Phase starts, then `done`
    /// with its outcome, exactly once.
    fn spawn(&self, job: Job, on_phase: PhaseFn, done: DoneFn);

    /// Terminates the worker running this Queue Item, if there is one. Its
    /// `done` then gets a `killed` outcome. Returns whether one was running.
    fn kill(&self, item_id: i64) -> bool;
}

/// Sent to the UI when a Queue Item ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemFinished {
    pub track_id: String,
    /// `done` or `failed`.
    pub status: &'static str,
}

/// Why the queue refused a request.
#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    /// Settings leave nothing to analyse; the message says why.
    #[error("{0}")]
    NothingToAnalyse(&'static str),
    #[error("Could not use the Local DB: {0}")]
    LocalDb(#[from] rusqlite::Error),
    #[error("The request was interrupted.")]
    Interrupted,
}

impl Serialize for QueueError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

/// A poisoned lock is safe to reuse: every write is one transaction.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct AnalysisQueue {
    db: SharedDb,
    spawner: Arc<dyn WorkerSpawner>,
    exists: Box<dyn Fn(&Path) -> bool + Send + Sync>,
    on_finished: Box<dyn Fn(ItemFinished) + Send + Sync>,
    on_changed: Box<dyn Fn(QueueChange) + Send + Sync>,
    /// The most Parallelism allowed: the machine's cores.
    cores: usize,
    /// The running Queue Items' ids. Also serialises claiming, so no more
    /// than Parallelism items are ever claimed.
    running: Mutex<HashSet<i64>>,
}

impl AnalysisQueue {
    /// `exists` stands in for the filesystem when checking Track files
    /// (production passes `Path::exists`). `on_changed` hears of every
    /// change to the stored queue, for the Processing tab.
    pub fn new(
        db: SharedDb,
        spawner: Arc<dyn WorkerSpawner>,
        exists: impl Fn(&Path) -> bool + Send + Sync + 'static,
        on_finished: impl Fn(ItemFinished) + Send + Sync + 'static,
        on_changed: impl Fn(QueueChange) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::with_cores(
            db,
            spawner,
            exists,
            on_finished,
            on_changed,
            settings::cores(),
        )
    }

    /// [`Self::new`] for a machine with this many cores.
    pub fn with_cores(
        db: SharedDb,
        spawner: Arc<dyn WorkerSpawner>,
        exists: impl Fn(&Path) -> bool + Send + Sync + 'static,
        on_finished: impl Fn(ItemFinished) + Send + Sync + 'static,
        on_changed: impl Fn(QueueChange) + Send + Sync + 'static,
        cores: usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            spawner,
            exists: Box::new(exists),
            on_finished: Box::new(on_finished),
            on_changed: Box::new(on_changed),
            cores,
            running: Mutex::default(),
        })
    }

    /// Queues these Tracks and starts as many as Parallelism allows. See
    /// [`Self::store`].
    pub fn enqueue(
        self: &Arc<Self>,
        track_ids: &[String],
        force: bool,
    ) -> Result<Enqueued, QueueError> {
        let enqueued = self.store(track_ids, force)?;
        self.pump();
        Ok(enqueued)
    }

    /// Stores a Queue Item for each of these Tracks, with the Engines and
    /// Aspects enabled in Settings now, in one transaction; it starts
    /// nothing (call [`Self::pump`]). Tracks already pending or running are
    /// left alone. Without `force`, results already stored at the current
    /// Engine version are left out, and a Track with nothing left to do is
    /// skipped. Refused when Settings leave nothing to analyse.
    pub fn store(&self, track_ids: &[String], force: bool) -> Result<Enqueued, QueueError> {
        let enqueued = {
            let mut conn = lock(&self.db);
            let settings = AnalysisSettings::read(&conn, self.cores)?;
            if let Some(reason) = settings.nothing_to_analyse() {
                return Err(QueueError::NothingToAnalyse(reason));
            }
            local_db::enqueue_analysis(&mut conn, track_ids, &wanted(&settings), force, now_ms())?
        };
        if enqueued.queued > 0 {
            (self.on_changed)(QueueChange::All);
        }
        Ok(enqueued)
    }

    /// The stored Settings.
    pub fn settings(&self) -> rusqlite::Result<AnalysisSettings> {
        AnalysisSettings::read(&lock(&self.db), self.cores)
    }

    /// Stores these Settings (put in range first) and returns what was
    /// stored. A new Parallelism applies at once; new Engines and Aspects
    /// apply to Tracks queued from now on.
    pub fn set_settings(
        self: &Arc<Self>,
        settings: AnalysisSettings,
    ) -> rusqlite::Result<AnalysisSettings> {
        let settings = settings.normalised(self.cores);
        settings.write(&lock(&self.db))?;
        // The summary carries the Parallelism.
        (self.on_changed)(QueueChange::All);
        self.pump();
        Ok(settings)
    }

    /// Picks up a stored queue at startup: items left running by a previous
    /// run go back to pending, then the queue starts.
    pub fn resume(self: &Arc<Self>) -> rusqlite::Result<()> {
        local_db::reset_running_analysis(&lock(&self.db))?;
        (self.on_changed)(QueueChange::All);
        self.pump();
        Ok(())
    }

    /// Fills free slots: while fewer than Parallelism items run, claims
    /// pending items and starts the playable ones. Unplayable ones fail on
    /// the spot. Safe to call from any thread, as often as you like.
    pub fn pump(self: &Arc<Self>) {
        // One check for the whole pass, so an unplugged drive is looked at
        // once rather than once per Track.
        let mut check = FileCheck::new(|p: &Path| (self.exists)(p));
        loop {
            let mut running = lock(&self.running);
            let item = {
                let mut conn = lock(&self.db);
                let parallelism =
                    AnalysisSettings::read(&conn, self.cores).map_or(1, |s| s.parallelism);
                if running.len() >= parallelism {
                    return;
                }
                match local_db::claim_next_analysis(&mut conn, now_ms()) {
                    Ok(Some(item)) => item,
                    Ok(None) => return,
                    Err(e) => {
                        log::warn!("Could not read the Analysis Queue: {e}");
                        return;
                    }
                }
            };
            (self.on_changed)(QueueChange::Items(vec![item.item_id]));
            match check.resolve(item.file_path.as_deref()) {
                Err(reason) => {
                    let outcome = Outcome::Failed {
                        kind: reason.kind().into(),
                        error: reason.message(),
                        decode_ms: None,
                        total_ms: 0,
                    };
                    self.record(item.item_id, &item.track_id, outcome);
                }
                Ok(path) => {
                    running.insert(item.item_id);
                    // Never hold a lock while spawning: a spawner may call
                    // `done` straight away, which pumps again.
                    drop(running);
                    self.start(item, path);
                }
            }
        }
    }

    fn start(self: &Arc<Self>, item: ClaimedItem, path: std::path::PathBuf) {
        let job = Job {
            item_id: item.item_id,
            track_id: item.track_id.clone(),
            path,
            engines: item
                .engines
                .unwrap_or_else(|| engines().iter().map(|e| e.id().into()).collect()),
            aspects: item.aspects.unwrap_or_else(|| Aspect::ALL.to_vec()),
        };
        let queue = Arc::clone(self);
        let phases = Arc::clone(self);
        let item_id = item.item_id;
        let track_id = item.track_id;
        self.spawner.spawn(
            job,
            Box::new(move |phase| phases.set_phase(item_id, &phase)),
            Box::new(move |outcome| queue.finish(item_id, &track_id, outcome)),
        );
    }

    fn finish(self: &Arc<Self>, item_id: i64, track_id: &str, outcome: Outcome) {
        self.set_phase(item_id, &Phase::Saving);
        self.record(item_id, track_id, outcome);
        lock(&self.running).remove(&item_id);
        self.pump();
    }

    fn set_phase(&self, item_id: i64, phase: &Phase) {
        if let Err(e) = local_db::set_analysis_phase(&lock(&self.db), item_id, phase) {
            log::warn!("Could not store the Phase of Queue Item {item_id}: {e}");
        }
        (self.on_changed)(QueueChange::Items(vec![item_id]));
    }

    /// Writes how a Queue Item ended and tells the UI.
    fn record(&self, item_id: i64, track_id: &str, outcome: Outcome) {
        let item = finished_item(item_id, track_id, outcome, now_ms());
        let stored = local_db::finish_analysis(&mut lock(&self.db), &item);
        (self.on_changed)(QueueChange::Items(vec![item_id]));
        match stored {
            Ok(true) => (self.on_finished)(ItemFinished {
                track_id: track_id.into(),
                status: item.status,
            }),
            // A Sync removed the Track while it ran; nobody is waiting.
            Ok(false) => {}
            Err(e) => log::warn!("Could not store the analysis of {track_id}: {e}"),
        }
    }
}

/// Each enabled Engine at its current version, with the enabled Aspects it
/// supports.
fn wanted(settings: &AnalysisSettings) -> Vec<WantedEngine> {
    engines()
        .iter()
        .filter(|e| settings.engines.iter().any(|id| id == e.id()))
        .map(|e| WantedEngine {
            id: e.id().into(),
            version: e.version().into(),
            aspects: settings
                .aspects
                .iter()
                .copied()
                .filter(|a| e.aspects().contains(a))
                .collect(),
        })
        .collect()
}

/// What to store for a Queue Item's outcome. One history row per Engine
/// that ran, or a single one when the run failed before any Engine ran. If
/// any Engine failed, the item is failed, but the other Engines' results are
/// still kept.
fn finished_item(item_id: i64, track_id: &str, outcome: Outcome, now: i64) -> FinishedItem {
    let mut item = FinishedItem {
        item_id,
        track_id: track_id.into(),
        status: "done",
        error: None,
        results: Vec::new(),
        history: Vec::new(),
        now,
    };
    match outcome {
        Outcome::Failed {
            kind,
            error,
            decode_ms,
            total_ms,
        } => {
            item.status = "failed";
            item.error = Some(error.clone());
            item.history.push(NewHistory {
                status: "failed",
                error_kind: Some(kind),
                error: Some(error),
                decode_ms,
                total_ms: Some(total_ms),
                ..Default::default()
            });
        }
        Outcome::Ran {
            decode_ms,
            runs,
            total_ms,
        } => {
            let mut errors = Vec::new();
            for run in runs {
                let mut history = NewHistory {
                    engine: Some(run.engine.clone()),
                    engine_version: Some(run.version.clone()),
                    status: "done",
                    decode_ms: Some(decode_ms),
                    analyse_ms: Some(run.analyse_ms),
                    total_ms: Some(total_ms),
                    ..Default::default()
                };
                match run.result {
                    Ok(results) => item.results.extend(results.into_iter().map(|r| NewResult {
                        engine: run.engine.clone(),
                        engine_version: run.version.clone(),
                        aspect: r.aspect.as_str(),
                        value: r.value.into(),
                        confidence: r.confidence,
                    })),
                    Err(e) => {
                        errors.push(format!("{}: {e}", run.engine));
                        history.status = "failed";
                        history.error_kind = Some("engine".into());
                        history.error = Some(e);
                    }
                }
                item.history.push(history);
            }
            if item.history.is_empty() {
                item.history.push(NewHistory {
                    status: "done",
                    decode_ms: Some(decode_ms),
                    total_ms: Some(total_ms),
                    ..Default::default()
                });
            }
            if !errors.is_empty() {
                item.status = "failed";
                item.error = Some(errors.join("; "));
            }
        }
    }
    item
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::analysis::AspectValue;
    use crate::analysis::engine::AspectResult;
    use crate::analysis::worker::EngineRun;
    use crate::library::local_db::test_support::{count, resync, synced_db};

    /// Records jobs. Runs them at once with `outcome`, or holds them until
    /// [`FakeSpawner::release`] when `hold` is set.
    struct FakeSpawner {
        outcome: fn(&Job) -> Outcome,
        hold: bool,
        jobs: Mutex<Vec<Job>>,
        held: Mutex<Vec<(Job, PhaseFn, DoneFn)>>,
    }

    impl FakeSpawner {
        fn new(outcome: fn(&Job) -> Outcome) -> Arc<Self> {
            Arc::new(Self {
                outcome,
                hold: false,
                jobs: Mutex::default(),
                held: Mutex::default(),
            })
        }

        fn holding() -> Arc<Self> {
            Arc::new(Self {
                outcome: ran,
                hold: true,
                jobs: Mutex::default(),
                held: Mutex::default(),
            })
        }

        fn job_tracks(&self) -> Vec<String> {
            lock(&self.jobs)
                .iter()
                .map(|j| j.track_id.clone())
                .collect()
        }

        /// Finishes the oldest held job.
        fn release(&self) {
            let (job, on_phase, done) = lock(&self.held).remove(0);
            self.run(&job, on_phase, done);
        }

        /// How many held jobs are still running.
        fn running(&self) -> usize {
            lock(&self.held).len()
        }

        /// Reports the Phases a real worker would, then the outcome.
        fn run(&self, job: &Job, mut on_phase: PhaseFn, done: DoneFn) {
            on_phase(Phase::Decoding);
            for engine in &job.engines {
                on_phase(Phase::Analysing {
                    engine: engine.clone(),
                });
            }
            done((self.outcome)(job));
        }
    }

    impl WorkerSpawner for FakeSpawner {
        fn spawn(&self, job: Job, on_phase: PhaseFn, done: DoneFn) {
            lock(&self.jobs).push(job.clone());
            if self.hold {
                lock(&self.held).push((job, on_phase, done));
            } else {
                self.run(&job, on_phase, done);
            }
        }

        fn kill(&self, _: i64) -> bool {
            false
        }
    }

    fn result(aspect: Aspect, value: AspectValue) -> AspectResult {
        AspectResult {
            aspect,
            value,
            confidence: Some(0.5),
        }
    }

    /// Two Engines: oximedia with BPM and key, and a fake with BPM.
    fn ran(_: &Job) -> Outcome {
        Outcome::Ran {
            decode_ms: 10,
            runs: vec![
                EngineRun {
                    engine: "oximedia".into(),
                    version: "0.2.1+sb1".into(),
                    analyse_ms: 20,
                    result: Ok(vec![
                        result(Aspect::Bpm, AspectValue::Number(124.0)),
                        result(Aspect::Key, AspectValue::Text("Am".into())),
                    ]),
                },
                EngineRun {
                    engine: "fake".into(),
                    version: "1".into(),
                    analyse_ms: 5,
                    result: Ok(vec![result(Aspect::Bpm, AspectValue::Number(62.0))]),
                },
            ],
            total_ms: 36,
        }
    }

    struct Setup {
        queue: Arc<AnalysisQueue>,
        db: SharedDb,
        events: Arc<Mutex<Vec<ItemFinished>>>,
        changes: Arc<Mutex<Vec<QueueChange>>>,
        online: Arc<AtomicBool>,
    }

    fn setup(tracks: &[&str], spawner: Arc<FakeSpawner>) -> Setup {
        let db: SharedDb = Arc::new(Mutex::new(synced_db(tracks)));
        let events = Arc::new(Mutex::new(Vec::new()));
        let changes = Arc::new(Mutex::new(Vec::new()));
        let online = Arc::new(AtomicBool::new(true));
        let queue = AnalysisQueue::with_cores(
            db.clone(),
            spawner,
            {
                let online = online.clone();
                move |_: &Path| online.load(Ordering::Relaxed)
            },
            {
                let events = events.clone();
                move |e| lock(&events).push(e)
            },
            {
                let changes = changes.clone();
                move |c| lock(&changes).push(c)
            },
            CORES,
        );
        Setup {
            queue,
            db,
            events,
            changes,
            online,
        }
    }

    /// The most Parallelism the tests' machine allows.
    const CORES: usize = 8;

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| (*s).to_owned()).collect()
    }

    impl Setup {
        fn set_parallelism(&self, parallelism: usize) {
            let settings = self.queue.settings().unwrap();
            self.queue
                .set_settings(AnalysisSettings {
                    parallelism,
                    ..settings
                })
                .unwrap();
        }

        fn running(&self) -> i64 {
            self.count("SELECT COUNT(*) FROM sb_analysis_queue WHERE status = 'running'")
        }

        fn count(&self, sql: &str) -> i64 {
            count(&lock(&self.db), sql)
        }

        fn status(&self, track: &str) -> String {
            lock(&self.db)
                .query_row(
                    "SELECT status FROM sb_analysis_queue WHERE track_id = ?1 ORDER BY id DESC",
                    [track],
                    |r| r.get(0),
                )
                .unwrap()
        }
    }

    #[test]
    fn results_land_for_each_engine() {
        let s = setup(&["t1"], FakeSpawner::new(ran));
        let enqueued = s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!((enqueued.queued, enqueued.already), (1, 0));

        let rows: Vec<(String, String, String, Option<f64>, String)> = lock(&s.db)
            .prepare(
                "SELECT engine, aspect, CAST(value AS TEXT), confidence, engine_version
                 FROM sb_analysis_result WHERE track_id = 't1' AND analysed_at > 0
                 ORDER BY engine, aspect",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let row = |e: &str, a: &str, v: &str, ver: &str| {
            (
                e.to_owned(),
                a.to_owned(),
                v.to_owned(),
                Some(0.5),
                ver.to_owned(),
            )
        };
        assert_eq!(
            rows,
            [
                row("fake", "bpm", "62.0", "1"),
                row("oximedia", "bpm", "124.0", "0.2.1+sb1"),
                row("oximedia", "key", "Am", "0.2.1+sb1"),
            ]
        );
        assert_eq!(s.status("t1"), "done");
        assert_eq!(
            *lock(&s.events),
            [ItemFinished {
                track_id: "t1".into(),
                status: "done"
            }]
        );
    }

    #[test]
    fn phases_are_stored_as_the_worker_reports_them() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        // Log every Phase written to the queue, in order.
        lock(&s.db)
            .execute_batch(
                "CREATE TABLE phase_log (n INTEGER PRIMARY KEY, phase TEXT, engine TEXT);
                 CREATE TRIGGER log_phase AFTER UPDATE OF phase ON sb_analysis_queue
                 BEGIN INSERT INTO phase_log (phase, engine) VALUES (NEW.phase, NEW.phase_engine); END;",
            )
            .unwrap();
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!(
            lock(&spawner.jobs)[0].engines,
            ["oximedia"],
            "the worker is asked for every Engine"
        );
        spawner.release();
        let log: Vec<(Option<String>, Option<String>)> = lock(&s.db)
            .prepare("SELECT phase, engine FROM phase_log ORDER BY n")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let p = |phase: &str, engine: Option<&str>| (Some(phase.into()), engine.map(Into::into));
        assert_eq!(
            log,
            [
                p("decoding", None),
                p("analysing", Some("oximedia")),
                p("saving", None),
                // A finished item has no Phase.
                (None, None),
            ]
        );
        assert_eq!(s.status("t1"), "done");
    }

    #[test]
    fn a_worker_crash_fails_only_its_item() {
        fn crash_t1(job: &Job) -> Outcome {
            if job.track_id == "t1" {
                crate::analysis::subprocess::worker_failed(
                    "The analysis worker stopped unexpectedly (exit code: 101).",
                )
            } else {
                ran(job)
            }
        }
        let s = setup(&["t1", "t2"], FakeSpawner::new(crash_t1));
        s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        assert_eq!(s.status("t1"), "failed");
        assert_eq!(s.status("t2"), "done");
        assert_eq!(
            s.count(
                "SELECT COUNT(*) FROM sb_analysis_history
                 WHERE track_id = 't1' AND error_kind = 'worker'
                   AND error LIKE 'The analysis worker stopped unexpectedly%'"
            ),
            1
        );
    }

    #[test]
    fn every_change_to_the_queue_is_reported() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        let item_id: i64 = lock(&s.db)
            .query_row("SELECT id FROM sb_analysis_queue", [], |r| r.get(0))
            .unwrap();
        // Queued (anything may move), then claimed.
        assert_eq!(
            *lock(&s.changes),
            [QueueChange::All, QueueChange::Items(vec![item_id])]
        );
        lock(&s.changes).clear();
        spawner.release();
        // Decoding, analysing, saving, then finished.
        assert_eq!(
            *lock(&s.changes),
            vec![QueueChange::Items(vec![item_id]); 4]
        );

        lock(&s.changes).clear();
        s.queue.enqueue(&ids(&["missing"]), false).unwrap();
        assert!(lock(&s.changes).is_empty(), "nothing was queued");
    }

    #[test]
    fn history_is_appended_per_run_and_engine() {
        let s = setup(&["t1"], FakeSpawner::new(ran));
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        s.queue.enqueue(&ids(&["t1"]), true).unwrap();
        // Two runs, two Engines each.
        assert_eq!(
            s.count(
                "SELECT COUNT(*) FROM sb_analysis_history
                 WHERE track_id = 't1' AND status = 'done' AND decode_ms = 10
                   AND analyse_ms IS NOT NULL AND total_ms = 36"
            ),
            4
        );
        assert_eq!(
            s.count(
                "SELECT COUNT(*) FROM sb_analysis_history
                 WHERE engine = 'oximedia' AND analyse_ms = 20"
            ),
            2
        );
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_result"), 3);
    }

    #[test]
    fn a_failure_is_contained() {
        fn fail_t2(job: &Job) -> Outcome {
            if job.track_id == "t2" {
                Outcome::Failed {
                    kind: "decode".into(),
                    error: "Could not decode".into(),
                    decode_ms: Some(1),
                    total_ms: 1,
                }
            } else {
                ran(job)
            }
        }
        let s = setup(&["t1", "t2", "t3"], FakeSpawner::new(fail_t2));
        s.queue.enqueue(&ids(&["t1", "t2", "t3"]), false).unwrap();
        assert_eq!(s.status("t1"), "done");
        assert_eq!(s.status("t2"), "failed");
        assert_eq!(s.status("t3"), "done");
        assert_eq!(
            s.count("SELECT COUNT(*) FROM sb_analysis_result WHERE track_id = 't2'"),
            0
        );
        assert_eq!(
            s.count("SELECT COUNT(*) FROM sb_analysis_result WHERE track_id = 't3'"),
            3
        );
        assert_eq!(
            s.count(
                "SELECT COUNT(*) FROM sb_analysis_history
                 WHERE track_id = 't2' AND error_kind = 'decode' AND engine IS NULL"
            ),
            1
        );
        assert_eq!(
            s.count(
                "SELECT COUNT(*) FROM sb_analysis_queue WHERE status IN ('pending', 'running')"
            ),
            0,
            "the queue is drained"
        );
    }

    #[test]
    fn an_engine_failure_keeps_the_other_engines_results() {
        fn one_engine_fails(job: &Job) -> Outcome {
            let Outcome::Ran {
                decode_ms,
                mut runs,
                total_ms,
            } = ran(job)
            else {
                unreachable!()
            };
            runs[1].result = Err("boom".into());
            Outcome::Ran {
                decode_ms,
                runs,
                total_ms,
            }
        }
        let s = setup(&["t1"], FakeSpawner::new(one_engine_fails));
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!(s.status("t1"), "failed");
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_result"), 2);
        assert_eq!(
            s.count(
                "SELECT COUNT(*) FROM sb_analysis_history
                 WHERE engine = 'fake' AND status = 'failed' AND error_kind = 'engine'"
            ),
            1
        );
    }

    #[test]
    fn an_unplayable_track_fails_with_its_reason() {
        let spawner = FakeSpawner::new(ran);
        let s = setup(&["t1", "t2"], spawner.clone());
        lock(&s.db)
            .execute("UPDATE rb_track SET file_path = NULL WHERE id = 't1'", [])
            .unwrap();

        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        s.online.store(false, Ordering::Relaxed);
        s.queue.enqueue(&ids(&["t2"]), false).unwrap();

        let failure = |track: &str| -> (String, String, String) {
            lock(&s.db)
                .query_row(
                    "SELECT h.error_kind, h.error, q.error FROM sb_analysis_history h
                     JOIN sb_analysis_queue q ON q.id = h.queue_item_id
                     WHERE h.track_id = ?1",
                    [track],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap()
        };
        let no_path = "Track has no file location".to_owned();
        assert_eq!(failure("t1"), ("noPath".into(), no_path.clone(), no_path));
        let offline = "Drive not connected: E:/".to_owned();
        assert_eq!(
            failure("t2"),
            ("volumeOffline".into(), offline.clone(), offline)
        );
        assert_eq!(s.status("t1"), "failed");
        assert_eq!(s.status("t2"), "failed");
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_result"), 0);
        assert!(spawner.job_tracks().is_empty(), "no worker was started");
        assert_eq!(lock(&s.events).len(), 2);
    }

    #[test]
    fn skips_tracks_already_queued_or_running() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        s.set_parallelism(1);
        s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        assert_eq!(spawner.job_tracks(), ["t1"]);
        assert_eq!(s.status("t2"), "pending");

        let again = s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        assert_eq!((again.queued, again.skipped, again.already), (0, 0, 2));

        spawner.release();
        assert_eq!(spawner.job_tracks(), ["t1", "t2"]);
        spawner.release();
        assert_eq!(s.status("t2"), "done");
    }

    #[test]
    fn resume_restarts_items_left_running() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        lock(&s.db)
            .execute(
                "INSERT INTO sb_analysis_queue (track_id, status, queued_at, started_at)
                 VALUES ('t1', 'running', 1, 2)",
                [],
            )
            .unwrap();
        s.queue.resume().unwrap();
        assert_eq!(spawner.job_tracks(), ["t1"]);
        assert_eq!(s.status("t1"), "running");
        spawner.release();
        assert_eq!(s.status("t1"), "done");
    }

    #[test]
    fn a_track_removed_by_sync_mid_run_gets_no_results() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        resync(&mut lock(&s.db), &["t2"]);
        spawner.release();
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_result"), 0);
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_history"), 0);
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_queue"), 0);
        assert!(lock(&s.events).is_empty());
        // The queue is free for the next item.
        s.queue.enqueue(&ids(&["t2"]), false).unwrap();
        assert_eq!(spawner.job_tracks(), ["t1", "t2"]);
    }
    fn tracks(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("t{i}")).collect()
    }

    fn setup_n(n: usize, spawner: Arc<FakeSpawner>) -> Setup {
        let ids = tracks(n);
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        setup(&refs, spawner)
    }

    #[test]
    fn parallelism_defaults_to_two() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(5, spawner.clone());
        s.queue.enqueue(&tracks(5), false).unwrap();
        assert_eq!(spawner.job_tracks(), ["t1", "t2"]);
        assert_eq!(s.running(), 2);
    }

    #[test]
    fn never_runs_more_than_parallelism_items() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(10, spawner.clone());
        s.set_parallelism(3);
        s.queue.enqueue(&tracks(10), false).unwrap();
        while spawner.running() > 0 {
            assert!(spawner.running() <= 3, "{} running", spawner.running());
            assert_eq!(s.running(), spawner.running() as i64);
            spawner.release();
        }
        assert_eq!(spawner.job_tracks(), tracks(10), "in queue order");
        assert_eq!(
            s.count("SELECT COUNT(*) FROM sb_analysis_queue WHERE status = 'done'"),
            10
        );
    }

    #[test]
    fn raising_parallelism_mid_run_starts_more_items_at_once() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(6, spawner.clone());
        s.set_parallelism(1);
        s.queue.enqueue(&tracks(6), false).unwrap();
        assert_eq!(spawner.running(), 1);
        s.set_parallelism(4);
        assert_eq!(spawner.job_tracks(), ["t1", "t2", "t3", "t4"]);
        assert_eq!(s.running(), 4);
    }

    #[test]
    fn lowering_parallelism_mid_run_lets_running_items_finish() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(6, spawner.clone());
        s.set_parallelism(3);
        s.queue.enqueue(&tracks(6), false).unwrap();
        s.set_parallelism(1);
        // Nothing is stopped...
        assert_eq!(spawner.running(), 3);
        // ...and the freed slots stay empty until only one item runs.
        spawner.release();
        spawner.release();
        assert_eq!((spawner.running(), spawner.job_tracks().len()), (1, 3));
        spawner.release();
        assert_eq!((spawner.running(), spawner.job_tracks().len()), (1, 4));
        assert_eq!(s.status("t4"), "running");
        assert_eq!(s.status("t5"), "pending");
    }

    #[test]
    fn parallelism_is_clamped_to_the_cores() {
        let s = setup(&[], FakeSpawner::holding());
        s.set_parallelism(99);
        assert_eq!(s.queue.settings().unwrap().parallelism, CORES);
        s.set_parallelism(0);
        assert_eq!(s.queue.settings().unwrap().parallelism, 1);
    }

    #[test]
    fn queued_items_keep_the_settings_they_were_queued_with() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2", "t3"], spawner.clone());
        s.set_parallelism(1);
        let with_aspects = |aspects: &[Aspect]| {
            let settings = s.queue.settings().unwrap();
            s.queue
                .set_settings(AnalysisSettings {
                    aspects: aspects.to_vec(),
                    ..settings
                })
                .unwrap();
        };
        with_aspects(&[Aspect::Key]);
        s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        with_aspects(&[Aspect::Bpm]);
        s.queue.enqueue(&ids(&["t3"]), false).unwrap();
        spawner.release();
        spawner.release();
        let aspects: Vec<(String, Vec<Aspect>)> = lock(&spawner.jobs)
            .iter()
            .map(|j| (j.track_id.clone(), j.aspects.clone()))
            .collect();
        assert_eq!(
            aspects,
            [
                ("t1".into(), vec![Aspect::Key]),
                ("t2".into(), vec![Aspect::Key]),
                ("t3".into(), vec![Aspect::Bpm]),
            ]
        );
    }

    #[test]
    fn refuses_to_queue_when_nothing_is_enabled() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        let settings = s.queue.settings().unwrap();
        s.queue
            .set_settings(AnalysisSettings {
                engines: vec![],
                ..settings
            })
            .unwrap();
        let err = s.queue.enqueue(&ids(&["t1"]), false).unwrap_err();
        assert_eq!(err.to_string(), "No Engine is turned on in Settings.");
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_queue"), 0);
        assert!(spawner.job_tracks().is_empty());
    }

    #[test]
    fn changing_settings_is_reported() {
        let s = setup(&[], FakeSpawner::holding());
        s.set_parallelism(3);
        assert_eq!(*lock(&s.changes), [QueueChange::All]);
    }

    /// Stores a result for this Track, as if an earlier run had made it.
    fn store_result(s: &Setup, track: &str, aspect: &str, version: &str) {
        lock(&s.db)
            .execute(
                "INSERT INTO sb_analysis_result
                 (track_id, engine, aspect, value, engine_version, analysed_at)
                 VALUES (?1, 'oximedia', ?2, 1, ?3, 1)",
                [track, aspect, version],
            )
            .unwrap();
    }

    /// The Aspects each started job asked for, by Track.
    fn job_aspects(spawner: &FakeSpawner) -> Vec<(String, Vec<Aspect>)> {
        lock(&spawner.jobs)
            .iter()
            .map(|j| (j.track_id.clone(), j.aspects.clone()))
            .collect()
    }

    const OXIMEDIA: &str = "0.2.1+sb1";

    #[test]
    fn results_stored_at_the_current_engine_version_are_skipped() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["done", "half", "old", "new"], spawner.clone());
        s.set_parallelism(4);
        store_result(&s, "done", "bpm", OXIMEDIA);
        store_result(&s, "done", "key", OXIMEDIA);
        store_result(&s, "half", "bpm", OXIMEDIA);
        store_result(&s, "old", "bpm", "0.1.0");
        store_result(&s, "old", "key", "0.1.0");

        let enqueued = s
            .queue
            .enqueue(&ids(&["done", "half", "old", "new"]), false)
            .unwrap();
        assert_eq!(
            enqueued,
            Enqueued {
                queued: 3,
                skipped: 1,
                already: 0
            }
        );
        assert_eq!(
            job_aspects(&spawner),
            [
                ("half".into(), vec![Aspect::Key]),
                ("old".into(), vec![Aspect::Bpm, Aspect::Key]),
                ("new".into(), vec![Aspect::Bpm, Aspect::Key]),
            ]
        );
        assert_eq!(
            s.count("SELECT COUNT(*) FROM sb_analysis_queue WHERE track_id = 'done'"),
            0,
            "a skipped Track gets no Queue Item"
        );
    }

    #[test]
    fn only_enabled_aspects_count_when_skipping() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        let settings = s.queue.settings().unwrap();
        s.queue
            .set_settings(AnalysisSettings {
                aspects: vec![Aspect::Bpm],
                ..settings
            })
            .unwrap();
        store_result(&s, "t1", "bpm", OXIMEDIA);
        let enqueued = s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!((enqueued.queued, enqueued.skipped), (0, 1));
        assert!(spawner.job_tracks().is_empty());
    }

    #[test]
    fn force_queues_everything_despite_stored_results() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        for t in ["t1", "t2"] {
            store_result(&s, t, "bpm", OXIMEDIA);
            store_result(&s, t, "key", OXIMEDIA);
        }
        let enqueued = s.queue.enqueue(&ids(&["t1", "t2"]), true).unwrap();
        assert_eq!(
            enqueued,
            Enqueued {
                queued: 2,
                skipped: 0,
                already: 0
            }
        );
        assert_eq!(
            job_aspects(&spawner),
            [
                ("t1".into(), vec![Aspect::Bpm, Aspect::Key]),
                ("t2".into(), vec![Aspect::Bpm, Aspect::Key]),
            ]
        );
    }

    #[test]
    fn force_never_queues_a_track_twice() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        s.set_parallelism(1);
        s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        // t1 running, t2 pending; t2 listed twice.
        let again = s.queue.enqueue(&ids(&["t1", "t2", "t2"]), true).unwrap();
        assert_eq!(
            again,
            Enqueued {
                queued: 0,
                skipped: 0,
                already: 2
            }
        );
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_queue"), 2);
    }

    #[test]
    fn a_track_listed_twice_is_queued_once() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        let enqueued = s.queue.enqueue(&ids(&["t1", "t1"]), false).unwrap();
        assert_eq!((enqueued.queued, enqueued.already), (1, 0));
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_queue"), 1);
    }

    #[test]
    fn storing_ten_thousand_tracks_is_quick() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(10_000, spawner.clone());
        // Some already analysed, so the skip check runs for every Track.
        for i in (1..=10_000).step_by(2) {
            let t = format!("t{i}");
            store_result(&s, &t, "bpm", OXIMEDIA);
            store_result(&s, &t, "key", OXIMEDIA);
        }
        let start = std::time::Instant::now();
        let enqueued = s.queue.store(&tracks(10_000), false).unwrap();
        let took = start.elapsed();
        assert_eq!((enqueued.queued, enqueued.skipped), (5_000, 5_000));
        assert!(took.as_millis() < 1_000, "took {took:?}");
        assert!(spawner.job_tracks().is_empty(), "storing starts nothing");
    }
}
