//! Running a Reference Lookup: one background thread that looks Tracks up one
//! at a time and stores how each ended.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::store::{self, Outcome};
use super::{LookupError, Query, ReferenceSource};
use crate::analysis::fingerprint::Fingerprint;
use crate::analysis::queue::SharedDb;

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
}

/// What starting a lookup did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    pub queued: usize,
    /// Left out: they have to be analysed first.
    pub without_fingerprint: usize,
    /// Already waiting in the current run.
    pub already: usize,
}

/// How a run went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub matched: usize,
    pub no_match: usize,
    pub failed: usize,
    /// Why it ended before every Track was looked up.
    pub stopped: Option<String>,
}

/// Sent to the UI as a run goes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum LookupEvent {
    /// This Track's lookup ended and is stored.
    #[serde(rename_all = "camelCase")]
    Track { track_id: String },
    /// The run is over.
    Finished { summary: Summary },
}

struct Item {
    track_id: String,
    fingerprint: Fingerprint,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Item>,
    is_running: bool,
    summary: Summary,
}

pub struct ReferenceLookup {
    db: SharedDb,
    /// `None` in a build without an application key.
    source: Option<Box<dyn ReferenceSource>>,
    state: Mutex<State>,
    on_event: Box<dyn Fn(LookupEvent) + Send + Sync>,
}

/// A poisoned lock is safe to reuse: no update leaves the data half changed.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ReferenceLookup {
    pub fn new(
        db: SharedDb,
        source: Option<Box<dyn ReferenceSource>>,
        on_event: impl Fn(LookupEvent) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            source,
            state: Mutex::default(),
            on_event: Box::new(on_event),
        })
    }

    pub fn status(&self) -> rusqlite::Result<Status> {
        let conn = lock(&self.db);
        Ok(Status {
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

    /// Looks these Tracks up in the background, after any already waiting.
    /// Fails before any request when something is missing.
    pub fn start(self: &Arc<Self>, track_ids: &[String]) -> Result<Started, ReferenceError> {
        if self.source.is_none() {
            return Err(ReferenceError::NoAppKey);
        }
        let mut found = Vec::new();
        let mut started = Started {
            queued: 0,
            without_fingerprint: 0,
            already: 0,
        };
        {
            let conn = lock(&self.db);
            if store::user_key(&conn)?.is_none() {
                return Err(ReferenceError::NoUserKey);
            }
            if !store::consented(&conn)? {
                return Err(ReferenceError::NotConfirmed);
            }
            for id in track_ids {
                match store::fingerprint(&conn, id)? {
                    Some(fingerprint) => found.push(Item {
                        track_id: id.clone(),
                        fingerprint,
                    }),
                    None => started.without_fingerprint += 1,
                }
            }
        }
        let mut state = lock(&self.state);
        for item in found {
            if state.pending.iter().any(|p| p.track_id == item.track_id) {
                started.already += 1;
            } else {
                state.pending.push_back(item);
                started.queued += 1;
            }
        }
        if !state.is_running && !state.pending.is_empty() {
            state.is_running = true;
            let this = self.clone();
            std::thread::spawn(move || this.run());
        }
        Ok(started)
    }

    fn run(&self) {
        loop {
            let item = {
                let mut state = lock(&self.state);
                match state.pending.pop_front() {
                    Some(item) => item,
                    None => {
                        state.is_running = false;
                        let summary = std::mem::take(&mut state.summary);
                        drop(state);
                        (self.on_event)(LookupEvent::Finished { summary });
                        return;
                    }
                }
            };
            if let Err(e) = self.look_up(&item) {
                log::warn!("Reference Lookup stopped: {e}");
                let mut state = lock(&self.state);
                state.pending.clear();
                state.summary.stopped = Some(e);
            }
        }
    }

    /// Looks one Track up and stores how it ended. An `Err` ends the run.
    fn look_up(&self, item: &Item) -> Result<(), String> {
        let source = self
            .source
            .as_ref()
            .ok_or_else(|| ReferenceError::NoAppKey.to_string())?;
        let db_error = |e: rusqlite::Error| ReferenceError::LocalDb(e).to_string();
        let user_key = store::user_key(&lock(&self.db))
            .map_err(db_error)?
            .ok_or_else(|| ReferenceError::NoUserKey.to_string())?;
        // No lock is held during the request.
        let outcome = match source.look_up(&Query {
            fingerprint: &item.fingerprint.fingerprint,
            duration_sec: item.fingerprint.duration_sec,
            user_key: &user_key,
        }) {
            Ok(Some(m)) => Outcome::Matched(m),
            Ok(None) => Outcome::NoMatch,
            Err(LookupError::KeyRefused(message)) => return Err(message),
            Err(e) => Outcome::Failed(e.to_string()),
        };
        store::save(
            &lock(&self.db),
            &item.track_id,
            &item.fingerprint.fingerprint,
            &outcome,
            now_ms(),
        )
        .map_err(db_error)?;
        {
            let summary = &mut lock(&self.state).summary;
            match outcome {
                Outcome::Matched(_) => summary.matched += 1,
                Outcome::NoMatch => summary.no_match += 1,
                Outcome::Failed(_) => summary.failed += 1,
            }
        }
        (self.on_event)(LookupEvent::Track {
            track_id: item.track_id.clone(),
        });
        Ok(())
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use super::super::Match;
    use super::super::store::tests::{a_match, status, store_fingerprint};
    use super::*;
    use crate::library::local_db::test_support::synced_db;

    /// Each query's Fingerprint, length and user key.
    type Sent = Arc<Mutex<Vec<(String, f64, String)>>>;

    /// Answers by Fingerprint, and records what it was sent.
    #[derive(Default)]
    struct Fake {
        sent: Sent,
    }

    impl ReferenceSource for Fake {
        fn look_up(&self, q: &Query) -> Result<Option<Match>, LookupError> {
            lock(&self.sent).push((q.fingerprint.into(), q.duration_sec, q.user_key.into()));
            match q.fingerprint {
                "known" => Ok(Some(a_match("Song"))),
                "unknown" => Ok(None),
                "offline" => Err(LookupError::Retryable("No connection".into())),
                "refused" => Err(LookupError::KeyRefused("Key refused".into())),
                other => panic!("unexpected {other}"),
            }
        }
    }

    struct Setup {
        lookup: Arc<ReferenceLookup>,
        db: SharedDb,
        sent: Sent,
        events: Receiver<LookupEvent>,
    }

    /// A Local DB with these `(Track, Fingerprint)`s, a user key and consent.
    fn setup(tracks: &[(&str, Option<&str>)]) -> Setup {
        let ids: Vec<&str> = tracks.iter().map(|(id, _)| *id).collect();
        let conn = synced_db(&ids);
        for (id, fingerprint) in tracks {
            if let Some(f) = fingerprint {
                store_fingerprint(&conn, id, f);
            }
        }
        store::set_user_key(&conn, "my-key").unwrap();
        store::set_consented(&conn).unwrap();
        let db: SharedDb = Arc::new(Mutex::new(conn));
        let fake = Fake::default();
        let sent = fake.sent.clone();
        let (tx, events) = channel();
        let tx = Mutex::new(tx);
        let lookup = ReferenceLookup::new(db.clone(), Some(Box::new(fake)), move |e| {
            let _ = lock(&tx).send(e);
        });
        Setup {
            lookup,
            db,
            sent,
            events,
        }
    }

    impl Setup {
        /// Starts a lookup of these Tracks and waits for the run to end.
        fn run(&self, ids: &[&str]) -> (Started, Summary, Vec<String>) {
            let ids: Vec<String> = ids.iter().map(|s| (*s).into()).collect();
            let started = self.lookup.start(&ids).unwrap();
            let mut tracks = Vec::new();
            loop {
                match self.events.recv_timeout(Duration::from_secs(10)).unwrap() {
                    LookupEvent::Track { track_id } => tracks.push(track_id),
                    LookupEvent::Finished { summary } => return (started, summary, tracks),
                }
            }
        }

        fn status(&self, id: &str) -> Option<String> {
            status(&lock(&self.db), id)
        }
    }

    #[test]
    fn each_way_a_lookup_can_end_is_stored() {
        let s = setup(&[
            ("t1", Some("known")),
            ("t2", Some("unknown")),
            ("t3", Some("offline")),
            ("t4", None),
        ]);
        let (started, summary, tracks) = s.run(&["t1", "t2", "t3", "t4"]);
        assert_eq!(
            started,
            Started {
                queued: 3,
                without_fingerprint: 1,
                already: 0
            }
        );
        assert_eq!(
            summary,
            Summary {
                matched: 1,
                no_match: 1,
                failed: 1,
                stopped: None
            }
        );
        assert_eq!(tracks, ["t1", "t2", "t3"]);
        assert_eq!(s.status("t1").as_deref(), Some("matched"));
        assert_eq!(s.status("t2").as_deref(), Some("noMatch"));
        assert_eq!(s.status("t3").as_deref(), Some("failed"));
        assert_eq!(s.status("t4"), None);
        assert_eq!(lock(&s.sent)[0], ("known".into(), 200.0, "my-key".into()));
    }

    #[test]
    fn a_refused_key_ends_the_run_and_blames_no_track() {
        let s = setup(&[("t1", Some("refused")), ("t2", Some("known"))]);
        let (_, summary, tracks) = s.run(&["t1", "t2"]);
        assert_eq!(summary.stopped.as_deref(), Some("Key refused"));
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
            s.lookup.start(&ids),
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
            s.lookup.start(&ids),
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
        let lookup = ReferenceLookup::new(db, None, |_| {});
        let reason = lookup.status().unwrap().unavailable_reason.unwrap();
        assert!(reason.contains("application key"), "{reason}");
        assert!(matches!(
            lookup.start(&["t1".into()]),
            Err(ReferenceError::NoAppKey)
        ));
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
        let s = setup(&[("t1", None)]);
        let started = s.lookup.start(&["t1".into()]).unwrap();
        assert_eq!((started.queued, started.without_fingerprint), (0, 1));
        assert!(s.events.try_recv().is_err());
        assert!(!lock(&s.lookup.state).is_running);
    }
}
