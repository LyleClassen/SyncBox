//! What Reference Lookup keeps in the Local DB: each Track's match, the
//! Reference Values published for it, the user's AcoustID key, and whether
//! they agreed to lookups.

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::{GenreVotes, Match, ReferenceValues, acousticbrainz, musicbrainz};
use crate::analysis::Aspect;
use crate::analysis::fingerprint::Fingerprint;
use crate::library::local_db::{read_setting, write_setting};

const USER_KEY_KEY: &str = "reference.acoustid_user_key";
const CONSENT_KEY: &str = "reference.consent";

/// How a lookup of one Track ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Matched(Match),
    NoMatch,
    Failed(String),
}

impl Outcome {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Matched(_) => "matched",
            Self::NoMatch => "noMatch",
            Self::Failed(_) => "failed",
        }
    }
}

/// A Track's last lookup, for the UI. A Track never looked up has none.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchRow {
    pub track_id: String,
    /// `matched`, `noMatch`, `failed`, or `rejected`: matched, but the user
    /// said the match is wrong. A rejected row keeps what was matched.
    pub status: String,
    pub score: Option<f64>,
    pub title: Option<String>,
    pub artist: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
    /// How fetching the matched recording's Reference Values last ended:
    /// `found`, `none` (nothing published) or `failed`. None when never
    /// fetched.
    pub values_status: Option<String>,
    pub reference_bpm: Option<f64>,
    /// Canonical, as Analysis Results store keys.
    pub reference_key: Option<String>,
    /// How fetching the matched recording's MusicBrainz genres last ended, as
    /// `values_status`.
    pub genres_status: Option<String>,
    /// MusicBrainz genres, most votes first.
    pub reference_genres: Option<Vec<GenreVotes>>,
}

/// A Track's stored Fingerprint, if it has a readable one.
pub fn fingerprint(conn: &Connection, track_id: &str) -> rusqlite::Result<Option<Fingerprint>> {
    let json: Option<String> = conn
        .prepare_cached(
            "SELECT value FROM sb_analysis_result
             WHERE track_id = ?1 AND engine = 'syncbox' AND aspect = ?2",
        )?
        .query_row([track_id, Aspect::Fingerprint.as_str()], |r| r.get(0))
        .optional()?;
    Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
}

/// Whether a run has to look a Track up.
#[derive(Debug, Clone, PartialEq)]
pub enum Need {
    /// Never looked up, or its Fingerprint has changed since.
    New(Fingerprint),
    /// The last lookup of this Fingerprint failed.
    Retry(Fingerprint),
    /// This Fingerprint already has an answer, maybe a rejected match.
    Answered(Fingerprint),
    /// Matched, but some source's Reference Values were never fetched, or
    /// fetching them failed. Needs no new AcoustID request.
    Values {
        fingerprint: Fingerprint,
        recording_id: String,
        /// The last fetch from one of the `missing` sources failed.
        failed_before: bool,
        /// The sources to fetch from, in the order given.
        missing: Vec<&'static str>,
    },
    /// It has to be analysed first.
    NoFingerprint,
}

/// What a run has to do for a Track, given the value `sources` it fetches
/// from. A match is answered once every source has answered for it.
pub fn need(conn: &Connection, track_id: &str, sources: &[&'static str]) -> rusqlite::Result<Need> {
    let Some(f) = fingerprint(conn, track_id)? else {
        return Ok(Need::NoFingerprint);
    };
    let row: Option<(String, Option<String>)> = conn
        .prepare_cached(
            "SELECT status, recording_id FROM sb_reference_match
             WHERE track_id = ?1 AND fingerprint = ?2",
        )?
        .query_row([track_id, &f.fingerprint], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match row {
        None => Need::New(f),
        Some((status, _)) if status == "failed" => Need::Retry(f),
        Some((status, Some(recording_id))) if status == "matched" => {
            let mut missing = Vec::new();
            let mut failed_before = false;
            for &source in sources {
                let fetched: Option<String> = conn
                    .prepare_cached(
                        "SELECT status FROM sb_reference_fetch
                         WHERE track_id = ?1 AND source = ?2 AND recording_id = ?3",
                    )?
                    .query_row([track_id, source, &recording_id], |r| r.get(0))
                    .optional()?;
                match fetched.as_deref() {
                    None => missing.push(source),
                    Some("failed") => {
                        missing.push(source);
                        failed_before = true;
                    }
                    Some(_) => {}
                }
            }
            if missing.is_empty() {
                Need::Answered(f)
            } else {
                Need::Values {
                    fingerprint: f,
                    recording_id,
                    failed_before,
                    missing,
                }
            }
        }
        Some(_) => Need::Answered(f),
    })
}

/// Stores how looking up `fingerprint` ended. Nothing is stored for a Track a
/// Sync has removed meanwhile. A match or no match replaces any earlier
/// answer, a rejected match included; a failure doesn't replace an earlier
/// answer for the same Fingerprint, so a rejected match stays rejected.
/// When the answer is replaced, the Reference Values of any other recording
/// go with it; a failure that keeps the answer keeps its values too.
pub fn save(
    conn: &Connection,
    track_id: &str,
    fingerprint: &str,
    outcome: &Outcome,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let found = match outcome {
        Outcome::Matched(m) => Some(m),
        _ => None,
    };
    let error = match outcome {
        Outcome::Failed(e) => Some(e),
        _ => None,
    };
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "INSERT INTO sb_reference_match
             (track_id, status, acoustid, score, recording_id, title, artist, error,
              fingerprint, looked_up_at)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10
         WHERE EXISTS (SELECT 1 FROM rb_track WHERE id = ?1)
         ON CONFLICT (track_id) DO UPDATE SET
             status = excluded.status, acoustid = excluded.acoustid, score = excluded.score,
             recording_id = excluded.recording_id, title = excluded.title,
             artist = excluded.artist, error = excluded.error,
             fingerprint = excluded.fingerprint, looked_up_at = excluded.looked_up_at
         WHERE excluded.status <> 'failed' OR status = 'failed'
             OR fingerprint <> excluded.fingerprint",
        params![
            track_id,
            outcome.status(),
            found.map(|m| &m.acoustid),
            found.map(|m| m.score),
            found.map(|m| &m.recording_id),
            found.and_then(|m| m.title.as_ref()),
            found.and_then(|m| m.artist.as_ref()),
            error,
            fingerprint,
            now_ms,
        ],
    )?;
    // Only when the row really changed: a kept answer keeps its values.
    if changed > 0 {
        let recording_id = found.map(|m| &m.recording_id);
        for table in ["sb_reference_value", "sb_reference_fetch"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE track_id = ?1 AND recording_id IS NOT ?2"),
                params![track_id, recording_id],
            )?;
        }
    }
    tx.commit()
}

/// Stores how fetching `recording_id`'s Reference Values from `source` ended;
/// `Ok(None)` means nothing is published. An answer replaces the Track's
/// earlier values from that source; a failure keeps them. Other sources'
/// values are never touched. Nothing is stored for a Track a Sync has
/// removed, or one matched to another recording meanwhile.
pub fn save_values(
    conn: &Connection,
    track_id: &str,
    source: &str,
    recording_id: &str,
    result: &Result<Option<ReferenceValues>, String>,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    let current: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sb_reference_match m JOIN rb_track t ON t.id = m.track_id
                        WHERE m.track_id = ?1 AND m.recording_id = ?2)",
        [track_id, recording_id],
        |r| r.get(0),
    )?;
    if !current {
        return Ok(());
    }
    let (status, error) = match result {
        Ok(Some(_)) => ("found", None),
        Ok(None) => ("none", None),
        Err(e) => ("failed", Some(e)),
    };
    tx.execute(
        "INSERT OR REPLACE INTO sb_reference_fetch
             (track_id, source, recording_id, status, error, fetched_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![track_id, source, recording_id, status, error, now_ms],
    )?;
    if let Ok(values) = result {
        tx.execute(
            "DELETE FROM sb_reference_value WHERE track_id = ?1 AND source = ?2",
            [track_id, source],
        )?;
        if let Some(v) = values {
            let mut insert = tx.prepare(
                "INSERT INTO sb_reference_value
                     (track_id, source, aspect, value, recording_id, submissions, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            let submissions = i64::try_from(v.submissions).unwrap_or(i64::MAX);
            if let Some(bpm) = v.bpm {
                insert.execute(params![
                    track_id,
                    source,
                    Aspect::Bpm.as_str(),
                    bpm,
                    recording_id,
                    submissions,
                    now_ms
                ])?;
            }
            if let Some(key) = &v.key {
                insert.execute(params![
                    track_id,
                    source,
                    Aspect::Key.as_str(),
                    key,
                    recording_id,
                    submissions,
                    now_ms
                ])?;
            }
            // Ranked JSON, as ADR-0008's, with votes for confidence.
            if let Some(genres) = v.genre.as_ref().filter(|g| !g.is_empty()) {
                let json = serde_json::to_string(genres)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                insert.execute(params![
                    track_id,
                    source,
                    Aspect::Genre.as_str(),
                    json,
                    recording_id,
                    submissions,
                    now_ms
                ])?;
            }
        }
    }
    tx.commit()
}

/// Marks these Tracks' matches as rejected, keeping what was matched. Only a
/// `matched` row changes; returns which did. Touches nothing else.
pub fn reject(conn: &Connection, track_ids: &[String]) -> rusqlite::Result<Vec<String>> {
    // One transaction, as a commit per Track is slow for a big selection.
    let tx = conn.unchecked_transaction()?;
    let mut rejected = Vec::new();
    {
        let mut stmt = tx.prepare(
            "UPDATE sb_reference_match SET status = 'rejected'
             WHERE track_id = ?1 AND status = 'matched'",
        )?;
        for id in track_ids {
            if stmt.execute([id])? > 0 {
                rejected.push(id.clone());
            }
        }
    }
    tx.commit()?;
    Ok(rejected)
}

/// The last lookup of each of these Tracks that has one, in request order.
pub fn matches(conn: &Connection, track_ids: &[String]) -> rusqlite::Result<Vec<MatchRow>> {
    // Only what was fetched for the recording matched now.
    let mut stmt = conn.prepare(
        "SELECT m.track_id, m.status, m.score, m.title, m.artist, m.error, f.status,
                (SELECT value FROM sb_reference_value v
                 WHERE v.track_id = m.track_id AND v.source = ?2 AND v.aspect = ?3
                   AND v.recording_id = m.recording_id),
                (SELECT value FROM sb_reference_value v
                 WHERE v.track_id = m.track_id AND v.source = ?2 AND v.aspect = ?4
                   AND v.recording_id = m.recording_id),
                (SELECT g.status FROM sb_reference_fetch g
                 WHERE g.track_id = m.track_id AND g.source = ?5
                   AND g.recording_id = m.recording_id),
                (SELECT value FROM sb_reference_value v
                 WHERE v.track_id = m.track_id AND v.source = ?5 AND v.aspect = ?6
                   AND v.recording_id = m.recording_id)
         FROM sb_reference_match m
         LEFT JOIN sb_reference_fetch f
             ON f.track_id = m.track_id AND f.source = ?2 AND f.recording_id = m.recording_id
         WHERE m.track_id = ?1",
    )?;
    let mut out = Vec::new();
    for id in track_ids {
        let query = params![
            id,
            acousticbrainz::SOURCE,
            Aspect::Bpm.as_str(),
            Aspect::Key.as_str(),
            musicbrainz::SOURCE,
            Aspect::Genre.as_str(),
        ];
        out.extend(
            stmt.query_row(query, |r| {
                let genres: Option<String> = r.get(10)?;
                Ok(MatchRow {
                    track_id: r.get(0)?,
                    status: r.get(1)?,
                    score: r.get(2)?,
                    title: r.get(3)?,
                    artist: r.get(4)?,
                    error: r.get(5)?,
                    values_status: r.get(6)?,
                    reference_bpm: r.get(7)?,
                    reference_key: r.get(8)?,
                    genres_status: r.get(9)?,
                    // Unreadable JSON shows as no genres.
                    reference_genres: genres
                        .and_then(|j| serde_json::from_str::<Vec<GenreVotes>>(&j).ok())
                        .filter(|g| !g.is_empty()),
                })
            })
            .optional()?,
        );
    }
    Ok(out)
}

/// The user's AcoustID key. Never log it or send it to the UI.
pub fn user_key(conn: &Connection) -> rusqlite::Result<Option<String>> {
    Ok(read_setting(conn, USER_KEY_KEY)?
        .and_then(|json| serde_json::from_str::<String>(&json).ok())
        .filter(|k| !k.is_empty()))
}

/// Stores the key; an empty one removes it.
pub fn set_user_key(conn: &Connection, key: &str) -> rusqlite::Result<()> {
    write_setting(conn, USER_KEY_KEY, &serde_json::json!(key).to_string())
}

/// Whether the user has agreed to what a lookup sends.
pub fn consented(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(read_setting(conn, CONSENT_KEY)?.is_some_and(|s| s == "true"))
}

pub fn set_consented(conn: &Connection) -> rusqlite::Result<()> {
    write_setting(conn, CONSENT_KEY, "true")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::library::local_db::test_support::{resync, synced_db};
    use crate::reference::acousticbrainz::SOURCE as AB;

    /// Stores a Fingerprint for a Track, as analysis does.
    pub(crate) fn store_fingerprint(conn: &Connection, track_id: &str, fingerprint: &str) {
        let value = serde_json::to_string(&Fingerprint {
            fingerprint: fingerprint.into(),
            duration_sec: 200.0,
        })
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO sb_analysis_result
                 (track_id, engine, aspect, value, engine_version, analysed_at)
             VALUES (?1, 'syncbox', 'fingerprint', ?2, 'v', 1)",
            [track_id, &value],
        )
        .unwrap();
    }

    pub(crate) fn a_match(title: &str) -> Match {
        Match {
            acoustid: "a".into(),
            score: 0.97,
            recording_id: "r".into(),
            title: Some(title.into()),
            artist: Some("Artist".into()),
        }
    }

    pub(crate) fn status(conn: &Connection, track_id: &str) -> Option<String> {
        matches(conn, &[track_id.into()])
            .unwrap()
            .pop()
            .map(|m| m.status)
    }

    #[test]
    fn a_new_answer_replaces_the_old_one() {
        let conn = synced_db(&["t1"]);
        save(&conn, "t1", "f", &Outcome::Failed("Busy".into()), 1).unwrap();
        assert_eq!(
            matches(&conn, &["t1".into()]).unwrap()[0].error.as_deref(),
            Some("Busy")
        );
        save(&conn, "t1", "f", &Outcome::Matched(a_match("Song")), 2).unwrap();
        assert_eq!(
            matches(&conn, &["t1".into(), "never".into()]).unwrap(),
            [MatchRow {
                track_id: "t1".into(),
                status: "matched".into(),
                score: Some(0.97),
                title: Some("Song".into()),
                artist: Some("Artist".into()),
                error: None,
                values_status: None,
                reference_bpm: None,
                reference_key: None,
                genres_status: None,
                reference_genres: None,
            }]
        );
        save(&conn, "t1", "f", &Outcome::NoMatch, 3).unwrap();
        assert_eq!(status(&conn, "t1").as_deref(), Some("noMatch"));
    }

    #[test]
    fn only_a_failure_or_another_fingerprint_needs_a_new_lookup() {
        let conn = synced_db(&["t1"]);
        let f = |s: &str| Fingerprint {
            fingerprint: s.into(),
            duration_sec: 200.0,
        };
        let need = || need(&conn, "t1", &[AB]).unwrap();
        assert_eq!(need(), Need::NoFingerprint);
        store_fingerprint(&conn, "t1", "f");
        assert_eq!(need(), Need::New(f("f")));
        save(&conn, "t1", "f", &Outcome::Failed("Busy".into()), 1).unwrap();
        assert_eq!(need(), Need::Retry(f("f")));
        save(&conn, "t1", "f", &Outcome::NoMatch, 2).unwrap();
        assert_eq!(need(), Need::Answered(f("f")));
        save(&conn, "t1", "f", &Outcome::Matched(a_match("Song")), 2).unwrap();
        save_values(&conn, "t1", AB, "r", &Ok(None), 2).unwrap();
        assert_eq!(need(), Need::Answered(f("f")));
        store_fingerprint(&conn, "t1", "other");
        assert_eq!(need(), Need::New(f("other")));
    }

    #[test]
    fn a_failure_keeps_an_answer_for_the_same_fingerprint() {
        let conn = synced_db(&["t1"]);
        let failed = Outcome::Failed("Busy".into());
        save(&conn, "t1", "f", &Outcome::Matched(a_match("Song")), 1).unwrap();
        save(&conn, "t1", "f", &failed, 2).unwrap();
        assert_eq!(status(&conn, "t1").as_deref(), Some("matched"));
        // The file was replaced, so the old answer no longer applies.
        save(&conn, "t1", "other", &failed, 3).unwrap();
        assert_eq!(status(&conn, "t1").as_deref(), Some("failed"));
    }

    #[test]
    fn only_a_match_can_be_rejected_and_it_keeps_what_was_matched() {
        let conn = synced_db(&["t1", "t2", "t3", "t4"]);
        save(&conn, "t1", "f", &Outcome::Matched(a_match("Song")), 1).unwrap();
        save(&conn, "t2", "f", &Outcome::NoMatch, 1).unwrap();
        save(&conn, "t3", "f", &Outcome::Failed("Busy".into()), 1).unwrap();
        let ids: Vec<String> = ["t1", "t2", "t3", "t4"].map(String::from).into();
        assert_eq!(reject(&conn, &ids).unwrap(), ["t1"]);
        let rows = matches(&conn, &ids).unwrap();
        assert_eq!(
            rows.iter().map(|m| m.status.as_str()).collect::<Vec<_>>(),
            ["rejected", "noMatch", "failed"]
        );
        assert_eq!(rows[0].title.as_deref(), Some("Song"));
        assert_eq!(rows[0].score, Some(0.97));
        // Rejecting again changes nothing.
        assert!(reject(&conn, &ids).unwrap().is_empty());
    }

    #[test]
    fn a_rejected_match_stays_until_a_new_answer_or_another_fingerprint() {
        let conn = synced_db(&["t1"]);
        let f = |s: &str| Fingerprint {
            fingerprint: s.into(),
            duration_sec: 200.0,
        };
        let reject_t1 = || assert_eq!(reject(&conn, &["t1".into()]).unwrap(), ["t1"]);
        store_fingerprint(&conn, "t1", "f");
        save(&conn, "t1", "f", &Outcome::Matched(a_match("Song")), 1).unwrap();
        reject_t1();
        assert_eq!(need(&conn, "t1", &[AB]).unwrap(), Need::Answered(f("f")));
        // A failure keeps the rejection.
        save(&conn, "t1", "f", &Outcome::Failed("Busy".into()), 2).unwrap();
        assert_eq!(status(&conn, "t1").as_deref(), Some("rejected"));
        // A new answer replaces it.
        save(&conn, "t1", "f", &Outcome::NoMatch, 3).unwrap();
        assert_eq!(status(&conn, "t1").as_deref(), Some("noMatch"));
        save(&conn, "t1", "f", &Outcome::Matched(a_match("Song")), 4).unwrap();
        reject_t1();
        save(&conn, "t1", "f", &Outcome::Matched(a_match("Other")), 5).unwrap();
        assert_eq!(status(&conn, "t1").as_deref(), Some("matched"));
        // Another file: the rejection no longer applies.
        reject_t1();
        store_fingerprint(&conn, "t1", "other");
        assert_eq!(need(&conn, "t1", &[AB]).unwrap(), Need::New(f("other")));
    }

    #[test]
    fn a_sync_drops_only_removed_tracks() {
        let mut conn = synced_db(&["t1", "t2"]);
        save(&conn, "t1", "f", &Outcome::NoMatch, 1).unwrap();
        save(&conn, "t2", "f", &Outcome::NoMatch, 1).unwrap();
        resync(&mut conn, &["t1"]);
        assert!(status(&conn, "t1").is_some());
        assert!(status(&conn, "t2").is_none());
        // A lookup that ends after its Track is gone stores nothing.
        save(&conn, "t2", "f", &Outcome::NoMatch, 1).unwrap();
        assert!(status(&conn, "t2").is_none());
    }

    pub(crate) fn published(bpm: f64, key: &str) -> Result<Option<ReferenceValues>, String> {
        Ok(Some(ReferenceValues {
            bpm: Some(bpm),
            key: Some(key.into()),
            submissions: 3,
            genre: None,
        }))
    }

    fn match_to(recording_id: &str) -> Outcome {
        Outcome::Matched(Match {
            recording_id: recording_id.into(),
            ..a_match("Song")
        })
    }

    fn values_of(
        conn: &Connection,
        track_id: &str,
    ) -> (Option<String>, Option<f64>, Option<String>) {
        let row = matches(conn, &[track_id.into()]).unwrap().pop().unwrap();
        (row.values_status, row.reference_bpm, row.reference_key)
    }

    fn value_rows(conn: &Connection, track_id: &str) -> i64 {
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM sb_reference_value WHERE track_id = ?1)
                  + (SELECT COUNT(*) FROM sb_reference_fetch WHERE track_id = ?1)",
            [track_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn a_match_needs_its_values_until_they_are_fetched() {
        let conn = synced_db(&["t1"]);
        let f = Fingerprint {
            fingerprint: "f".into(),
            duration_sec: 200.0,
        };
        let values = |failed_before| Need::Values {
            fingerprint: f.clone(),
            recording_id: "r".into(),
            failed_before,
            missing: vec![AB],
        };
        store_fingerprint(&conn, "t1", "f");
        // Matched before Reference Values existed: no fetch row.
        save(&conn, "t1", "f", &match_to("r"), 1).unwrap();
        assert_eq!(need(&conn, "t1", &[AB]).unwrap(), values(false));
        save_values(&conn, "t1", AB, "r", &Err("Down".into()), 2).unwrap();
        assert_eq!(need(&conn, "t1", &[AB]).unwrap(), values(true));
        save_values(&conn, "t1", AB, "r", &published(128.0, "Am"), 3).unwrap();
        assert_eq!(need(&conn, "t1", &[AB]).unwrap(), Need::Answered(f.clone()));
        save_values(&conn, "t1", AB, "r", &Ok(None), 3).unwrap();
        assert_eq!(need(&conn, "t1", &[AB]).unwrap(), Need::Answered(f.clone()));
        // A fetch for another recording doesn't count.
        save(&conn, "t1", "f", &match_to("r2"), 4).unwrap();
        assert_eq!(
            need(&conn, "t1", &[AB]).unwrap(),
            Need::Values {
                fingerprint: f.clone(),
                recording_id: "r2".into(),
                failed_before: false,
                missing: vec![AB],
            }
        );
        // A rejected match needs nothing.
        reject(&conn, &["t1".into()]).unwrap();
        assert_eq!(need(&conn, "t1", &[AB]).unwrap(), Need::Answered(f));
    }

    #[test]
    fn values_are_stored_and_replaced() {
        let conn = synced_db(&["t1"]);
        save(&conn, "t1", "f", &match_to("r"), 1).unwrap();
        assert_eq!(values_of(&conn, "t1"), (None, None, None));
        save_values(&conn, "t1", AB, "r", &published(128.5, "F#m"), 2).unwrap();
        assert_eq!(
            values_of(&conn, "t1"),
            (Some("found".into()), Some(128.5), Some("F#m".into()))
        );
        // A failure keeps the values.
        save_values(&conn, "t1", AB, "r", &Err("Down".into()), 3).unwrap();
        assert_eq!(
            values_of(&conn, "t1"),
            (Some("failed".into()), Some(128.5), Some("F#m".into()))
        );
        // Only a BPM published now: the old key goes.
        let bpm_only = Ok(Some(ReferenceValues {
            bpm: Some(90.0),
            key: None,
            submissions: 1,
            genre: None,
        }));
        save_values(&conn, "t1", AB, "r", &bpm_only, 4).unwrap();
        assert_eq!(
            values_of(&conn, "t1"),
            (Some("found".into()), Some(90.0), None)
        );
        save_values(&conn, "t1", AB, "r", &Ok(None), 5).unwrap();
        assert_eq!(values_of(&conn, "t1"), (Some("none".into()), None, None));
    }

    #[test]
    fn a_new_answer_with_another_recording_clears_the_values_and_a_failure_keeps_them() {
        let conn = synced_db(&["t1"]);
        save(&conn, "t1", "f", &match_to("r"), 1).unwrap();
        save_values(&conn, "t1", AB, "r", &published(128.0, "Am"), 2).unwrap();
        // A failed lookup of the same Fingerprint keeps the answer and its values.
        save(&conn, "t1", "f", &Outcome::Failed("Busy".into()), 3).unwrap();
        assert_eq!(values_of(&conn, "t1").1, Some(128.0));
        // The same recording again keeps them too.
        save(&conn, "t1", "f", &match_to("r"), 4).unwrap();
        assert_eq!(value_rows(&conn, "t1"), 3);
        // Another recording: they were published for the old one.
        save(&conn, "t1", "f", &match_to("r2"), 5).unwrap();
        assert_eq!(value_rows(&conn, "t1"), 0);
        save_values(&conn, "t1", AB, "r2", &published(100.0, "C"), 6).unwrap();
        save(&conn, "t1", "f", &Outcome::NoMatch, 7).unwrap();
        assert_eq!(value_rows(&conn, "t1"), 0);
    }

    #[test]
    fn values_for_a_removed_track_or_another_recording_are_not_stored() {
        let mut conn = synced_db(&["t1", "t2"]);
        save(&conn, "t1", "f", &match_to("r"), 1).unwrap();
        save(&conn, "t2", "f", &match_to("r"), 1).unwrap();
        // Matched to another recording while the fetch was on its way.
        save_values(&conn, "t1", AB, "old", &published(128.0, "Am"), 2).unwrap();
        assert_eq!(value_rows(&conn, "t1"), 0);
        // Never matched.
        save_values(&conn, "t3", AB, "r", &published(128.0, "Am"), 2).unwrap();
        assert_eq!(value_rows(&conn, "t3"), 0);
        resync(&mut conn, &["t1"]);
        save_values(&conn, "t2", AB, "r", &published(128.0, "Am"), 2).unwrap();
        assert_eq!(value_rows(&conn, "t2"), 0);
    }

    #[test]
    fn a_sync_drops_only_removed_tracks_values() {
        let mut conn = synced_db(&["t1", "t2"]);
        for id in ["t1", "t2"] {
            save(&conn, id, "f", &match_to("r"), 1).unwrap();
            save_values(&conn, id, AB, "r", &published(128.0, "Am"), 2).unwrap();
        }
        resync(&mut conn, &["t1"]);
        assert_eq!(value_rows(&conn, "t1"), 3);
        assert_eq!(value_rows(&conn, "t2"), 0);
    }

    #[test]
    fn values_are_never_analysis_results() {
        let conn = synced_db(&["t1"]);
        save(&conn, "t1", "f", &match_to("r"), 1).unwrap();
        save_values(&conn, "t1", AB, "r", &published(128.0, "Am"), 2).unwrap();
        let results: i64 = conn
            .query_row("SELECT COUNT(*) FROM sb_analysis_result", [], |r| r.get(0))
            .unwrap();
        assert_eq!(results, 0);
    }

    const MB: &str = musicbrainz::SOURCE;

    pub(crate) fn genres(labels: &[(&str, u32)]) -> Result<Option<ReferenceValues>, String> {
        Ok(Some(ReferenceValues {
            bpm: None,
            key: None,
            submissions: labels.iter().map(|(_, v)| *v as usize).sum(),
            genre: Some(
                labels
                    .iter()
                    .map(|(label, votes)| GenreVotes {
                        label: (*label).into(),
                        votes: *votes,
                    })
                    .collect(),
            ),
        }))
    }

    fn genres_of(conn: &Connection, track_id: &str) -> (Option<String>, Option<Vec<String>>) {
        let row = matches(conn, &[track_id.into()]).unwrap().pop().unwrap();
        (
            row.genres_status,
            row.reference_genres
                .map(|g| g.into_iter().map(|g| g.label).collect()),
        )
    }

    #[test]
    fn both_sources_are_stored_side_by_side() {
        let conn = synced_db(&["t1"]);
        save(&conn, "t1", "f", &match_to("r"), 1).unwrap();
        save_values(&conn, "t1", AB, "r", &published(128.0, "Am"), 2).unwrap();
        save_values(
            &conn,
            "t1",
            MB,
            "r",
            &genres(&[("house", 4), ("deep house", 2)]),
            2,
        )
        .unwrap();
        assert_eq!(
            values_of(&conn, "t1"),
            (Some("found".into()), Some(128.0), Some("Am".into()))
        );
        assert_eq!(
            genres_of(&conn, "t1"),
            (
                Some("found".into()),
                Some(vec!["house".into(), "deep house".into()])
            )
        );
        let row = matches(&conn, &["t1".into()]).unwrap().pop().unwrap();
        assert_eq!(row.reference_genres.unwrap()[0].votes, 4);
        // Each source's answer replaces only its own values.
        save_values(&conn, "t1", MB, "r", &Ok(None), 3).unwrap();
        assert_eq!(genres_of(&conn, "t1"), (Some("none".into()), None));
        assert_eq!(values_of(&conn, "t1").1, Some(128.0));
        save_values(&conn, "t1", MB, "r", &genres(&[("techno", 1)]), 4).unwrap();
        save_values(&conn, "t1", AB, "r", &Ok(None), 5).unwrap();
        assert_eq!(genres_of(&conn, "t1").1, Some(vec!["techno".into()]));
        // A failure keeps the genres.
        save_values(&conn, "t1", MB, "r", &Err("Down".into()), 6).unwrap();
        assert_eq!(
            genres_of(&conn, "t1"),
            (Some("failed".into()), Some(vec!["techno".into()]))
        );
    }

    #[test]
    fn a_new_recording_clears_musicbrainz_rows_too() {
        let conn = synced_db(&["t1"]);
        save(&conn, "t1", "f", &match_to("r"), 1).unwrap();
        save_values(&conn, "t1", AB, "r", &published(128.0, "Am"), 2).unwrap();
        save_values(&conn, "t1", MB, "r", &genres(&[("house", 1)]), 2).unwrap();
        assert_eq!(value_rows(&conn, "t1"), 5);
        save(&conn, "t1", "f", &match_to("r2"), 3).unwrap();
        assert_eq!(value_rows(&conn, "t1"), 0);
        assert_eq!(genres_of(&conn, "t1"), (None, None));
    }

    #[test]
    fn a_match_needs_only_the_sources_that_have_not_answered() {
        let conn = synced_db(&["t1"]);
        let f = Fingerprint {
            fingerprint: "f".into(),
            duration_sec: 200.0,
        };
        let both = [AB, MB];
        let need = || need(&conn, "t1", &both).unwrap();
        let values = |missing: Vec<&'static str>, failed_before| Need::Values {
            fingerprint: f.clone(),
            recording_id: "r".into(),
            failed_before,
            missing,
        };
        store_fingerprint(&conn, "t1", "f");
        save(&conn, "t1", "f", &match_to("r"), 1).unwrap();
        assert_eq!(need(), values(vec![AB, MB], false));
        // Matched and fetched before genres existed.
        save_values(&conn, "t1", AB, "r", &published(128.0, "Am"), 2).unwrap();
        assert_eq!(need(), values(vec![MB], false));
        save_values(&conn, "t1", MB, "r", &Err("Down".into()), 3).unwrap();
        assert_eq!(need(), values(vec![MB], true));
        save_values(&conn, "t1", MB, "r", &Ok(None), 4).unwrap();
        assert_eq!(need(), Need::Answered(f.clone()));
        save_values(&conn, "t1", AB, "r", &Err("Down".into()), 5).unwrap();
        assert_eq!(need(), values(vec![AB], true));
    }

    #[test]
    fn the_user_key_is_stored_and_removed() {
        let conn = synced_db(&[]);
        assert_eq!(user_key(&conn).unwrap(), None);
        set_user_key(&conn, "abc").unwrap();
        assert_eq!(user_key(&conn).unwrap().as_deref(), Some("abc"));
        set_user_key(&conn, "").unwrap();
        assert_eq!(user_key(&conn).unwrap(), None);
    }
}
