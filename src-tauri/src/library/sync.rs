//! Sync: bring the Rekordbox Library into the Local DB. One-way.

use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use serde::Serialize;

use super::error::{ClearError, SyncError};
use super::{local_db, rekordbox};

/// Sync phases, in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Playlists,
    Tracks,
    Cues,
}

/// Sent to the UI as the `sync-progress` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub phase: Phase,
    pub done: usize,
    pub total: usize,
}

impl Progress {
    pub fn new(phase: Phase, done: usize, total: usize) -> Self {
        Self { phase, done, total }
    }
}

/// Counts of what a Sync copied.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SyncSummary {
    pub playlists: usize,
    pub tracks: usize,
    pub cues: usize,
}

/// What the Local DB is busy with. Only one of them runs at a time.
const IDLE: u8 = 0;
const SYNCING: u8 = 1;
const CLEARING: u8 = 2;

/// The Local DB plus a guard so only one Sync, or Clear Local DB, runs at a
/// time.
pub struct Library {
    /// Shared with the Analysis Queue, which writes results from its own
    /// threads.
    pub db: Arc<Mutex<Connection>>,
    /// [`IDLE`], [`SYNCING`] or [`CLEARING`].
    busy: AtomicU8,
}

impl Library {
    pub fn new(conn: Connection) -> Self {
        Self {
            db: Arc::new(Mutex::new(conn)),
            busy: AtomicU8::new(IDLE),
        }
    }

    pub fn shared_db(&self) -> Arc<Mutex<Connection>> {
        self.db.clone()
    }

    pub fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the lock can't leave a half-written Sync behind
        // (the transaction rolls back), so a poisoned lock is safe to reuse.
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Claims the Local DB for `what`, or says what it's busy with.
    fn claim(&self, what: u8) -> Result<(), u8> {
        self.busy
            .compare_exchange(IDLE, what, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
    }

    fn release(&self) {
        self.busy.store(IDLE, Ordering::Release);
    }

    /// Run a Sync from the `master.db` at `master_db`. Rekordbox is read before
    /// the Local DB is locked, so reads of the Local DB keep working meanwhile.
    pub fn sync(
        &self,
        master_db: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<SyncSummary, SyncError> {
        match self.claim(SYNCING) {
            Ok(()) => {}
            Err(CLEARING) => return Err(SyncError::Clearing),
            Err(_) => return Err(SyncError::AlreadyRunning),
        }
        let result = (|| {
            let snapshot = rekordbox::read_snapshot(master_db, progress)?;
            local_db::replace_library(&mut self.conn(), &snapshot, progress)?;
            Ok(SyncSummary {
                playlists: snapshot.playlists.len(),
                tracks: snapshot.tracks.len(),
                cues: snapshot.cues.len(),
            })
        })();
        self.release();
        result
    }

    /// Clear Local DB: calls `stop_work` to stop everything that could still
    /// write, empties the Local DB but for Settings
    /// ([`local_db::clear_local_db`]), gives the space back, then calls
    /// `after`. `stop_work` runs before the Local DB is locked, and nothing
    /// holds it then. Refused while a Sync runs, and no Sync can start until
    /// it returns. `after` runs only if the Local DB was cleared.
    pub fn clear(&self, stop_work: impl FnOnce(), after: impl FnOnce()) -> Result<(), ClearError> {
        if self.claim(CLEARING).is_err() {
            return Err(ClearError::SyncRunning);
        }
        let result = (|| {
            stop_work();
            local_db::clear_local_db(&mut self.conn())?;
            local_db::reclaim_space(&self.conn());
            after();
            Ok(())
        })();
        self.release();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::local_db::test_support::synced_db;

    #[test]
    fn clear_is_refused_while_a_sync_runs() {
        let library = Library::new(synced_db(&["t1"]));
        library.claim(SYNCING).unwrap();
        let mut stopped = false;
        let result = library.clear(|| stopped = true, || {});
        assert!(matches!(result, Err(ClearError::SyncRunning)));
        assert!(!stopped, "no work is stopped when the clear is refused");
        assert!(!local_db::is_empty(&library.conn()).unwrap());
    }

    #[test]
    fn sync_is_refused_while_clearing() {
        let library = Library::new(synced_db(&["t1"]));
        let mut synced = None;
        library
            .clear(
                || {
                    synced = Some(library.sync(Path::new("missing/master.db"), &mut |_| {}));
                },
                || {},
            )
            .unwrap();
        assert!(matches!(synced, Some(Err(SyncError::Clearing))));
    }

    #[test]
    fn clear_empties_the_local_db_then_calls_after() {
        let library = Library::new(synced_db(&["t1"]));
        let mut order = Vec::new();
        let order_cell = std::cell::RefCell::new(&mut order);
        library
            .clear(
                || order_cell.borrow_mut().push("stop"),
                || {
                    assert!(local_db::is_empty(&library.conn()).unwrap());
                    order_cell.borrow_mut().push("after");
                },
            )
            .unwrap();
        assert_eq!(order, ["stop", "after"]);
        // Released: another clear is allowed.
        library.clear(|| {}, || {}).unwrap();
    }

    #[test]
    fn failed_clear_releases_and_skips_after() {
        let library = Library::new(synced_db(&["t1"]));
        library
            .conn()
            .execute_batch(
                "CREATE TRIGGER no_delete BEFORE DELETE ON rb_track
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .unwrap();
        let mut after = false;
        let result = library.clear(|| {}, || after = true);
        assert!(matches!(result, Err(ClearError::LocalDb(_))));
        assert!(!after);
        assert!(!local_db::is_empty(&library.conn()).unwrap());
        assert!(library.claim(SYNCING).is_ok(), "released after failing");
    }
}
