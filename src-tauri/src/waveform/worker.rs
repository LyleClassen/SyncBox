//! Computes a Track's Peaks in the background on its first load, so playback
//! never waits for them.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter, Manager};

use super::commands::{PEAKS_FAILED_EVENT, PEAKS_READY_EVENT};
use super::compute::compute_peaks;
use super::peaks::{self, PeaksError, VERSION};
use crate::library::Library;
use crate::library::local_db;

struct Job {
    track_id: String,
    cancel: Arc<AtomicBool>,
}

/// Runs at most one Peaks job at a time. Kept in Tauri state.
#[derive(Default)]
pub struct PeaksWorker {
    running: Mutex<Option<Job>>,
    /// Bumped by [`Self::abandon`]. A job remembers the epoch it started in
    /// and writes nothing once it has changed.
    epoch: AtomicU64,
}

impl PeaksWorker {
    /// For Clear Local DB, before the Local DB is cleared: cancels the
    /// running job, and makes sure that no job started before now writes
    /// Peaks, even once a Sync brings its Track back.
    pub fn abandon(&self) {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = running.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Stores Peaks computed by a job started in `epoch`, unless the worker
    /// was abandoned since. Call with the Local DB locked (`conn`). Returns
    /// whether a row was written.
    fn write_if_current(
        &self,
        conn: &rusqlite::Connection,
        epoch: u64,
        track_id: &str,
        blob: &[u8],
        duration_sec: f64,
    ) -> rusqlite::Result<bool> {
        if self.epoch.load(Ordering::Acquire) != epoch {
            return Ok(false);
        }
        local_db::write_peaks(conn, track_id, blob, duration_sec, VERSION)
    }

    /// Makes sure `track_id` gets Peaks. Returns at once: if the Track has
    /// none stored, they're computed on a background thread, which sends
    /// [`PEAKS_READY_EVENT`] or [`PEAKS_FAILED_EVENT`] when done. A job for
    /// another Track is cancelled, so switching Tracks quickly doesn't pile up
    /// full-file decodes.
    pub fn ensure(&self, app: AppHandle, track_id: String, path: PathBuf) {
        let epoch = self.epoch.load(Ordering::Acquire);
        let stored = local_db::has_peaks(&app.state::<Library>().conn(), &track_id, VERSION);
        match stored {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => {
                log::warn!("Could not check stored Peaks for {track_id}: {e}");
                return;
            }
        }

        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = running.as_ref() {
            if job.track_id == track_id {
                return;
            }
            job.cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *running = Some(Job {
            track_id: track_id.clone(),
            cancel: cancel.clone(),
        });
        drop(running);

        let spawned = std::thread::Builder::new()
            .name("syncbox-peaks".into())
            .spawn({
                let app = app.clone();
                let track_id = track_id.clone();
                let cancel = cancel.clone();
                move || run(&app, epoch, &track_id, &path, &cancel)
            });
        if let Err(e) = spawned {
            log::warn!("Could not start computing Peaks for {track_id}: {e}");
            self.clear(&cancel);
        }
    }

    /// Forgets the running job if it's still the one with `cancel`.
    fn clear(&self, cancel: &Arc<AtomicBool>) {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if running
            .as_ref()
            .is_some_and(|job| Arc::ptr_eq(&job.cancel, cancel))
        {
            *running = None;
        }
    }
}

fn run(
    app: &AppHandle,
    epoch: u64,
    track_id: &str,
    path: &std::path::Path,
    cancel: &Arc<AtomicBool>,
) {
    // Decode without holding the Local DB lock; lock only to write.
    let result = compute_peaks(path, cancel).and_then(|p| {
        let blob = peaks::encode(&p.peaks);
        let library = app.state::<Library>();
        let conn = library.conn();
        Ok(app.state::<PeaksWorker>().write_if_current(
            &conn,
            epoch,
            track_id,
            &blob,
            p.duration_sec,
        )?)
    });
    app.state::<PeaksWorker>().clear(cancel);
    let _ = match result {
        Ok(true) => app.emit(
            PEAKS_READY_EVENT,
            serde_json::json!({ "trackId": track_id }),
        ),
        // The Track was removed by a Sync, or the Local DB cleared,
        // meanwhile; nobody is waiting.
        Ok(false) | Err(PeaksError::Cancelled) => Ok(()),
        Err(e) => {
            log::warn!("Could not compute Peaks for {track_id}: {e}");
            app.emit(
                PEAKS_FAILED_EVENT,
                serde_json::json!({ "trackId": track_id, "message": e.to_string() }),
            )
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::local_db::test_support::{count, resync, synced_db};

    #[test]
    fn peaks_started_before_a_clear_are_not_written_after_it() {
        let worker = PeaksWorker::default();
        let mut conn = synced_db(&["t1"]);
        let epoch = worker.epoch.load(Ordering::Acquire);

        worker.abandon();
        local_db::clear_local_db(&mut conn).unwrap();
        // The Sync after the clear brings the same Track back.
        resync(&mut conn, &["t1"]);

        assert!(
            !worker
                .write_if_current(&conn, epoch, "t1", &[0, 1], 1.0)
                .unwrap()
        );
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sb_peaks"), 0);

        // A job started after the clear writes as usual.
        let epoch = worker.epoch.load(Ordering::Acquire);
        assert!(
            worker
                .write_if_current(&conn, epoch, "t1", &[0, 1], 1.0)
                .unwrap()
        );
    }

    #[test]
    fn abandon_cancels_the_running_job() {
        let worker = PeaksWorker::default();
        let cancel = Arc::new(AtomicBool::new(false));
        *worker.running.lock().unwrap() = Some(Job {
            track_id: "t1".into(),
            cancel: cancel.clone(),
        });
        worker.abandon();
        assert!(cancel.load(Ordering::Relaxed));
        assert!(worker.running.lock().unwrap().is_none());
    }
}
