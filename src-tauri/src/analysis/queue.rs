//! The Analysis Queue: a stored list of Queue Items in `sb_analysis_queue`,
//! up to Parallelism of them running at once.
//!
//! Each Queue Item carries, for each Engine, the Aspects to run with it,
//! from what was enabled in Settings when it was queued. The queue checks
//! each Track's file, hands playable ones to a [`WorkerSpawner`] (in the
//! app, an Analysis Worker process), stores each Phase the worker reports,
//! and writes the
//! [`Outcome`] when it is done. It holds the Local DB lock only for the short
//! claim and finish transactions; decoding and analysing hold no lock, so
//! reads (and playback, which never touches the Local DB) stay responsive.
//!
//! Parallelism is read from Settings each time a slot could be filled, so a
//! change applies to the running queue: raising it starts more items at
//! once; lowering it lets the extra running items finish without refilling
//! their slots.
//!
//! The Processing tab's controls ([`QueueAction`]) pause, stop and kill the
//! queue, and reorder, remove, clear and retry its items. Pausing is stored,
//! so a restart can come back paused ([`AnalysisQueue::restore`]).

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::effnet;
use super::engine::engines;
use super::events::QueueChange;
use super::settings::{self, AnalysisSettings};
use super::worker::{EngineAspects, Job, Outcome};
use super::{Aspect, Phase, now_ms};
use crate::library::local_db::{
    self, ActiveItem, ClaimedItem, Enqueued, FinishedItem, NewHistory, NewPhaseTiming, NewResult,
    QueueMove, QueuedTrack, WantedEngine,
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

/// One of the Processing tab's queue controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum QueueAction {
    /// Start nothing new; running items finish.
    Pause,
    /// Carry on in queue order.
    Resume,
    /// Cancel every queued item; running items finish and save.
    Stop,
    /// Terminate every running worker and cancel every queued item.
    Kill,
    /// Terminate this running item's worker.
    #[serde(rename_all = "camelCase")]
    KillItem { item_id: i64 },
    /// Take this queued item out of the queue.
    #[serde(rename_all = "camelCase")]
    RemoveItem { item_id: i64 },
    /// Move this queued item.
    #[serde(rename_all = "camelCase")]
    MoveItem { item_id: i64, to: QueueMove },
    /// Remove done, failed, canceled and killed items from the list.
    ClearFinished,
    /// Remove every queued item.
    ClearQueue,
    /// Put every failed item back in the queue.
    RetryFailed,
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
    /// Running items asked to be killed. Their outcome is dropped, whatever
    /// it is: a killed item writes no result or history.
    killing: Mutex<HashSet<i64>>,
    /// Bumped by [`Self::abandon`]. Each started item remembers the epoch it
    /// was claimed in, and writes, reports and pumps nothing once it has
    /// changed: work from before a Clear Local DB never lands after it, even
    /// when a Sync brings the same Track ids back. Checked with the Local DB
    /// locked.
    epoch: AtomicU64,
    /// Set between [`Self::abandon`] and [`Self::resume_after_clear`]:
    /// nothing new is claimed.
    suspended: AtomicBool,
    /// Told that a Queue Item may have ended, or the queue was paused or
    /// resumed, with no queue lock held. See [`Self::on_item_ended`].
    item_ended: OnceLock<Box<dyn Fn() + Send + Sync>>,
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
            killing: Mutex::default(),
            epoch: AtomicU64::new(0),
            suspended: AtomicBool::new(false),
            item_ended: OnceLock::new(),
        })
    }

    /// Calls `f` whenever a Queue Item may have ended (done, failed, killed,
    /// canceled or removed), or the queue was paused or resumed. It says
    /// nothing about which, so the listener reads the queue itself. It is
    /// called with no queue lock held, so it may lock its own state, but it
    /// must not wait on anything that calls into the queue. Only the first
    /// listener set is kept.
    pub fn on_item_ended(&self, f: impl Fn() + Send + Sync + 'static) {
        if self.item_ended.set(Box::new(f)).is_err() {
            log::warn!("The Analysis Queue already has an item-ended listener");
        }
    }

    /// Tells the listener a Queue Item may have ended, or the queue was
    /// paused or resumed. Call with no queue lock held.
    fn ended(&self) {
        if let Some(f) = self.item_ended.get() {
            f();
        }
    }

    /// Gets the `syncbox` Fingerprint computed for these Tracks, whatever
    /// Settings say, ahead of other queued work, and starts what Parallelism
    /// allows. Settings are neither read for Engines nor changed. Results
    /// already stored are ignored, so pass only Tracks without a Fingerprint.
    ///
    /// For each Track, in order:
    /// - A pending item gets the Fingerprint added to its plan if it lacks
    ///   it, keeping the rest, and moves forward. It is returned with
    ///   `is_new: false`.
    /// - A running item that computes the Fingerprint is left as it is, and
    ///   returned with `is_new: false`.
    /// - Otherwise a new item with the Fingerprint alone is queued, at the
    ///   front. Behind a running item, it waits for that one to end.
    ///
    /// The pending items in `ahead` (the ones a lookup already waits for)
    /// stay first, in their queue order, then these Tracks' items in this
    /// order, then everything else. Running items aren't touched. A paused
    /// queue stays paused, unless nothing was queued ([`wake_if_idle`]).
    pub fn fingerprint(
        self: &Arc<Self>,
        track_ids: &[String],
        ahead: &[i64],
    ) -> Result<Vec<QueuedTrack>, QueueError> {
        use std::collections::HashMap;
        let fingerprint_alone = [EngineAspects {
            engine: "syncbox".into(),
            aspects: vec![Aspect::Fingerprint],
        }];
        let (items, changed) = {
            let mut conn = lock(&self.db);
            let tx = conn.transaction()?;
            wake_if_idle(&tx)?;
            let known = local_db::known_track_ids(&tx)?;
            // A Track has at most one pending item, plus maybe one running.
            let mut pending: HashMap<String, ActiveItem> = HashMap::new();
            let mut running: HashMap<String, ActiveItem> = HashMap::new();
            for item in local_db::active_analysis_items(&tx)? {
                let by_track = if item.is_running {
                    &mut running
                } else {
                    &mut pending
                };
                by_track.entry(item.track_id.clone()).or_insert(item);
            }
            let ahead: HashSet<i64> = ahead.iter().copied().collect();
            // The lookup's own items keep their order among themselves.
            let mut first: Vec<(Option<i64>, i64)> = pending
                .values()
                .filter(|p| ahead.contains(&p.item_id))
                .map(|p| (p.position, p.item_id))
                .collect();
            first.sort_unstable();
            let mut first: Vec<i64> = first.into_iter().map(|(_, id)| id).collect();
            let now = now_ms();
            let mut items = Vec::new();
            let mut changed = false;
            let mut seen = HashSet::new();
            for id in track_ids {
                if !seen.insert(id.as_str()) || !known.contains(id) {
                    continue;
                }
                let existing = if let Some(item) = pending.get(id) {
                    let mut plan = stored_plan(
                        item.engine_aspects.as_deref(),
                        item.engines.as_deref(),
                        item.aspects.as_deref(),
                    );
                    if !computes_fingerprint(&plan) {
                        add_fingerprint(&mut plan);
                        changed |= local_db::set_pending_plan(&tx, item.item_id, &plan)?;
                    }
                    first.push(item.item_id);
                    Some(item.item_id)
                } else {
                    running
                        .get(id)
                        .filter(|item| {
                            computes_fingerprint(&stored_plan(
                                item.engine_aspects.as_deref(),
                                item.engines.as_deref(),
                                item.aspects.as_deref(),
                            ))
                        })
                        .map(|item| item.item_id)
                };
                let (item_id, is_new) = match existing {
                    Some(item_id) => (item_id, false),
                    None => {
                        let item_id =
                            local_db::insert_pending_item(&tx, id, &fingerprint_alone, now)?;
                        changed = true;
                        first.push(item_id);
                        (item_id, true)
                    }
                };
                items.push(QueuedTrack {
                    track_id: id.clone(),
                    item_id,
                    is_new,
                });
            }
            changed |= local_db::put_pending_first(&tx, &first)?;
            tx.commit()?;
            (items, changed)
        };
        if changed {
            (self.on_changed)(QueueChange::All);
        }
        self.pump();
        Ok(items)
    }

    /// Cancels those of these Queue Items still pending. Running ones carry
    /// on and save. Returns how many were canceled.
    pub fn cancel_items(&self, ids: &[i64]) -> Result<usize, QueueError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let canceled = local_db::cancel_pending_items(&lock(&self.db), ids, now_ms())?;
        if canceled > 0 {
            (self.on_changed)(QueueChange::All);
        }
        self.ended();
        Ok(canceled)
    }

    /// Whether work claimed in `epoch` may still write.
    fn is_current(&self, epoch: u64) -> bool {
        self.epoch.load(Ordering::Acquire) == epoch
    }

    /// For Clear Local DB, before the Local DB is cleared: stops claiming,
    /// kills every running Analysis Worker, and makes sure nothing they
    /// report is written. Doesn't wait for them to exit; they no longer count
    /// against Parallelism. Queued items are left for the clear to delete.
    /// Call with no Local DB lock held. Then call [`Self::resume_after_clear`]
    /// or, if the clear failed, [`Self::recover_after_failed_clear`].
    pub fn abandon(&self) {
        self.suspended.store(true, Ordering::Release);
        self.epoch.fetch_add(1, Ordering::AcqRel);
        let running: Vec<i64> = lock(&self.running).drain().collect();
        lock(&self.killing).clear();
        for id in running {
            self.spawner.kill(id);
        }
    }

    /// After a Clear Local DB: claims again, and tells the Processing tab
    /// the whole queue changed.
    pub fn resume_after_clear(self: &Arc<Self>) {
        self.suspended.store(false, Ordering::Release);
        (self.on_changed)(QueueChange::All);
        self.pump();
    }

    /// After a Clear Local DB that failed, so nothing was deleted: the items
    /// [`Self::abandon`] killed go back to queued, and the queue comes back
    /// paused, as after a restart ([`Self::restore`]).
    pub fn recover_after_failed_clear(self: &Arc<Self>) {
        // Nothing is claimed until the queue is restored and paused.
        if let Err(e) = self.restore() {
            log::warn!("Could not restore the Analysis Queue: {e}");
        }
        self.suspended.store(false, Ordering::Release);
        self.pump();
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

    /// Stores a Queue Item for each of these Tracks, with the (Engine,
    /// Aspect) pairs enabled in Settings now, in one transaction; it starts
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
            wake_if_idle(&conn)?;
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
    /// stored. A new Parallelism applies at once; newly enabled Engines and
    /// pairs apply to Tracks queued from now on.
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
    /// run go back to pending, and the queue comes back paused if anything
    /// is queued, so a long run never restarts by surprise.
    pub fn restore(self: &Arc<Self>) -> rusqlite::Result<()> {
        {
            let conn = lock(&self.db);
            local_db::reset_running_analysis(&conn)?;
            settings::set_paused(&conn, local_db::analysis_active(&conn)?)?;
        }
        (self.on_changed)(QueueChange::All);
        Ok(())
    }

    /// Runs a queue control, then starts what it allows. Returns how many
    /// Queue Items it changed (for Pause and Resume, 0).
    pub fn control(self: &Arc<Self>, action: QueueAction) -> Result<usize, QueueError> {
        let changed = self.apply(action)?;
        self.pump();
        Ok(changed)
    }

    /// [`Self::control`] without starting anything (call [`Self::pump`]).
    pub fn apply(&self, action: QueueAction) -> Result<usize, QueueError> {
        let changed = {
            let mut conn = lock(&self.db);
            match action {
                QueueAction::Pause | QueueAction::Resume => {
                    settings::set_paused(&conn, action == QueueAction::Pause)?;
                    drop(conn);
                    (self.on_changed)(QueueChange::Summary);
                    // A lookup says when a paused queue holds it up.
                    self.ended();
                    return Ok(0);
                }
                QueueAction::Stop => local_db::cancel_pending_analysis(&conn, now_ms())?,
                QueueAction::Kill => {
                    let canceled = local_db::cancel_pending_analysis(&conn, now_ms())?;
                    drop(conn);
                    (self.on_changed)(QueueChange::All);
                    self.ended();
                    let running: Vec<i64> = lock(&self.running).iter().copied().collect();
                    return Ok(canceled + running.into_iter().filter(|&id| self.kill(id)).count());
                }
                QueueAction::KillItem { item_id } => {
                    drop(conn);
                    return Ok(usize::from(self.kill(item_id)));
                }
                QueueAction::RemoveItem { item_id } => {
                    usize::from(local_db::remove_pending_analysis(&conn, item_id)?)
                }
                QueueAction::MoveItem { item_id, to } => {
                    usize::from(local_db::move_pending_analysis(&mut conn, item_id, to)?)
                }
                QueueAction::ClearFinished => local_db::clear_finished_analysis(&conn)?,
                QueueAction::ClearQueue => local_db::clear_pending_analysis(&conn)?,
                QueueAction::RetryFailed => {
                    wake_if_idle(&conn)?;
                    local_db::retry_failed_analysis(&mut conn)?
                }
            }
        };
        if changed > 0 {
            (self.on_changed)(QueueChange::All);
            if matches!(
                action,
                QueueAction::Stop | QueueAction::RemoveItem { .. } | QueueAction::ClearQueue
            ) {
                self.ended();
            }
        }
        Ok(changed)
    }

    /// Asks the worker running this item to stop at once. Returns whether
    /// the item was running.
    fn kill(&self, item_id: i64) -> bool {
        if !lock(&self.running).contains(&item_id) {
            return false;
        }
        lock(&self.killing).insert(item_id);
        // A claimed item may not have reached the spawner yet; `start`
        // kills it once it has.
        self.spawner.kill(item_id);
        true
    }

    /// Fills free slots: while fewer than Parallelism items run, claims
    /// pending items and starts the playable ones. Unplayable ones fail on
    /// the spot. Safe to call from any thread, as often as you like.
    pub fn pump(self: &Arc<Self>) {
        // One check for the whole pass, so an unplugged drive is looked at
        // once rather than once per Track.
        let mut check = FileCheck::new(|p: &Path| (self.exists)(p));
        loop {
            if self.suspended.load(Ordering::Acquire) {
                return;
            }
            let mut running = lock(&self.running);
            let (item, epoch) = {
                let mut conn = lock(&self.db);
                // Read before `suspended`: `abandon` sets that first, so one
                // overtaking this claim is either seen below or leaves the
                // item with a stale epoch. The other way round, the item
                // could be claimed in the new epoch and outlive the clear.
                let epoch = self.epoch.load(Ordering::Acquire);
                let parallelism =
                    AnalysisSettings::read(&conn, self.cores).map_or(1, |s| s.parallelism);
                if running.len() >= parallelism
                    || settings::paused(&conn)
                    || self.suspended.load(Ordering::Acquire)
                {
                    return;
                }
                match local_db::claim_next_analysis(&mut conn, now_ms()) {
                    Ok(Some(item)) => (item, epoch),
                    Ok(None) => return,
                    Err(e) => {
                        log::warn!("Could not read the Analysis Queue: {e}");
                        return;
                    }
                }
            };
            (self.on_changed)(QueueChange::Items(vec![item.item_id]));
            // The check is cached for the pass, so later items may take ~0 ms.
            let checking = Instant::now();
            let resolved = check.resolve(item.file_path.as_deref());
            let check_ms = ms(checking);
            match resolved {
                Err(reason) => {
                    let outcome = Outcome::Failed {
                        kind: reason.kind().into(),
                        error: reason.message(),
                        decode_ms: None,
                        total_ms: 0,
                    };
                    // Never held while recording, which tells the listener
                    // the item ended. This item never joined `running`, and
                    // the next pass checks Parallelism again.
                    drop(running);
                    // No worker ran, so there is no saving to time.
                    self.record(epoch, item.item_id, &item.track_id, outcome, check_ms, None);
                }
                Ok(path) => {
                    running.insert(item.item_id);
                    // Never hold a lock while spawning: a spawner may call
                    // `done` straight away, which pumps again.
                    drop(running);
                    self.start(epoch, item, path, check_ms);
                }
            }
        }
    }

    /// Starts a claimed item, unless a Clear Local DB has begun since it was
    /// claimed in `epoch`.
    fn start(
        self: &Arc<Self>,
        epoch: u64,
        item: ClaimedItem,
        path: std::path::PathBuf,
        check_ms: u64,
    ) {
        if !self.is_current(epoch) {
            return;
        }
        let job = Job {
            item_id: item.item_id,
            track_id: item.track_id.clone(),
            path,
            engines: plan(&item),
            model_dir: Some(effnet::model_dir()),
        };
        let queue = Arc::clone(self);
        let phases = Arc::clone(self);
        let item_id = item.item_id;
        let track_id = item.track_id;
        self.spawner.spawn(
            job,
            Box::new(move |phase| phases.set_phase(epoch, item_id, &phase)),
            Box::new(move |outcome| queue.finish(epoch, item_id, &track_id, check_ms, outcome)),
        );
        // `abandon` may have run its kills before the spawn.
        if lock(&self.killing).contains(&item_id) || !self.is_current(epoch) {
            self.spawner.kill(item_id);
        }
    }

    fn finish(
        self: &Arc<Self>,
        epoch: u64,
        item_id: i64,
        track_id: &str,
        check_ms: u64,
        outcome: Outcome,
    ) {
        // Abandoned by a Clear Local DB: `running` no longer holds it, and
        // nothing may be written. Checked before any lock, as a spawner may
        // call this from inside `kill`.
        if !self.is_current(epoch) {
            return;
        }
        // Saving runs from here to the start of the write transaction.
        let arrived = Instant::now();
        if outcome.was_killed() || lock(&self.killing).contains(&item_id) {
            self.record_killed(epoch, item_id, track_id);
        } else {
            self.set_phase(epoch, item_id, &Phase::Saving);
            self.record(epoch, item_id, track_id, outcome, check_ms, Some(arrived));
        }
        if !self.is_current(epoch) {
            return;
        }
        lock(&self.running).remove(&item_id);
        lock(&self.killing).remove(&item_id);
        self.pump();
    }

    /// Marks a Queue Item killed. Nothing else is written: no results,
    /// history or Phase Timings.
    fn record_killed(&self, epoch: u64, item_id: i64, track_id: &str) {
        let item = FinishedItem {
            item_id,
            track_id: track_id.into(),
            status: "killed",
            error: None,
            results: Vec::new(),
            history: Vec::new(),
            audio_sec: None,
            timings: Vec::new(),
            now: now_ms(),
        };
        {
            let mut db = lock(&self.db);
            if !self.is_current(epoch) {
                return;
            }
            if let Err(e) = local_db::finish_analysis(&mut db, &item) {
                log::warn!("Could not store that Queue Item {item_id} was killed: {e}");
            }
        }
        (self.on_changed)(QueueChange::Items(vec![item_id]));
        self.ended();
    }

    fn set_phase(&self, epoch: u64, item_id: i64, phase: &Phase) {
        {
            let db = lock(&self.db);
            if !self.is_current(epoch) {
                return;
            }
            if let Err(e) = local_db::set_analysis_phase(&db, item_id, phase) {
                log::warn!("Could not store the Phase of Queue Item {item_id}: {e}");
            }
        }
        (self.on_changed)(QueueChange::Items(vec![item_id]));
    }

    /// Writes how a Queue Item ended and tells the UI. `check_ms` is how long
    /// checking its file took; `arrived` is when the worker's outcome
    /// arrived, if a worker ran, which starts the saving Phase Timing.
    /// Writes and tells nothing if the item was claimed before a Clear Local
    /// DB began (`epoch` is stale).
    fn record(
        &self,
        epoch: u64,
        item_id: i64,
        track_id: &str,
        outcome: Outcome,
        check_ms: u64,
        arrived: Option<Instant>,
    ) {
        let mut item = finished_item(item_id, track_id, outcome, check_ms, now_ms());
        let mut db = lock(&self.db);
        if !self.is_current(epoch) {
            return;
        }
        if let Some(arrived) = arrived {
            item.timings.push(timing(SAVING, ms(arrived)));
        }
        let stored = local_db::finish_analysis(&mut db, &item);
        drop(db);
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
        self.ended();
    }
}

/// Lifts a pause left on an idle queue, so new items start: a pause holds
/// the items queued when it was made, not every item queued from then on.
fn wake_if_idle(conn: &Connection) -> rusqlite::Result<()> {
    if settings::paused(conn) && !local_db::analysis_active(conn)? {
        settings::set_paused(conn, false)?;
    }
    Ok(())
}

/// What a claimed Queue Item runs: each Engine with its own Aspects.
///
/// An item queued by an older SyncBox stores only a list of Engines and a
/// list of Aspects (or neither: every registered Engine, every Aspect). It
/// runs as it always has: each listed Engine with the listed Aspects it
/// supports, leaving out an Engine that supports none. An Engine id not
/// registered here keeps every listed Aspect, so the worker still answers
/// that it doesn't know it.
pub(crate) fn plan(item: &ClaimedItem) -> Vec<EngineAspects> {
    stored_plan(
        item.engine_aspects.as_deref(),
        item.engines.as_deref(),
        item.aspects.as_deref(),
    )
}

/// [`plan`] from a Queue Item's stored columns: its plan, or else the old
/// shape's Engines and Aspects.
pub(crate) fn stored_plan(
    engine_aspects: Option<&[EngineAspects]>,
    engines_only: Option<&[String]>,
    aspects_only: Option<&[Aspect]>,
) -> Vec<EngineAspects> {
    if let Some(plan) = engine_aspects {
        return plan.to_vec();
    }
    let ids: Vec<String> = engines_only.map_or_else(
        || engines().iter().map(|e| e.id().into()).collect(),
        <[String]>::to_vec,
    );
    let aspects = aspects_only.map_or_else(|| Aspect::ALL.to_vec(), <[Aspect]>::to_vec);
    ids.into_iter()
        .filter_map(|id| {
            let aspects: Vec<Aspect> = match super::engine::engine(&id) {
                Some(e) => aspects
                    .iter()
                    .copied()
                    .filter(|a| e.aspects().contains(a))
                    .collect(),
                None => aspects.clone(),
            };
            (!aspects.is_empty()).then_some(EngineAspects {
                engine: id,
                aspects,
            })
        })
        .collect()
}

/// Whether this plan asks `syncbox` for the Fingerprint.
pub(crate) fn computes_fingerprint(plan: &[EngineAspects]) -> bool {
    plan.iter()
        .any(|e| e.engine == "syncbox" && e.aspects.contains(&Aspect::Fingerprint))
}

/// Adds the `syncbox` Fingerprint to this plan, keeping the rest: to its
/// `syncbox` entry, or as a new entry at the end.
fn add_fingerprint(plan: &mut Vec<EngineAspects>) {
    match plan.iter_mut().find(|e| e.engine == "syncbox") {
        Some(e) => {
            e.aspects = Aspect::ALL
                .into_iter()
                .filter(|a| e.aspects.contains(a) || *a == Aspect::Fingerprint)
                .collect();
        }
        None => plan.push(EngineAspects {
            engine: "syncbox".into(),
            aspects: vec![Aspect::Fingerprint],
        }),
    }
}

/// Each enabled, available Engine at its current version, with the Aspects
/// of its enabled pairs. An Engine with no pair turned on is left out.
fn wanted(settings: &AnalysisSettings) -> Vec<WantedEngine> {
    engines()
        .iter()
        .filter(|e| settings.engine_on(e.id()))
        // An Engine that can't run here (its model is missing) is skipped,
        // though Settings keep it turned on for when it comes back.
        .filter(|e| e.unavailable().is_none())
        .map(|e| WantedEngine {
            id: e.id().into(),
            version: e.version().into(),
            aspects: Aspect::ALL
                .into_iter()
                .filter(|a| e.aspects().contains(a))
                .filter(|a| {
                    settings
                        .pairs
                        .iter()
                        .any(|p| p.engine == e.id() && p.aspect == *a)
                })
                .collect(),
        })
        .filter(|w| !w.aspects.is_empty())
        .collect()
}

fn ms(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

/// The Phases a Phase Timing can cover.
const CHECKING: &str = "checking";
const DECODING: &str = "decoding";
const ANALYSING: &str = "analysing";
const SAVING: &str = "saving";

/// A Phase Timing for a Phase other than analysing.
fn timing(phase: &'static str, ms: u64) -> NewPhaseTiming {
    NewPhaseTiming {
        phase,
        engine: None,
        engine_version: None,
        aspects: None,
        ms,
    }
}

/// What to store for a Queue Item's outcome. One history row per Engine
/// that ran, or a single one when the run failed before any Engine ran. If
/// any Engine failed, the item is failed, but the other Engines' results are
/// still kept. Phase Timings are the ones the run completed, in Phase
/// order: checking, decoding (only if the file was decoded), then each
/// Engine's Aspect groups. The caller adds saving.
fn finished_item(
    item_id: i64,
    track_id: &str,
    outcome: Outcome,
    check_ms: u64,
    now: i64,
) -> FinishedItem {
    let mut item = FinishedItem {
        item_id,
        track_id: track_id.into(),
        status: "done",
        error: None,
        results: Vec::new(),
        history: Vec::new(),
        audio_sec: None,
        timings: vec![timing(CHECKING, check_ms)],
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
            audio_sec,
        } => {
            item.audio_sec = audio_sec;
            if audio_sec.is_some() {
                item.timings.push(timing(DECODING, decode_ms));
            }
            let mut errors = Vec::new();
            for run in runs {
                item.timings
                    .extend(run.splits.iter().map(|split| NewPhaseTiming {
                        phase: ANALYSING,
                        engine: Some(run.engine.clone()),
                        engine_version: Some(run.version.clone()),
                        aspects: Some(split.aspects.clone()),
                        ms: split.ms,
                    }));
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

/// Fakes for tests here and in other modules that use a real queue.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::analysis::AspectValue;
    use crate::analysis::engine::AspectResult;
    use crate::analysis::settings::AspectPair;
    use crate::analysis::worker::{AspectSplit, EngineRun};

    /// Stores Settings with syncbox computing bitrate and fingerprint.
    pub(crate) fn syncbox_settings(conn: &Connection) {
        AnalysisSettings {
            engines: vec!["syncbox".into()],
            pairs: vec![
                AspectPair::new("syncbox", Aspect::Bitrate),
                AspectPair::new("syncbox", Aspect::Fingerprint),
            ],
            parallelism: crate::analysis::settings::DEFAULT_PARALLELISM,
        }
        .write(conn)
        .unwrap();
    }

    /// Records jobs. Runs them at once with `outcome`, or holds them until
    /// [`FakeSpawner::release`] when `hold` is set.
    pub(crate) struct FakeSpawner {
        pub(crate) outcome: fn(&Job) -> Outcome,
        pub(crate) hold: bool,
        pub(crate) jobs: Mutex<Vec<Job>>,
        pub(crate) held: Mutex<Vec<(Job, PhaseFn, DoneFn)>>,
        /// The item ids asked to be killed, in order.
        pub(crate) kills: Mutex<Vec<i64>>,
    }

    impl FakeSpawner {
        pub(crate) fn new(outcome: fn(&Job) -> Outcome) -> Arc<Self> {
            Arc::new(Self {
                outcome,
                hold: false,
                jobs: Mutex::default(),
                held: Mutex::default(),
                kills: Mutex::default(),
            })
        }

        pub(crate) fn holding() -> Arc<Self> {
            Self::holding_with(ran)
        }

        /// Holds each job, then finishes it with `outcome` on release.
        pub(crate) fn holding_with(outcome: fn(&Job) -> Outcome) -> Arc<Self> {
            Arc::new(Self {
                outcome,
                hold: true,
                jobs: Mutex::default(),
                held: Mutex::default(),
                kills: Mutex::default(),
            })
        }

        pub(crate) fn job_tracks(&self) -> Vec<String> {
            lock(&self.jobs)
                .iter()
                .map(|j| j.track_id.clone())
                .collect()
        }

        /// Finishes the oldest held job.
        pub(crate) fn release(&self) {
            let (job, on_phase, done) = lock(&self.held).remove(0);
            self.run(&job, on_phase, done);
        }

        /// How many held jobs are still running.
        pub(crate) fn running(&self) -> usize {
            lock(&self.held).len()
        }

        /// Reports the Phases a real worker would, then the outcome.
        pub(crate) fn run(&self, job: &Job, mut on_phase: PhaseFn, done: DoneFn) {
            on_phase(Phase::Decoding);
            for e in &job.engines {
                on_phase(Phase::Analysing {
                    engine: e.engine.clone(),
                    aspects: e.aspects.clone(),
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

        /// Records the kill, and ends a held job the way a killed worker
        /// does.
        fn kill(&self, item_id: i64) -> bool {
            lock(&self.kills).push(item_id);
            let mut held = lock(&self.held);
            let Some(i) = held.iter().position(|(j, _, _)| j.item_id == item_id) else {
                return false;
            };
            let (_, _, done) = held.remove(i);
            drop(held);
            done(crate::analysis::subprocess::killed());
            true
        }
    }

    pub(crate) fn result(aspect: Aspect, value: AspectValue) -> AspectResult {
        AspectResult {
            aspect,
            value,
            confidence: Some(0.5),
        }
    }

    /// Two Engines: syncbox with bitrate and fingerprint, and a fake with
    /// BPM.
    pub(crate) fn ran(_: &Job) -> Outcome {
        Outcome::Ran {
            decode_ms: 10,
            runs: vec![
                EngineRun {
                    engine: "syncbox".into(),
                    version: "v1".into(),
                    analyse_ms: 20,
                    result: Ok(vec![
                        result(Aspect::Bitrate, AspectValue::Number(320.0)),
                        result(Aspect::Fingerprint, AspectValue::Text("fp".into())),
                    ]),
                    splits: vec![
                        AspectSplit {
                            aspects: vec![Aspect::Bitrate],
                            ms: 15,
                        },
                        AspectSplit {
                            aspects: vec![Aspect::Fingerprint],
                            ms: 5,
                        },
                    ],
                },
                EngineRun {
                    engine: "fake".into(),
                    version: "1".into(),
                    analyse_ms: 5,
                    result: Ok(vec![result(Aspect::Bpm, AspectValue::Number(62.0))]),
                    splits: vec![AspectSplit {
                        aspects: vec![Aspect::Bpm],
                        ms: 5,
                    }],
                },
            ],
            total_ms: 36,
            audio_sec: Some(2.5),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::test_support::*;
    use super::*;
    use crate::analysis::settings::AspectPair;
    use crate::library::local_db::test_support::{count, resync, synced_db};

    /// `ran`, without a decode: nothing needed the audio.
    fn ran_without_pcm(job: &Job) -> Outcome {
        let Outcome::Ran { runs, total_ms, .. } = ran(job) else {
            unreachable!()
        };
        Outcome::Ran {
            decode_ms: 0,
            runs,
            total_ms,
            audio_sec: None,
        }
    }

    struct Setup {
        queue: Arc<AnalysisQueue>,
        db: SharedDb,
        events: Arc<Mutex<Vec<ItemFinished>>>,
        changes: Arc<Mutex<Vec<QueueChange>>>,
        online: Arc<AtomicBool>,
    }

    /// A queue with syncbox computing bitrate and fingerprint: an Engine
    /// that is always available, with two Aspects it runs one after the
    /// other. The tests below don't depend on the other Engines and Aspects.
    fn setup(tracks: &[&str], spawner: Arc<FakeSpawner>) -> Setup {
        let conn = synced_db(tracks);
        syncbox_settings(&conn);
        let db: SharedDb = Arc::new(Mutex::new(conn));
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
        fn summary(&self) -> local_db::QueueSummary {
            crate::analysis::events::summary(&lock(&self.db)).unwrap()
        }

        /// The Queue Item ids of these Tracks' newest items.
        fn item(&self, track: &str) -> i64 {
            lock(&self.db)
                .query_row(
                    "SELECT id FROM sb_analysis_queue WHERE track_id = ?1 ORDER BY id DESC",
                    [track],
                    |r| r.get(0),
                )
                .unwrap()
        }

        /// Pending Tracks in queue order.
        fn queued(&self) -> Vec<String> {
            let (_, items) =
                local_db::analysis_items(&lock(&self.db), local_db::QueueFilter::Queued, 0, 100)
                    .unwrap();
            items.into_iter().map(|i| i.track_id).collect()
        }

        /// Turns exactly these Engines and these pairs on.
        fn with_pairs(&self, engines: &[&str], pairs: &[(&str, Aspect)]) {
            let settings = self.queue.settings().unwrap();
            self.queue
                .set_settings(AnalysisSettings {
                    engines: engines.iter().map(|e| (*e).into()).collect(),
                    pairs: pairs.iter().map(|(e, a)| AspectPair::new(e, *a)).collect(),
                    ..settings
                })
                .unwrap();
        }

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

        /// This Track's Phase Timings in the order written, as (run id,
        /// phase, engine, aspects JSON).
        fn timings(&self, track: &str) -> Vec<(i64, String, Option<String>, Option<String>)> {
            lock(&self.db)
                .prepare(
                    "SELECT run_id, phase, engine, aspects FROM sb_analysis_phase_timing
                     WHERE track_id = ?1 ORDER BY id",
                )
                .unwrap()
                .query_map([track], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        }

        /// The phases of this Track's Phase Timings, in the order written.
        fn timing_phases(&self, track: &str) -> Vec<String> {
            self.timings(track).into_iter().map(|t| t.1).collect()
        }

        /// This Track's distinct history run ids, oldest first.
        fn run_ids(&self, track: &str) -> Vec<i64> {
            lock(&self.db)
                .prepare(
                    "SELECT DISTINCT run_id FROM sb_analysis_history
                     WHERE track_id = ?1 ORDER BY run_id",
                )
                .unwrap()
                .query_map([track], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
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
                row("syncbox", "bitrate", "320.0", "v1"),
                row("syncbox", "fingerprint", "fp", "v1"),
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
    fn a_done_run_writes_phase_timings() {
        let s = setup(&["t1"], FakeSpawner::new(ran));
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        let run_ids = s.run_ids("t1");
        assert_eq!(run_ids.len(), 1, "one run id for both history rows");
        let run_id = run_ids[0];
        let t = |phase: &str, engine: Option<&str>, aspects: Option<&str>| {
            (
                run_id,
                phase.to_owned(),
                engine.map(Into::into),
                aspects.map(Into::into),
            )
        };
        assert_eq!(
            s.timings("t1"),
            [
                t("checking", None, None),
                t("decoding", None, None),
                t("analysing", Some("syncbox"), Some(r#"["bitrate"]"#)),
                t("analysing", Some("syncbox"), Some(r#"["fingerprint"]"#)),
                t("analysing", Some("fake"), Some(r#"["bpm"]"#)),
                t("saving", None, None),
            ]
        );
        assert_eq!(
            s.count(
                "SELECT COUNT(*) FROM sb_analysis_phase_timing
                 WHERE (phase = 'decoding' AND ms = 10)
                    OR (phase = 'analysing' AND engine = 'syncbox' AND engine_version = 'v1'
                        AND aspects = '[\"bitrate\"]' AND ms = 15)"
            ),
            2
        );
        assert_eq!(
            s.count("SELECT COUNT(*) FROM sb_analysis_history WHERE audio_sec = 2.5"),
            2
        );
    }

    #[test]
    fn a_run_without_pcm_has_no_decoding_timing() {
        let s = setup(&["t1"], FakeSpawner::new(ran_without_pcm));
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!(
            s.timing_phases("t1"),
            ["checking", "analysing", "analysing", "analysing", "saving"]
        );
        assert_eq!(
            s.count("SELECT COUNT(*) FROM sb_analysis_history WHERE audio_sec IS NULL"),
            2
        );
    }

    #[test]
    fn a_failed_run_keeps_its_timings() {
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
        lock(&s.db)
            .execute("UPDATE rb_track SET file_path = NULL WHERE id = 't1'", [])
            .unwrap();
        s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        // Unplayable: no worker ran, so only checking.
        assert_eq!(s.timing_phases("t1"), ["checking"]);
        // A failed decode didn't finish decoding.
        assert_eq!(s.timing_phases("t2"), ["checking", "saving"]);
        assert_eq!(
            s.count("SELECT COUNT(*) FROM sb_analysis_history WHERE audio_sec IS NOT NULL"),
            0
        );
    }

    #[test]
    fn phases_are_stored_as_the_worker_reports_them() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        // Log every Phase written to the queue, in order.
        lock(&s.db)
            .execute_batch(
                "CREATE TABLE phase_log (n INTEGER PRIMARY KEY, phase TEXT, engine TEXT, aspects TEXT);
                 CREATE TRIGGER log_phase AFTER UPDATE OF phase ON sb_analysis_queue
                 BEGIN INSERT INTO phase_log (phase, engine, aspects)
                       VALUES (NEW.phase, NEW.phase_engine, NEW.phase_aspects); END;",
            )
            .unwrap();
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!(
            plan_of(&lock(&spawner.jobs)[0]),
            syncbox(&[Aspect::Bitrate, Aspect::Fingerprint]),
            "the worker is asked for each Engine's Aspects"
        );
        spawner.release();
        type Row = (Option<String>, Option<String>, Option<String>);
        let log: Vec<Row> = lock(&s.db)
            .prepare("SELECT phase, engine, aspects FROM phase_log ORDER BY n")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let p = |phase: &str, engine: Option<&str>, aspects: Option<&str>| {
            (
                Some(phase.into()),
                engine.map(Into::into),
                aspects.map(Into::into),
            )
        };
        assert_eq!(
            log,
            [
                p("decoding", None, None),
                p(
                    "analysing",
                    Some("syncbox"),
                    Some(r#"["bitrate","fingerprint"]"#)
                ),
                p("saving", None, None),
                // A finished item has no Phase.
                (None, None, None),
            ]
        );
        assert_eq!(s.status("t1"), "done");
    }

    fn plan_entry(engine: &str, aspects: &[Aspect]) -> (String, Vec<Aspect>) {
        (engine.into(), aspects.to_vec())
    }

    #[test]
    fn two_engines_with_different_aspects_in_one_item() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        {
            let mut db = lock(&s.db);
            db.execute_batch(
                "CREATE TABLE phase_log (n INTEGER PRIMARY KEY, engine TEXT, aspects TEXT);
                 CREATE TRIGGER log_phase AFTER UPDATE OF phase ON sb_analysis_queue
                 WHEN NEW.phase = 'analysing'
                 BEGIN INSERT INTO phase_log (engine, aspects)
                       VALUES (NEW.phase_engine, NEW.phase_aspects); END;
                 INSERT INTO sb_analysis_result
                     (track_id, engine, aspect, value, engine_version, analysed_at)
                     VALUES ('t1', 'fake-a', 'bpm', 1, 'v1', 1);",
            )
            .unwrap();
            let wanted = |id: &str, aspects: &[Aspect]| WantedEngine {
                id: id.into(),
                version: "v1".into(),
                aspects: aspects.to_vec(),
            };
            local_db::enqueue_analysis(
                &mut db,
                &ids(&["t1"]),
                &[
                    wanted("fake-a", &[Aspect::Bpm, Aspect::Key]),
                    wanted("fake-b", &[Aspect::Bpm]),
                ],
                false,
                1,
            )
            .unwrap();
        }
        s.queue.pump();
        // fake-a already has a current BPM; fake-b still computes it.
        assert_eq!(
            job_aspects(&spawner),
            [(
                "t1".into(),
                vec![
                    plan_entry("fake-a", &[Aspect::Key]),
                    plan_entry("fake-b", &[Aspect::Bpm]),
                ]
            )]
        );
        spawner.release();
        let log: Vec<(String, String)> = lock(&s.db)
            .prepare("SELECT engine, aspects FROM phase_log ORDER BY n")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            log,
            [
                ("fake-a".into(), r#"["key"]"#.into()),
                ("fake-b".into(), r#"["bpm"]"#.into()),
            ]
        );
    }

    /// The plan of a Queue Item stored in the old shape.
    fn old_plan(engines: Option<&[&str]>, aspects: Option<&[Aspect]>) -> Plan {
        let item = ClaimedItem {
            item_id: 1,
            track_id: "t1".into(),
            file_path: None,
            engine_aspects: None,
            engines: engines.map(|e| e.iter().map(|s| (*s).to_owned()).collect()),
            aspects: aspects.map(<[Aspect]>::to_vec),
        };
        plan(&item)
            .into_iter()
            .map(|e| (e.engine, e.aspects))
            .collect()
    }

    #[test]
    fn plan_reads_the_old_shape_as_every_engine_with_its_listed_aspects() {
        assert_eq!(
            old_plan(
                Some(&["syncbox", "essentia"]),
                Some(&[Aspect::Bpm, Aspect::Bitrate])
            ),
            [
                plan_entry("syncbox", &[Aspect::Bitrate]),
                plan_entry("essentia", &[Aspect::Bpm]),
            ]
        );
        // An Engine supporting none of the listed Aspects doesn't run.
        assert_eq!(
            old_plan(Some(&["syncbox", "essentia"]), Some(&[Aspect::Bitrate])),
            [plan_entry("syncbox", &[Aspect::Bitrate])]
        );
        // Neither stored: every Engine, every Aspect it supports.
        let every: Plan = engines()
            .iter()
            .map(|e| plan_entry(e.id(), e.aspects()))
            .collect();
        assert_eq!(old_plan(None, None), every);
        // An unknown Engine keeps every listed Aspect, so the worker still
        // reports it.
        assert_eq!(
            old_plan(Some(&["nope"]), Some(&[Aspect::Bpm, Aspect::Key])),
            [plan_entry("nope", &[Aspect::Bpm, Aspect::Key])]
        );
    }

    #[test]
    fn plan_prefers_the_stored_plan() {
        let item = ClaimedItem {
            item_id: 1,
            track_id: "t1".into(),
            file_path: None,
            engine_aspects: Some(vec![EngineAspects {
                engine: "essentia".into(),
                aspects: vec![Aspect::Genre],
            }]),
            engines: Some(vec!["syncbox".into()]),
            aspects: Some(vec![Aspect::Bitrate]),
        };
        assert_eq!(
            plan(&item),
            [EngineAspects {
                engine: "essentia".into(),
                aspects: vec![Aspect::Genre],
            }]
        );
    }

    #[test]
    fn old_shape_items_run_as_before() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2", "t3"], spawner.clone());
        s.set_parallelism(3);
        lock(&s.db)
            .execute_batch(
                r#"INSERT INTO sb_analysis_queue (track_id, status, queued_at, engines, aspects)
                     VALUES ('t1', 'pending', 1, '["syncbox","essentia"]', '["bpm","bitrate"]'),
                            ('t2', 'pending', 1, NULL, NULL),
                            ('t3', 'pending', 1, '["nope"]', '["key"]');"#,
            )
            .unwrap();
        s.queue.pump();
        let every: Plan = engines()
            .iter()
            .map(|e| plan_entry(e.id(), e.aspects()))
            .collect();
        assert_eq!(
            job_aspects(&spawner),
            [
                (
                    "t1".into(),
                    vec![
                        plan_entry("syncbox", &[Aspect::Bitrate]),
                        plan_entry("essentia", &[Aspect::Bpm]),
                    ]
                ),
                ("t2".into(), every),
                ("t3".into(), vec![plan_entry("nope", &[Aspect::Key])]),
            ]
        );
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
                 WHERE engine = 'syncbox' AND analyse_ms = 20"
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
                audio_sec,
            } = ran(job)
            else {
                unreachable!()
            };
            runs[1].result = Err("boom".into());
            Outcome::Ran {
                decode_ms,
                runs,
                total_ms,
                audio_sec,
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
        // A failed run keeps every Phase Timing it completed.
        assert_eq!(
            s.timing_phases("t1"),
            [
                "checking",
                "decoding",
                "analysing",
                "analysing",
                "analysing",
                "saving"
            ]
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
    fn a_restart_comes_back_paused_with_running_items_requeued() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        lock(&s.db)
            .execute_batch(
                "INSERT INTO sb_analysis_queue (track_id, status, queued_at, started_at, position)
                 VALUES ('t1', 'running', 1, 2, 1), ('t2', 'pending', 1, NULL, 2)",
            )
            .unwrap();
        s.queue.restore().unwrap();
        assert!(spawner.job_tracks().is_empty(), "nothing starts");
        assert_eq!(
            (s.status("t1"), s.status("t2")),
            ("pending".into(), "pending".into())
        );
        assert_eq!(s.summary().state, "paused");

        s.queue.control(QueueAction::Resume).unwrap();
        assert_eq!(spawner.job_tracks(), ["t1", "t2"], "in queue order");
        assert_eq!(s.summary().state, "running");
    }

    #[test]
    fn a_restart_with_nothing_queued_is_not_paused() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.queue.control(QueueAction::Pause).unwrap();
        s.queue.restore().unwrap();
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!(spawner.job_tracks(), ["t1"]);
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
        s.with_pairs(&["syncbox"], &[("syncbox", Aspect::Fingerprint)]);
        s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        s.with_pairs(&["syncbox"], &[("syncbox", Aspect::Bitrate)]);
        s.queue.enqueue(&ids(&["t3"]), false).unwrap();
        spawner.release();
        spawner.release();
        assert_eq!(
            job_aspects(&spawner),
            [
                ("t1".into(), syncbox(&[Aspect::Fingerprint])),
                ("t2".into(), syncbox(&[Aspect::Fingerprint])),
                ("t3".into(), syncbox(&[Aspect::Bitrate])),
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

    /// Stores a syncbox result for this Track, as if an earlier run had
    /// made it.
    fn store_result(s: &Setup, track: &str, aspect: &str, version: &str) {
        store_engine_result(s, "syncbox", track, aspect, version);
    }

    /// Stores this Engine's result for this Track, as if an earlier run had
    /// made it.
    fn store_engine_result(s: &Setup, engine: &str, track: &str, aspect: &str, version: &str) {
        lock(&s.db)
            .execute(
                "INSERT INTO sb_analysis_result
                 (track_id, engine, aspect, value, engine_version, analysed_at)
                 VALUES (?1, ?2, ?3, 1, ?4, 1)",
                [track, engine, aspect, version],
            )
            .unwrap();
    }

    /// Each Engine of a job and the Aspects it asks that Engine for.
    type Plan = Vec<(String, Vec<Aspect>)>;

    fn plan_of(job: &Job) -> Plan {
        job.engines
            .iter()
            .map(|e| (e.engine.clone(), e.aspects.clone()))
            .collect()
    }

    /// A plan of this Engine alone, with these Aspects.
    fn only(engine: &str, aspects: &[Aspect]) -> Plan {
        vec![(engine.into(), aspects.to_vec())]
    }

    /// A plan of syncbox alone, with these Aspects.
    fn syncbox(aspects: &[Aspect]) -> Plan {
        only("syncbox", aspects)
    }

    /// What each started job asked for, by Track.
    fn job_aspects(spawner: &FakeSpawner) -> Vec<(String, Plan)> {
        lock(&spawner.jobs)
            .iter()
            .map(|j| (j.track_id.clone(), plan_of(j)))
            .collect()
    }

    /// This Engine's current version.
    fn current_version(engine: &str) -> &'static str {
        super::super::engine::engine(engine).unwrap().version()
    }

    fn syncbox_version() -> &'static str {
        current_version("syncbox")
    }

    #[test]
    fn results_stored_at_the_current_engine_version_are_skipped() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["done", "half", "old", "new"], spawner.clone());
        s.set_parallelism(4);
        store_result(&s, "done", "bitrate", syncbox_version());
        store_result(&s, "done", "fingerprint", syncbox_version());
        store_result(&s, "half", "bitrate", syncbox_version());
        store_result(&s, "old", "bitrate", "0.1.0");
        store_result(&s, "old", "fingerprint", "0.1.0");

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
                ("half".into(), syncbox(&[Aspect::Fingerprint])),
                (
                    "old".into(),
                    syncbox(&[Aspect::Bitrate, Aspect::Fingerprint])
                ),
                (
                    "new".into(),
                    syncbox(&[Aspect::Bitrate, Aspect::Fingerprint])
                ),
            ]
        );
        assert_eq!(
            s.count("SELECT COUNT(*) FROM sb_analysis_queue WHERE track_id = 'done'"),
            0,
            "a skipped Track gets no Queue Item"
        );
    }

    #[test]
    fn a_track_missing_only_its_fingerprint_is_queued_for_syncbox_alone() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.with_pairs(
            &["syncbox", "essentia"],
            &[
                ("syncbox", Aspect::Fingerprint),
                ("essentia", Aspect::Bpm),
                ("essentia", Aspect::Key),
            ],
        );
        let essentia = current_version("essentia");
        store_engine_result(&s, "essentia", "t1", "bpm", essentia);
        store_engine_result(&s, "essentia", "t1", "key", essentia);
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!(
            job_aspects(&spawner),
            [(
                "t1".into(),
                vec![plan_entry("syncbox", &[Aspect::Fingerprint])]
            )]
        );
    }

    #[test]
    fn only_enabled_aspects_count_when_skipping() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.with_pairs(&["syncbox"], &[("syncbox", Aspect::Bitrate)]);
        store_result(&s, "t1", "bitrate", syncbox_version());
        let enqueued = s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!((enqueued.queued, enqueued.skipped), (0, 1));
        assert!(spawner.job_tracks().is_empty());
    }

    /// Every essentia Aspect but genre, plus syncbox's bitrate.
    const ESSENTIA_BUT_GENRE: [(&str, Aspect); 4] = [
        ("syncbox", Aspect::Bitrate),
        ("essentia", Aspect::Bpm),
        ("essentia", Aspect::Key),
        ("essentia", Aspect::Energy),
    ];
    const ESSENTIA_OTHER_ASPECTS: [Aspect; 3] = [Aspect::Bpm, Aspect::Key, Aspect::Energy];

    /// What [`ESSENTIA_BUT_GENRE`] plans: essentia only where its model is
    /// present.
    fn essentia_but_genre_plan() -> Plan {
        let mut expected = only("syncbox", &[Aspect::Bitrate]);
        if essentia_available() {
            expected.push(("essentia".into(), ESSENTIA_OTHER_ASPECTS.to_vec()));
        }
        expected
    }

    fn essentia_available() -> bool {
        super::super::engine::engine("essentia")
            .unwrap()
            .unavailable()
            .is_none()
    }

    #[test]
    fn wanted_follows_each_engines_own_pairs() {
        let settings = AnalysisSettings {
            engines: vec!["syncbox".into(), "essentia".into()],
            pairs: ESSENTIA_BUT_GENRE
                .iter()
                .map(|(e, a)| AspectPair::new(e, *a))
                .collect(),
            parallelism: 1,
        };
        let plan: Plan = wanted(&settings)
            .into_iter()
            .map(|w| (w.id, w.aspects))
            .collect();
        assert_eq!(plan, essentia_but_genre_plan());

        // syncbox turned off is left out whatever its pairs.
        let off = AnalysisSettings {
            engines: vec!["essentia".into()],
            ..settings.clone()
        };
        let plan: Vec<String> = wanted(&off).into_iter().map(|w| w.id).collect();
        let essentia_only: Vec<String> = if essentia_available() {
            vec!["essentia".into()]
        } else {
            vec![]
        };
        assert_eq!(plan, essentia_only);

        // syncbox is on but has no pair turned on, so it's left out.
        let no_pair = AnalysisSettings {
            pairs: settings
                .pairs
                .into_iter()
                .filter(|p| p.engine != "syncbox")
                .collect(),
            ..settings
        };
        let plan: Vec<String> = wanted(&no_pair).into_iter().map(|w| w.id).collect();
        assert_eq!(plan, essentia_only);
    }

    #[test]
    fn turning_off_one_engines_aspect_leaves_its_others_running() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.with_pairs(&["syncbox", "essentia"], &ESSENTIA_BUT_GENRE);
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert_eq!(
            job_aspects(&spawner),
            [("t1".into(), essentia_but_genre_plan())]
        );
    }

    #[test]
    fn turning_a_pair_back_on_queues_only_tracks_without_its_result() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        s.set_parallelism(2);
        store_result(&s, "t1", "fingerprint", syncbox_version());
        store_result(&s, "t2", "bitrate", syncbox_version());
        store_result(&s, "t2", "fingerprint", syncbox_version());

        // Bitrate off: both Tracks have their fingerprint, so nothing is
        // queued.
        s.with_pairs(&["syncbox"], &[("syncbox", Aspect::Fingerprint)]);
        let enqueued = s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        assert_eq!((enqueued.queued, enqueued.skipped), (0, 2));
        // Turning a pair off keeps its stored results.
        assert_eq!(
            s.count("SELECT COUNT(*) FROM sb_analysis_result WHERE aspect = 'bitrate'"),
            1
        );

        // Bitrate back on: only t1 lacks a current bitrate.
        s.with_pairs(
            &["syncbox"],
            &[
                ("syncbox", Aspect::Bitrate),
                ("syncbox", Aspect::Fingerprint),
            ],
        );
        let enqueued = s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        assert_eq!((enqueued.queued, enqueued.skipped), (1, 1));
        assert_eq!(
            job_aspects(&spawner),
            [("t1".into(), syncbox(&[Aspect::Bitrate]))]
        );
    }

    #[test]
    fn force_queues_everything_despite_stored_results() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        for t in ["t1", "t2"] {
            store_result(&s, t, "bitrate", syncbox_version());
            store_result(&s, t, "fingerprint", syncbox_version());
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
                (
                    "t1".into(),
                    syncbox(&[Aspect::Bitrate, Aspect::Fingerprint])
                ),
                (
                    "t2".into(),
                    syncbox(&[Aspect::Bitrate, Aspect::Fingerprint])
                ),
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
            store_result(&s, &t, "bitrate", syncbox_version());
            store_result(&s, &t, "fingerprint", syncbox_version());
        }
        let start = std::time::Instant::now();
        let enqueued = s.queue.store(&tracks(10_000), false).unwrap();
        let took = start.elapsed();
        assert_eq!((enqueued.queued, enqueued.skipped), (5_000, 5_000));
        assert!(took.as_millis() < 1_000, "took {took:?}");
        assert!(spawner.job_tracks().is_empty(), "storing starts nothing");
    }
    // ── Queue controls ──────────────────────────────────────────────────────

    fn count_rows(s: &Setup, table: &str, track: &str) -> i64 {
        s.count(&format!(
            "SELECT COUNT(*) FROM {table} WHERE track_id = '{track}'"
        ))
    }

    #[test]
    fn pause_lets_running_items_finish_and_starts_nothing_new() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(4, spawner.clone());
        s.queue.enqueue(&tracks(4), false).unwrap();
        lock(&s.changes).clear();
        s.queue.control(QueueAction::Pause).unwrap();
        assert_eq!(*lock(&s.changes), [QueueChange::Summary]);
        assert_eq!(s.summary().state, "paused");

        spawner.release();
        spawner.release();
        assert_eq!(
            (s.status("t1"), s.status("t2")),
            ("done".into(), "done".into())
        );
        assert_eq!(spawner.job_tracks(), ["t1", "t2"], "nothing new started");
        assert_eq!(s.queued(), ["t3", "t4"]);

        s.queue.control(QueueAction::Resume).unwrap();
        assert_eq!(spawner.job_tracks(), tracks(4), "carries on in queue order");
        assert_eq!(s.summary().state, "running");
    }

    #[test]
    fn a_pause_on_an_idle_queue_is_lifted_by_new_items() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        s.queue.control(QueueAction::Pause).unwrap();
        s.queue.enqueue(&ids(&["t2"]), false).unwrap();
        spawner.release();
        assert_eq!(spawner.job_tracks(), ["t1"], "the pause holds t2");

        s.queue.control(QueueAction::ClearQueue).unwrap();
        assert_eq!(s.summary().state, "idle");
        s.queue.enqueue(&ids(&["t2"]), false).unwrap();
        assert_eq!(spawner.job_tracks(), ["t1", "t2"]);
    }

    #[test]
    fn stop_cancels_queued_items_and_running_ones_save() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(4, spawner.clone());
        s.queue.enqueue(&tracks(4), false).unwrap();
        assert_eq!(s.queue.control(QueueAction::Stop).unwrap(), 2);
        assert_eq!(
            (s.status("t3"), s.status("t4")),
            ("canceled".into(), "canceled".into())
        );
        assert_eq!(s.running(), 2, "running items carry on");

        spawner.release();
        spawner.release();
        assert_eq!(
            (s.status("t1"), s.status("t2")),
            ("done".into(), "done".into())
        );
        assert_eq!(count_rows(&s, "sb_analysis_result", "t1"), 3);
        assert_eq!(spawner.job_tracks(), ["t1", "t2"]);
        assert_eq!(s.summary().state, "idle");
        assert_eq!(s.summary().canceled, 2);
    }

    #[test]
    fn kill_terminates_every_worker_and_writes_nothing() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(4, spawner.clone());
        s.queue.enqueue(&tracks(4), false).unwrap();
        let (t1, t2) = (s.item("t1"), s.item("t2"));
        lock(&s.events).clear();

        assert_eq!(s.queue.control(QueueAction::Kill).unwrap(), 4);
        let mut kills = lock(&spawner.kills).clone();
        kills.sort_unstable();
        assert_eq!(
            kills,
            [t1, t2],
            "the spawner was asked to kill both workers"
        );
        assert_eq!(spawner.running(), 0);
        assert_eq!(
            (s.status("t1"), s.status("t2")),
            ("killed".into(), "killed".into())
        );
        assert_eq!(
            (s.status("t3"), s.status("t4")),
            ("canceled".into(), "canceled".into())
        );
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_result"), 0);
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_history"), 0);
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_phase_timing"), 0);
        assert!(lock(&s.events).is_empty(), "no result to show");
        assert_eq!(spawner.job_tracks(), ["t1", "t2"], "nothing else started");
        let summary = s.summary();
        assert_eq!(
            (summary.killed, summary.canceled, summary.state),
            (2, 2, "idle")
        );
    }

    #[test]
    fn killing_one_item_frees_its_slot() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(3, spawner.clone());
        s.queue.enqueue(&tracks(3), false).unwrap();
        let t1 = s.item("t1");
        assert_eq!(
            s.queue
                .control(QueueAction::KillItem { item_id: t1 })
                .unwrap(),
            1
        );
        assert_eq!(*lock(&spawner.kills), [t1]);
        assert_eq!(s.status("t1"), "killed");
        assert_eq!(count_rows(&s, "sb_analysis_history", "t1"), 0);
        assert_eq!(s.status("t2"), "running", "the other item carries on");
        assert_eq!(
            spawner.job_tracks(),
            ["t1", "t2", "t3"],
            "t3 takes the slot"
        );

        // Only a running item can be killed.
        spawner.release();
        assert_eq!(
            s.queue
                .control(QueueAction::KillItem {
                    item_id: s.item("t2")
                })
                .unwrap(),
            0
        );
        assert_eq!(s.status("t2"), "done");
        assert_eq!(s.status("t3"), "running");
    }

    #[test]
    fn a_killed_worker_that_finished_anyway_writes_nothing() {
        // The kill lands as the worker is sending its result: the result is
        // dropped, so killing always means nothing written.
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        let t1 = s.item("t1");
        lock(&s.queue.killing).insert(t1);
        spawner.release();
        assert_eq!(s.status("t1"), "killed");
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_result"), 0);
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_phase_timing"), 0);
        assert!(lock(&s.queue.killing).is_empty());
    }

    #[test]
    fn remove_takes_out_only_queued_items() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(4, spawner.clone());
        s.queue.enqueue(&tracks(4), false).unwrap();
        let remove = |t: &str| {
            s.queue
                .control(QueueAction::RemoveItem { item_id: s.item(t) })
                .unwrap()
        };
        assert_eq!(remove("t3"), 1);
        assert_eq!(remove("t1"), 0, "t1 is running");
        assert_eq!(s.queued(), ["t4"]);
        spawner.release();
        assert_eq!(spawner.job_tracks(), ["t1", "t2", "t4"]);
    }

    #[test]
    fn reordering_changes_what_starts_next() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(5, spawner.clone());
        s.set_parallelism(1);
        s.queue.enqueue(&tracks(5), false).unwrap();
        let mv = |t: &str, to| {
            s.queue
                .control(QueueAction::MoveItem {
                    item_id: s.item(t),
                    to,
                })
                .unwrap()
        };
        assert_eq!(mv("t5", QueueMove::Front), 1);
        assert_eq!(mv("t2", QueueMove::Down), 1);
        assert_eq!(mv("t4", QueueMove::Up), 1);
        assert_eq!(s.queued(), ["t5", "t3", "t4", "t2"]);
        assert_eq!(mv("t1", QueueMove::Front), 0, "a running item doesn't move");
        while spawner.running() > 0 {
            spawner.release();
        }
        assert_eq!(spawner.job_tracks(), ["t1", "t5", "t3", "t4", "t2"]);
    }

    #[test]
    fn clear_finished_and_clear_queue() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(6, spawner.clone());
        s.set_parallelism(1);
        s.queue.enqueue(&tracks(6), false).unwrap();
        spawner.release();
        s.queue
            .control(QueueAction::KillItem {
                item_id: s.item("t2"),
            })
            .unwrap();
        s.queue
            .control(QueueAction::RemoveItem {
                item_id: s.item("t6"),
            })
            .unwrap();
        // t1 done, t2 killed, t3 running, t4 and t5 queued.
        assert_eq!(s.queue.control(QueueAction::ClearFinished).unwrap(), 2);
        assert_eq!(s.queue.control(QueueAction::ClearQueue).unwrap(), 2);
        let left: Vec<(String, String)> = lock(&s.db)
            .prepare("SELECT track_id, status FROM sb_analysis_queue")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(left, [("t3".into(), "running".into())]);
        assert_eq!(
            count_rows(&s, "sb_analysis_history", "t1"),
            2,
            "history outlives the queue"
        );
        assert_eq!(
            count_rows(&s, "sb_analysis_phase_timing", "t1"),
            6,
            "so do Phase Timings"
        );
    }

    #[test]
    fn retry_failed_runs_failed_items_again() {
        fn fail_t2(job: &Job) -> Outcome {
            if job.track_id == "t2" {
                crate::analysis::subprocess::worker_failed("boom")
            } else {
                ran(job)
            }
        }
        let s = setup(&["t1", "t2"], FakeSpawner::new(fail_t2));
        s.queue.enqueue(&ids(&["t1", "t2"]), false).unwrap();
        assert_eq!(s.status("t2"), "failed");
        let failed = s.item("t2");
        assert_eq!(s.queue.control(QueueAction::RetryFailed).unwrap(), 1);
        // It fails again (the fake always fails t2), as the same item.
        assert_eq!(s.item("t2"), failed);
        assert_eq!(s.status("t2"), "failed");
        assert_eq!(count_rows(&s, "sb_analysis_history", "t2"), 2);
        // Each run of the same item gets its own run id.
        let run_ids = s.run_ids("t2");
        assert_eq!(run_ids.len(), 2, "{run_ids:?}");
        let timing_runs: Vec<i64> = s.timings("t2").into_iter().map(|t| t.0).collect();
        assert_eq!(
            timing_runs,
            [run_ids[0], run_ids[0], run_ids[1], run_ids[1]],
            "checking and saving for each run"
        );
        assert_eq!(s.status("t1"), "done", "done items stay done");
    }

    #[test]
    fn retry_failed_lifts_a_pause_on_an_idle_queue() {
        let s = setup(
            &["t1"],
            FakeSpawner::new(|_| crate::analysis::subprocess::worker_failed("boom")),
        );
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        s.queue.control(QueueAction::Pause).unwrap();
        s.queue.control(QueueAction::RetryFailed).unwrap();
        assert_eq!(
            count_rows(&s, "sb_analysis_history", "t1"),
            2,
            "it ran again"
        );
    }

    #[test]
    fn queue_actions_parse_from_the_ui() {
        let parse = |json: &str| serde_json::from_str::<QueueAction>(json).unwrap();
        assert_eq!(parse(r#"{"kind":"pause"}"#), QueueAction::Pause);
        assert_eq!(parse(r#"{"kind":"retryFailed"}"#), QueueAction::RetryFailed);
        assert_eq!(
            parse(r#"{"kind":"moveItem","itemId":3,"to":"front"}"#),
            QueueAction::MoveItem {
                item_id: 3,
                to: QueueMove::Front
            }
        );
        assert_eq!(
            parse(r#"{"kind":"killItem","itemId":7}"#),
            QueueAction::KillItem { item_id: 7 }
        );
    }

    // ── Clear Local DB ───────────────────────────────────────────────────────

    /// What the app does for a Clear Local DB, then the Sync after it.
    fn clear_and_resync(s: &Setup, tracks: &[&str]) {
        s.queue.abandon();
        local_db::clear_local_db(&mut lock(&s.db)).unwrap();
        s.queue.resume_after_clear();
        resync(&mut lock(&s.db), tracks);
    }

    #[test]
    fn abandon_kills_every_running_worker_and_writes_nothing() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(3, spawner.clone());
        s.queue.enqueue(&tracks(3), false).unwrap();
        let (t1, t2) = (s.item("t1"), s.item("t2"));
        lock(&s.changes).clear();

        s.queue.abandon();

        let mut kills = lock(&spawner.kills).clone();
        kills.sort_unstable();
        assert_eq!(kills, [t1, t2]);
        assert_eq!(spawner.running(), 0);
        // The killed workers' outcomes were dropped, not written.
        assert_eq!(
            (s.status("t1"), s.status("t2")),
            ("running".into(), "running".into())
        );
        assert!(lock(&s.changes).is_empty(), "nothing reported");
        assert!(lock(&s.queue.running).is_empty(), "no slot is held");
        assert_eq!(spawner.job_tracks(), ["t1", "t2"], "t3 isn't started");
    }

    #[test]
    fn nothing_is_claimed_until_the_clear_is_over() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.queue.abandon();
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert!(spawner.job_tracks().is_empty());
        assert_eq!(s.status("t1"), "pending");
    }

    #[test]
    fn a_late_analysis_worker_writes_nothing_after_a_clear() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        // A worker the kill doesn't reach in time: it still reports.
        let (job, on_phase, done) = lock(&spawner.held).remove(0);

        clear_and_resync(&s, &["t1"]);
        lock(&s.changes).clear();
        spawner.run(&job, on_phase, done);

        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_result"), 0);
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_history"), 0);
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_phase_timing"), 0);
        assert_eq!(s.count("SELECT COUNT(*) FROM sb_analysis_queue"), 0);
        assert!(lock(&s.events).is_empty(), "no ItemFinished");
        assert!(lock(&s.changes).is_empty(), "no queue change");
    }

    #[test]
    fn a_worker_claimed_as_the_clear_began_is_not_started() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        // Claimed by a pump that the clear then overtakes.
        s.queue.store(&ids(&["t1"]), false).unwrap();
        let epoch = s.queue.epoch.load(Ordering::Acquire);
        let item = local_db::claim_next_analysis(&mut lock(&s.db), 1)
            .unwrap()
            .unwrap();
        s.queue.abandon();
        s.queue.start(epoch, item, "E:/Music/t1.mp3".into(), 0);
        assert!(spawner.job_tracks().is_empty());
    }

    #[test]
    fn analysis_works_normally_after_a_clear() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        let old = s.item("t1");
        clear_and_resync(&s, &["t1"]);

        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        assert!(s.item("t1") > old, "Queue Item ids aren't reused");
        assert_eq!(spawner.job_tracks(), ["t1", "t1"]);
        spawner.release();
        assert_eq!(s.status("t1"), "done");
        assert_eq!(count_rows(&s, "sb_analysis_result", "t1"), 3);
        assert_eq!(lock(&s.events).len(), 1);
    }

    #[test]
    fn resuming_after_a_clear_refreshes_the_whole_queue() {
        let s = setup(&["t1"], FakeSpawner::holding());
        s.queue.abandon();
        lock(&s.changes).clear();
        s.queue.resume_after_clear();
        assert_eq!(*lock(&s.changes), [QueueChange::All]);
    }

    #[test]
    fn a_failed_clear_requeues_the_killed_items_paused() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1"], spawner.clone());
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        s.queue.abandon();
        s.queue.recover_after_failed_clear();
        assert_eq!(s.status("t1"), "pending");
        assert_eq!(s.summary().state, "paused");
        assert_eq!(spawner.job_tracks(), ["t1"], "nothing restarted");
    }

    // ── Item-ended listener ──────────────────────────────────────────────────

    #[test]
    fn the_item_ended_listener_hears_each_ending_with_no_queue_lock_held() {
        let spawner = FakeSpawner::holding();
        let s = setup_n(6, spawner.clone());
        // For each call, whether every queue lock was free.
        let calls: Arc<Mutex<Vec<bool>>> = Arc::default();
        {
            let calls = calls.clone();
            let queue = Arc::downgrade(&s.queue);
            let db = s.db.clone();
            s.queue.on_item_ended(move || {
                let q = queue.upgrade().unwrap();
                let free = q.running.try_lock().is_ok()
                    && q.killing.try_lock().is_ok()
                    && db.try_lock().is_ok();
                lock(&calls).push(free);
            });
        }
        let heard = || {
            let calls = lock(&calls);
            assert!(calls.iter().all(|free| *free), "a queue lock was held");
            calls.len()
        };
        // t1 and t2 run.
        s.queue.enqueue(&tracks(6), false).unwrap();
        assert_eq!(heard(), 0);
        spawner.release();
        assert_eq!((s.status("t1").as_str(), heard()), ("done", 1));
        let t2 = s.item("t2");
        s.queue
            .control(QueueAction::KillItem { item_id: t2 })
            .unwrap();
        assert_eq!((s.status("t2").as_str(), heard()), ("killed", 2));
        s.queue
            .control(QueueAction::RemoveItem {
                item_id: s.item("t5"),
            })
            .unwrap();
        assert_eq!(heard(), 3, "removed");
        s.queue.control(QueueAction::Stop).unwrap();
        assert_eq!((s.status("t6").as_str(), heard()), ("canceled", 4));
        spawner.release();
        spawner.release();
        assert_eq!(heard(), 6);
        // Failed without a worker: the file can't be reached.
        s.online.store(false, Ordering::Relaxed);
        s.queue.enqueue(&ids(&["t1"]), true).unwrap();
        assert_eq!((s.status("t1").as_str(), heard()), ("failed", 7));
        // Canceling items by id.
        // Stored without starting, so it is still pending.
        s.queue.store(&ids(&["t2"]), true).unwrap();
        assert_eq!(s.queue.cancel_items(&[s.item("t2")]).unwrap(), 1);
        assert_eq!((s.status("t2").as_str(), heard()), ("canceled", 8));
    }

    #[test]
    fn fingerprinting_queues_only_the_syncbox_fingerprint_and_leaves_settings_alone() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        s.with_pairs(&[], &[]);
        let before = s.queue.settings().unwrap();
        s.queue.enqueue(&ids(&["t2"]), false).unwrap_err();
        let items = s.queue.fingerprint(&ids(&["t1", "t1"]), &[]).unwrap();
        assert_eq!(items.len(), 1);
        assert!(items[0].is_new);
        assert_eq!(items[0].item_id, s.item("t1"));
        assert_eq!(
            job_aspects(&spawner),
            [("t1".into(), syncbox(&[Aspect::Fingerprint]))]
        );
        assert_eq!(s.queue.settings().unwrap(), before);
        // Already running: the same item comes back.
        let again = s.queue.fingerprint(&ids(&["t1"]), &[]).unwrap();
        assert_eq!(
            (again[0].item_id, again[0].is_new),
            (items[0].item_id, false)
        );
    }

    #[test]
    fn fingerprints_go_first_after_those_already_ahead() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["u1", "u2", "u3", "t1", "t2", "t3", "t4"], spawner.clone());
        s.set_parallelism(1);
        s.queue
            .enqueue(&ids(&["u1", "u2", "u3", "t2"]), false)
            .unwrap();
        assert_eq!(spawner.job_tracks(), ["u1"]);
        let first = s.queue.fingerprint(&ids(&["t3", "t1"]), &[]).unwrap();
        assert_eq!(s.queued(), ["t3", "t1", "u2", "u3", "t2"]);
        let ahead: Vec<i64> = first.iter().rev().map(|i| i.item_id).collect();
        // The ones already ahead keep their order, whatever order they are
        // given in; a user's item is moved up behind them.
        let second = s.queue.fingerprint(&ids(&["t4", "t2"]), &ahead).unwrap();
        assert_eq!(s.queued(), ["t3", "t1", "t4", "t2", "u2", "u3"]);
        assert_eq!(
            second.iter().map(|i| i.is_new).collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(s.running(), 1, "the running item carries on");
        assert!(lock(&spawner.kills).is_empty());
    }

    #[test]
    fn an_item_waits_while_its_track_runs_another() {
        let spawner = FakeSpawner::holding();
        let s = setup(&["t1", "t2"], spawner.clone());
        s.with_pairs(&["syncbox"], &[("syncbox", Aspect::Bitrate)]);
        s.set_parallelism(2);
        s.queue.enqueue(&ids(&["t1"]), false).unwrap();
        let items = s.queue.fingerprint(&ids(&["t1"]), &[]).unwrap();
        assert!(items[0].is_new, "the running item lacks the Fingerprint");
        assert_eq!(s.queued(), ["t1"]);
        s.queue.enqueue(&ids(&["t2"]), false).unwrap();
        assert_eq!(spawner.job_tracks(), ["t1", "t2"], "t2 takes the free slot");
        spawner.release();
        assert_eq!(spawner.job_tracks(), ["t1", "t2", "t1"]);
        assert_eq!(
            plan_of(&lock(&spawner.jobs)[2]),
            syncbox(&[Aspect::Fingerprint])
        );
    }
}
