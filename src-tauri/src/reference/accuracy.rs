//! The Accuracy tab: how often each Engine version agrees with the
//! AcousticBrainz Reference Values for BPM and key and the MusicBrainz
//! genres, and the Tracks where it doesn't. How genres compare is in
//! [`super::genre`].
//!
//! Outcomes are worked out each time they are read and never stored, so a
//! change to the limits below needs no migration. Only Tracks whose match is
//! `matched` count: a rejected match's values are left out, and so are values
//! published for any recording other than the one matched now.

use std::collections::BTreeMap;

use rusqlite::Connection;
use rusqlite::types::Value;
use serde::Serialize;

use super::{GenreVotes, acousticbrainz, genre, musicbrainz};
use crate::analysis::key::{Key, KeyRelation};
use crate::analysis::stats::KnownEngine;
use crate::analysis::{Aspect, AspectValue};

/// How far, as a share of the Reference BPM, an Engine's BPM may be and
/// still agree. Inclusive.
pub const BPM_TOLERANCE: f64 = 0.02;
/// Absorbs rounding, so a BPM exactly at the limit counts as inside it.
const EPSILON: f64 = 1e-9;

/// How an Engine's value compares with the Reference Value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// BPM within the limit, or the same key whatever its spelling.
    Match,
    /// BPM only: within the limit once halved or doubled.
    HalfOrDouble,
    /// Key: relative, parallel or a fifth away. Genre: a shared family.
    Related,
    Different,
    /// Genre only: no label on one side is mapped to a family. Counted apart
    /// from the compared Tracks, and never a disagreement.
    NotComparable,
}

/// The outcomes an Aspect's compared Tracks can have, in display order.
/// [`Outcome::NotComparable`] is never one of them.
pub fn outcomes_for(aspect: Aspect) -> &'static [Outcome] {
    match aspect {
        Aspect::Bpm => &[Outcome::Match, Outcome::HalfOrDouble, Outcome::Different],
        _ => &[Outcome::Match, Outcome::Related, Outcome::Different],
    }
}

fn within(bpm: f64, reference: f64) -> bool {
    (bpm - reference).abs() / reference <= BPM_TOLERANCE + EPSILON
}

/// An Engine's BPM against the Reference BPM, or `None` when either isn't a
/// usable BPM, so the Track isn't compared.
pub fn bpm_outcome(engine: f64, reference: f64) -> Option<Outcome> {
    if !(engine.is_finite() && reference.is_finite() && engine > 0.0 && reference > 0.0) {
        return None;
    }
    Some(if within(engine, reference) {
        Outcome::Match
    } else if within(engine * 2.0, reference) || within(engine / 2.0, reference) {
        Outcome::HalfOrDouble
    } else {
        Outcome::Different
    })
}

/// An Engine's key against the Reference key, or `None` when either doesn't
/// read as a key, so the Track isn't compared.
pub fn key_outcome(engine: &str, reference: &str) -> Option<Outcome> {
    let relation = Key::parse(engine)?.relation(Key::parse(reference)?);
    Some(match relation {
        KeyRelation::Same => Outcome::Match,
        KeyRelation::Relative | KeyRelation::Parallel | KeyRelation::Fifth => Outcome::Related,
        KeyRelation::Other => Outcome::Different,
    })
}

/// What the Tracks the tab covers have.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    /// Tracks whose last lookup gave an answer: matched, no match or
    /// rejected. A failed lookup is no answer.
    pub looked_up: u32,
    pub matched: u32,
    /// Matched, but the user said the match is wrong; never compared.
    pub rejected: u32,
    /// Matched, with a Reference BPM for the recording matched now.
    pub with_bpm: u32,
    /// Matched, with a Reference key for the recording matched now.
    pub with_key: u32,
    /// Matched, with MusicBrainz genres for the recording matched now.
    pub with_genre: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeCount {
    pub outcome: Outcome,
    pub count: u32,
}

/// One Engine version's agreement for one Aspect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccuracyGroup {
    pub engine: String,
    pub version: String,
    /// Whether this is the registry's version of the Engine.
    pub is_current: bool,
    pub aspect: String,
    /// Tracks compared: the sum of every outcome's count. Not comparable
    /// Tracks aren't included.
    pub compared: u32,
    /// Every outcome the Aspect can have, zeros included.
    pub outcomes: Vec<OutcomeCount>,
    /// Genre only: Tracks left out because one side has no mapped label.
    pub not_comparable: u32,
}

/// The Accuracy tab's figures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceAccuracy {
    pub coverage: Coverage,
    pub groups: Vec<AccuracyGroup>,
}

/// A Track where an Engine doesn't match the Reference Value.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccuracyTrack {
    pub track_id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub outcome: Outcome,
    /// A number for BPM, canonical text for key, and for genre a list of
    /// labels: those the Engine is judged on by rank, the reference's by votes.
    pub engine_value: serde_json::Value,
    pub reference_value: serde_json::Value,
}

/// One Analysis Result beside the Reference Value for the same Aspect.
struct ComparisonRow {
    track_id: String,
    title: Option<String>,
    artist: Option<String>,
    aspect: Aspect,
    engine: String,
    engine_version: String,
    engine_value: Value,
    reference_value: Value,
}

fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Real(n) => Some(*n),
        Value::Integer(n) => Some(*n as f64),
        _ => None,
    }
}

fn as_text(v: &Value) -> Option<&str> {
    match v {
        Value::Text(s) => Some(s),
        _ => None,
    }
}

/// The genre labels an Engine is judged on, by rank, from a ranked JSON list
/// or an old plain label.
fn engine_genres(engine: &str, v: &Value) -> Option<Vec<String>> {
    match AspectValue::from_sql(Some(Aspect::Genre), v.clone(), None)? {
        AspectValue::Ranked(labels) => Some(
            labels
                .into_iter()
                .take(genre::labels_compared(engine))
                .map(|l| l.label)
                .collect(),
        ),
        _ => None,
    }
}

/// MusicBrainz's genres, most votes first.
fn reference_genres(v: &Value) -> Option<Vec<String>> {
    let genres: Vec<GenreVotes> = serde_json::from_str(as_text(v)?).ok()?;
    Some(genres.into_iter().map(|g| g.label).collect())
}

fn labels_json(labels: Option<Vec<String>>) -> serde_json::Value {
    labels.map_or(serde_json::Value::Null, |l| serde_json::json!(l))
}

impl ComparisonRow {
    fn outcome(&self) -> Option<Outcome> {
        match self.aspect {
            Aspect::Bpm => bpm_outcome(
                as_number(&self.engine_value)?,
                as_number(&self.reference_value)?,
            ),
            Aspect::Genre => {
                let engine = engine_genres(&self.engine, &self.engine_value)?;
                let reference = reference_genres(&self.reference_value)?;
                fn strs(l: &[String]) -> Vec<&str> {
                    l.iter().map(String::as_str).collect()
                }
                genre::genre_outcome(&strs(&engine), &strs(&reference))
            }
            _ => key_outcome(
                as_text(&self.engine_value)?,
                as_text(&self.reference_value)?,
            ),
        }
    }

    fn engine_json(&self) -> serde_json::Value {
        match self.aspect {
            Aspect::Genre => labels_json(engine_genres(&self.engine, &self.engine_value)),
            _ => self.json(&self.engine_value),
        }
    }

    fn reference_json(&self) -> serde_json::Value {
        match self.aspect {
            Aspect::Genre => labels_json(reference_genres(&self.reference_value)),
            _ => self.json(&self.reference_value),
        }
    }

    fn json(&self, v: &Value) -> serde_json::Value {
        match self.aspect {
            Aspect::Bpm => as_number(v).map_or(serde_json::Value::Null, |n| serde_json::json!(n)),
            _ => as_text(v).map_or(serde_json::Value::Null, |s| serde_json::json!(s)),
        }
    }
}

/// Every BPM, key and genre Analysis Result of a matched Track that has a
/// Reference Value for the recording matched now: AcousticBrainz's for BPM
/// and key, MusicBrainz's for genre.
fn comparison_rows(conn: &Connection) -> rusqlite::Result<Vec<ComparisonRow>> {
    let mut stmt = conn.prepare(
        "SELECT r.track_id, t.title, a.name, r.aspect, r.engine, r.engine_version,
                r.value, v.value
         FROM sb_reference_match m
         JOIN rb_track t ON t.id = m.track_id
         LEFT JOIN rb_artist a ON a.id = t.artist_id
         JOIN sb_reference_value v
             ON v.track_id = m.track_id AND v.recording_id = m.recording_id
            AND ((v.source = ?1 AND v.aspect IN (?2, ?3))
                 OR (v.source = ?4 AND v.aspect = ?5))
         JOIN sb_analysis_result r ON r.track_id = m.track_id AND r.aspect = v.aspect
         WHERE m.status = 'matched'",
    )?;
    let rows = stmt.query_map(
        [
            acousticbrainz::SOURCE,
            Aspect::Bpm.as_str(),
            Aspect::Key.as_str(),
            musicbrainz::SOURCE,
            Aspect::Genre.as_str(),
        ],
        |r| {
            let aspect: String = r.get(3)?;
            // The query only reads BPM, key and genre, which always parse.
            let Some(aspect) = Aspect::parse(&aspect) else {
                return Ok(None);
            };
            Ok(Some(ComparisonRow {
                track_id: r.get(0)?,
                title: r.get(1)?,
                artist: r.get(2)?,
                aspect,
                engine: r.get(4)?,
                engine_version: r.get(5)?,
                engine_value: r.get(6)?,
                reference_value: r.get(7)?,
            }))
        },
    )?;
    rows.filter_map(Result::transpose).collect()
}

fn coverage(conn: &Connection) -> rusqlite::Result<Coverage> {
    conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(m.status = 'matched'), 0),
                COALESCE(SUM(m.status = 'rejected'), 0),
                COALESCE(SUM(m.status = 'matched' AND EXISTS (
                    SELECT 1 FROM sb_reference_value v
                    WHERE v.track_id = m.track_id AND v.source = ?1 AND v.aspect = ?2
                      AND v.recording_id = m.recording_id)), 0),
                COALESCE(SUM(m.status = 'matched' AND EXISTS (
                    SELECT 1 FROM sb_reference_value v
                    WHERE v.track_id = m.track_id AND v.source = ?1 AND v.aspect = ?3
                      AND v.recording_id = m.recording_id)), 0),
                COALESCE(SUM(m.status = 'matched' AND EXISTS (
                    SELECT 1 FROM sb_reference_value v
                    WHERE v.track_id = m.track_id AND v.source = ?4 AND v.aspect = ?5
                      AND v.recording_id = m.recording_id)), 0)
         FROM sb_reference_match m
         JOIN rb_track t ON t.id = m.track_id
         WHERE m.status <> 'failed'",
        [
            acousticbrainz::SOURCE,
            Aspect::Bpm.as_str(),
            Aspect::Key.as_str(),
            musicbrainz::SOURCE,
            Aspect::Genre.as_str(),
        ],
        |r| {
            Ok(Coverage {
                looked_up: r.get(0)?,
                matched: r.get(1)?,
                rejected: r.get(2)?,
                with_bpm: r.get(3)?,
                with_key: r.get(4)?,
                with_genre: r.get(5)?,
            })
        },
    )
}

/// Where an Aspect sorts: [`Aspect::ALL`] order.
fn aspect_rank(aspect: &str) -> usize {
    Aspect::ALL
        .iter()
        .position(|a| a.as_str() == aspect)
        .unwrap_or(usize::MAX)
}

/// The Accuracy tab's figures from the Local DB.
pub fn accuracy(
    conn: &Connection,
    registry: &[KnownEngine],
) -> rusqlite::Result<ReferenceAccuracy> {
    let rows = comparison_rows(conn)?;
    Ok(ReferenceAccuracy {
        coverage: coverage(conn)?,
        groups: aggregate(&rows, registry),
    })
}

/// Engine, version and Aspect rank.
type GroupKey<'a> = (&'a str, &'a str, usize);

fn aggregate(rows: &[ComparisonRow], registry: &[KnownEngine]) -> Vec<AccuracyGroup> {
    let is_current =
        |id: &str, version: &str| registry.iter().any(|e| e.id == id && e.version == version);
    let mut counts: BTreeMap<GroupKey, (Aspect, BTreeMap<Outcome, u32>)> = BTreeMap::new();
    for row in rows {
        let Some(outcome) = row.outcome() else {
            continue;
        };
        let key = (
            row.engine.as_str(),
            row.engine_version.as_str(),
            aspect_rank(row.aspect.as_str()),
        );
        *counts
            .entry(key)
            .or_insert_with(|| (row.aspect, BTreeMap::new()))
            .1
            .entry(outcome)
            .or_default() += 1;
    }
    let mut groups: Vec<AccuracyGroup> = counts
        .into_iter()
        .map(
            |((engine, version, _), (aspect, by_outcome))| AccuracyGroup {
                engine: engine.to_owned(),
                version: version.to_owned(),
                is_current: is_current(engine, version),
                aspect: aspect.as_str().to_owned(),
                compared: outcomes_for(aspect)
                    .iter()
                    .filter_map(|o| by_outcome.get(o))
                    .sum(),
                outcomes: outcomes_for(aspect)
                    .iter()
                    .map(|&outcome| OutcomeCount {
                        outcome,
                        count: by_outcome.get(&outcome).copied().unwrap_or(0),
                    })
                    .collect(),
                not_comparable: by_outcome
                    .get(&Outcome::NotComparable)
                    .copied()
                    .unwrap_or(0),
            },
        )
        .collect();
    // By Engine, newest version first, then by Aspect.
    groups.sort_by(|a, b| {
        a.engine
            .cmp(&b.engine)
            .then_with(|| b.version.cmp(&a.version))
            .then_with(|| aspect_rank(&a.aspect).cmp(&aspect_rank(&b.aspect)))
    });
    groups
}

/// The Tracks where this Engine version's `aspect` doesn't match the
/// Reference Value: different first, then by title. A not comparable Track
/// isn't a disagreement.
pub fn disagreements(
    conn: &Connection,
    engine: &str,
    version: &str,
    aspect: &str,
) -> rusqlite::Result<Vec<AccuracyTrack>> {
    let mut out: Vec<AccuracyTrack> = comparison_rows(conn)?
        .into_iter()
        .filter(|r| {
            r.engine == engine && r.engine_version == version && r.aspect.as_str() == aspect
        })
        .filter_map(|r| {
            let outcome = r
                .outcome()
                .filter(|o| !matches!(o, Outcome::Match | Outcome::NotComparable))?;
            Some(AccuracyTrack {
                engine_value: r.engine_json(),
                reference_value: r.reference_json(),
                track_id: r.track_id,
                title: r.title,
                artist: r.artist,
                outcome,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (a.outcome != Outcome::Different)
            .cmp(&(b.outcome != Outcome::Different))
            .then_with(|| {
                let title = |t: &AccuracyTrack| t.title.as_deref().unwrap_or("").to_lowercase();
                title(a).cmp(&title(b))
            })
            .then_with(|| a.track_id.cmp(&b.track_id))
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::local_db::test_support::synced_db;
    use crate::reference::ReferenceValues;
    use crate::reference::acousticbrainz::SOURCE as AB;
    use crate::reference::store::tests::a_match;
    use crate::reference::store::{self, Outcome as Lookup};

    #[test]
    fn bpm_outcomes() {
        use Outcome::*;
        let cases = [
            // Both sides of the 2% limit.
            (102.0, 100.0, Some(Match)),
            (98.0, 100.0, Some(Match)),
            (100.0, 100.0, Some(Match)),
            (102.1, 100.0, Some(Different)),
            (97.9, 100.0, Some(Different)),
            // Half and double.
            (64.0, 128.0, Some(HalfOrDouble)),
            (174.0, 87.0, Some(HalfOrDouble)),
            (65.28, 128.0, Some(HalfOrDouble)),
            // Half, just outside 2%.
            (66.0, 128.0, Some(Different)),
            (120.0, 100.0, Some(Different)),
            // Not usable, so not compared.
            (120.0, 0.0, None),
            (120.0, -1.0, None),
            (f64::NAN, 120.0, None),
            (120.0, f64::INFINITY, None),
        ];
        for (engine, reference, expected) in cases {
            assert_eq!(
                bpm_outcome(engine, reference),
                expected,
                "{engine} vs {reference}"
            );
        }
    }

    #[test]
    fn key_outcomes() {
        use Outcome::*;
        let cases = [
            ("Am", "Am", Some(Match)),
            // Enharmonic spellings.
            ("C#", "Db", Some(Match)),
            ("A#m", "Bbm", Some(Match)),
            // Relative, parallel, a fifth up and down.
            ("C", "Am", Some(Related)),
            ("Am", "C", Some(Related)),
            ("C", "Cm", Some(Related)),
            ("C", "G", Some(Related)),
            ("C", "F", Some(Related)),
            ("Am", "Em", Some(Related)),
            ("Eb", "Bb", Some(Related)),
            // The Camelot diagonal and a tritone.
            ("C", "Em", Some(Different)),
            ("C", "F#", Some(Different)),
            // Unreadable, so not compared.
            ("??", "Am", None),
            ("Am", "", None),
        ];
        for (engine, reference, expected) in cases {
            assert_eq!(
                key_outcome(engine, reference),
                expected,
                "{engine} vs {reference}"
            );
        }
    }

    fn result(conn: &Connection, track: &str, engine: &str, version: &str, aspect: &str, v: Value) {
        conn.execute(
            "INSERT OR REPLACE INTO sb_analysis_result
                 (track_id, engine, aspect, value, engine_version, analysed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            rusqlite::params![track, engine, aspect, v, version],
        )
        .unwrap();
    }

    fn matched(conn: &Connection, track: &str, bpm: Option<f64>, key: Option<&str>) {
        store::save(conn, track, "f", &Lookup::Matched(a_match("Song")), 1).unwrap();
        let values = ReferenceValues {
            bpm,
            key: key.map(String::from),
            submissions: 3,
            genre: None,
        };
        store::save_values(conn, track, AB, "r", &Ok(Some(values)), 1).unwrap();
    }

    const REGISTRY: [KnownEngine; 1] = [KnownEngine {
        id: "syncbox",
        version: "2",
        aspects: &[Aspect::Bpm, Aspect::Key],
    }];

    fn counts(g: &AccuracyGroup) -> Vec<(Outcome, u32)> {
        g.outcomes.iter().map(|o| (o.outcome, o.count)).collect()
    }

    #[test]
    fn counts_each_engine_version_and_aspect() {
        let conn = synced_db(&["t1", "t2", "t3", "t4"]);
        matched(&conn, "t1", Some(120.0), Some("Am"));
        matched(&conn, "t2", Some(128.0), Some("C"));
        matched(&conn, "t3", Some(90.0), None);
        for (t, bpm, key) in [("t1", 120.5, "Am"), ("t2", 64.0, "G")] {
            result(&conn, t, "syncbox", "2", "bpm", Value::Real(bpm));
            result(&conn, t, "syncbox", "2", "key", Value::Text(key.into()));
        }
        // An older version still on one Track.
        result(&conn, "t3", "syncbox", "1", "bpm", Value::Real(150.0));
        // Not looked up: never compared.
        result(&conn, "t4", "syncbox", "2", "bpm", Value::Real(150.0));

        let acc = accuracy(&conn, &REGISTRY).unwrap();
        assert_eq!(
            acc.coverage,
            Coverage {
                looked_up: 3,
                matched: 3,
                rejected: 0,
                with_bpm: 3,
                with_key: 2,
                with_genre: 0,
            }
        );
        let groups: Vec<_> = acc
            .groups
            .iter()
            .map(|g| {
                (
                    g.version.as_str(),
                    g.is_current,
                    g.aspect.as_str(),
                    g.compared,
                    counts(g),
                )
            })
            .collect();
        use Outcome::*;
        assert_eq!(
            groups,
            [
                (
                    "2",
                    true,
                    "bpm",
                    2,
                    vec![(Match, 1), (HalfOrDouble, 1), (Different, 0)]
                ),
                (
                    "2",
                    true,
                    "key",
                    2,
                    vec![(Match, 1), (Related, 1), (Different, 0)]
                ),
                (
                    "1",
                    false,
                    "bpm",
                    1,
                    vec![(Match, 0), (HalfOrDouble, 0), (Different, 1)]
                ),
            ]
        );

        let list = disagreements(&conn, "syncbox", "2", "bpm").unwrap();
        assert_eq!(
            list,
            [AccuracyTrack {
                track_id: "t2".into(),
                title: Some("Title t2".into()),
                artist: Some("Artist".into()),
                outcome: HalfOrDouble,
                engine_value: serde_json::json!(64.0),
                reference_value: serde_json::json!(128.0),
            }]
        );
        assert_eq!(
            disagreements(&conn, "syncbox", "2", "key").unwrap()[0].engine_value,
            serde_json::json!("G")
        );
    }

    #[test]
    fn disagreements_list_different_first() {
        let conn = synced_db(&["t1", "t2", "t3"]);
        for t in ["t1", "t2", "t3"] {
            matched(&conn, t, Some(100.0), None);
        }
        result(&conn, "t1", "e", "1", "bpm", Value::Real(50.0));
        result(&conn, "t2", "e", "1", "bpm", Value::Real(130.0));
        result(&conn, "t3", "e", "1", "bpm", Value::Real(140.0));
        let ids: Vec<_> = disagreements(&conn, "e", "1", "bpm")
            .unwrap()
            .into_iter()
            .map(|t| (t.track_id, t.outcome))
            .collect();
        assert_eq!(
            ids,
            [
                ("t2".to_string(), Outcome::Different),
                ("t3".to_string(), Outcome::Different),
                ("t1".to_string(), Outcome::HalfOrDouble),
            ]
        );
    }

    #[test]
    fn a_rejected_match_is_left_out() {
        let conn = synced_db(&["t1", "t2"]);
        matched(&conn, "t1", Some(100.0), Some("C"));
        matched(&conn, "t2", Some(100.0), Some("C"));
        for t in ["t1", "t2"] {
            result(&conn, t, "syncbox", "2", "bpm", Value::Real(140.0));
        }
        store::reject(&conn, &["t1".into()]).unwrap();
        let acc = accuracy(&conn, &REGISTRY).unwrap();
        assert_eq!(
            acc.coverage,
            Coverage {
                looked_up: 2,
                matched: 1,
                rejected: 1,
                with_bpm: 1,
                with_key: 1,
                with_genre: 0,
            }
        );
        assert_eq!(acc.groups.len(), 1);
        assert_eq!(acc.groups[0].compared, 1);
        let list = disagreements(&conn, "syncbox", "2", "bpm").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].track_id, "t2");
    }

    #[test]
    fn values_of_another_recording_and_failed_lookups_are_left_out() {
        let conn = synced_db(&["t1", "t2", "t3"]);
        matched(&conn, "t1", Some(100.0), Some("C"));
        // A value left over from another recording.
        conn.execute(
            "UPDATE sb_reference_value SET recording_id = 'other' WHERE track_id = 't1'",
            [],
        )
        .unwrap();
        result(&conn, "t1", "syncbox", "2", "bpm", Value::Real(140.0));
        store::save(&conn, "t2", "f", &Lookup::Failed("Busy".into()), 1).unwrap();
        store::save(&conn, "t3", "f", &Lookup::NoMatch, 1).unwrap();
        let acc = accuracy(&conn, &REGISTRY).unwrap();
        assert_eq!(
            acc.coverage,
            Coverage {
                looked_up: 2,
                matched: 1,
                rejected: 0,
                with_bpm: 0,
                with_key: 0,
                with_genre: 0,
            }
        );
        assert!(acc.groups.is_empty());
    }

    #[test]
    fn nothing_looked_up() {
        let conn = synced_db(&["t1"]);
        let acc = accuracy(&conn, &REGISTRY).unwrap();
        assert_eq!(acc.coverage, Coverage::default());
        assert!(acc.groups.is_empty());
    }

    fn with_genres(conn: &Connection, track: &str, genres: &[(&str, u32)]) {
        store::save_values(
            conn,
            track,
            musicbrainz::SOURCE,
            "r",
            &store::tests::genres(genres),
            1,
        )
        .unwrap();
    }

    fn ranked(labels: &[&str]) -> Value {
        let list: Vec<_> = labels
            .iter()
            .enumerate()
            .map(|(i, l)| serde_json::json!({ "label": l, "confidence": 0.9 - i as f64 / 10.0 }))
            .collect();
        Value::Text(serde_json::to_string(&list).unwrap())
    }

    #[test]
    fn oximedia_is_judged_on_its_first_genre_only() {
        let conn = synced_db(&["t1", "t2"]);
        let labels = ranked(&["electronic", "rock", "jazz", "hip-hop", "pop"]);
        for (t, genre) in [("t1", "electronic"), ("t2", "jazz")] {
            matched(&conn, t, None, None);
            with_genres(&conn, t, &[(genre, 1)]);
            result(&conn, t, "oximedia", "1", "genre", labels.clone());
            result(&conn, t, "essentia", "1", "genre", labels.clone());
        }
        let acc = accuracy(&conn, &REGISTRY).unwrap();
        let of = |engine| counts(acc.groups.iter().find(|g| g.engine == engine).unwrap());
        use Outcome::*;
        assert_eq!(of("oximedia"), [(Match, 1), (Related, 0), (Different, 1)]);
        assert_eq!(of("essentia"), [(Match, 2), (Related, 0), (Different, 0)]);
        // The list shows only the label that was judged.
        let list = disagreements(&conn, "oximedia", "1", "genre").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].track_id, "t2");
        assert_eq!(list[0].engine_value, serde_json::json!(["electronic"]));
    }

    #[test]
    fn counts_genre_with_not_comparable_apart() {
        let conn = synced_db(&["t1", "t2", "t3", "t4", "t5", "t6"]);
        for t in ["t1", "t2", "t3", "t4", "t5"] {
            matched(&conn, t, Some(120.0), None);
        }
        with_genres(&conn, "t1", &[("drum and bass", 3), ("jungle", 1)]);
        with_genres(&conn, "t2", &[("deep house", 2)]);
        with_genres(&conn, "t3", &[("jazz", 2)]);
        with_genres(&conn, "t4", &[("vaporwave-ish thing", 1)]);
        // A legacy plain-text Engine genre still compares.
        with_genres(&conn, "t5", &[("heavy metal", 1)]);
        let e = |t, v| result(&conn, t, "essentia", "1", "genre", v);
        e(
            "t1",
            ranked(&["Electronic---Drum n Bass", "Electronic---Jungle"]),
        );
        e(
            "t2",
            ranked(&["Electronic---Techno", "Electronic---Trance"]),
        );
        e("t3", ranked(&["Electronic---House"]));
        e("t4", ranked(&["Electronic---House"]));
        e("t5", Value::Text("rock".into()));
        // No reference genre: never compared.
        e("t6", ranked(&["Electronic---House"]));

        let acc = accuracy(&conn, &REGISTRY).unwrap();
        assert_eq!(acc.coverage.with_genre, 5);
        assert_eq!(acc.coverage.with_bpm, 5);
        let [g] = acc.groups.as_slice() else {
            panic!("one group: {:?}", acc.groups);
        };
        use Outcome::*;
        assert_eq!(
            (g.aspect.as_str(), g.compared, g.not_comparable, counts(g)),
            (
                "genre",
                4,
                1,
                vec![(Match, 1), (Related, 2), (Different, 1)]
            )
        );

        let list: Vec<_> = disagreements(&conn, "essentia", "1", "genre")
            .unwrap()
            .into_iter()
            .map(|t| (t.track_id, t.outcome, t.engine_value, t.reference_value))
            .collect();
        assert_eq!(
            list,
            [
                (
                    "t3".to_string(),
                    Different,
                    serde_json::json!(["Electronic---House"]),
                    serde_json::json!(["jazz"]),
                ),
                (
                    "t2".to_string(),
                    Related,
                    serde_json::json!(["Electronic---Techno", "Electronic---Trance"]),
                    serde_json::json!(["deep house"]),
                ),
                (
                    "t5".to_string(),
                    Related,
                    serde_json::json!(["rock"]),
                    serde_json::json!(["heavy metal"]),
                ),
            ]
        );
    }

    #[test]
    fn genres_of_a_rejected_match_or_another_recording_are_left_out() {
        let conn = synced_db(&["t1", "t2"]);
        for t in ["t1", "t2"] {
            matched(&conn, t, None, None);
            with_genres(&conn, t, &[("house", 1)]);
            result(&conn, t, "essentia", "1", "genre", ranked(&["Rock---Punk"]));
        }
        store::reject(&conn, &["t1".into()]).unwrap();
        conn.execute(
            "UPDATE sb_reference_value SET recording_id = 'other' WHERE track_id = 't2'",
            [],
        )
        .unwrap();
        let acc = accuracy(&conn, &REGISTRY).unwrap();
        assert_eq!(acc.coverage.with_genre, 0);
        assert!(acc.groups.is_empty());
    }
}
