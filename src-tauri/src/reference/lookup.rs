//! Running a Reference Lookup: one background thread that looks Tracks up one
//! at a time and stores how each ended. Each answer is stored at once, so a
//! run can be stopped, or SyncBox closed, and the next run carries on.
//!
//! A Track without a Fingerprint is fingerprinted first: the run asks the
//! Analysis Queue for the `syncbox` Fingerprint alone, waits for those Queue
//! Items while it looks up the Tracks that are ready, and looks each one up
//! once its Fingerprint is stored. Those items go ahead of other queued
//! work, in the order of the lookup; a Track already queued has the
//! Fingerprint added to its item, and one running without it gets a second
//! item that runs afterwards (see [`AnalysisQueue::fingerprint`]). A queue
//! the user paused stays paused, and the run's progress says so while it
//! holds Fingerprints up.
//!
//! The queue tells the lookup only that an item may have ended, or that it
//! was paused or resumed ([`AnalysisQueue::on_item_ended`]); the run reads
//! the items' statuses and the pause itself. Neither side calls the other
//! while holding its own lock.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::store::{self, Need, Outcome};
use super::{LookupError, Query, ReferenceSource, ReferenceValues, ValueSource, musicbrainz};
use crate::analysis::queue::{AnalysisQueue, QueueError, SharedDb};
use crate::library::local_db;

/// Tracks checked before letting others use the Local DB.
const CHECK_CHUNK: usize = 200;

/// How long a run waiting for Fingerprints goes without reading their Queue
/// Items, if the queue says nothing.
const FINGERPRINT_POLL: Duration = Duration::from_secs(1);

/// Why a lookup can't start or go on.
#[derive(Debug, thiserror::Error)]
pub enum ReferenceError {
    #[error("This build of SyncBox has no AcoustID application key, so it can't look Tracks up.")]
    NoAppKey,
    #[error("Add your AcoustID user key in Settings to look Tracks up.")]
    NoUserKey,
    #[error("Confirm what a Reference Lookup sends first.")]
    NotConfirmed,
    #[error("That doesn't look like an AcoustID user key.")]
    BadUserKey,
    #[error("Could not use the Local DB: {0}")]
    LocalDb(#[from] rusqlite::Error),
    #[error("{0}")]
    Queue(#[from] QueueError),
    #[error("The request was interrupted.")]
    Interrupted,
}

impl Serialize for ReferenceError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

/// What the UI needs to know before offering a lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// Why this build can't look Tracks up at all.
    pub unavailable_reason: Option<String>,
    /// Whether a user key is stored. The key itself never goes to the UI.
    pub has_user_key: bool,
    pub is_confirmed: bool,
    /// The run going on now, if any.
    pub progress: Option<Progress>,
}

/// What starting a lookup did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    /// To be looked up now.
    pub queued: usize,
    /// To be looked up once the Analysis Queue has fingerprinted them.
    pub fingerprint_first: usize,
    /// Already waiting in the current run.
    pub already: usize,
    /// Left out: looked up before, with an answer.
    pub answered: usize,
}

/// What rejecting matches did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rejected {
    pub rejected: usize,
    /// Left alone: they had no match to reject.
    pub skipped: usize,
}

/// How far the current run is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub done: usize,
    /// Includes those waiting for a Fingerprint.
    pub left: usize,
    /// Tracks waiting for the Analysis Queue to fingerprint them.
    pub fingerprinting: usize,
    /// Set while waiting to try a Track again.
    pub waiting: Option<Waiting>,
    /// The user stopped it, and the last request is still ending.
    pub is_stopping: bool,
    /// The Analysis Queue is paused while Tracks wait for their
    /// Fingerprint, so they wait until it is resumed.
    pub queue_paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    pub reason: String,
    /// The whole wait, not what is left of it.
    pub seconds: u64,
}

/// How a run went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub matched: usize,
    pub no_match: usize,
    pub failed: usize,
    /// Matches that got a BPM or key from AcousticBrainz.
    pub with_values: usize,
    /// Matches AcousticBrainz publishes nothing for.
    pub without_values: usize,
    /// Matches whose values couldn't be fetched, or weren't asked for because
    /// AcousticBrainz was down; tried again next run. Never counted as
    /// failed: the match is kept.
    pub values_failed: usize,
    /// Matches that got genres from MusicBrainz.
    pub with_genres: usize,
    /// Matches MusicBrainz has no genres for.
    pub without_genres: usize,
    /// Matches whose genres couldn't be fetched, or weren't asked for because
    /// MusicBrainz was down; tried again next run. Never counted as failed:
    /// the match is kept.
    pub genres_failed: usize,
    /// Not looked up because their Fingerprint didn't arrive: its Queue Item
    /// failed, or was killed, removed or canceled. Nothing is stored for
    /// them, so the next run tries again.
    pub not_fingerprinted: usize,
    /// Not looked up because the run ended early.
    pub left: usize,
    /// The user stopped it.
    pub is_canceled: bool,
    /// The problem that ended it early.
    pub stopped: Option<String>,
}

impl Summary {
    /// Counts a match whose values this source didn't give, whether it was
    /// asked or skipped because it is down.
    fn count_failed(&mut self, source: &str) {
        if source == musicbrainz::SOURCE {
            self.genres_failed += 1;
        } else {
            self.values_failed += 1;
        }
    }
}

/// Sent to the UI as a run goes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum LookupEvent {
    /// This Track's lookup ended and is stored.
    #[serde(rename_all = "camelCase")]
    Track {
        track_id: String,
    },
    Progress {
        progress: Progress,
    },
    /// The run is over.
    Finished {
        summary: Summary,
    },
}

/// How long to wait before trying a Track again after a retryable error.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    pub first: Duration,
    /// How many waits, each twice as long as the one before.
    pub waits: u32,
}

impl Default for Backoff {
    /// 5 seconds up to 160: a bit over 5 minutes in all.
    fn default() -> Self {
        Self {
            first: Duration::from_secs(5),
            waits: 6,
        }
    }
}

impl Backoff {
    /// The wait after `failures` failures in a row, or `None` to give up.
    fn after(&self, failures: u32) -> Option<Duration> {
        (1..=self.waits)
            .contains(&failures)
            .then(|| self.first * 2u32.saturating_pow(failures - 1))
    }
}

#[derive(Default)]
struct State {
    /// Each Track, and whether to look it up again even if it has an answer.
    pending: VecDeque<(String, bool)>,
    /// The Track being looked up.
    current: Option<String>,
    /// The user rejected the current Track's match during its lookup.
    is_current_rejected: bool,
    done: usize,
    waiting: Option<Waiting>,
    is_running: bool,
    /// The user asked to stop, and the run hasn't noticed yet.
    is_stopping: bool,
    summary: Summary,
    /// Tracks waiting for a Fingerprint, by the Queue Item computing it.
    awaiting: HashMap<i64, Awaited>,
    /// The queue said an item may have ended since the run last looked.
    poked: bool,
    /// The Analysis Queue was paused when the run last looked.
    queue_paused: bool,
}

/// A Track waiting for the Analysis Queue to fingerprint it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Awaited {
    track_id: String,
    /// Look it up again even if it has an answer.
    again: bool,
    /// This run queued the item, so ending the run early cancels it. An item
    /// the user queued is only waited for.
    created: bool,
}

impl State {
    fn progress(&self) -> Progress {
        Progress {
            done: self.done,
            left: self.pending.len() + usize::from(self.current.is_some()) + self.awaiting.len(),
            fingerprinting: self.awaiting.len(),
            waiting: self.waiting.clone(),
            is_stopping: self.is_stopping,
            // A pause holds the run up only while it waits for Fingerprints.
            queue_paused: self.queue_paused && !self.awaiting.is_empty(),
        }
    }

    /// Stops waiting for every Fingerprint, counting those Tracks as left.
    /// Returns the Queue Items this run created, for the caller to cancel
    /// once it has let go of the state.
    fn take_created(&mut self) -> Vec<i64> {
        self.summary.left += self.awaiting.len();
        self.awaiting
            .drain()
            .filter(|(_, a)| a.created)
            .map(|(id, _)| id)
            .collect()
    }
}

pub struct ReferenceLookup {
    db: SharedDb,
    /// Fingerprints the Tracks that have none.
    queue: Arc<AnalysisQueue>,
    /// `None` in a build without an application key.
    source: Option<Box<dyn ReferenceSource>>,
    /// Where a match's Reference Values come from, asked in this order.
    /// Empty fetches none.
    values: Vec<Box<dyn ValueSource>>,
    backoff: Backoff,
    state: Mutex<State>,
    /// Wakes a run that is waiting to try again or for Fingerprints.
    stop: Condvar,
    /// Called with `state` locked, so events arrive in order.
    on_event: Box<dyn Fn(LookupEvent) + Send + Sync>,
    /// Bumped, with `state` locked, by [`Self::abandon`]. A run remembers the
    /// epoch it started in and touches nothing once it has changed.
    epoch: AtomicU64,
}

/// How asking a service ended.
enum Ended<T> {
    Answer(Result<T, LookupError>),
    /// The user stopped the run while this Track was waiting for a retry.
    Stopped,
}

/// What a run remembers from one Track to the next.
#[derive(Default)]
struct RunState {
    /// The last Track's lookup used up its retries.
    gave_up: bool,
    /// Value sources whose fetch used up its retries, so the rest of the run
    /// skips them and leaves their values for the next run.
    values_down: HashSet<&'static str>,
    /// The [`ReferenceLookup::epoch`] the run started in.
    epoch: u64,
}

/// A poisoned lock is safe to reuse: no update leaves the data half changed.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ReferenceLookup {
    /// Listens to `queue` for Queue Items that end, so it must be the only
    /// lookup over it.
    pub fn new(
        db: SharedDb,
        queue: Arc<AnalysisQueue>,
        source: Option<Box<dyn ReferenceSource>>,
        values: Vec<Box<dyn ValueSource>>,
        backoff: Backoff,
        on_event: impl Fn(LookupEvent) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let lookup = Arc::new(Self {
            db,
            queue: queue.clone(),
            source,
            values,
            backoff,
            state: Mutex::default(),
            stop: Condvar::new(),
            on_event: Box::new(on_event),
            epoch: AtomicU64::new(0),
        });
        // Weak, so the queue doesn't keep the lookup alive.
        let weak = Arc::downgrade(&lookup);
        queue.on_item_ended(move || {
            if let Some(lookup) = weak.upgrade() {
                lookup.poke();
            }
        });
        lookup
    }

    /// Wakes a run waiting for Fingerprints, to read its Queue Items again.
    /// The queue calls it with none of its own locks held.
    fn poke(&self) {
        let mut state = lock(&self.state);
        state.poked = true;
        self.stop.notify_all();
    }

    /// Cancels Queue Items a run created. Call with no lock held.
    fn cancel(&self, items: &[i64]) {
        if let Err(e) = self.queue.cancel_items(items) {
            log::warn!("Could not cancel the Fingerprints a lookup queued: {e}");
        }
    }

    /// The names of the value sources, as their fetches are stored.
    fn value_sources(&self) -> Vec<&'static str> {
        self.values.iter().map(|v| v.source()).collect()
    }

    pub fn status(&self) -> rusqlite::Result<Status> {
        let progress = {
            let state = lock(&self.state);
            state.is_running.then(|| state.progress())
        };
        let conn = lock(&self.db);
        Ok(Status {
            progress,
            unavailable_reason: self
                .source
                .is_none()
                .then(|| ReferenceError::NoAppKey.to_string()),
            has_user_key: store::user_key(&conn)?.is_some(),
            is_confirmed: store::consented(&conn)?,
        })
    }

    /// Stores the user's AcoustID key, or removes it when `key` is blank.
    pub fn set_user_key(&self, key: &str) -> Result<Status, ReferenceError> {
        let key = key.trim();
        // It is sent as a header, which can't hold just anything.
        if key.len() > 64 || !key.chars().all(|c| c.is_ascii_graphic()) {
            return Err(ReferenceError::BadUserKey);
        }
        store::set_user_key(&lock(&self.db), key)?;
        Ok(self.status()?)
    }

    /// Records that the user agreed to what a lookup sends.
    pub fn confirm(&self) -> Result<Status, ReferenceError> {
        store::set_consented(&lock(&self.db))?;
        Ok(self.status()?)
    }

    /// Marks these Tracks' matches as wrong. Those without a match are
    /// skipped. Nothing is sent, so it needs no key or consent. A rejection
    /// also cancels looking the Track up again, or it would soon be undone.
    pub fn reject(&self, track_ids: &[String]) -> Result<Rejected, ReferenceError> {
        let mut seen = HashSet::new();
        let ids: Vec<String> = track_ids
            .iter()
            .filter(|id| seen.insert(*id))
            .cloned()
            .collect();
        // Locked throughout, so a run can't store an answer in between.
        let mut state = lock(&self.state);
        let rejected: HashSet<String> = store::reject(&lock(&self.db), &ids)?.into_iter().collect();
        for (id, again) in &mut state.pending {
            *again &= !rejected.contains(id);
        }
        for awaited in state.awaiting.values_mut() {
            awaited.again &= !rejected.contains(&awaited.track_id);
        }
        if state
            .current
            .as_ref()
            .is_some_and(|id| rejected.contains(id))
        {
            state.is_current_rejected = true;
        }
        Ok(Rejected {
            rejected: rejected.len(),
            skipped: ids.len() - rejected.len(),
        })
    }

    /// Looks these Tracks up in the background, after any already waiting.
    /// Leaves out those that have an answer for their current Fingerprint,
    /// unless `again`: then any answer is replaced, but a failure keeps it.
    /// Fails before any request when something is missing.
    ///
    /// Tracks without a Fingerprint have it computed ahead of other queued
    /// analysis: after the items this run already waits for, in this order.
    /// An item the user queued is moved forward, with the Fingerprint added
    /// if it lacked it, and is only waited for. The queue isn't resumed if
    /// the user paused it.
    pub fn start(
        self: &Arc<Self>,
        track_ids: &[String],
        again: bool,
    ) -> Result<Started, ReferenceError> {
        if self.source.is_none() {
            return Err(ReferenceError::NoAppKey);
        }
        {
            let conn = lock(&self.db);
            if store::user_key(&conn)?.is_none() {
                return Err(ReferenceError::NoUserKey);
            }
            if !store::consented(&conn)? {
                return Err(ReferenceError::NotConfirmed);
            }
        }
        let epoch = self.epoch.load(Ordering::Acquire);
        let mut started = Started {
            queued: 0,
            fingerprint_first: 0,
            already: 0,
            answered: 0,
        };
        // A Playlist can hold a Track twice.
        let mut seen = HashSet::new();
        let ids: Vec<&String> = track_ids.iter().filter(|id| seen.insert(*id)).collect();
        let mut found = Vec::new();
        let mut to_fingerprint = Vec::new();
        // Last, so Tracks that always fail can't keep a run from the others.
        let mut failed_before_ids = Vec::new();
        let sources = self.value_sources();
        for chunk in ids.chunks(CHECK_CHUNK) {
            let conn = lock(&self.db);
            for id in chunk {
                match store::need(&conn, id, &sources)? {
                    Need::New(_) => found.push((*id).clone()),
                    Need::Retry(_) => failed_before_ids.push((*id).clone()),
                    Need::Answered(_) | Need::Values { .. } if again => found.push((*id).clone()),
                    // Matched before; only some Reference Values are missing.
                    Need::Values { failed_before, .. } if !self.values.is_empty() => {
                        if failed_before {
                            failed_before_ids.push((*id).clone());
                        } else {
                            found.push((*id).clone());
                        }
                    }
                    Need::Answered(_) | Need::Values { .. } => started.answered += 1,
                    Need::NoFingerprint => to_fingerprint.push((*id).clone()),
                }
            }
        }
        found.append(&mut failed_before_ids);

        // Those already waiting for a Fingerprint in this run stay as they are,
        // and stay ahead of the new ones.
        let (to_queue, ahead): (Vec<String>, Vec<i64>) = {
            let mut state = lock(&self.state);
            let mut rest: HashSet<&String> = to_fingerprint.iter().collect();
            for awaited in state.awaiting.values_mut() {
                if rest.remove(&awaited.track_id) {
                    started.already += 1;
                    awaited.again |= again;
                }
            }
            let to_queue = to_fingerprint
                .iter()
                .filter(|id| rest.contains(id))
                .cloned()
                .collect();
            (to_queue, state.awaiting.keys().copied().collect())
        };
        // No lock is held: the queue may tell the lookup an item ended.
        let queued = if to_queue.is_empty() {
            Vec::new()
        } else {
            self.queue.fingerprint(&to_queue, &ahead)?
        };
        // Only the Local DB is locked: the queue may be writing to it.
        let queue_paused = crate::analysis::settings::paused(&lock(&self.db));

        let mut state = lock(&self.state);
        if self.epoch.load(Ordering::Acquire) != epoch {
            // A Clear Local DB took the items just queued.
            return Err(ReferenceError::Interrupted);
        }
        state.queue_paused = queue_paused;
        for item in queued {
            match state.awaiting.get_mut(&item.item_id) {
                // Another start queued it meanwhile.
                Some(awaited) => {
                    started.already += 1;
                    awaited.again |= again;
                    awaited.created |= item.is_new;
                }
                None => {
                    started.fingerprint_first += 1;
                    state.awaiting.insert(
                        item.item_id,
                        Awaited {
                            track_id: item.track_id,
                            again,
                            created: item.is_new,
                        },
                    );
                }
            }
        }
        // Its items may have ended before they were waited for.
        state.poked = true;
        self.stop.notify_all();
        let awaiting_ids: HashSet<String> = state
            .awaiting
            .values()
            .map(|a| a.track_id.clone())
            .collect();
        let waiting: HashSet<String> = state
            .pending
            .iter()
            .map(|(id, _)| id)
            // One being stopped may end without an answer, so it can be added.
            .chain(state.current.as_ref().filter(|_| !state.is_stopping))
            .cloned()
            .chain(awaiting_ids)
            .collect();
        // Waiting already, but now to be looked up again whatever its answer.
        let mut upgrade = HashSet::new();
        for id in found {
            if waiting.contains(&id) {
                started.already += 1;
                if again {
                    upgrade.insert(id);
                }
            } else {
                state.pending.push_back((id, again));
                started.queued += 1;
            }
        }
        if !upgrade.is_empty() {
            for (id, pending_again) in &mut state.pending {
                *pending_again |= upgrade.contains(id);
            }
            for awaited in state.awaiting.values_mut() {
                awaited.again |= upgrade.contains(&awaited.track_id);
            }
        }
        if started.queued > 0 || started.fingerprint_first > 0 {
            if !state.is_running {
                state.is_running = true;
                let this = self.clone();
                std::thread::spawn(move || this.run(epoch));
            }
            self.send_progress(&state);
        }
        Ok(started)
    }

    /// Ends the run, keeping every answer so far. A request already sent is
    /// allowed to finish, and its answer is kept too. Fingerprints this run
    /// queued that haven't started are canceled; those running finish and
    /// keep their Fingerprint, but aren't looked up. Items the user queued
    /// are never canceled, even one the Fingerprint was added to: it keeps
    /// the Fingerprint and its new place in the queue.
    pub fn stop(&self) {
        let created = {
            let mut state = lock(&self.state);
            if !state.is_running {
                return;
            }
            state.summary.left += state.pending.len();
            state.pending.clear();
            let created = state.take_created();
            state.is_stopping = true;
            self.send_progress(&state);
            self.stop.notify_all();
            created
        };
        self.cancel(&created);
    }

    /// For Clear Local DB, before the Local DB is cleared: ends the run at
    /// once, without waiting for a request on its way. Its thread is left to
    /// finish that request, and then stores, sends and changes nothing, even
    /// if a Sync has brought the Track back meanwhile. A new run can start
    /// straight away. A run waiting for Fingerprints stops waiting; their
    /// Queue Items are left to [`AnalysisQueue::abandon`] and the clear, so
    /// the queue isn't called here.
    pub fn abandon(&self) {
        let mut state = lock(&self.state);
        self.epoch.fetch_add(1, Ordering::AcqRel);
        let old = std::mem::take(&mut *state);
        self.stop.notify_all();
        if old.is_running {
            let mut summary = old.summary;
            summary.left +=
                old.pending.len() + usize::from(old.current.is_some()) + old.awaiting.len();
            summary.is_canceled = true;
            (self.on_event)(LookupEvent::Finished { summary });
        }
    }

    /// The run state, if a run started in `epoch` may still use it: not
    /// once [`Self::abandon`] has run. Everything a run stores is stored
    /// while holding this, so nothing lands after a Clear Local DB.
    fn live(&self, epoch: u64) -> Option<MutexGuard<'_, State>> {
        let state = lock(&self.state);
        (self.epoch.load(Ordering::Acquire) == epoch).then_some(state)
    }

    fn send_progress(&self, state: &State) {
        (self.on_event)(LookupEvent::Progress {
            progress: state.progress(),
        });
    }

    fn run(&self, epoch: u64) {
        let mut run = RunState {
            epoch,
            ..RunState::default()
        };
        loop {
            let (track_id, again) = {
                let Some(mut state) = self.live(epoch) else {
                    return;
                };
                let was_stopped = std::mem::take(&mut state.is_stopping);
                match state.pending.pop_front() {
                    Some((id, again)) => {
                        if was_stopped {
                            // Started again before the stop was done.
                            state.summary.left = 0;
                        }
                        state.current = Some(id.clone());
                        state.is_current_rejected = false;
                        (id, again)
                    }
                    // Nothing is ready, but some are being fingerprinted.
                    None if !state.awaiting.is_empty() => {
                        if was_stopped {
                            state.summary.left = 0;
                        }
                        drop(state);
                        let waited = self.await_fingerprints(epoch);
                        let Some(state) = self.live(epoch) else {
                            return;
                        };
                        match waited {
                            Err(e) => self.end_early(state, e),
                            Ok(true) => self.send_progress(&state),
                            Ok(false) => {}
                        }
                        continue;
                    }
                    None => {
                        let mut summary = std::mem::take(&mut *state).summary;
                        // Stopping during the last Track leaves nothing out.
                        summary.is_canceled = was_stopped && summary.left > 0;
                        (self.on_event)(LookupEvent::Finished { summary });
                        return;
                    }
                }
            };
            let ended = self.look_up(&track_id, again, &mut run);
            let Some(mut state) = self.live(epoch) else {
                return;
            };
            state.current = None;
            let ended = match ended {
                // The queue may have moved on while other Tracks are ready.
                Ok(()) if state.poked && !state.awaiting.is_empty() => {
                    drop(state);
                    let checked = self.check_fingerprints(epoch);
                    let Some(live) = self.live(epoch) else {
                        return;
                    };
                    state = live;
                    checked.map(|_| ())
                }
                ended => ended,
            };
            match ended {
                Err(e) => self.end_early(state, e),
                Ok(()) => self.send_progress(&state),
            }
        }
    }

    /// Ends the run for this problem: what is left isn't looked up, and the
    /// Fingerprints it queued that haven't started are canceled, once the
    /// state is let go.
    fn end_early(&self, mut state: MutexGuard<'_, State>, e: String) {
        log::warn!("Reference Lookup stopped: {e}");
        state.summary.left += state.pending.len();
        state.pending.clear();
        let created = state.take_created();
        state.summary.stopped = Some(e);
        self.send_progress(&state);
        drop(state);
        self.cancel(&created);
    }

    /// Waits until the queue may have ended an item the run is waiting for,
    /// or a Track is ready, or the run is stopped, then checks them: see
    /// [`Self::check_fingerprints`].
    fn await_fingerprints(&self, epoch: u64) -> Result<bool, String> {
        let Some(state) = self.live(epoch) else {
            return Ok(false);
        };
        drop(
            self.stop
                .wait_timeout_while(state, FINGERPRINT_POLL, |s| {
                    s.pending.is_empty()
                        && !s.poked
                        && !s.is_stopping
                        && self.epoch.load(Ordering::Acquire) == epoch
                })
                .unwrap_or_else(|e| e.into_inner()),
        );
        self.check_fingerprints(epoch)
    }

    /// Reads the awaited Queue Items and whether the queue is paused, without
    /// waiting. A Track whose item has ended is ready if its Fingerprint is
    /// now stored, and is otherwise counted as not fingerprinted, with
    /// nothing stored for it. Returns whether progress changed: an item
    /// ended, or the queue was paused or resumed. Returns `Ok` without
    /// changing anything once the run is abandoned. An `Err` means the Local
    /// DB could not be used. Call with no lock held.
    fn check_fingerprints(&self, epoch: u64) -> Result<bool, String> {
        let ids: Vec<i64> = {
            let Some(mut state) = self.live(epoch) else {
                return Ok(false);
            };
            state.poked = false;
            state.awaiting.keys().copied().collect()
        };
        if ids.is_empty() {
            return Ok(false);
        }
        let db_error = |e: rusqlite::Error| ReferenceError::LocalDb(e).to_string();
        // Only the Local DB is locked: the queue may be writing to it.
        let (statuses, paused) = {
            let conn = lock(&self.db);
            let statuses = local_db::analysis_item_statuses(&conn, &ids).map_err(db_error)?;
            (statuses, crate::analysis::settings::paused(&conn))
        };
        let Some(mut state) = self.live(epoch) else {
            return Ok(false);
        };
        // Progress says whether a pause holds the run up.
        let pause_changed = std::mem::replace(&mut state.queue_paused, paused) != paused;
        let ended: Vec<Awaited> = ids
            .into_iter()
            .filter(|id| {
                statuses
                    .get(id)
                    .is_none_or(|s| s != "pending" && s != "running")
            })
            // Stopping may have taken it meanwhile.
            .filter_map(|id| state.awaiting.remove(&id))
            .collect();
        if ended.is_empty() {
            return Ok(pause_changed);
        }
        let conn = lock(&self.db);
        let mut ended = ended.into_iter();
        while let Some(awaited) = ended.next() {
            match store::fingerprint(&conn, &awaited.track_id) {
                Ok(Some(_)) => state.pending.push_back((awaited.track_id, awaited.again)),
                Ok(None) => {
                    state.summary.not_fingerprinted += 1;
                    state.done += 1;
                }
                Err(e) => {
                    state.summary.left += 1 + ended.len();
                    return Err(db_error(e));
                }
            }
        }
        Ok(true)
    }

    /// Looks one Track up and stores how it ended, then fetches a match's
    /// Reference Values. A Track matched before only has its values fetched.
    /// With `again`, it is looked up even if it has an answer. An `Err` ends
    /// the run. Once the run is abandoned it returns `Ok`, having stored
    /// nothing more.
    fn look_up(&self, track_id: &str, again: bool, run: &mut RunState) -> Result<(), String> {
        let epoch = run.epoch;
        let db_error = |e: rusqlite::Error| ReferenceError::LocalDb(e).to_string();
        let not_done = |e: String| {
            if let Some(mut state) = self.live(epoch) {
                state.summary.left += 1;
            }
            e
        };
        // Read now, as analysis or a Sync may have changed it since the start.
        let need = store::need(&lock(&self.db), track_id, &self.value_sources())
            .map_err(db_error)
            .map_err(not_done)?;
        let fingerprint = match need {
            Need::New(f) | Need::Retry(f) => f,
            Need::Answered(f) | Need::Values { fingerprint: f, .. } if again => f,
            // Only the sources that haven't answered are asked; AcoustID isn't.
            Need::Values {
                recording_id,
                missing,
                ..
            } if !self.values.is_empty() => {
                if missing.iter().all(|s| run.values_down.contains(s)) {
                    let Some(mut state) = self.live(epoch) else {
                        return Ok(());
                    };
                    for source in missing {
                        state.summary.count_failed(source);
                    }
                    state.done += 1;
                    return Ok(());
                }
                let fetched = self
                    .fetch_values(track_id, &recording_id, Some(&missing), run)
                    .map_err(not_done)?;
                let Some(mut state) = self.live(epoch) else {
                    return Ok(());
                };
                if fetched {
                    state.done += 1;
                    (self.on_event)(LookupEvent::Track {
                        track_id: track_id.into(),
                    });
                } else {
                    state.summary.left += 1;
                }
                return Ok(());
            }
            Need::Answered(_) | Need::Values { .. } | Need::NoFingerprint => {
                if let Some(mut state) = self.live(epoch) {
                    state.done += 1;
                }
                return Ok(());
            }
        };
        let source = self
            .source
            .as_ref()
            .ok_or_else(|| ReferenceError::NoAppKey.to_string())
            .map_err(not_done)?;
        let asked = self.ask(epoch, run.gave_up, || {
            // Read each time, as the user may change it during a run.
            let user_key = store::user_key(&lock(&self.db))
                .map_err(|e| ReferenceError::LocalDb(e).to_string())?
                .ok_or_else(|| ReferenceError::NoUserKey.to_string())?;
            // No lock is held during the request.
            Ok(source.look_up(&Query {
                fingerprint: &fingerprint.fingerprint,
                duration_sec: fingerprint.duration_sec,
                user_key: &user_key,
            }))
        });
        let answer = match asked.map_err(not_done)? {
            Ended::Answer(answer) => answer,
            Ended::Stopped => {
                if let Some(mut state) = self.live(epoch) {
                    state.summary.left += 1;
                }
                return Ok(());
            }
        };
        let had_given_up = run.gave_up;
        run.gave_up = matches!(answer, Err(LookupError::Retryable(_)));
        let outcome = match answer {
            Ok(Some(m)) => Outcome::Matched(m),
            Ok(None) => Outcome::NoMatch,
            Err(LookupError::KeyRefused(message)) => return Err(not_done(message)),
            Err(e) => Outcome::Failed(e.to_string()),
        };
        let saved = {
            let Some(mut state) = self.live(epoch) else {
                return Ok(());
            };
            if again && state.is_current_rejected {
                // The user has just answered for this Track, so that stands.
                state.done += 1;
                return Ok(());
            }
            store::save(
                &lock(&self.db),
                track_id,
                &fingerprint.fingerprint,
                &outcome,
                now_ms(),
            )
        };
        saved.map_err(db_error).map_err(not_done)?;
        {
            let Some(mut state) = self.live(epoch) else {
                return Ok(());
            };
            match &outcome {
                Outcome::Matched(_) => state.summary.matched += 1,
                Outcome::NoMatch => state.summary.no_match += 1,
                Outcome::Failed(_) => state.summary.failed += 1,
            }
        }
        // The match is stored, so a values problem never undoes it.
        if let Outcome::Matched(m) = &outcome {
            // Values not fetched now are tried again on the next run.
            self.fetch_values(track_id, &m.recording_id, None, run)?;
        }
        let Some(mut state) = self.live(epoch) else {
            return Ok(());
        };
        state.done += 1;
        (self.on_event)(LookupEvent::Track {
            track_id: track_id.into(),
        });
        match outcome {
            // Two Tracks in a row: it's the service or the connection.
            Outcome::Failed(e) if had_given_up && run.gave_up => Err(e),
            _ => Ok(()),
        }
    }

    /// Fetches and stores a matched recording's Reference Values from each
    /// source, or only those in `only`, skipping any down in this run. Each
    /// source is stored on its own, so one failing keeps the others. Returns
    /// `false` if the user stopped the run first, leaving the rest for the
    /// next one, or if the run was abandoned. An `Err` means the Local DB
    /// could not be used.
    fn fetch_values(
        &self,
        track_id: &str,
        recording_id: &str,
        only: Option<&[&'static str]>,
        run: &mut RunState,
    ) -> Result<bool, String> {
        let epoch = run.epoch;
        for values in &self.values {
            let source = values.source();
            if only.is_some_and(|o| !o.contains(&source)) {
                continue;
            }
            if run.values_down.contains(source) {
                let Some(mut state) = self.live(epoch) else {
                    return Ok(false);
                };
                state.summary.count_failed(source);
                continue;
            }
            let answer = match self.ask(epoch, false, || Ok(values.values(recording_id)))? {
                Ended::Answer(answer) => answer,
                Ended::Stopped => return Ok(false),
            };
            if matches!(answer, Err(LookupError::Retryable(_))) {
                log::info!("{source} is skipped for the rest of this run");
                run.values_down.insert(source);
            }
            let result: Result<Option<ReferenceValues>, String> = answer.map_err(|e| e.to_string());
            let Some(mut state) = self.live(epoch) else {
                return Ok(false);
            };
            store::save_values(
                &lock(&self.db),
                track_id,
                source,
                recording_id,
                &result,
                now_ms(),
            )
            .map_err(|e| ReferenceError::LocalDb(e).to_string())?;
            let s = &mut state.summary;
            let (with, without) = if source == musicbrainz::SOURCE {
                (&mut s.with_genres, &mut s.without_genres)
            } else {
                (&mut s.with_values, &mut s.without_values)
            };
            match result {
                Ok(Some(_)) => *with += 1,
                Ok(None) => *without += 1,
                Err(_) => s.count_failed(source),
            }
        }
        Ok(true)
    }

    /// Asks a service, waiting longer and longer between tries. With `once`,
    /// tries only once. An `Err` means nothing could be asked.
    fn ask<T>(
        &self,
        epoch: u64,
        once: bool,
        mut request: impl FnMut() -> Result<Result<T, LookupError>, String>,
    ) -> Result<Ended<T>, String> {
        let mut failures = 0;
        loop {
            let answer = request()?;
            let Err(LookupError::Retryable(reason)) = &answer else {
                return Ok(Ended::Answer(answer));
            };
            failures += 1;
            let wait = self.backoff.after(failures).filter(|_| !once);
            let Some(wait) = wait else {
                return Ok(Ended::Answer(answer));
            };
            log::info!("Reference Lookup waits {wait:?}: {reason}");
            if self.wait(epoch, wait, reason)? {
                return Ok(Ended::Stopped);
            }
        }
    }

    /// Waits before a retry, keeping progress current as the Analysis Queue
    /// goes on. Returns early, with `true`, if the user stops or the run is
    /// abandoned. An `Err` means the Local DB could not be used.
    fn wait(&self, epoch: u64, wait: Duration, reason: &str) -> Result<bool, String> {
        let until = Instant::now() + wait;
        let Some(mut state) = self.live(epoch) else {
            return Ok(true);
        };
        state.waiting = Some(Waiting {
            reason: reason.into(),
            seconds: wait.as_secs(),
        });
        self.send_progress(&state);
        let mut checked = Ok(false);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let (woken, timeout) = self
                .stop
                .wait_timeout_while(state, left, |s| {
                    !s.is_stopping
                        && !(s.poked && !s.awaiting.is_empty())
                        && self.epoch.load(Ordering::Acquire) == epoch
                })
                .unwrap_or_else(|e| e.into_inner());
            state = woken;
            if self.epoch.load(Ordering::Acquire) != epoch {
                return Ok(true);
            }
            if state.is_stopping || timeout.timed_out() {
                break;
            }
            drop(state);
            checked = self.check_fingerprints(epoch);
            let Some(live) = self.live(epoch) else {
                return Ok(true);
            };
            state = live;
            match checked {
                Ok(true) => self.send_progress(&state),
                Ok(false) => {}
                Err(_) => break,
            }
        }
        state.waiting = None;
        self.send_progress(&state);
        checked.map(|_| state.is_stopping)
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};

    use super::super::Match;
    use super::super::store::tests::{a_match, status, store_fingerprint};
    use super::*;
    use crate::analysis::queue::test_support::FakeSpawner;
    use crate::analysis::queue::{QueueAction, WorkerSpawner};
    use crate::analysis::worker::{AspectSplit, EngineRun, Job};
    use crate::analysis::{Aspect, AspectValue, engine::AspectResult, fingerprint::Fingerprint};
    use crate::library::local_db::test_support::synced_db;

    /// What the fake Analysis Worker answers: the `syncbox` Fingerprint,
    /// named after the Track with its digits left off ("unknown2" gets
    /// "unknown"), or "known" when that isn't one the fake source knows. A
    /// `broken` Track fails.
    fn fingerprinted(job: &Job) -> crate::analysis::worker::Outcome {
        use crate::analysis::worker::Outcome;
        if job.track_id.starts_with("broken") {
            return crate::analysis::subprocess::worker_failed("Unreadable file");
        }
        let name = job.track_id.trim_end_matches(|c: char| c.is_ascii_digit());
        let text = match name {
            "unknown" | "unreadable" | "refused" | "offline" | "bare" | "gone" => name,
            _ => "known",
        };
        let value = serde_json::to_string(&Fingerprint {
            fingerprint: text.into(),
            duration_sec: 200.0,
        })
        .unwrap();
        let syncbox = crate::analysis::engine::engine("syncbox").unwrap();
        Outcome::Ran {
            decode_ms: 1,
            runs: vec![EngineRun {
                engine: "syncbox".into(),
                version: syncbox.version().into(),
                analyse_ms: 1,
                result: Ok(vec![AspectResult {
                    aspect: Aspect::Fingerprint,
                    value: AspectValue::Text(value),
                    confidence: None,
                }]),
                splits: vec![AspectSplit {
                    aspects: vec![Aspect::Fingerprint],
                    ms: 1,
                }],
            }],
            total_ms: 2,
            audio_sec: Some(200.0),
        }
    }

    /// A queue over `db` that runs its jobs with `spawner`, finding every
    /// file.
    fn queue_over(db: &SharedDb, spawner: Arc<FakeSpawner>) -> Arc<AnalysisQueue> {
        AnalysisQueue::with_cores(
            db.clone(),
            spawner as Arc<dyn WorkerSpawner>,
            |_: &std::path::Path| true,
            |_| {},
            |_| {},
            8,
        )
    }

    /// Each query's Fingerprint, length and user key.
    type Sent = Arc<Mutex<Vec<(String, f64, String)>>>;

    /// Answers by Fingerprint, and records what it was sent.
    #[derive(Default)]
    struct Fake {
        sent: Sent,
        /// Retryable errors to answer with first.
        busy: Arc<Mutex<u32>>,
        /// When set, "known" has no match any more, as if the data changed.
        forgets: Arc<Mutex<bool>>,
        /// When set, each request waits for one message.
        gate: Option<Mutex<Receiver<()>>>,
    }

    impl ReferenceSource for Fake {
        fn look_up(&self, q: &Query) -> Result<Option<Match>, LookupError> {
            lock(&self.sent).push((q.fingerprint.into(), q.duration_sec, q.user_key.into()));
            if let Some(gate) = &self.gate {
                let _ = lock(gate).recv_timeout(Duration::from_secs(10));
            }
            let mut busy = lock(&self.busy);
            if *busy > 0 {
                *busy -= 1;
                return Err(LookupError::Retryable("Busy".into()));
            }
            if *lock(&self.forgets) && q.fingerprint == "known" {
                return Ok(None);
            }
            match q.fingerprint {
                "known" => Ok(Some(a_match("Song"))),
                // Matched to recordings with other Reference Values.
                "bare" | "gone" => Ok(Some(Match {
                    recording_id: q.fingerprint.into(),
                    ..a_match("Song")
                })),
                "unknown" => Ok(None),
                "offline" => Err(LookupError::Retryable("No connection".into())),
                "unreadable" => Err(LookupError::Permanent("Unreadable".into())),
                "refused" => Err(LookupError::KeyRefused("Key refused".into())),
                other => panic!("unexpected {other}"),
            }
        }
    }

    /// Answers by recording id, and records what it was asked for.
    #[derive(Default)]
    struct FakeValues {
        asked: Arc<Mutex<Vec<String>>>,
        /// When set, every request fails as if AcousticBrainz were down.
        down: Arc<Mutex<bool>>,
    }

    impl ValueSource for FakeValues {
        fn source(&self) -> &'static str {
            super::super::acousticbrainz::SOURCE
        }

        fn values(&self, recording_id: &str) -> Result<Option<ReferenceValues>, LookupError> {
            lock(&self.asked).push(recording_id.into());
            if *lock(&self.down) {
                return Err(LookupError::Retryable("AcousticBrainz is down".into()));
            }
            match recording_id {
                "r" => Ok(Some(ReferenceValues {
                    bpm: Some(128.0),
                    key: Some("Am".into()),
                    submissions: 3,
                    genre: None,
                })),
                "bare" => Ok(None),
                "gone" => Err(LookupError::Retryable("AcousticBrainz is down".into())),
                other => panic!("unexpected recording {other}"),
            }
        }
    }

    struct Setup {
        lookup: Arc<ReferenceLookup>,
        db: SharedDb,
        sent: Sent,
        busy: Arc<Mutex<u32>>,
        forgets: Arc<Mutex<bool>>,
        asked: Arc<Mutex<Vec<String>>>,
        values_down: Arc<Mutex<bool>>,
        /// What MusicBrainz was asked for, when the setup has it.
        genres_asked: Arc<Mutex<Vec<String>>>,
        genres_down: Arc<Mutex<bool>>,
        events: Receiver<LookupEvent>,
        /// The real Analysis Queue the lookup fingerprints with.
        queue: Arc<AnalysisQueue>,
        spawner: Arc<FakeSpawner>,
    }

    /// Answers genres by recording id, as MusicBrainz would.
    #[derive(Default)]
    struct FakeGenres {
        asked: Arc<Mutex<Vec<String>>>,
        /// When set, every request fails as if MusicBrainz were down.
        down: Arc<Mutex<bool>>,
    }

    impl ValueSource for FakeGenres {
        fn source(&self) -> &'static str {
            musicbrainz::SOURCE
        }

        fn values(&self, recording_id: &str) -> Result<Option<ReferenceValues>, LookupError> {
            lock(&self.asked).push(recording_id.into());
            if *lock(&self.down) {
                return Err(LookupError::Retryable("MusicBrainz is down".into()));
            }
            match recording_id {
                "r" | "gone" => Ok(Some(ReferenceValues {
                    bpm: None,
                    key: None,
                    submissions: 3,
                    genre: Some(vec![super::super::GenreVotes {
                        label: "house".into(),
                        votes: 3,
                    }]),
                })),
                "bare" => Ok(None),
                other => panic!("unexpected recording {other}"),
            }
        }
    }

    const FAST: Backoff = Backoff {
        first: Duration::from_millis(1),
        waits: 3,
    };

    /// A Local DB with these `(Track, Fingerprint)`s, a user key and consent.
    /// Its Analysis Queue fingerprints a Track as soon as it is queued.
    fn setup(tracks: &[(&str, Option<&str>)]) -> Setup {
        setup_using(tracks, FakeSpawner::new(fingerprinted))
    }

    /// Its Analysis Queue holds each job until the test releases it.
    fn setup_held(tracks: &[(&str, Option<&str>)]) -> Setup {
        setup_using(tracks, FakeSpawner::holding_with(fingerprinted))
    }

    fn setup_using(tracks: &[(&str, Option<&str>)], spawner: Arc<FakeSpawner>) -> Setup {
        let ids: Vec<&str> = tracks.iter().map(|(id, _)| *id).collect();
        let conn = synced_db(&ids);
        for (id, fingerprint) in tracks {
            if let Some(f) = fingerprint {
                store_fingerprint(&conn, id, f);
            }
        }
        store::set_user_key(&conn, "my-key").unwrap();
        store::set_consented(&conn).unwrap();
        over_with(Arc::new(Mutex::new(conn)), FAST, None, false, spawner)
    }

    /// As after a restart: a new lookup over a Local DB that may hold answers.
    fn over(db: SharedDb, backoff: Backoff, gate: Option<Receiver<()>>) -> Setup {
        over_with(db, backoff, gate, false, FakeSpawner::new(fingerprinted))
    }

    /// As [`setup`], with MusicBrainz genres too.
    fn setup_with_genres(tracks: &[(&str, Option<&str>)]) -> Setup {
        over_with(
            setup(tracks).db,
            FAST,
            None,
            true,
            FakeSpawner::new(fingerprinted),
        )
    }

    /// With `genres`, MusicBrainz is asked after AcousticBrainz. A new
    /// Analysis Queue over `db` runs its jobs with `spawner`.
    fn over_with(
        db: SharedDb,
        backoff: Backoff,
        gate: Option<Receiver<()>>,
        genres: bool,
        spawner: Arc<FakeSpawner>,
    ) -> Setup {
        let queue = queue_over(&db, spawner.clone());
        let fake = Fake {
            gate: gate.map(Mutex::new),
            ..Fake::default()
        };
        let (sent, busy, forgets) = (fake.sent.clone(), fake.busy.clone(), fake.forgets.clone());
        let values = FakeValues::default();
        let (asked, values_down) = (values.asked.clone(), values.down.clone());
        let fake_genres = FakeGenres::default();
        let (genres_asked, genres_down) = (fake_genres.asked.clone(), fake_genres.down.clone());
        let mut sources: Vec<Box<dyn ValueSource>> = vec![Box::new(values)];
        if genres {
            sources.push(Box::new(fake_genres));
        }
        let (tx, events) = channel();
        let tx = Mutex::new(tx);
        let lookup = ReferenceLookup::new(
            db.clone(),
            queue.clone(),
            Some(Box::new(fake)),
            sources,
            backoff,
            move |e| {
                let _ = lock(&tx).send(e);
            },
        );
        Setup {
            lookup,
            db,
            sent,
            busy,
            forgets,
            asked,
            values_down,
            genres_asked,
            genres_down,
            events,
            queue,
            spawner,
        }
    }

    fn strings(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| (*s).into()).collect()
    }

    /// What a job computed: each Engine and its Aspects.
    type Plan = Vec<(String, Vec<Aspect>)>;

    impl Setup {
        fn start(&self, ids: &[&str]) -> Started {
            self.start_with(ids, false)
        }

        /// Starts looking these up again, whatever their answer.
        fn start_again(&self, ids: &[&str]) -> Started {
            self.start_with(ids, true)
        }

        fn start_with(&self, ids: &[&str], again: bool) -> Started {
            self.lookup.start(&strings(ids), again).unwrap()
        }

        fn next(&self) -> LookupEvent {
            self.events.recv_timeout(Duration::from_secs(10)).unwrap()
        }

        /// The first progress that fits.
        fn progress(&self, fits: impl Fn(&Progress) -> bool) -> Progress {
            loop {
                match self.next() {
                    LookupEvent::Progress { progress } if fits(&progress) => return progress,
                    LookupEvent::Finished { .. } => panic!("finished first"),
                    _ => {}
                }
            }
        }

        /// Waits for the run to end: how it went, and the Tracks it stored.
        fn finish(&self) -> (Summary, Vec<String>) {
            let mut tracks = Vec::new();
            loop {
                match self.next() {
                    LookupEvent::Track { track_id } => tracks.push(track_id),
                    LookupEvent::Progress { .. } => {}
                    LookupEvent::Finished { summary } => return (summary, tracks),
                }
            }
        }

        fn run(&self, ids: &[&str]) -> (Started, Summary, Vec<String>) {
            let started = self.start(ids);
            let (summary, tracks) = self.finish();
            (started, summary, tracks)
        }

        fn run_again(&self, ids: &[&str]) -> (Started, Summary, Vec<String>) {
            let started = self.start_again(ids);
            let (summary, tracks) = self.finish();
            (started, summary, tracks)
        }

        fn reject(&self, ids: &[&str]) -> Rejected {
            self.lookup.reject(&strings(ids)).unwrap()
        }

        fn title(&self, id: &str) -> Option<String> {
            store::matches(&lock(&self.db), &[id.into()])
                .unwrap()
                .pop()
                .and_then(|m| m.title)
        }

        /// Every Analysis Result, to check nothing changed them.
        fn analysis_results(&self) -> Vec<Vec<String>> {
            let conn = lock(&self.db);
            let mut stmt = conn
                .prepare("SELECT * FROM sb_analysis_result ORDER BY track_id, engine, aspect")
                .unwrap();
            let columns = stmt.column_count();
            stmt.query_map([], |r| {
                (0..columns)
                    .map(|i| {
                        r.get::<_, rusqlite::types::Value>(i)
                            .map(|v| format!("{v:?}"))
                    })
                    .collect()
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        }

        fn sent(&self) -> Vec<String> {
            lock(&self.sent).iter().map(|s| s.0.clone()).collect()
        }

        fn status(&self, id: &str) -> Option<String> {
            status(&lock(&self.db), id)
        }

        /// The Track's values status, BPM and key, as the UI gets them.
        fn values(&self, id: &str) -> (Option<String>, Option<f64>, Option<String>) {
            let row = store::matches(&lock(&self.db), &[id.into()])
                .unwrap()
                .pop()
                .unwrap();
            (row.values_status, row.reference_bpm, row.reference_key)
        }

        fn asked(&self) -> Vec<String> {
            lock(&self.asked).clone()
        }

        /// How many Queue Items there are, whatever their status.
        fn queue_items(&self) -> i64 {
            crate::library::local_db::test_support::count(
                &lock(&self.db),
                "SELECT COUNT(*) FROM sb_analysis_queue",
            )
        }

        /// This Track's Queue Items' statuses, oldest first.
        fn items(&self, id: &str) -> Vec<String> {
            lock(&self.db)
                .prepare("SELECT status FROM sb_analysis_queue WHERE track_id = ?1 ORDER BY id")
                .unwrap()
                .query_map([id], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        }

        /// This Track's newest Queue Item.
        fn item(&self, id: &str) -> i64 {
            lock(&self.db)
                .query_row(
                    "SELECT id FROM sb_analysis_queue WHERE track_id = ?1 ORDER BY id DESC",
                    [id],
                    |r| r.get(0),
                )
                .unwrap()
        }

        /// Each job the Analysis Queue ran: its Track and what it computed.
        fn jobs(&self) -> Vec<(String, Plan)> {
            lock(&self.spawner.jobs)
                .iter()
                .map(|j| {
                    let plan = j
                        .engines
                        .iter()
                        .map(|e| (e.engine.clone(), e.aspects.clone()))
                        .collect();
                    (j.track_id.clone(), plan)
                })
                .collect()
        }

        /// Stores Analysis Settings with these Engines and pairs.
        fn analysis_settings(
            &self,
            engines: &[&str],
            pairs: &[(&str, Aspect)],
            parallelism: usize,
        ) {
            use crate::analysis::settings::{AnalysisSettings, AspectPair};
            self.queue
                .set_settings(AnalysisSettings {
                    engines: engines.iter().map(|e| (*e).into()).collect(),
                    pairs: pairs.iter().map(|(e, a)| AspectPair::new(e, *a)).collect(),
                    parallelism,
                })
                .unwrap();
        }

        /// One item at a time, with the user's analysis computing the
        /// `syncbox` Fingerprint.
        fn one_at_a_time(&self) {
            self.analysis_settings(&["syncbox"], &[("syncbox", Aspect::Fingerprint)], 1);
        }

        fn fingerprint(&self, id: &str) -> Option<String> {
            store::fingerprint(&lock(&self.db), id)
                .unwrap()
                .map(|f| f.fingerprint)
        }

        /// Every event until none comes for a while.
        fn quiet(&self) -> Vec<LookupEvent> {
            let mut events = Vec::new();
            while let Ok(e) = self.events.recv_timeout(Duration::from_millis(200)) {
                events.push(e);
            }
            events
        }

        fn genres_asked(&self) -> Vec<String> {
            lock(&self.genres_asked).clone()
        }

        /// The Track's genres status and labels, as the UI gets them.
        fn genres(&self, id: &str) -> (Option<String>, Option<Vec<String>>) {
            let row = store::matches(&lock(&self.db), &[id.into()])
                .unwrap()
                .pop()
                .unwrap();
            (
                row.genres_status,
                row.reference_genres
                    .map(|g| g.into_iter().map(|g| g.label).collect()),
            )
        }
    }

    fn house() -> (Option<String>, Option<Vec<String>>) {
        (Some("found".into()), Some(vec!["house".into()]))
    }

    fn found() -> (Option<String>, Option<f64>, Option<String>) {
        (Some("found".into()), Some(128.0), Some("Am".into()))
    }

    #[test]
    fn each_way_a_lookup_can_end_is_stored() {
        let s = setup(&[
            ("t1", Some("known")),
            ("t2", Some("unknown")),
            ("t3", Some("unreadable")),
            ("t4", None),
        ]);
        let (started, summary, tracks) = s.run(&["t1", "t2", "t3", "t4"]);
        assert_eq!(
            started,
            Started {
                queued: 3,
                fingerprint_first: 1,
                already: 0,
                answered: 0
            }
        );
        assert_eq!(
            summary,
            Summary {
                matched: 2,
                no_match: 1,
                failed: 1,
                with_values: 2,
                ..Summary::default()
            }
        );
        // t4 is fingerprinted first, so it comes last.
        assert_eq!(tracks, ["t1", "t2", "t3", "t4"]);
        assert_eq!(s.status("t1").as_deref(), Some("matched"));
        assert_eq!(s.status("t2").as_deref(), Some("noMatch"));
        assert_eq!(s.status("t3").as_deref(), Some("failed"));
        assert_eq!(s.status("t4").as_deref(), Some("matched"));
        assert_eq!(lock(&s.sent)[0], ("known".into(), 200.0, "my-key".into()));
    }

    #[test]
    fn a_refused_key_ends_the_run_and_blames_no_track() {
        let s = setup(&[("t1", Some("refused")), ("t2", Some("known"))]);
        let (_, summary, tracks) = s.run(&["t1", "t2"]);
        assert_eq!(summary.stopped.as_deref(), Some("Key refused"));
        assert_eq!((summary.left, summary.is_canceled), (2, false));
        assert!(tracks.is_empty());
        assert_eq!(lock(&s.sent).len(), 1, "t2 was never sent");
        assert_eq!((s.status("t1"), s.status("t2")), (None, None));
        // The next run starts afresh.
        let (_, summary, _) = s.run(&["t2"]);
        assert_eq!((summary.matched, summary.stopped), (1, None));
    }

    #[test]
    fn nothing_is_sent_until_everything_needed_is_there() {
        let s = setup(&[("t1", Some("known"))]);
        let ids = ["t1".to_owned()];
        s.lookup.set_user_key("  ").unwrap();
        assert!(!s.lookup.status().unwrap().has_user_key);
        assert!(matches!(
            s.lookup.start(&ids, false),
            Err(ReferenceError::NoUserKey)
        ));
        assert!(s.lookup.set_user_key(" new-key ").unwrap().has_user_key);
        lock(&s.db)
            .execute(
                "DELETE FROM sb_settings WHERE key = 'reference.consent'",
                [],
            )
            .unwrap();
        assert!(matches!(
            s.lookup.start(&ids, false),
            Err(ReferenceError::NotConfirmed)
        ));
        assert!(lock(&s.sent).is_empty());
        assert!(s.lookup.confirm().unwrap().is_confirmed);
        s.run(&["t1"]);
        assert_eq!(lock(&s.sent)[0].2, "new-key");
    }

    #[test]
    fn a_build_without_an_application_key_says_so() {
        let db: SharedDb = Arc::new(Mutex::new(synced_db(&["t1"])));
        let queue = queue_over(&db, FakeSpawner::new(fingerprinted));
        let lookup = ReferenceLookup::new(db.clone(), queue, None, Vec::new(), FAST, |_| {});
        let reason = lookup.status().unwrap().unavailable_reason.unwrap();
        assert!(reason.contains("application key"), "{reason}");
        assert!(matches!(
            lookup.start(&["t1".into()], false),
            Err(ReferenceError::NoAppKey)
        ));
        let queued = crate::library::local_db::test_support::count(
            &lock(&db),
            "SELECT COUNT(*) FROM sb_analysis_queue",
        );
        assert_eq!(queued, 0, "nothing was queued");
    }

    #[test]
    fn a_key_that_could_not_be_a_header_is_refused_without_repeating_it() {
        let s = setup(&[]);
        for bad in ["two words", "line\nbreak", &"x".repeat(65)] {
            let error = s.lookup.set_user_key(bad).unwrap_err();
            assert!(matches!(error, ReferenceError::BadUserKey));
            assert!(!error.to_string().contains(bad));
        }
    }

    #[test]
    fn nothing_to_look_up_starts_no_run() {
        let s = setup(&[("t1", Some("known"))]);
        s.run(&["t1"]);
        let started = s.lookup.start(&["t1".into()], false).unwrap();
        assert_eq!(
            (started.queued, started.fingerprint_first, started.answered),
            (0, 0, 1)
        );
        assert!(s.events.try_recv().is_err());
        assert_eq!(s.queue_items(), 0);
        assert!(!lock(&s.lookup.state).is_running);
    }

    #[test]
    fn stopping_keeps_what_was_found_and_a_restart_does_the_rest() {
        let ids = ["t1", "t2", "t3", "t4"];
        let s = setup(&ids.map(|id| (id, Some("known"))));
        let (release, gate): (Sender<()>, _) = channel();
        let s = over(s.db, FAST, Some(gate));
        s.start(&ids);
        release.send(()).unwrap();
        s.progress(|p| p.done == 1);
        while s.sent().len() < 2 {
            std::thread::sleep(Duration::from_millis(1));
        }
        // t2's request is on its way, so its answer still counts.
        s.lookup.stop();
        assert!(s.progress(|p| p.is_stopping).left == 1);
        release.send(()).unwrap();
        let (summary, _) = s.finish();
        assert_eq!(
            summary,
            Summary {
                matched: 2,
                with_values: 2,
                left: 2,
                is_canceled: true,
                ..Summary::default()
            }
        );
        assert_eq!((s.sent().len(), s.status("t3")), (2, None));
        assert_eq!(s.lookup.status().unwrap().progress, None);

        let s = over(s.db, FAST, None);
        let (started, summary, tracks) = s.run(&ids);
        assert_eq!((started.queued, started.answered), (2, 2));
        assert_eq!(summary.matched, 2);
        assert_eq!(tracks, ["t3", "t4"]);
    }

    #[test]
    fn a_run_skips_answers_and_tries_failures_again_last() {
        let s = setup(&[
            ("t1", Some("unreadable")),
            ("t2", Some("unknown")),
            ("t3", Some("known")),
        ]);
        s.run(&["t1", "t2"]);
        let (started, _, tracks) = s.run(&["t1", "t2", "t3"]);
        assert_eq!((started.queued, started.answered), (2, 1));
        assert_eq!(tracks, ["t3", "t1"]);
        // Another file: the old answer no longer applies.
        store_fingerprint(&lock(&s.db), "t2", "known");
        let (_, _, tracks) = s.run(&["t2", "t3"]);
        assert_eq!(tracks, ["t2"]);
        assert_eq!(s.status("t2").as_deref(), Some("matched"));
    }

    #[test]
    fn a_busy_service_is_tried_again_for_the_same_track() {
        let s = setup(&[("t1", Some("known")), ("t2", Some("unknown"))]);
        *lock(&s.busy) = 2;
        s.start(&["t1", "t2"]);
        let waiting = s.progress(|p| p.waiting.is_some());
        assert_eq!((waiting.done, waiting.left), (0, 2));
        assert_eq!(waiting.waiting.unwrap().reason, "Busy");
        let (summary, _) = s.finish();
        assert_eq!(
            (summary.matched, summary.no_match, summary.failed),
            (1, 1, 0)
        );
        assert_eq!(s.sent(), ["known", "known", "known", "unknown"]);
    }

    #[test]
    fn each_wait_is_longer_until_it_gives_up() {
        let b = Backoff::default();
        let waits: Vec<_> = (1..)
            .map_while(|n| b.after(n))
            .map(|d| d.as_secs())
            .collect();
        assert_eq!(waits, [5, 10, 20, 40, 80, 160]);
    }

    #[test]
    fn a_lost_connection_ends_the_run_and_leaves_tracks_to_try_again() {
        let ids = ["t1", "t2", "t3"];
        let s = setup(&ids.map(|id| (id, Some("offline"))));
        let (_, summary, _) = s.run(&ids);
        assert_eq!(summary.stopped.as_deref(), Some("No connection"));
        assert_eq!((summary.failed, summary.left), (2, 1));
        assert_eq!(s.sent().len(), 5, "t1 with its retries, then t2 once");
        assert_eq!(s.status("t1").as_deref(), Some("failed"));
        assert_eq!(s.status("t3"), None);
        for id in ids {
            store_fingerprint(&lock(&s.db), id, "known");
        }
        assert_eq!(s.run(&ids).1.matched, 3);
    }

    #[test]
    fn one_track_that_keeps_failing_does_not_end_the_run() {
        let s = setup(&[("t1", Some("offline")), ("t2", Some("known"))]);
        let (_, summary, _) = s.run(&["t1", "t2"]);
        assert_eq!(
            (summary.matched, summary.failed, summary.stopped),
            (1, 1, None)
        );
    }

    #[test]
    fn stopping_cuts_a_wait_short_and_a_new_start_carries_on() {
        let s = setup(&[("t1", Some("offline")), ("t2", Some("known"))]);
        let long = Backoff {
            first: Duration::from_secs(600),
            waits: 1,
        };
        let s = over(s.db, long, None);
        s.start(&["t1"]);
        s.progress(|p| p.waiting.is_some());
        assert_eq!(s.start(&["t1"]).already, 1);
        s.lookup.stop();
        let (summary, tracks) = s.finish();
        assert_eq!((summary.left, summary.is_canceled), (1, true));
        assert!(tracks.is_empty());
        assert_eq!(s.status("t1"), None);
        assert_eq!(s.run(&["t2"]).1.matched, 1);
    }

    #[test]
    fn starting_again_before_a_stop_is_done_loses_no_track() {
        let s = setup(&[("t1", Some("known")), ("t2", Some("known"))]);
        let (release, gate): (Sender<()>, _) = channel();
        let s = over(s.db, FAST, Some(gate));
        *lock(&s.busy) = 1;
        s.start(&["t1", "t2"]);
        while s.sent().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        s.lookup.stop();
        assert_eq!(s.start(&["t1", "t2"]).queued, 2);
        for _ in 0..3 {
            release.send(()).unwrap();
        }
        let (summary, _) = s.finish();
        assert_eq!((summary.matched, summary.left), (2, 0));
        assert!(!summary.is_canceled);
    }

    #[test]
    fn a_track_listed_twice_is_looked_up_once() {
        let s = setup(&[("t1", Some("known"))]);
        assert_eq!(s.run(&["t1", "t1"]).0.queued, 1);
        assert_eq!(s.sent().len(), 1);
    }

    #[test]
    fn a_rejected_match_is_skipped_until_the_fingerprint_changes() {
        let s = setup(&[("t1", Some("known")), ("t2", Some("unknown"))]);
        s.run(&["t1", "t2"]);
        assert_eq!(
            s.reject(&["t1", "t2", "t1"]),
            Rejected {
                rejected: 1,
                skipped: 1
            }
        );
        assert_eq!(s.status("t1").as_deref(), Some("rejected"));
        assert_eq!(s.title("t1").as_deref(), Some("Song"));
        let started = s.start(&["t1"]);
        assert_eq!((started.queued, started.answered), (0, 1));
        assert_eq!(s.sent().len(), 2, "nothing more was sent");
        // Another file: the rejection no longer applies.
        store_fingerprint(&lock(&s.db), "t1", "unknown");
        let (_, summary, tracks) = s.run(&["t1"]);
        assert_eq!((summary.no_match, tracks), (1, vec!["t1".to_owned()]));
        assert_eq!(s.status("t1").as_deref(), Some("noMatch"));
    }

    #[test]
    fn looking_up_again_replaces_any_answer() {
        let s = setup(&[
            ("t1", Some("known")),
            ("t2", Some("unknown")),
            ("t3", Some("known")),
            ("t4", None),
        ]);
        s.run(&["t1", "t2", "t3"]);
        s.reject(&["t3"]);
        *lock(&s.forgets) = true;
        let (started, summary, tracks) = s.run_again(&["t1", "t2", "t3", "t4"]);
        assert_eq!(
            started,
            Started {
                queued: 3,
                fingerprint_first: 1,
                already: 0,
                answered: 0
            }
        );
        assert_eq!(tracks, ["t1", "t2", "t3", "t4"]);
        assert_eq!(summary.no_match, 4);
        assert_eq!(s.sent().len(), 7);
        for id in ["t1", "t2", "t3"] {
            assert_eq!(s.status(id).as_deref(), Some("noMatch"), "{id}");
        }
        // A rejected Track found again shows as matched again.
        *lock(&s.forgets) = false;
        s.run_again(&["t3"]);
        s.reject(&["t3"]);
        assert_eq!(s.status("t3").as_deref(), Some("rejected"));
        assert_eq!(s.run_again(&["t3"]).1.matched, 1);
        assert_eq!(s.status("t3").as_deref(), Some("matched"));
    }

    #[test]
    fn a_failure_when_looking_up_again_keeps_the_earlier_answer() {
        let s = setup(&[("t1", Some("known")), ("t2", Some("known"))]);
        s.run(&["t1", "t2"]);
        s.reject(&["t2"]);
        // More than the retries: t1 uses them all, then t2 is tried once.
        *lock(&s.busy) = 10;
        let (_, summary, _) = s.run_again(&["t1", "t2"]);
        assert_eq!(summary.failed, 2);
        assert_eq!(s.status("t1").as_deref(), Some("matched"));
        assert_eq!(s.title("t1").as_deref(), Some("Song"));
        assert_eq!(s.status("t2").as_deref(), Some("rejected"));
        assert_eq!(s.title("t2").as_deref(), Some("Song"));
    }

    #[test]
    fn looking_up_again_a_track_already_waiting_marks_it_instead_of_adding_it() {
        let s = setup(&[("t0", Some("known")), ("t1", Some("known"))]);
        let (release, gate): (Sender<()>, _) = channel();
        let s = over(s.db, FAST, Some(gate));
        s.start(&["t0", "t1"]);
        while s.sent().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let started = s.start_again(&["t1"]);
        assert_eq!((started.queued, started.already), (0, 1));
        assert_eq!(lock(&s.lookup.state).pending, [("t1".to_owned(), true)]);
        for _ in 0..2 {
            release.send(()).unwrap();
        }
        let (summary, tracks) = s.finish();
        assert_eq!((summary.matched, tracks.len()), (2, 2));
    }

    #[test]
    fn a_rejection_cancels_looking_the_track_up_again() {
        let ids = ["t0", "t1", "t2"];
        let s = setup(&ids.map(|id| (id, Some("known"))));
        s.run(&ids);
        let (release, gate): (Sender<()>, _) = channel();
        let s = over(s.db, FAST, Some(gate));
        s.start_again(&ids);
        while s.sent().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        // t0's request is on its way, and t1 is still waiting.
        assert_eq!(s.reject(&["t0", "t1"]).rejected, 2);
        for _ in 0..2 {
            release.send(()).unwrap();
        }
        let (summary, tracks) = s.finish();
        assert_eq!((summary.matched, tracks), (1, vec!["t2".to_owned()]));
        assert_eq!(s.sent().len(), 2, "t1 was never sent");
        for id in ["t0", "t1"] {
            assert_eq!(s.status(id).as_deref(), Some("rejected"), "{id}");
        }
        assert_eq!(s.status("t2").as_deref(), Some("matched"));
        // Asking again after that still works.
        release.send(()).unwrap();
        assert_eq!(s.run_again(&["t0"]).1.matched, 1);
        assert_eq!(s.status("t0").as_deref(), Some("matched"));
    }

    #[test]
    fn rejecting_or_looking_up_again_leaves_analysis_results_alone() {
        let s = setup(&[("t1", Some("known")), ("t2", Some("unknown"))]);
        s.run(&["t1", "t2"]);
        let before = s.analysis_results();
        assert_eq!(before.len(), 2);
        s.reject(&["t1", "t2"]);
        s.run_again(&["t1", "t2"]);
        assert_eq!(s.analysis_results(), before);
        // Reference Values are stored apart from them.
        assert_eq!(s.values("t1"), found());
    }

    #[test]
    fn a_match_gets_its_values_in_the_same_run() {
        let s = setup(&[
            ("t1", Some("known")),
            ("t2", Some("bare")),
            ("t3", Some("unknown")),
        ]);
        let (_, summary, tracks) = s.run(&["t1", "t2", "t3"]);
        assert_eq!(
            summary,
            Summary {
                matched: 2,
                no_match: 1,
                with_values: 1,
                without_values: 1,
                ..Summary::default()
            }
        );
        // One event per Track, after its last write.
        assert_eq!(tracks, ["t1", "t2", "t3"]);
        assert_eq!(s.values("t1"), found());
        // Nothing published is said so, and is still a match.
        assert_eq!(s.values("t2"), (Some("none".into()), None, None));
        assert_eq!(s.status("t2").as_deref(), Some("matched"));
        // No match: nothing to fetch.
        assert_eq!(s.asked(), ["r", "bare"]);
        // Done: the next run sends nothing.
        let started = s.start(&["t1", "t2", "t3"]);
        assert_eq!((started.queued, started.answered), (0, 3));
    }

    #[test]
    fn a_track_matched_before_gets_its_values_without_asking_acoustid() {
        let s = setup(&[("t1", Some("known")), ("t2", Some("known"))]);
        for id in ["t1", "t2"] {
            store::save(
                &lock(&s.db),
                id,
                "known",
                &Outcome::Matched(a_match("Song")),
                1,
            )
            .unwrap();
        }
        let (started, summary, tracks) = s.run(&["t1", "t2"]);
        assert_eq!(started.queued, 2);
        assert!(s.sent().is_empty(), "no AcoustID request");
        assert_eq!((summary.matched, summary.with_values), (0, 2));
        assert_eq!(tracks, ["t1", "t2"]);
        assert_eq!(s.values("t2"), found());
    }

    #[test]
    fn acousticbrainz_down_keeps_the_match_and_the_next_run_fetches_only_values() {
        let s = setup(&[("t1", Some("known"))]);
        *lock(&s.values_down) = true;
        let (_, summary, tracks) = s.run(&["t1"]);
        assert_eq!(
            (
                summary.matched,
                summary.failed,
                summary.values_failed,
                summary.stopped
            ),
            (1, 0, 1, None)
        );
        assert_eq!(tracks, ["t1"]);
        assert_eq!(s.status("t1").as_deref(), Some("matched"));
        assert_eq!(s.values("t1"), (Some("failed".into()), None, None));
        assert_eq!(s.asked().len(), 4, "tried with its retries");
        *lock(&s.values_down) = false;
        let (started, summary, _) = s.run(&["t1"]);
        assert_eq!(started.queued, 1);
        assert_eq!((summary.matched, summary.with_values), (0, 1));
        assert_eq!(s.sent().len(), 1, "AcoustID was asked only once");
        assert_eq!(s.values("t1"), found());
    }

    #[test]
    fn once_acousticbrainz_is_down_later_tracks_still_match_without_waiting_for_it() {
        let s = setup(&[
            ("t1", Some("gone")),
            ("t2", Some("known")),
            ("t3", Some("known")),
            ("t4", Some("unknown")),
        ]);
        // t3 was matched before, so it needs only its values.
        store::save(
            &lock(&s.db),
            "t3",
            "known",
            &Outcome::Matched(a_match("Song")),
            1,
        )
        .unwrap();
        let (_, summary, tracks) = s.run(&["t1", "t2", "t3", "t4"]);
        assert_eq!(
            summary,
            Summary {
                matched: 2,
                no_match: 1,
                // t2 and t3 were skipped, and count too.
                values_failed: 3,
                ..Summary::default()
            }
        );
        assert_eq!(tracks, ["t1", "t2", "t4"]);
        assert_eq!(s.asked(), ["gone"; 4], "only t1's fetch and its retries");
        // t2 got no fetch row, so the next run tries it.
        assert_eq!(s.values("t2"), (None, None, None));
        let (started, summary, _) = s.run(&["t1", "t2", "t3", "t4"]);
        // t1 failed before, so it goes last.
        assert_eq!((started.queued, started.answered), (3, 1));
        assert_eq!((summary.with_values, summary.values_failed), (2, 1));
        assert_eq!(s.sent().len(), 3, "no new AcoustID request");
    }

    #[test]
    fn stopping_cuts_a_values_wait_short_and_keeps_the_match() {
        let s = setup(&[("t1", Some("gone"))]);
        let long = Backoff {
            first: Duration::from_secs(600),
            waits: 1,
        };
        let s = over(s.db, long, None);
        s.start(&["t1"]);
        let waiting = s.progress(|p| p.waiting.is_some());
        assert_eq!(waiting.waiting.unwrap().reason, "AcousticBrainz is down");
        s.lookup.stop();
        let (summary, tracks) = s.finish();
        assert_eq!((summary.matched, summary.values_failed), (1, 0));
        assert_eq!(tracks, ["t1"]);
        assert_eq!(s.status("t1").as_deref(), Some("matched"));
        // Not fetched, so the next run tries again.
        assert_eq!(s.values("t1"), (None, None, None));
    }

    #[test]
    fn a_rejected_match_never_fetches_values() {
        let s = setup(&[("t1", Some("known"))]);
        store::save(
            &lock(&s.db),
            "t1",
            "known",
            &Outcome::Matched(a_match("Song")),
            1,
        )
        .unwrap();
        s.reject(&["t1"]);
        assert_eq!(s.start(&["t1"]).answered, 1);
        assert!(s.asked().is_empty());
    }

    #[test]
    fn a_match_gets_its_genres_in_the_same_run() {
        let s = setup_with_genres(&[
            ("t1", Some("known")),
            ("t2", Some("bare")),
            ("t3", Some("unknown")),
        ]);
        let (_, summary, tracks) = s.run(&["t1", "t2", "t3"]);
        assert_eq!(
            summary,
            Summary {
                matched: 2,
                no_match: 1,
                with_values: 1,
                without_values: 1,
                with_genres: 1,
                without_genres: 1,
                ..Summary::default()
            }
        );
        assert_eq!(tracks, ["t1", "t2", "t3"]);
        assert_eq!(s.values("t1"), found());
        assert_eq!(s.genres("t1"), house());
        assert_eq!(s.genres("t2"), (Some("none".into()), None));
        assert_eq!(s.genres_asked(), ["r", "bare"]);
        let started = s.start(&["t1", "t2", "t3"]);
        assert_eq!((started.queued, started.answered), (0, 3));
    }

    #[test]
    fn a_track_matched_before_gets_only_its_genres_without_asking_acoustid() {
        let s = setup(&[("t1", Some("known"))]);
        // Matched, with BPM and key, before genres existed.
        s.run(&["t1"]);
        assert_eq!(s.sent().len(), 1);
        let s = over_with(s.db, FAST, None, true, FakeSpawner::new(fingerprinted));
        let (started, summary, tracks) = s.run(&["t1"]);
        assert_eq!(started.queued, 1);
        assert!(s.sent().is_empty(), "no AcoustID request");
        assert!(s.asked().is_empty(), "no AcousticBrainz request");
        assert_eq!(
            summary,
            Summary {
                with_genres: 1,
                ..Summary::default()
            }
        );
        assert_eq!(tracks, ["t1"]);
        assert_eq!(s.genres("t1"), house());
        assert_eq!(s.values("t1"), found());
    }

    #[test]
    fn musicbrainz_down_keeps_the_match_and_values_and_the_next_run_asks_only_it() {
        let s = setup_with_genres(&[("t1", Some("known")), ("t2", Some("known"))]);
        *lock(&s.genres_down) = true;
        let (_, summary, tracks) = s.run(&["t1", "t2"]);
        assert_eq!(
            (
                summary.matched,
                summary.failed,
                summary.with_values,
                summary.genres_failed,
                summary.stopped.clone()
            ),
            (2, 0, 2, 2, None)
        );
        assert_eq!(tracks, ["t1", "t2"]);
        // Tried with its retries for t1, then skipped for the rest of the run.
        assert_eq!(s.genres_asked().len(), 4);
        assert_eq!(s.status("t1").as_deref(), Some("matched"));
        assert_eq!(s.values("t1"), found());
        assert_eq!(s.genres("t1"), (Some("failed".into()), None));
        assert_eq!(s.genres("t2"), (None, None));
        *lock(&s.genres_down) = false;
        lock(&s.asked).clear();
        let (started, summary, _) = s.run(&["t1", "t2"]);
        assert_eq!(started.queued, 2);
        assert_eq!((summary.matched, summary.with_genres), (0, 2));
        assert_eq!(s.sent().len(), 2, "AcoustID was asked once for each");
        assert!(s.asked().is_empty(), "AcousticBrainz wasn't asked again");
        assert_eq!(s.genres("t1"), house());
    }

    #[test]
    fn acousticbrainz_down_does_not_stop_musicbrainz() {
        let s = setup_with_genres(&[("t1", Some("known")), ("t2", Some("known"))]);
        *lock(&s.values_down) = true;
        let (_, summary, _) = s.run(&["t1", "t2"]);
        assert_eq!(
            (summary.matched, summary.values_failed, summary.with_genres),
            (2, 2, 2)
        );
        assert_eq!(s.genres("t1"), house());
        assert_eq!(s.genres("t2"), house());
        assert_eq!(s.values("t1"), (Some("failed".into()), None, None));
        // A Track that needs only AcousticBrainz, while it is down, is counted.
        let (started, summary, _) = s.run(&["t1", "t2"]);
        assert_eq!(started.queued, 2);
        assert_eq!((summary.values_failed, summary.left), (2, 0));
        assert_eq!(summary.genres_failed, 0);
        assert!(s.genres_asked().len() == 2, "genres weren't asked again");
    }

    #[test]
    fn a_rejected_match_fetches_no_genres() {
        let s = setup_with_genres(&[("t1", Some("known"))]);
        store::save(
            &lock(&s.db),
            "t1",
            "known",
            &Outcome::Matched(a_match("Song")),
            1,
        )
        .unwrap();
        s.reject(&["t1"]);
        assert_eq!(s.start(&["t1"]).answered, 1);
        assert!(s.genres_asked().is_empty());
    }

    #[test]
    fn rejecting_needs_no_key_or_consent_and_sends_nothing() {
        let s = setup(&[("t1", Some("known"))]);
        s.run(&["t1"]);
        lock(&s.sent).clear();
        s.lookup.set_user_key("").unwrap();
        lock(&s.db)
            .execute(
                "DELETE FROM sb_settings WHERE key = 'reference.consent'",
                [],
            )
            .unwrap();
        assert_eq!(s.reject(&["t1"]).rejected, 1);
        assert!(s.sent().is_empty());
        assert_eq!(s.status("t1").as_deref(), Some("rejected"));
    }

    // ── Clear Local DB ───────────────────────────────────────────────────────

    /// Waits until only the test holds the lookup: every run thread is over.
    fn threads_done(s: &Setup) {
        for _ in 0..10_000 {
            if Arc::strong_count(&s.lookup) == 1 {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("a run thread is still going");
    }

    /// Clears the Local DB and syncs `t1` back with the same Fingerprint, as
    /// the app does for Clear Local DB.
    fn clear_and_resync(s: &Setup) {
        let mut conn = lock(&s.db);
        crate::library::local_db::clear_local_db(&mut conn).unwrap();
        crate::library::local_db::test_support::resync(&mut conn, &["t1"]);
        store_fingerprint(&conn, "t1", "known");
    }

    fn reference_rows(s: &Setup) -> i64 {
        crate::library::local_db::test_support::count(
            &lock(&s.db),
            "SELECT (SELECT COUNT(*) FROM sb_reference_match)
                  + (SELECT COUNT(*) FROM sb_reference_value)
                  + (SELECT COUNT(*) FROM sb_reference_fetch)",
        )
    }

    #[test]
    fn abandoning_ends_the_run_without_waiting_for_the_request() {
        let s = setup(&[("t1", Some("known")), ("t2", Some("known"))]);
        let (release, gate): (Sender<()>, _) = channel();
        let s = over(s.db, FAST, Some(gate));
        s.start(&["t1", "t2"]);
        while s.sent().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }

        // The request is still held, and abandon returns anyway.
        s.lookup.abandon();

        assert_eq!(s.lookup.status().unwrap().progress, None);
        let (summary, tracks) = s.finish();
        assert_eq!(
            summary,
            Summary {
                left: 2,
                is_canceled: true,
                ..Summary::default()
            }
        );
        assert!(tracks.is_empty());
        release.send(()).unwrap();
        threads_done(&s);
    }

    #[test]
    fn a_late_lookup_answer_is_dropped_after_a_clear() {
        let s = setup(&[("t1", Some("known"))]);
        let (release, gate): (Sender<()>, _) = channel();
        let s = over(s.db, FAST, Some(gate));
        s.start(&["t1"]);
        while s.sent().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        s.lookup.abandon();
        clear_and_resync(&s);
        let _ = s.finish();

        release.send(()).unwrap();
        threads_done(&s);

        assert_eq!(reference_rows(&s), 0);
        assert_eq!(s.status("t1"), None);
        assert!(s.events.try_recv().is_err(), "the old run sends nothing");
        assert!(s.asked().is_empty(), "no values were fetched");
    }

    #[test]
    fn a_late_values_answer_is_dropped_after_a_clear() {
        // The match was stored before the clear; its values come back after.
        let s = setup(&[("t1", Some("bare"))]);
        let (release, gate) = channel::<()>();
        let gated = Arc::new(Mutex::new(gate));
        let lookup = ReferenceLookup::new(
            s.db.clone(),
            queue_over(&s.db, FakeSpawner::new(fingerprinted)),
            Some(Box::new(Fake::default())),
            vec![Box::new(GatedValues(gated))],
            FAST,
            |_| {},
        );
        lookup.start(&strings(&["t1"]), false).unwrap();
        while status(&lock(&s.db), "t1").is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
        lookup.abandon();
        {
            let mut conn = lock(&s.db);
            crate::library::local_db::clear_local_db(&mut conn).unwrap();
            crate::library::local_db::test_support::resync(&mut conn, &["t1"]);
            store_fingerprint(&conn, "t1", "bare");
        }
        release.send(()).unwrap();
        for _ in 0..10_000 {
            if Arc::strong_count(&lookup) == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(Arc::strong_count(&lookup), 1);
        assert_eq!(reference_rows(&s), 0);
    }

    /// AcousticBrainz values that wait for one message first.
    struct GatedValues(Arc<Mutex<Receiver<()>>>);

    impl ValueSource for GatedValues {
        fn source(&self) -> &'static str {
            super::super::acousticbrainz::SOURCE
        }

        fn values(&self, _: &str) -> Result<Option<ReferenceValues>, LookupError> {
            let _ = lock(&self.0).recv_timeout(Duration::from_secs(10));
            Ok(None)
        }
    }

    #[test]
    fn a_wait_before_a_retry_ends_when_abandoned() {
        let s = setup(&[("t1", Some("known"))]);
        let s = over(
            s.db,
            Backoff {
                first: Duration::from_secs(60),
                waits: 1,
            },
            None,
        );
        *lock(&s.busy) = 1;
        s.start(&["t1"]);
        s.progress(|p| p.waiting.is_some());
        s.lookup.abandon();
        threads_done(&s);
        assert_eq!(reference_rows(&s), 0);
    }

    #[test]
    fn lookups_work_normally_after_a_clear() {
        let s = setup(&[("t1", Some("known"))]);
        let (release, gate): (Sender<()>, _) = channel();
        let s = over(s.db, FAST, Some(gate));
        s.start(&["t1"]);
        while s.sent().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        s.lookup.abandon();
        clear_and_resync(&s);
        let _ = s.finish();

        // A new run starts while the old thread is still held.
        let started = s.start(&["t1"]);
        assert_eq!(started.queued, 1);
        release.send(()).unwrap();
        release.send(()).unwrap();
        let (summary, tracks) = s.finish();
        assert_eq!((summary.matched, summary.with_values), (1, 1));
        assert_eq!(tracks, ["t1"]);
        assert_eq!(s.status("t1").as_deref(), Some("matched"));
        threads_done(&s);
    }

    // ── Fingerprinting first ─────────────────────────────────────────────────

    /// Just the `syncbox` Fingerprint.
    fn fingerprint_only() -> Plan {
        vec![("syncbox".into(), vec![Aspect::Fingerprint])]
    }

    #[test]
    fn a_track_without_a_fingerprint_is_fingerprinted_then_looked_up() {
        let s = setup(&[("t1", None)]);
        let (started, summary, tracks) = s.run(&["t1"]);
        assert_eq!(
            started,
            Started {
                queued: 0,
                fingerprint_first: 1,
                already: 0,
                answered: 0
            }
        );
        assert_eq!(
            summary,
            Summary {
                matched: 1,
                with_values: 1,
                ..Summary::default()
            }
        );
        assert_eq!(tracks, ["t1"]);
        assert_eq!(s.status("t1").as_deref(), Some("matched"));
        assert_eq!(s.jobs(), [("t1".to_owned(), fingerprint_only())]);
        assert_eq!(s.sent(), ["known"]);

        // Looking up again: the Fingerprint is gone, so it is computed again.
        lock(&s.db)
            .execute("DELETE FROM sb_analysis_result", [])
            .unwrap();
        let (started, summary, tracks) = s.run_again(&["t1"]);
        assert_eq!((started.queued, started.fingerprint_first), (0, 1));
        assert_eq!((summary.matched, tracks), (1, vec!["t1".to_owned()]));
        assert_eq!(s.jobs().len(), 2);
        assert!(s.jobs().iter().all(|(_, plan)| *plan == fingerprint_only()));
        assert_eq!(s.sent().len(), 2);
    }

    #[test]
    fn a_playlist_and_all_tracks_are_fingerprinted_and_looked_up() {
        use crate::library::local_db::{self, test_support::snapshot_of};
        use crate::library::snapshot::{Playlist, PlaylistEntry, PlaylistKind};
        let s = setup(&[]);
        {
            let mut conn = lock(&s.db);
            let mut snapshot = snapshot_of(&["t1", "unknown2", "t3"]);
            snapshot.playlists.push(Playlist {
                id: "p".into(),
                name: "Playlist".into(),
                kind: PlaylistKind::Playlist,
                parent_id: None,
                seq: 1,
            });
            for (seq, track_id) in [(1, "t1"), (2, "unknown2"), (3, "t1")] {
                snapshot.entries.push(PlaylistEntry {
                    playlist_id: "p".into(),
                    track_id: track_id.into(),
                    seq,
                });
            }
            local_db::replace_library(&mut conn, &snapshot, &mut |_| {}).unwrap();
        }
        let playlist = local_db::playlist_track_ids(&lock(&s.db), "p").unwrap();
        let started = s.lookup.start(&playlist, false).unwrap();
        assert_eq!(started.fingerprint_first, 2, "t1 is in it twice");
        let (summary, _) = s.finish();
        assert_eq!((summary.matched, summary.no_match), (1, 1));

        let all = local_db::all_track_ids(&lock(&s.db)).unwrap();
        let started = s.lookup.start(&all, false).unwrap();
        assert_eq!((started.fingerprint_first, started.answered), (1, 2));
        let (summary, tracks) = s.finish();
        assert_eq!((summary.matched, tracks), (1, vec!["t3".to_owned()]));
        assert_eq!(s.jobs().len(), 3);
        for id in ["t1", "unknown2", "t3"] {
            assert!(s.status(id).is_some(), "{id}");
        }
    }

    #[test]
    fn a_fingerprint_stored_at_an_older_version_is_used_as_it_is() {
        // `store_fingerprint` stores it at an old syncbox version.
        let s = setup(&[("t1", Some("known"))]);
        let (started, summary, _) = s.run(&["t1"]);
        assert_eq!((started.queued, started.fingerprint_first), (1, 0));
        assert_eq!(summary.matched, 1);
        assert_eq!(s.queue_items(), 0);
    }

    #[test]
    fn the_fingerprint_is_computed_whatever_settings_say_and_they_stay() {
        let s = setup(&[("t1", None), ("unknown2", None)]);
        // syncbox off.
        s.analysis_settings(&[], &[], 2);
        let before = s.queue.settings().unwrap();
        let (_, summary, _) = s.run(&["t1"]);
        assert_eq!(summary.matched, 1);
        assert_eq!(s.queue.settings().unwrap(), before);
        // syncbox on, but not its Fingerprint.
        s.analysis_settings(&["syncbox"], &[("syncbox", Aspect::Bitrate)], 2);
        let before = s.queue.settings().unwrap();
        let (_, summary, _) = s.run(&["unknown2"]);
        assert_eq!(summary.no_match, 1);
        assert_eq!(s.queue.settings().unwrap(), before);
        assert_eq!(
            s.jobs(),
            [
                ("t1".to_owned(), fingerprint_only()),
                ("unknown2".to_owned(), fingerprint_only())
            ]
        );
    }

    #[test]
    fn nothing_is_queued_without_a_user_key_or_consent() {
        let s = setup(&[("t1", None)]);
        let ids = strings(&["t1"]);
        s.lookup.set_user_key("").unwrap();
        assert!(matches!(
            s.lookup.start(&ids, false),
            Err(ReferenceError::NoUserKey)
        ));
        assert_eq!(s.queue_items(), 0);
        s.lookup.set_user_key("my-key").unwrap();
        lock(&s.db)
            .execute(
                "DELETE FROM sb_settings WHERE key = 'reference.consent'",
                [],
            )
            .unwrap();
        assert!(matches!(
            s.lookup.start(&ids, true),
            Err(ReferenceError::NotConfirmed)
        ));
        assert_eq!(s.queue_items(), 0);
        assert!(s.spawner.job_tracks().is_empty());
    }

    #[test]
    fn tracks_with_a_fingerprint_are_looked_up_while_others_are_fingerprinted() {
        let s = setup_held(&[("t1", None), ("t2", Some("known"))]);
        let started = s.start(&["t1", "t2"]);
        assert_eq!((started.queued, started.fingerprint_first), (1, 1));
        let first = s.progress(|_| true);
        assert_eq!((first.left, first.fingerprinting), (2, 1));
        // t2 is done while t1's Fingerprint is still being computed.
        loop {
            match s.next() {
                LookupEvent::Track { track_id } => {
                    assert_eq!(track_id, "t2");
                    break;
                }
                LookupEvent::Finished { .. } => panic!("finished first"),
                LookupEvent::Progress { .. } => {}
            }
        }
        assert_eq!(s.spawner.running(), 1);
        let events = s.quiet();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, LookupEvent::Finished { .. })),
            "the run waits for t1: {events:?}"
        );
        let progress = s.lookup.status().unwrap().progress.unwrap();
        assert_eq!((progress.done, progress.fingerprinting), (1, 1));

        s.spawner.release();
        let (summary, tracks) = s.finish();
        assert_eq!((summary.matched, tracks), (2, vec!["t1".to_owned()]));
    }

    #[test]
    fn a_fingerprint_that_never_arrives_is_counted_and_the_rest_carry_on() {
        let s = setup_held(&[
            ("broken1", None),
            ("t1", None),
            ("t2", None),
            ("t3", None),
            ("t4", None),
            ("t5", Some("known")),
        ]);
        s.one_at_a_time();
        s.start(&["t5", "broken1", "t1", "t2", "t3", "t4"]);
        assert_eq!(s.spawner.job_tracks(), ["broken1"]);
        // Removed while queued.
        s.queue
            .control(QueueAction::RemoveItem {
                item_id: s.item("t3"),
            })
            .unwrap();
        // Fails.
        s.spawner.release();
        // Killed.
        s.queue
            .control(QueueAction::KillItem {
                item_id: s.item("t1"),
            })
            .unwrap();
        assert_eq!(s.spawner.job_tracks(), ["broken1", "t1", "t2"]);
        // Canceled from the Processing tab.
        s.queue.control(QueueAction::Stop).unwrap();
        // Fingerprinted.
        s.spawner.release();

        let (summary, tracks) = s.finish();
        assert_eq!(
            summary,
            Summary {
                matched: 2,
                with_values: 2,
                not_fingerprinted: 4,
                ..Summary::default()
            }
        );
        assert_eq!(tracks.len(), 2);
        assert!(tracks.contains(&"t2".to_owned()) && tracks.contains(&"t5".to_owned()));
        for id in ["broken1", "t1", "t3", "t4"] {
            assert_eq!(s.status(id), None, "{id}: no lookup failure is stored");
        }
        assert_eq!(s.sent().len(), 2);

        // The next lookup tries them again.
        let started = s.start(&["broken1", "t1", "t3", "t4"]);
        assert_eq!(started.fingerprint_first, 4);
        assert_eq!(s.items("t1"), ["killed", "pending"]);
        s.lookup.stop();
        s.finish();
    }

    #[test]
    fn stopping_cancels_only_the_queued_fingerprints_the_run_created() {
        let s = setup_held(&[("t1", None), ("t2", None), ("t3", None), ("user1", None)]);
        s.one_at_a_time();
        s.start(&["t1", "t2", "t3"]);
        // The user queues their own analysis behind it.
        s.queue.enqueue(&strings(&["user1"]), false).unwrap();
        assert_eq!(s.spawner.job_tracks(), ["t1"]);

        s.lookup.stop();
        assert_eq!(s.items("t2"), ["canceled"]);
        assert_eq!(s.items("t3"), ["canceled"]);
        assert_eq!(s.items("t1"), ["running"], "a running item finishes");
        assert_eq!(s.items("user1"), ["pending"], "the user's item stays");
        let (summary, tracks) = s.finish();
        assert_eq!((summary.left, summary.is_canceled), (3, true));
        assert!(tracks.is_empty());

        s.spawner.release();
        assert_eq!(s.items("t1"), ["done"]);
        assert_eq!(s.fingerprint("t1").as_deref(), Some("known"), "it keeps it");
        assert_eq!(s.spawner.job_tracks(), ["t1", "user1"]);
        assert!(s.quiet().is_empty(), "the ended run does nothing more");
        assert!(s.sent().is_empty());
        assert_eq!(s.status("t1"), None);
        s.spawner.release();
    }

    #[test]
    fn a_refused_key_cancels_the_queued_fingerprints_the_run_created() {
        let s = setup_held(&[
            ("t0", Some("refused")),
            ("t1", None),
            ("t2", None),
            ("t3", None),
        ]);
        s.one_at_a_time();
        s.start(&["t0", "t1", "t2", "t3"]);
        let (summary, _) = s.finish();
        assert_eq!(summary.stopped.as_deref(), Some("Key refused"));
        assert_eq!(summary.left, 4);
        assert_eq!(s.items("t1"), ["running"]);
        assert_eq!(s.items("t2"), ["canceled"]);
        assert_eq!(s.items("t3"), ["canceled"]);
        s.spawner.release();
        assert_eq!(s.items("t1"), ["done"]);
        assert_eq!(s.sent(), ["refused"]);
    }

    #[test]
    fn clear_local_db_ends_a_run_waiting_for_fingerprints() {
        let s = setup_held(&[("t1", None)]);
        s.start(&["t1"]);
        // A worker the kill doesn't reach in time: it still reports.
        let (job, on_phase, done) = lock(&s.spawner.held).remove(0);
        s.lookup.abandon();
        s.queue.abandon();
        {
            let mut conn = lock(&s.db);
            crate::library::local_db::clear_local_db(&mut conn).unwrap();
            crate::library::local_db::test_support::resync(&mut conn, &["t1"]);
        }
        s.queue.resume_after_clear();
        s.spawner.run(&job, on_phase, done);
        threads_done(&s);

        assert_eq!(reference_rows(&s), 0);
        assert_eq!(
            s.fingerprint("t1"),
            None,
            "the late Fingerprint isn't stored"
        );
        assert_eq!(s.queue_items(), 0);
        let finished: Vec<Summary> = s
            .quiet()
            .into_iter()
            .filter_map(|e| match e {
                LookupEvent::Finished { summary } => Some(summary),
                _ => None,
            })
            .collect();
        assert_eq!(finished.len(), 1);
        assert!(finished[0].is_canceled);
        assert!(s.sent().is_empty());
    }

    #[test]
    fn after_a_restart_a_lookup_does_not_resume_by_itself() {
        let s = setup_held(&[("t1", None), ("t2", None)]);
        s.one_at_a_time();
        s.start(&["t1", "t2"]);
        // SyncBox quits mid-run.
        s.lookup.abandon();

        let r = over_with(
            s.db.clone(),
            FAST,
            None,
            false,
            FakeSpawner::new(fingerprinted),
        );
        r.queue.restore().unwrap();
        assert_eq!(r.lookup.status().unwrap().progress, None);
        // The leftover items are ordinary Queue Items.
        r.queue.control(QueueAction::Resume).unwrap();
        assert_eq!(r.spawner.job_tracks(), ["t1", "t2"]);
        assert_eq!(r.fingerprint("t2").as_deref(), Some("known"));
        assert!(r.quiet().is_empty(), "no lookup event");
        assert!(r.sent().is_empty() && s.sent().is_empty(), "nothing sent");
        assert_eq!((r.status("t1"), r.status("t2")), (None, None));
    }

    #[test]
    fn ordinary_analysis_never_starts_a_lookup() {
        let s = setup(&[("t1", None)]);
        s.one_at_a_time();
        s.queue.enqueue(&strings(&["t1"]), false).unwrap();
        assert_eq!(s.fingerprint("t1").as_deref(), Some("known"));
        assert!(s.quiet().is_empty());
        assert!(s.sent().is_empty());
        assert_eq!(s.lookup.status().unwrap().progress, None);
    }

    #[test]
    fn a_track_the_user_already_queued_is_waited_for_not_queued_again() {
        let s = setup_held(&[("user0", None), ("t1", None)]);
        s.one_at_a_time();
        s.queue.enqueue(&strings(&["user0", "t1"]), false).unwrap();
        let started = s.start(&["t1"]);
        assert_eq!(started.fingerprint_first, 1);
        assert_eq!(s.items("t1"), ["pending"], "no second item");
        s.spawner.release();
        s.spawner.release();
        let (summary, tracks) = s.finish();
        assert_eq!((summary.matched, tracks), (1, vec!["t1".to_owned()]));
        assert_eq!(s.items("t1"), ["done"]);
        assert_eq!(s.queue_items(), 2);
    }

    #[test]
    fn stopping_leaves_a_user_queued_item_the_run_waits_for() {
        let s = setup_held(&[("user0", None), ("t1", None)]);
        s.one_at_a_time();
        s.queue.enqueue(&strings(&["user0", "t1"]), false).unwrap();
        s.start(&["t1"]);
        s.lookup.stop();
        let (summary, _) = s.finish();
        assert_eq!((summary.left, summary.is_canceled), (1, true));
        assert_eq!(s.items("t1"), ["pending"]);
        s.spawner.release();
        s.spawner.release();
        assert_eq!(s.items("t1"), ["done"]);
    }

    // ── Busy or paused queue ─────────────────────────────────────────────────

    /// As [`fingerprinted`], but computing only what the job's plan asks
    /// `syncbox` for: the Fingerprint, the bitrate, both or neither.
    fn planned(job: &Job) -> crate::analysis::worker::Outcome {
        use crate::analysis::worker::Outcome;
        let Outcome::Ran {
            decode_ms,
            mut runs,
            total_ms,
            audio_sec,
        } = fingerprinted(job)
        else {
            return fingerprinted(job);
        };
        let asked: Vec<Aspect> = job
            .engines
            .iter()
            .filter(|e| e.engine == "syncbox")
            .flat_map(|e| e.aspects.clone())
            .collect();
        let mut run = runs.remove(0);
        let fingerprint = run.result.unwrap_or_default();
        let mut results = Vec::new();
        if asked.contains(&Aspect::Bitrate) {
            results.push(AspectResult {
                aspect: Aspect::Bitrate,
                value: AspectValue::Number(320.0),
                confidence: None,
            });
        }
        if asked.contains(&Aspect::Fingerprint) {
            results.extend(fingerprint);
        }
        run.splits = vec![AspectSplit {
            aspects: asked.clone(),
            ms: 1,
        }];
        run.result = Ok(results);
        Outcome::Ran {
            decode_ms,
            runs: if asked.is_empty() {
                Vec::new()
            } else {
                vec![run]
            },
            total_ms,
            audio_sec,
        }
    }

    /// Its Analysis Queue holds each job, then computes what it asked for.
    fn setup_planned(tracks: &[(&str, Option<&str>)]) -> Setup {
        setup_using(tracks, FakeSpawner::holding_with(planned))
    }

    fn syncbox_plan(aspects: &[Aspect]) -> Plan {
        vec![("syncbox".into(), aspects.to_vec())]
    }

    impl Setup {
        /// The user queues their own analysis of these Tracks.
        fn user_queues(&self, ids: &[&str]) {
            self.queue.enqueue(&strings(ids), false).unwrap();
        }

        /// The user's analysis computes only the `syncbox` bitrate.
        fn bitrate_only(&self, parallelism: usize) {
            self.analysis_settings(&["syncbox"], &[("syncbox", Aspect::Bitrate)], parallelism);
        }

        fn queue_state(&self) -> String {
            crate::analysis::events::summary(&lock(&self.db))
                .unwrap()
                .state
                .into()
        }

        /// The plan stored for this Track's newest Queue Item.
        fn stored_plan(&self, id: &str) -> Option<String> {
            lock(&self.db)
                .query_row(
                    "SELECT engine_aspects FROM sb_analysis_queue WHERE track_id = ?1
                     ORDER BY id DESC",
                    [id],
                    |r| r.get(0),
                )
                .unwrap()
        }

        fn job_tracks(&self) -> Vec<String> {
            self.spawner.job_tracks()
        }
    }

    #[test]
    fn a_lookups_fingerprints_go_ahead_of_other_queued_items_in_its_order() {
        let tracks = ["u1", "u2", "u3", "t1", "t2", "t3", "t4"];
        let s = setup_held(&tracks.map(|id| (id, None)));
        s.one_at_a_time();
        s.user_queues(&["u1", "u2", "u3"]);
        s.start(&["t3", "t1", "t2"]);
        // A second start goes behind the run's own, but ahead of the user's.
        s.start(&["t4"]);
        assert_eq!(s.job_tracks(), ["u1"]);
        for _ in tracks {
            s.spawner.release();
        }
        assert_eq!(s.job_tracks(), ["u1", "t3", "t1", "t2", "t4", "u2", "u3"]);
        assert!(lock(&s.spawner.kills).is_empty(), "u1 wasn't interrupted");
        let (summary, _) = s.finish();
        assert_eq!(summary.matched, 4);
    }

    #[test]
    fn a_queued_item_without_the_fingerprint_gets_it_and_moves_forward() {
        let s = setup_planned(&[("u0", None), ("u1", None), ("t1", None)]);
        s.bitrate_only(1);
        s.user_queues(&["u0", "u1", "t1"]);
        let started = s.start(&["t1"]);
        assert_eq!(started.fingerprint_first, 1);
        assert_eq!(s.items("t1"), ["pending"], "no second item");
        for _ in 0..3 {
            s.spawner.release();
        }
        assert_eq!(
            s.jobs(),
            [
                ("u0".to_owned(), syncbox_plan(&[Aspect::Bitrate])),
                (
                    "t1".to_owned(),
                    syncbox_plan(&[Aspect::Bitrate, Aspect::Fingerprint])
                ),
                ("u1".to_owned(), syncbox_plan(&[Aspect::Bitrate])),
            ]
        );
        let (summary, tracks) = s.finish();
        assert_eq!((summary.matched, tracks), (1, vec!["t1".to_owned()]));
        assert_eq!(s.items("t1"), ["done"]);
    }

    #[test]
    fn a_queued_item_with_the_fingerprint_moves_forward_as_it_is() {
        let s = setup_planned(&[("u0", None), ("u1", None), ("t1", None)]);
        s.analysis_settings(
            &["syncbox"],
            &[
                ("syncbox", Aspect::Bitrate),
                ("syncbox", Aspect::Fingerprint),
            ],
            1,
        );
        s.user_queues(&["u0", "u1", "t1"]);
        let before = s.stored_plan("t1");
        s.start(&["t1"]);
        assert_eq!(s.stored_plan("t1"), before);
        for _ in 0..3 {
            s.spawner.release();
        }
        assert_eq!(s.job_tracks(), ["u0", "t1", "u1"]);
        let (summary, _) = s.finish();
        assert_eq!(summary.matched, 1);
        assert_eq!(s.items("t1"), ["done"]);
    }

    #[test]
    fn a_running_item_with_the_fingerprint_is_waited_for() {
        let s = setup_held(&[("t1", None)]);
        s.one_at_a_time();
        s.user_queues(&["t1"]);
        let started = s.start(&["t1"]);
        assert_eq!(started.fingerprint_first, 1);
        assert_eq!(s.items("t1"), ["running"]);
        assert!(
            s.quiet()
                .iter()
                .all(|e| !matches!(e, LookupEvent::Finished { .. }))
        );
        s.spawner.release();
        let (summary, _) = s.finish();
        assert_eq!(summary.matched, 1);
        assert_eq!(s.items("t1"), ["done"]);
        assert_eq!(s.job_tracks(), ["t1"]);
    }

    #[test]
    fn a_running_item_without_the_fingerprint_is_followed_by_one() {
        let s = setup_planned(&[("t1", None)]);
        s.bitrate_only(2);
        s.user_queues(&["t1"]);
        let started = s.start(&["t1"]);
        assert_eq!(started.fingerprint_first, 1);
        assert_eq!(s.items("t1"), ["running", "pending"]);
        // A slot is free, but never two items for one Track at once.
        assert_eq!(s.job_tracks(), ["t1"]);
        s.spawner.release();
        assert_eq!(
            s.fingerprint("t1"),
            None,
            "the user's item had no Fingerprint"
        );
        assert_eq!(
            s.jobs(),
            [
                ("t1".to_owned(), syncbox_plan(&[Aspect::Bitrate])),
                ("t1".to_owned(), fingerprint_only()),
            ]
        );
        s.spawner.release();
        let (summary, _) = s.finish();
        assert_eq!(summary.matched, 1);
        assert_eq!(s.items("t1"), ["done", "done"]);
    }

    #[test]
    fn queued_items_stored_in_the_older_form_are_handled_too() {
        let s = setup_planned(&[("u0", None), ("u1", None), ("t1", None), ("t2", None)]);
        s.bitrate_only(1);
        s.user_queues(&["u0", "u1"]);
        lock(&s.db)
            .execute_batch(
                "INSERT INTO sb_analysis_queue (track_id, status, queued_at, engines, aspects, position)
                     VALUES ('t1', 'pending', 1, '[\"syncbox\"]', '[\"bitrate\"]',
                             (SELECT MAX(position) + 1 FROM sb_analysis_queue));
                 INSERT INTO sb_analysis_queue (track_id, status, queued_at, position)
                     VALUES ('t2', 'pending', 1,
                             (SELECT MAX(position) + 1 FROM sb_analysis_queue));",
            )
            .unwrap();
        s.start(&["t1", "t2"]);
        assert_eq!(s.items("t1"), ["pending"]);
        assert_eq!(s.items("t2"), ["pending"]);
        assert_eq!(
            s.stored_plan("t2"),
            None,
            "it already computes the Fingerprint"
        );
        for _ in 0..4 {
            s.spawner.release();
        }
        assert_eq!(s.job_tracks(), ["u0", "t1", "t2", "u1"]);
        let jobs = s.jobs();
        assert_eq!(
            jobs[1].1,
            syncbox_plan(&[Aspect::Bitrate, Aspect::Fingerprint])
        );
        let everything: Plan = crate::analysis::queue::stored_plan(None, None, None)
            .into_iter()
            .map(|e| (e.engine, e.aspects))
            .collect();
        assert_eq!(jobs[2].1, everything, "it runs as it always would");
        let (summary, _) = s.finish();
        assert_eq!(summary.matched, 2);
    }

    #[test]
    fn stopping_never_cancels_an_item_the_user_queued() {
        let s = setup_planned(&[("u0", None), ("t1", None), ("t2", None)]);
        s.bitrate_only(1);
        s.user_queues(&["u0", "t1"]);
        s.start(&["u0", "t1", "t2"]);
        // u0 runs without the Fingerprint: it gets a follow-up.
        assert_eq!(s.items("u0"), ["running", "pending"]);
        s.lookup.stop();
        let (summary, _) = s.finish();
        assert_eq!((summary.left, summary.is_canceled), (3, true));
        assert_eq!(s.items("u0"), ["running", "canceled"], "the follow-up");
        assert_eq!(s.items("t2"), ["canceled"]);
        assert_eq!(s.items("t1"), ["pending"], "the user's item stays");
        assert!(lock(&s.spawner.kills).is_empty());
        s.spawner.release();
        s.spawner.release();
        assert_eq!(
            s.jobs()[1],
            (
                "t1".to_owned(),
                syncbox_plan(&[Aspect::Bitrate, Aspect::Fingerprint])
            ),
            "it keeps the Fingerprint"
        );
        assert!(s.sent().is_empty());
    }

    #[test]
    fn a_paused_queue_stays_paused_and_progress_says_so_until_resumed() {
        let s = setup(&[("u1", None), ("t1", None), ("t2", Some("known"))]);
        s.one_at_a_time();
        // The user pauses with items queued.
        s.queue.store(&strings(&["u1"]), false).unwrap();
        s.queue.control(QueueAction::Pause).unwrap();
        s.start(&["t1", "t2"]);
        assert_eq!(s.queue_state(), "paused");
        let first = s.progress(|_| true);
        assert!(first.queue_paused);
        // t2 has a Fingerprint, so it is looked up anyway.
        let after_t2 = s.progress(|p| p.done == 1);
        assert_eq!((after_t2.fingerprinting, after_t2.queue_paused), (1, true));
        assert!(
            s.quiet()
                .iter()
                .all(|e| !matches!(e, LookupEvent::Finished { .. })),
            "the run waits for t1"
        );
        assert!(s.job_tracks().is_empty(), "nothing ran");
        assert!(s.lookup.status().unwrap().progress.unwrap().queue_paused);

        s.queue.control(QueueAction::Resume).unwrap();
        s.progress(|p| !p.queue_paused);
        let (summary, tracks) = s.finish();
        assert_eq!((summary.matched, tracks), (2, vec!["t1".to_owned()]));
        assert_eq!(s.job_tracks(), ["t1", "u1"]);
    }

    #[test]
    fn progress_drops_the_pause_note_right_after_resume() {
        let s = setup_held(&[("t1", None)]);
        s.one_at_a_time();
        s.queue.store(&strings(&["t1"]), false).unwrap();
        s.queue.control(QueueAction::Pause).unwrap();
        s.start(&["t1"]);
        assert!(s.progress(|_| true).queue_paused);
        s.queue.control(QueueAction::Resume).unwrap();
        // t1 runs, held, so only the Resume changed progress.
        let resumed = s.progress(|_| true);
        assert_eq!((resumed.queue_paused, resumed.fingerprinting), (false, 1));
        // Paused again while t1 runs: the run is held up again.
        s.queue.control(QueueAction::Pause).unwrap();
        assert!(s.progress(|_| true).queue_paused);
        s.spawner.release();
        let (summary, _) = s.finish();
        assert_eq!(summary.matched, 1);
    }

    #[test]
    fn progress_follows_the_queue_while_ready_tracks_are_looked_up() {
        let s = setup(&[
            ("u1", None),
            ("t1", None),
            ("t2", Some("known")),
            ("t3", Some("known")),
            ("t4", Some("known")),
        ]);
        let (release, gate): (Sender<()>, _) = channel();
        let s = over_with(
            s.db,
            FAST,
            Some(gate),
            false,
            FakeSpawner::new(fingerprinted),
        );
        s.queue.store(&strings(&["u1"]), false).unwrap();
        s.queue.control(QueueAction::Pause).unwrap();
        s.start(&["t1", "t2", "t3", "t4"]);
        assert!(s.progress(|_| true).queue_paused);
        while s.sent().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        // Resumed during t2's request, with t3 and t4 still ready.
        s.queue.control(QueueAction::Resume).unwrap();
        release.send(()).unwrap();
        let after_t2 = s.progress(|p| p.done == 1);
        assert_eq!(
            (
                after_t2.queue_paused,
                after_t2.fingerprinting,
                after_t2.left
            ),
            (false, 0, 3)
        );
        for _ in 0..3 {
            release.send(()).unwrap();
        }
        let (summary, tracks) = s.finish();
        assert_eq!(summary.matched, 4);
        assert_eq!(tracks, ["t3", "t4", "t1"], "t1 goes after those ready");
    }

    #[test]
    fn progress_follows_the_queue_while_waiting_to_try_again() {
        let s = setup(&[("u1", None), ("t1", None), ("t2", Some("offline"))]);
        let slow = Backoff {
            first: Duration::from_secs(60),
            waits: 3,
        };
        let s = over(s.db, slow, None);
        s.queue.store(&strings(&["u1"]), false).unwrap();
        s.queue.control(QueueAction::Pause).unwrap();
        s.start(&["t1", "t2"]);
        assert!(s.progress(|p| p.waiting.is_some()).queue_paused);
        s.queue.control(QueueAction::Resume).unwrap();
        let resumed = s.progress(|p| !p.queue_paused && p.fingerprinting == 0);
        assert!(resumed.waiting.is_some(), "the wait goes on");
        assert_eq!(s.sent(), ["offline"], "and nothing is sent early");
        s.lookup.stop();
        let (summary, _) = s.finish();
        assert_eq!((summary.left, summary.is_canceled), (2, true));
    }

    #[test]
    fn a_pause_left_on_an_idle_queue_is_lifted_by_a_lookup() {
        let s = setup(&[("t1", None)]);
        s.queue.control(QueueAction::Pause).unwrap();
        let paused = || crate::analysis::settings::paused(&lock(&s.db));
        assert!(paused());
        let (_, summary, _) = s.run(&["t1"]);
        assert_eq!(summary.matched, 1);
        assert!(!paused(), "the pause was lifted");
        assert_eq!(s.job_tracks(), ["t1"]);
    }

    #[test]
    fn a_paused_queue_holding_nothing_up_is_not_mentioned() {
        let s = setup(&[("u1", None), ("t1", Some("known"))]);
        s.one_at_a_time();
        s.queue.store(&strings(&["u1"]), false).unwrap();
        s.queue.control(QueueAction::Pause).unwrap();
        s.start(&["t1"]);
        loop {
            match s.next() {
                LookupEvent::Progress { progress } => assert!(!progress.queue_paused),
                LookupEvent::Finished { summary } => {
                    assert_eq!(summary.matched, 1);
                    break;
                }
                LookupEvent::Track { .. } => {}
            }
        }
        assert_eq!(s.queue_state(), "paused");
    }
}
