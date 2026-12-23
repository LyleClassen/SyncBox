//! Removes what the `oximedia` Engine left in a Local DB.
//!
//! `oximedia` was SyncBox's first Engine, and the only one that computed
//! loudness and dynamics. It and those two Aspects are gone, so a Local DB
//! from before keeps rows and Queue Item plans that name them. [`remove_oximedia`]
//! deletes its Analysis Results, Analysis History and Phase Timings, and takes
//! it and its Aspects out of unfinished Queue Items. Everything else is kept.
//!
//! It runs every time a Local DB is opened, with no marker to skip it, so a
//! Local DB an older SyncBox wrote to again is cleaned too. It writes nothing
//! when there is nothing to change, so running it again changes nothing.

use rusqlite::{Connection, params};
use serde_json::Value;

use crate::analysis::queue::plan;
use crate::library::local_db::ClaimedItem;

/// The removed Engine's id.
const ENGINE: &str = "oximedia";
/// The removed Aspects' names.
const ASPECTS: [&str; 2] = ["loudness", "dynamics"];

/// Deletes `oximedia`'s data and takes it, loudness and dynamics out of
/// unfinished Queue Items, in one transaction.
pub fn remove_oximedia(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;

    // A run's Phase Timings hang off its history rows by `run_id`, so the
    // runs only oximedia took part in are found before its rows go. In a run
    // shared with other Engines, the shared timings (engine NULL) and the
    // other Engines' rows stay.
    tx.execute(
        "DELETE FROM sb_analysis_phase_timing WHERE run_id IN (
             SELECT run_id FROM sb_analysis_history WHERE run_id IS NOT NULL
             GROUP BY run_id HAVING SUM(engine IS NOT ?1) = 0)",
        [ENGINE],
    )?;
    tx.execute(
        "DELETE FROM sb_analysis_phase_timing WHERE engine = ?1",
        [ENGINE],
    )?;
    tx.execute(
        "DELETE FROM sb_analysis_history WHERE engine = ?1",
        [ENGINE],
    )?;
    // No other Engine ever stored loudness or dynamics.
    tx.execute("DELETE FROM sb_analysis_result WHERE engine = ?1", [ENGINE])?;

    clean_queue(&tx)?;
    tx.commit()
}

/// One unfinished Queue Item's stored plan, as JSON.
struct StoredItem {
    id: i64,
    status: String,
    engines: Option<String>,
    aspects: Option<String>,
    engine_aspects: Option<String>,
    phase_engine: Option<String>,
    phase_aspects: Option<String>,
}

/// Takes oximedia, loudness and dynamics out of pending, running and failed
/// Queue Items. Finished ones (done, canceled, killed) are only shown, and
/// read leniently, so they are left as they are. A pending or running item
/// left with nothing to do is deleted; a failed one is kept, so it still
/// shows, with an empty plan that Retry skips.
fn clean_queue(conn: &Connection) -> rusqlite::Result<()> {
    let items: Vec<StoredItem> = conn
        .prepare(
            "SELECT id, status, engines, aspects, engine_aspects, phase_engine, phase_aspects
             FROM sb_analysis_queue WHERE status IN ('pending', 'running', 'failed')",
        )?
        .query_map([], |r| {
            Ok(StoredItem {
                id: r.get(0)?,
                status: r.get(1)?,
                engines: r.get(2)?,
                aspects: r.get(3)?,
                engine_aspects: r.get(4)?,
                phase_engine: r.get(5)?,
                phase_aspects: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;

    for item in items {
        let mut engine_aspects = parse(&item.engine_aspects);
        let mut engines = parse(&item.engines);
        let mut aspects = parse(&item.aspects);
        let mut phase_aspects = parse(&item.phase_aspects);
        let mut phase_engine = item.phase_engine.clone();

        if let Some(Value::Array(entries)) = &mut engine_aspects {
            entries.retain(|e| e.get("engine").and_then(Value::as_str) != Some(ENGINE));
            for entry in entries.iter_mut() {
                if let Some(list) = entry.get_mut("aspects") {
                    remove_aspects(list);
                }
            }
            entries.retain(|e| {
                e.get("aspects")
                    .and_then(Value::as_array)
                    .is_none_or(|a| !a.is_empty())
            });
        }
        if let Some(list) = &mut engines {
            remove_strings(list, &[ENGINE]);
        }
        if let Some(list) = &mut aspects {
            remove_aspects(list);
        }
        if let Some(list) = &mut phase_aspects {
            remove_aspects(list);
        }
        if phase_engine.as_deref() == Some(ENGINE) {
            phase_engine = None;
            phase_aspects = None;
        }

        let nothing_left = match &engine_aspects {
            Some(Value::Array(entries)) => entries.is_empty(),
            // No plan of the current form: the older form decides, as
            // `plan` reads it. NULL columns still mean every Engine and
            // every Aspect, which is never empty.
            _ => plan(&ClaimedItem {
                item_id: item.id,
                track_id: String::new(),
                file_path: None,
                engine_aspects: None,
                engines: typed(&engines),
                aspects: typed(&aspects),
            })
            .is_empty(),
        };

        if nothing_left && item.status != "failed" {
            conn.execute("DELETE FROM sb_analysis_queue WHERE id = ?1", [item.id])?;
            continue;
        }
        if nothing_left {
            engine_aspects = Some(Value::Array(Vec::new()));
        }

        let engine_aspects = changed(&item.engine_aspects, &engine_aspects);
        let engines = changed(&item.engines, &engines);
        let aspects = changed(&item.aspects, &aspects);
        let phase_aspects = changed(&item.phase_aspects, &phase_aspects);
        let phase_engine_changed = phase_engine != item.phase_engine;
        if engine_aspects.is_none()
            && engines.is_none()
            && aspects.is_none()
            && phase_aspects.is_none()
            && !phase_engine_changed
        {
            continue;
        }
        conn.execute(
            "UPDATE sb_analysis_queue SET
                 engine_aspects = CASE WHEN ?2 THEN ?3 ELSE engine_aspects END,
                 engines = CASE WHEN ?4 THEN ?5 ELSE engines END,
                 aspects = CASE WHEN ?6 THEN ?7 ELSE aspects END,
                 phase_aspects = CASE WHEN ?8 THEN ?9 ELSE phase_aspects END,
                 phase_engine = ?10
             WHERE id = ?1",
            params![
                item.id,
                engine_aspects.is_some(),
                engine_aspects.flatten(),
                engines.is_some(),
                engines.flatten(),
                aspects.is_some(),
                aspects.flatten(),
                phase_aspects.is_some(),
                phase_aspects.flatten(),
                phase_engine,
            ],
        )?;
    }
    Ok(())
}

/// A stored JSON value. Unreadable text is kept as a string, so it is never
/// rewritten.
fn parse(stored: &Option<String>) -> Option<Value> {
    stored
        .as_deref()
        .map(|s| serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.to_owned())))
}

/// A cleaned value read as the queue reads it, or `None` when it can't be.
fn typed<T: serde::de::DeserializeOwned>(v: &Option<Value>) -> Option<T> {
    serde_json::from_value(v.clone()?).ok()
}

/// The new text to store when the cleaned value differs from what was read:
/// `Some(None)` for NULL. `None` when nothing changed.
fn changed(stored: &Option<String>, cleaned: &Option<Value>) -> Option<Option<String>> {
    if parse(stored) == *cleaned {
        return None;
    }
    Some(cleaned.as_ref().map(|v| match v {
        Value::String(s) if stored.as_deref() == Some(s) => s.clone(),
        v => v.to_string(),
    }))
}

/// Takes loudness and dynamics out of a JSON list of Aspect names.
fn remove_aspects(list: &mut Value) {
    remove_strings(list, &ASPECTS);
}

fn remove_strings(list: &mut Value, names: &[&str]) {
    if let Value::Array(items) = list {
        items.retain(|v| v.as_str().is_none_or(|s| !names.contains(&s)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::local_db::test_support::{count, synced_db};
    use crate::library::local_db::{QueueFilter, analysis_items, init, retry_failed_analysis};

    fn result(conn: &Connection, track: &str, engine: &str, aspect: &str, value: &str) {
        conn.execute(
            "INSERT INTO sb_analysis_result
             (track_id, engine, aspect, value, confidence, engine_version, analysed_at)
             VALUES (?1, ?2, ?3, ?4, 0.5, ?2 || '-v1', 1234)",
            params![track, engine, aspect, value],
        )
        .unwrap();
    }

    fn history(conn: &Connection, track: &str, engine: Option<&str>, run_id: Option<i64>) {
        conn.execute(
            "INSERT INTO sb_analysis_history
             (track_id, engine, engine_version, status, finished_at, run_id)
             VALUES (?1, ?2, '1', 'done', 1, ?3)",
            params![track, engine, run_id],
        )
        .unwrap();
    }

    fn timing(conn: &Connection, run_id: i64, phase: &str, engine: Option<&str>) {
        conn.execute(
            "INSERT INTO sb_analysis_phase_timing (track_id, run_id, phase, engine, ms)
             VALUES ('t1', ?1, ?2, ?3, 10)",
            params![run_id, phase, engine],
        )
        .unwrap();
    }

    /// Inserts a Queue Item and returns its id.
    fn item(
        conn: &Connection,
        status: &str,
        engines: Option<&str>,
        aspects: Option<&str>,
        engine_aspects: Option<&str>,
    ) -> i64 {
        conn.execute(
            "INSERT INTO sb_analysis_queue (track_id, status, queued_at, engines, aspects, engine_aspects)
             VALUES ('t1', ?1, 1, ?2, ?3, ?4)",
            params![status, engines, aspects, engine_aspects],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    /// An item's (engines, aspects, engine_aspects), or `None` if it's gone.
    fn stored(conn: &Connection, id: i64) -> Option<[Option<String>; 3]> {
        use rusqlite::OptionalExtension;
        conn.query_row(
            "SELECT engines, aspects, engine_aspects FROM sb_analysis_queue WHERE id = ?1",
            [id],
            |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?]),
        )
        .optional()
        .unwrap()
    }

    fn json(s: &Option<String>) -> Value {
        serde_json::from_str(s.as_deref().unwrap()).unwrap()
    }

    /// Every row of the tables the clean-up touches, as text.
    fn dump(conn: &Connection) -> String {
        let mut out = String::new();
        for table in [
            "sb_analysis_result",
            "sb_analysis_history",
            "sb_analysis_phase_timing",
            "sb_analysis_queue",
        ] {
            let mut stmt = conn
                .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
                .unwrap();
            let n = stmt.column_count();
            let rows = stmt
                .query_map([], |r| {
                    (0..n)
                        .map(|i| {
                            r.get::<_, rusqlite::types::Value>(i)
                                .map(|v| format!("{v:?}"))
                        })
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .unwrap();
            for row in rows {
                out.push_str(&format!("{table}: {}\n", row.unwrap().join(", ")));
            }
        }
        out
    }

    #[test]
    fn removes_oximedia_results_and_keeps_the_rest_unchanged() {
        let conn = synced_db(&["t1"]);
        result(&conn, "t1", "oximedia", "loudness", "-8");
        result(&conn, "t1", "oximedia", "bpm", "120");
        result(&conn, "t1", "essentia", "bpm", "121");
        result(&conn, "t1", "syncbox", "bitrate", "320");
        let others = |conn: &Connection| -> Vec<(String, String, String, String, i64)> {
            conn.prepare(
                "SELECT engine, aspect, value, engine_version, analysed_at
                 FROM sb_analysis_result WHERE engine <> 'oximedia' ORDER BY engine",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        let before = others(&conn);
        init(&conn).unwrap();
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM sb_analysis_result WHERE engine = 'oximedia'"
            ),
            0
        );
        assert_eq!(others(&conn), before);
        assert_eq!(before.len(), 2);
    }

    #[test]
    fn removes_oximedia_history_and_only_its_own_timings() {
        let conn = synced_db(&["t1"]);
        // A run shared with essentia: run id 1.
        history(&conn, "t1", Some("oximedia"), Some(1));
        history(&conn, "t1", Some("essentia"), Some(1));
        timing(&conn, 1, "decoding", None);
        timing(&conn, 1, "analysing", Some("oximedia"));
        timing(&conn, 1, "analysing", Some("essentia"));
        timing(&conn, 1, "saving", None);
        // A run only oximedia took part in: run id 3.
        history(&conn, "t1", Some("oximedia"), Some(3));
        timing(&conn, 3, "decoding", None);
        timing(&conn, 3, "analysing", Some("oximedia"));
        timing(&conn, 3, "saving", None);
        // From before run ids.
        history(&conn, "t1", Some("oximedia"), None);
        // A run where no Engine ran.
        history(&conn, "t1", None, Some(5));
        timing(&conn, 5, "decoding", None);

        init(&conn).unwrap();

        let history: Vec<(Option<String>, Option<i64>)> = conn
            .prepare("SELECT engine, run_id FROM sb_analysis_history ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            history,
            [(Some("essentia".into()), Some(1)), (None, Some(5))]
        );
        let timings: Vec<(i64, String, Option<String>)> = conn
            .prepare("SELECT run_id, phase, engine FROM sb_analysis_phase_timing ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            timings,
            [
                (1, "decoding".into(), None),
                (1, "analysing".into(), Some("essentia".into())),
                (1, "saving".into(), None),
                (5, "decoding".into(), None),
            ]
        );
    }

    #[test]
    fn takes_oximedia_and_its_aspects_out_of_current_plans() {
        let conn = synced_db(&["t1"]);
        let mixed = item(
            &conn,
            "pending",
            Some(r#"["oximedia","essentia"]"#),
            Some(r#"["bpm","loudness"]"#),
            Some(
                r#"[{"engine":"oximedia","aspects":["bpm","loudness"]},{"engine":"essentia","aspects":["bpm"]}]"#,
            ),
        );
        let only = item(
            &conn,
            "pending",
            None,
            None,
            Some(r#"[{"engine":"oximedia","aspects":["bpm","dynamics"]}]"#),
        );
        init(&conn).unwrap();

        let [engines, aspects, plan] = stored(&conn, mixed).unwrap();
        assert_eq!(
            json(&plan),
            serde_json::json!([{"engine": "essentia", "aspects": ["bpm"]}])
        );
        assert_eq!(json(&engines), serde_json::json!(["essentia"]));
        assert_eq!(json(&aspects), serde_json::json!(["bpm"]));
        assert_eq!(stored(&conn, only), None);
    }

    #[test]
    fn takes_oximedia_and_its_aspects_out_of_older_plans() {
        let conn = synced_db(&["t1"]);
        let mixed = item(
            &conn,
            "pending",
            Some(r#"["oximedia","syncbox"]"#),
            Some(r#"["loudness","bitrate"]"#),
            None,
        );
        let only_engine = item(&conn, "pending", Some(r#"["oximedia"]"#), None, None);
        let only_aspect = item(&conn, "running", None, Some(r#"["dynamics"]"#), None);
        let everything = item(&conn, "pending", None, None, None);
        init(&conn).unwrap();

        let [engines, aspects, plan] = stored(&conn, mixed).unwrap();
        assert_eq!(json(&engines), serde_json::json!(["syncbox"]));
        assert_eq!(json(&aspects), serde_json::json!(["bitrate"]));
        assert_eq!(plan, None);
        assert_eq!(stored(&conn, only_engine), None);
        assert_eq!(stored(&conn, only_aspect), None);
        assert_eq!(stored(&conn, everything), Some([None, None, None]));
    }

    #[test]
    fn clears_a_running_items_oximedia_phase() {
        let conn = synced_db(&["t1"]);
        let id = item(
            &conn,
            "running",
            None,
            None,
            Some(
                r#"[{"engine":"oximedia","aspects":["bpm"]},{"engine":"essentia","aspects":["bpm"]}]"#,
            ),
        );
        conn.execute(
            "UPDATE sb_analysis_queue SET phase = 'analysing', phase_engine = 'oximedia',
             phase_aspects = '[\"bpm\",\"loudness\"]' WHERE id = ?1",
            [id],
        )
        .unwrap();
        init(&conn).unwrap();
        let phase: (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT phase_engine, phase_aspects FROM sb_analysis_queue WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(phase, (None, None));
    }

    #[test]
    fn a_failed_oximedia_only_item_is_kept_and_not_retried() {
        let mut conn = synced_db(&["t1"]);
        let id = item(
            &conn,
            "failed",
            Some(r#"["oximedia"]"#),
            Some(r#"["loudness"]"#),
            None,
        );
        init(&conn).unwrap();
        let [engines, aspects, plan] = stored(&conn, id).unwrap();
        assert_eq!(json(&engines), serde_json::json!([]));
        assert_eq!(json(&aspects), serde_json::json!([]));
        assert_eq!(plan.as_deref(), Some("[]"));
        let (_, failed) = analysis_items(&conn, QueueFilter::Failed, 0, 10).unwrap();
        assert_eq!(failed.len(), 1);

        assert_eq!(retry_failed_analysis(&mut conn).unwrap(), 0);
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM sb_analysis_queue WHERE status = 'pending'"
            ),
            0
        );
    }

    #[test]
    fn a_failed_item_with_other_engines_is_cleaned_and_retried() {
        let mut conn = synced_db(&["t1"]);
        let id = item(
            &conn,
            "failed",
            None,
            None,
            Some(
                r#"[{"engine":"oximedia","aspects":["bpm"]},{"engine":"syncbox","aspects":["bitrate"]}]"#,
            ),
        );
        init(&conn).unwrap();
        let [_, _, plan] = stored(&conn, id).unwrap();
        assert_eq!(
            json(&plan),
            serde_json::json!([{"engine": "syncbox", "aspects": ["bitrate"]}])
        );
        assert_eq!(retry_failed_analysis(&mut conn).unwrap(), 1);
    }

    #[test]
    fn finished_items_from_before_still_load() {
        let conn = synced_db(&["t1"]);
        let id = item(
            &conn,
            "done",
            Some(r#"["oximedia"]"#),
            Some(r#"["loudness"]"#),
            Some(r#"[{"engine":"oximedia","aspects":["loudness"]}]"#),
        );
        conn.execute(
            "UPDATE sb_analysis_queue SET phase_engine = 'oximedia',
             phase_aspects = '[\"loudness\"]', finished_at = 2 WHERE id = ?1",
            [id],
        )
        .unwrap();
        init(&conn).unwrap();
        let (total, items) = analysis_items(&conn, QueueFilter::Done, 0, 10).unwrap();
        assert_eq!(total, 1);
        assert_eq!(items[0].id, id);
    }

    #[test]
    fn running_it_again_changes_nothing() {
        let conn = synced_db(&["t1"]);
        // A clean DB is left as it is.
        let clean = dump(&conn);
        init(&conn).unwrap();
        assert_eq!(dump(&conn), clean);

        result(&conn, "t1", "oximedia", "bpm", "120");
        result(&conn, "t1", "essentia", "bpm", "121");
        history(&conn, "t1", Some("oximedia"), Some(1));
        history(&conn, "t1", Some("essentia"), Some(1));
        timing(&conn, 1, "analysing", Some("oximedia"));
        timing(&conn, 1, "saving", None);
        item(
            &conn,
            "pending",
            Some(r#"["oximedia","essentia"]"#),
            Some(r#"["bpm","loudness"]"#),
            Some(
                r#"[{"engine":"oximedia","aspects":["bpm"]},{"engine":"essentia","aspects":["bpm"]}]"#,
            ),
        );
        item(&conn, "failed", Some(r#"["oximedia"]"#), None, None);
        item(&conn, "pending", Some("not json"), None, None);
        // Nothing of oximedia's: stored text is kept byte for byte.
        item(
            &conn,
            "pending",
            None,
            None,
            Some(r#"[ {"engine": "essentia", "aspects": ["genre"]} ]"#),
        );
        init(&conn).unwrap();
        let once = dump(&conn);
        let kept = |sql: &str| {
            count(
                &conn,
                &format!("SELECT COUNT(*) FROM sb_analysis_queue WHERE {sql}"),
            )
        };
        assert_eq!(
            kept(r#"engine_aspects = '[ {"engine": "essentia", "aspects": ["genre"]} ]'"#),
            1
        );
        assert_eq!(kept("engines = 'not json'"), 1);
        init(&conn).unwrap();
        assert_eq!(dump(&conn), once);
    }
}
