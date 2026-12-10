//! The `analysis-queue-changed` event the Processing tab listens to.
//!
//! The Analysis Queue reports each change as it happens; [`Throttle`]
//! gathers them and flushes at most once per interval, so a busy queue sends
//! about ten events a second however fast items move. Each event carries the
//! queue's summary and the changed items, or, when many changed at once
//! (thousands queued, say), no items, telling the tab to reload what it
//! shows. Neither ever carries thousands of rows: the tab pages items with
//! `analysis_snapshot`.

use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::Connection;
use serde::Serialize;

use super::settings;
use crate::library::local_db::{self, QueueItemRow, QueueSummary};

pub const QUEUE_CHANGED_EVENT: &str = "analysis-queue-changed";

/// More changed items than this in one event, and the event sends none.
pub const MAX_EVENT_ITEMS: usize = 100;

/// What changed in the Analysis Queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueChange {
    /// These Queue Items changed.
    Items(Vec<i64>),
    /// Items were added, removed or reordered: anything may have moved.
    All,
    /// Only the summary changed (the queue was paused or resumed).
    Summary,
}

/// The changes gathered since the last flush.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    pub items: BTreeSet<i64>,
    pub all: bool,
    pub summary: bool,
}

impl Changes {
    fn add(&mut self, change: QueueChange) {
        match change {
            QueueChange::Items(ids) => self.items.extend(ids),
            QueueChange::All => self.all = true,
            QueueChange::Summary => self.summary = true,
        }
    }

    fn is_empty(&self) -> bool {
        !self.all && !self.summary && self.items.is_empty()
    }
}

/// The event's payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueChanged {
    pub summary: QueueSummary,
    /// The changed items, or `None` when the tab should reload its pages.
    pub items: Option<Vec<QueueItemRow>>,
}

/// The queue's summary, with the stored Parallelism and pause.
pub fn summary(conn: &Connection) -> rusqlite::Result<QueueSummary> {
    local_db::analysis_summary(
        conn,
        settings::parallelism(conn) as i64,
        settings::paused(conn),
    )
}

/// Reads what to send for `changes`.
pub fn queue_changed(conn: &Connection, changes: &Changes) -> rusqlite::Result<QueueChanged> {
    let items = if changes.all || changes.items.len() > MAX_EVENT_ITEMS {
        None
    } else {
        let ids: Vec<i64> = changes.items.iter().copied().collect();
        Some(local_db::analysis_items_by_id(conn, &ids)?)
    };
    Ok(QueueChanged {
        summary: summary(conn)?,
        items,
    })
}

#[derive(Default)]
struct State {
    changes: Changes,
    closed: bool,
}

/// Gathers [`QueueChange`]s and hands them to `flush` on its own thread, at
/// most once per interval. The first change after a quiet spell goes out at
/// once.
pub struct Throttle {
    state: Arc<(Mutex<State>, Condvar)>,
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Throttle {
    pub fn start(interval: Duration, flush: impl Fn(Changes) + Send + 'static) -> Self {
        let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let shared = state.clone();
        std::thread::Builder::new()
            .name("analysis-events".into())
            .spawn(move || {
                let (m, cv) = &*shared;
                loop {
                    let changes = {
                        let mut s = lock(m);
                        while s.changes.is_empty() && !s.closed {
                            s = cv.wait(s).unwrap_or_else(|e| e.into_inner());
                        }
                        if s.changes.is_empty() {
                            return;
                        }
                        std::mem::take(&mut s.changes)
                    };
                    flush(changes);
                    std::thread::sleep(interval);
                }
            })
            .expect("could not start the analysis events thread");
        Self { state }
    }

    pub fn notify(&self, change: QueueChange) {
        let (m, cv) = &*self.state;
        lock(m).changes.add(change);
        cv.notify_one();
    }
}

impl Drop for Throttle {
    /// Flushes what's left, then stops the thread.
    fn drop(&mut self) {
        let (m, cv) = &*self.state;
        lock(m).closed = true;
        cv.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::library::local_db::test_support::synced_db;

    #[test]
    fn a_burst_of_changes_is_one_or_two_flushes() {
        let (tx, rx) = mpsc::channel();
        let throttle = Throttle::start(Duration::from_millis(200), move |c| tx.send(c).unwrap());
        for id in 0..50 {
            throttle.notify(QueueChange::Items(vec![id, id]));
        }
        throttle.notify(QueueChange::All);
        drop(throttle);

        let flushes: Vec<Changes> = rx.iter().collect();
        assert!(
            (1..=2).contains(&flushes.len()),
            "{} flushes",
            flushes.len()
        );
        let mut seen = Changes::default();
        for c in flushes {
            seen.all |= c.all;
            seen.items.extend(c.items);
        }
        assert!(seen.all);
        assert_eq!(seen.items, (0..50).collect());
    }

    #[test]
    fn changes_after_a_flush_wait_for_the_interval() {
        let (tx, rx) = mpsc::channel();
        let throttle = Throttle::start(Duration::from_millis(300), move |c| {
            tx.send((std::time::Instant::now(), c)).unwrap()
        });
        throttle.notify(QueueChange::Items(vec![1]));
        let (first, _) = rx.recv().unwrap();
        throttle.notify(QueueChange::Items(vec![2]));
        let (second, changes) = rx.recv().unwrap();
        assert!(second - first >= Duration::from_millis(300));
        assert_eq!(changes.items, BTreeSet::from([2]));
    }

    #[test]
    fn events_carry_the_changed_items_unless_too_many_changed() {
        let conn = synced_db(&["t1"]);
        conn.execute(
            "INSERT INTO sb_analysis_queue (id, track_id, status, queued_at) VALUES (7, 't1', 'pending', 1)",
            [],
        )
        .unwrap();
        let some = Changes {
            items: BTreeSet::from([7]),
            ..Default::default()
        };
        let event = queue_changed(&conn, &some).unwrap();
        assert_eq!(event.summary.queued, 1);
        let items = event.items.unwrap();
        assert_eq!((items.len(), items[0].status.as_str()), (1, "queued"));

        let many = Changes {
            items: (0..=MAX_EVENT_ITEMS as i64).collect(),
            ..Default::default()
        };
        assert_eq!(queue_changed(&conn, &many).unwrap().items, None);
        let all = Changes {
            items: BTreeSet::from([7]),
            all: true,
            ..Default::default()
        };
        assert_eq!(queue_changed(&conn, &all).unwrap().items, None);
        let summary_only = Changes {
            summary: true,
            ..Default::default()
        };
        assert_eq!(
            queue_changed(&conn, &summary_only).unwrap().items,
            Some(vec![]),
            "a summary-only change keeps the loaded pages"
        );
    }
}
