//! Analysis Settings: which Engines run, which (Engine, Aspect) pairs are
//! computed, and the Parallelism. Stored in `sb_settings`, which a Sync
//! leaves alone, one key each.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::Aspect;
use super::engine::{engine, engines};
use crate::library::local_db::{read_setting, write_setting};

/// The Engines turned on.
pub const ENGINES_ON_KEY: &str = "analysis.engines_on";
/// The (Engine, Aspect) pairs turned on.
pub const PAIRS_KEY: &str = "analysis.pairs";
/// Before per-Engine Aspects: the Engines turned on. Only read, to migrate,
/// and left in place so an older SyncBox still finds it.
pub const LEGACY_ENGINES_KEY: &str = "analysis.engines";
/// Before per-Engine Aspects: the Aspects turned on for every Engine. Only
/// read, to migrate.
pub const LEGACY_ASPECTS_KEY: &str = "analysis.aspects";
/// The [`ADDED_PAIRS`] these Settings already know about. Stored with every
/// change, so a pair the user turned off isn't turned on again.
pub const ADDED_PAIRS_KEY: &str = "analysis.pairs_added";
pub const PARALLELISM_KEY: &str = "analysis.parallelism";
/// Whether the Analysis Queue is paused. Not a Setting the user picks, but
/// kept here so a restart can come back paused.
pub const PAUSED_KEY: &str = "analysis.paused";

/// Parallelism until the user picks one (no more than the cores).
pub const DEFAULT_PARALLELISM: usize = 2;

/// Pairs added to an Engine that already had stored Settings. Settings list
/// only the pairs that are on, so without this a new pair would look like one
/// the user had turned off. Each is on until Settings that know it are stored.
const ADDED_PAIRS: [(&str, Aspect); 1] = [("syncbox", Aspect::Fingerprint)];

/// How many CPU cores this machine has: the most Parallelism allowed.
pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// One Aspect as computed by one Engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AspectPair {
    pub engine: String,
    pub aspect: Aspect,
}

impl AspectPair {
    pub fn new(engine: &str, aspect: Aspect) -> Self {
        Self {
            engine: engine.into(),
            aspect,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisSettings {
    /// Enabled Engine ids, in registry order.
    pub engines: Vec<String>,
    /// Enabled (Engine, Aspect) pairs, in registry then [`Aspect::ALL`]
    /// order. Kept whether or not their Engine is on, so turning an Engine
    /// off and on again brings its pairs back. A pair is computed only when
    /// its Engine is on too.
    pub pairs: Vec<AspectPair>,
    /// How many Queue Items may run at once: 1 up to the cores.
    pub parallelism: usize,
}

impl AnalysisSettings {
    /// Every Engine with every Aspect it supports, and the default
    /// Parallelism.
    pub fn defaults(cores: usize) -> Self {
        Self {
            engines: engines().iter().map(|e| e.id().into()).collect(),
            pairs: engines()
                .iter()
                .flat_map(|e| e.aspects().iter().map(|a| AspectPair::new(e.id(), *a)))
                .collect(),
            parallelism: DEFAULT_PARALLELISM,
        }
        .normalised(cores)
    }

    /// Drops Engines that aren't registered, pairs an Engine doesn't
    /// support, and duplicates; puts Engines and pairs in their canonical
    /// order; and clamps Parallelism to 1 up to `cores`. A pair whose Engine
    /// is off is kept.
    pub fn normalised(self, cores: usize) -> Self {
        Self {
            engines: engines()
                .iter()
                .map(|e| e.id())
                .filter(|id| self.engines.iter().any(|e| e == id))
                .map(Into::into)
                .collect(),
            pairs: engines()
                .iter()
                .flat_map(|e| {
                    Aspect::ALL
                        .into_iter()
                        .filter(|a| e.aspects().contains(a))
                        .map(|a| AspectPair::new(e.id(), a))
                })
                .filter(|p| self.pairs.contains(p))
                .collect(),
            parallelism: self.parallelism.clamp(1, cores.max(1)),
        }
    }

    /// The stored Settings. A key never set, or unreadable, gets its
    /// default. Settings stored before per-Engine Aspects (neither new key
    /// set) are migrated: every Aspect that was on is on for every Engine
    /// that was on and supports it. The migration isn't written back; the
    /// next change stores it. Either way, a pair in [`ADDED_PAIRS`] that the
    /// stored Settings are too old to know is on.
    pub fn read(conn: &Connection, cores: usize) -> rusqlite::Result<Self> {
        let defaults = Self::defaults(cores);
        let json = |key| -> rusqlite::Result<Option<serde_json::Value>> {
            Ok(read_setting(conn, key)?.and_then(|s| serde_json::from_str(&s).ok()))
        };
        let strings =
            |v: serde_json::Value| -> Option<Vec<String>> { serde_json::from_value(v).ok() };
        let parallelism = json(PARALLELISM_KEY)?
            .and_then(|v| v.as_u64())
            .map_or(defaults.parallelism, |n| n as usize);

        let known: Vec<AspectPair> = json(ADDED_PAIRS_KEY)?
            .map(lenient_pairs)
            .unwrap_or_default();
        let added = || {
            ADDED_PAIRS
                .iter()
                .map(|(e, a)| AspectPair::new(e, *a))
                .filter(|p| !known.contains(p))
        };

        let migrated = read_setting(conn, ENGINES_ON_KEY)?.is_some()
            || read_setting(conn, PAIRS_KEY)?.is_some();
        if migrated {
            return Ok(Self {
                engines: json(ENGINES_ON_KEY)?
                    .and_then(strings)
                    .unwrap_or(defaults.engines),
                // A pair this SyncBox can't read (an Aspect stored by a newer
                // one, say) is left out, rather than losing the whole list.
                pairs: json(PAIRS_KEY)?
                    .filter(serde_json::Value::is_array)
                    .map(|v| lenient_pairs(v).into_iter().chain(added()).collect())
                    .unwrap_or(defaults.pairs),
                parallelism,
            }
            .normalised(cores));
        }

        let old_engines = json(LEGACY_ENGINES_KEY)?
            .and_then(strings)
            .unwrap_or(defaults.engines);
        // An Aspect this SyncBox doesn't know is left out.
        let old_aspects: Vec<Aspect> = json(LEGACY_ASPECTS_KEY)?
            .and_then(strings)
            .map(|v| v.iter().filter_map(|a| Aspect::parse(a)).collect())
            .unwrap_or_else(|| Aspect::ALL.to_vec());
        let pairs = engines()
            .iter()
            .filter(|e| old_engines.iter().any(|id| id == e.id()))
            .flat_map(|e| {
                old_aspects
                    .iter()
                    .filter(|a| e.aspects().contains(a))
                    .map(|a| AspectPair::new(e.id(), *a))
            })
            .chain(added())
            .collect();
        Ok(Self {
            engines: old_engines,
            pairs,
            parallelism,
        }
        .normalised(cores))
    }

    /// Stores every key, in one transaction.
    pub fn write(&self, conn: &Connection) -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        write_setting(&tx, ENGINES_ON_KEY, &to_json(&self.engines))?;
        write_setting(&tx, PAIRS_KEY, &to_json(&self.pairs))?;
        let known = ADDED_PAIRS.map(|(e, a)| AspectPair::new(e, a));
        write_setting(&tx, ADDED_PAIRS_KEY, &to_json(&known))?;
        write_setting(&tx, PARALLELISM_KEY, &to_json(&self.parallelism))?;
        tx.commit()
    }

    /// Whether this Engine is turned on.
    pub fn engine_on(&self, id: &str) -> bool {
        self.engines.iter().any(|e| e == id)
    }

    /// The pairs whose Engine is on: what Analyse computes, where the
    /// Engine is available.
    pub fn active_pairs(&self) -> impl Iterator<Item = &AspectPair> {
        self.pairs.iter().filter(|p| self.engine_on(&p.engine))
    }

    /// Why Analyse can't run with these Settings, or `None` if it can.
    pub fn nothing_to_analyse(&self) -> Option<&'static str> {
        if self.engines.is_empty() {
            return Some("No Engine is turned on in Settings.");
        }
        if self.active_pairs().next().is_none() {
            return Some("No Aspect is turned on in Settings.");
        }
        let supported = self.active_pairs().any(|p| {
            engine(&p.engine)
                .is_some_and(|e| e.unavailable().is_none() && e.aspects().contains(&p.aspect))
        });
        if !supported {
            return Some("No enabled Engine supports the Aspects turned on in Settings.");
        }
        None
    }
}

/// The pairs of a stored list that this SyncBox can read.
fn lenient_pairs(v: serde_json::Value) -> Vec<AspectPair> {
    v.as_array()
        .map(|list| list.iter().filter_map(lenient_pair).collect())
        .unwrap_or_default()
}

/// A stored pair, or `None` if this SyncBox can't read it.
fn lenient_pair(v: &serde_json::Value) -> Option<AspectPair> {
    Some(AspectPair {
        engine: v.get("engine")?.as_str()?.to_owned(),
        aspect: Aspect::parse(v.get("aspect")?.as_str()?)?,
    })
}

/// The stored Parallelism, or the default if it can't be read.
pub fn parallelism(conn: &Connection) -> usize {
    AnalysisSettings::read(conn, cores())
        .map(|s| s.parallelism)
        .unwrap_or_else(|_| DEFAULT_PARALLELISM.min(cores()))
}

/// Whether the Analysis Queue is paused. Unreadable counts as not paused.
pub fn paused(conn: &Connection) -> bool {
    read_setting(conn, PAUSED_KEY)
        .ok()
        .flatten()
        .is_some_and(|s| s == "true")
}

pub fn set_paused(conn: &Connection, paused: bool) -> rusqlite::Result<()> {
    write_setting(conn, PAUSED_KEY, &to_json(&paused))
}

fn to_json(v: &impl Serialize) -> String {
    serde_json::to_string(v).expect("Settings serialise")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::local_db::test_support::synced_db;
    use Aspect::*;

    fn settings(
        engines: &[&str],
        pairs: &[(&str, Aspect)],
        parallelism: usize,
    ) -> AnalysisSettings {
        AnalysisSettings {
            engines: engines.iter().map(|s| (*s).to_owned()).collect(),
            pairs: pairs.iter().map(|(e, a)| AspectPair::new(e, *a)).collect(),
            parallelism,
        }
    }

    const ALL_ENGINES: [&str; 2] = ["syncbox", "essentia"];

    /// Every pair the registry supports, in canonical order.
    const ALL_PAIRS: [(&str, Aspect); 6] = [
        ("syncbox", Bitrate),
        ("syncbox", Fingerprint),
        ("essentia", Bpm),
        ("essentia", Key),
        ("essentia", Energy),
        ("essentia", Genre),
    ];

    #[test]
    fn defaults_to_every_engine_with_every_supported_pair() {
        let conn = synced_db(&[]);
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap(),
            settings(&ALL_ENGINES, &ALL_PAIRS, 2)
        );
        // Never more than the cores.
        assert_eq!(AnalysisSettings::read(&conn, 1).unwrap().parallelism, 1);
    }

    #[test]
    fn round_trips_through_the_local_db() {
        let conn = synced_db(&[]);
        let s = settings(
            &["essentia"],
            &[("syncbox", Bitrate), ("essentia", Genre)],
            5,
        );
        s.write(&conn).unwrap();
        assert_eq!(AnalysisSettings::read(&conn, 8).unwrap(), s);
        // The Parallelism is clamped to this machine's cores when read.
        assert_eq!(AnalysisSettings::read(&conn, 4).unwrap().parallelism, 4);
        // Nothing on at all round-trips too, rather than falling back.
        let none = settings(&[], &[], 1);
        none.write(&conn).unwrap();
        assert_eq!(AnalysisSettings::read(&conn, 8).unwrap(), none);
    }

    /// Stores pairs as a SyncBox from before Fingerprints did.
    fn store_old(conn: &Connection, engines: &str, pairs: &str) {
        write_setting(conn, ENGINES_ON_KEY, engines).unwrap();
        write_setting(conn, PAIRS_KEY, pairs).unwrap();
    }

    #[test]
    fn settings_from_before_fingerprints_gain_the_pair_once() {
        let conn = synced_db(&[]);
        store_old(
            &conn,
            r#"["essentia","syncbox"]"#,
            r#"[{"engine":"essentia","aspect":"key"}]"#,
        );
        // On without the user doing anything, and nothing else changes.
        let mut s = AnalysisSettings::read(&conn, 8).unwrap();
        assert_eq!(
            s,
            settings(
                &["syncbox", "essentia"],
                &[("syncbox", Fingerprint), ("essentia", Key)],
                2
            )
        );
        // Turned off, it stays off.
        s.pairs.retain(|p| p.aspect != Fingerprint);
        s.write(&conn).unwrap();
        assert_eq!(AnalysisSettings::read(&conn, 8).unwrap(), s);
    }

    #[test]
    fn an_engine_that_was_off_stays_off_when_it_gains_a_pair() {
        let conn = synced_db(&[]);
        store_old(
            &conn,
            r#"["essentia"]"#,
            r#"[{"engine":"essentia","aspect":"key"}]"#,
        );
        let s = AnalysisSettings::read(&conn, 8).unwrap();
        assert!(!s.engine_on("syncbox"));
        assert!(s.active_pairs().all(|p| p.engine == "essentia"));
    }

    #[test]
    fn stores_pairs_as_engine_and_aspect() {
        let conn = synced_db(&[]);
        settings(&["essentia"], &[("essentia", Genre)], 1)
            .write(&conn)
            .unwrap();
        assert_eq!(
            read_setting(&conn, PAIRS_KEY).unwrap().as_deref(),
            Some(r#"[{"engine":"essentia","aspect":"genre"}]"#)
        );
    }

    #[test]
    fn an_engine_turned_off_keeps_its_pairs() {
        let conn = synced_db(&[]);
        let s = settings(&["syncbox"], &[("syncbox", Bitrate), ("essentia", Bpm)], 2);
        s.write(&conn).unwrap();
        let read = AnalysisSettings::read(&conn, 8).unwrap();
        assert_eq!(read.pairs, s.pairs);
        assert_eq!(
            read.active_pairs().collect::<Vec<_>>(),
            [&AspectPair::new("syncbox", Bitrate)]
        );
    }

    #[test]
    fn normalising_drops_unknown_and_unsupported_and_orders_pairs() {
        let s = settings(
            &["essentia", "nope", "syncbox", "syncbox"],
            &[
                ("essentia", Genre),
                ("syncbox", Genre),
                ("nope", Bpm),
                ("syncbox", Bitrate),
                ("essentia", Bpm),
                ("essentia", Genre),
            ],
            0,
        );
        assert_eq!(
            s.normalised(4),
            settings(
                &["syncbox", "essentia"],
                &[("syncbox", Bitrate), ("essentia", Bpm), ("essentia", Genre)],
                1
            )
        );
        assert_eq!(settings(&[], &[], 99).normalised(6).parallelism, 6);
    }

    #[test]
    fn unreadable_or_unknown_values_fall_back() {
        let conn = synced_db(&[]);
        write_setting(&conn, ENGINES_ON_KEY, "not json").unwrap();
        write_setting(
            &conn,
            PAIRS_KEY,
            r#"[{"engine":"essentia","aspect":"key"},
                {"engine":"essentia","aspect":"valence"},
                {"engine":"nope","aspect":"bpm"},
                {"aspect":"bpm"},
                "junk"]"#,
        )
        .unwrap();
        write_setting(&conn, PARALLELISM_KEY, r#""three""#).unwrap();
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap(),
            settings(
                &ALL_ENGINES,
                &[("syncbox", Fingerprint), ("essentia", Key)],
                2
            )
        );
        // Unreadable pairs fall back to every pair.
        write_setting(&conn, PAIRS_KEY, "{}").unwrap();
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap().pairs.len(),
            ALL_PAIRS.len()
        );
    }

    #[test]
    fn migrates_old_settings_with_every_previously_on_combination() {
        let conn = synced_db(&[]);
        write_setting(&conn, LEGACY_ENGINES_KEY, r#"["essentia"]"#).unwrap();
        write_setting(&conn, LEGACY_ASPECTS_KEY, r#"["genre","bpm","bitrate"]"#).unwrap();
        write_setting(&conn, PARALLELISM_KEY, "3").unwrap();
        // syncbox was off, so it gets no bitrate pair; its Fingerprint pair is
        // new, and waits for the Engine to be turned on.
        let migrated = settings(
            &["essentia"],
            &[
                ("syncbox", Fingerprint),
                ("essentia", Bpm),
                ("essentia", Genre),
            ],
            3,
        );
        assert_eq!(AnalysisSettings::read(&conn, 8).unwrap(), migrated);
        // Reading doesn't write the migration back; storing a change does.
        assert_eq!(read_setting(&conn, PAIRS_KEY).unwrap(), None);
        migrated.write(&conn).unwrap();
        assert_eq!(AnalysisSettings::read(&conn, 8).unwrap(), migrated);
    }

    #[test]
    fn migrating_drops_unknown_engines_and_aspects() {
        let conn = synced_db(&[]);
        write_setting(&conn, LEGACY_ENGINES_KEY, r#"["nope","syncbox"]"#).unwrap();
        write_setting(&conn, LEGACY_ASPECTS_KEY, r#"["valence","bitrate","key"]"#).unwrap();
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap(),
            settings(
                &["syncbox"],
                &[("syncbox", Bitrate), ("syncbox", Fingerprint)],
                2
            )
        );
        // Only the old Aspects stored: every Engine was on.
        let conn = synced_db(&[]);
        write_setting(&conn, LEGACY_ASPECTS_KEY, r#"["genre"]"#).unwrap();
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap(),
            settings(
                &ALL_ENGINES,
                &[("syncbox", Fingerprint), ("essentia", Genre)],
                2
            )
        );
    }

    #[test]
    fn settings_from_before_oximedia_was_removed_still_load() {
        // Current keys: oximedia and its Aspects go, every other choice stays.
        let conn = synced_db(&[]);
        store_old(
            &conn,
            r#"["oximedia","essentia"]"#,
            r#"[{"engine":"oximedia","aspect":"bpm"},
                {"engine":"oximedia","aspect":"loudness"},
                {"engine":"oximedia","aspect":"dynamics"},
                {"engine":"essentia","aspect":"genre"}]"#,
        );
        write_setting(
            &conn,
            ADDED_PAIRS_KEY,
            r#"[{"engine":"syncbox","aspect":"fingerprint"}]"#,
        )
        .unwrap();
        write_setting(&conn, PARALLELISM_KEY, "3").unwrap();
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap(),
            settings(&["essentia"], &[("essentia", Genre)], 3)
        );

        // Legacy keys.
        let conn = synced_db(&[]);
        write_setting(&conn, LEGACY_ENGINES_KEY, r#"["oximedia","syncbox"]"#).unwrap();
        write_setting(&conn, LEGACY_ASPECTS_KEY, r#"["loudness","bitrate"]"#).unwrap();
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap(),
            settings(
                &["syncbox"],
                &[("syncbox", Bitrate), ("syncbox", Fingerprint)],
                2
            )
        );

        // Only oximedia was on, in either format: Analyse is turned off.
        let conn = synced_db(&[]);
        store_old(
            &conn,
            r#"["oximedia"]"#,
            r#"[{"engine":"oximedia","aspect":"loudness"}]"#,
        );
        let s = AnalysisSettings::read(&conn, 8).unwrap();
        assert!(s.engines.is_empty());
        assert_eq!(
            s.nothing_to_analyse(),
            Some("No Engine is turned on in Settings.")
        );
        let conn = synced_db(&[]);
        write_setting(&conn, LEGACY_ENGINES_KEY, r#"["oximedia"]"#).unwrap();
        write_setting(&conn, LEGACY_ASPECTS_KEY, r#"["bpm","dynamics"]"#).unwrap();
        assert_eq!(
            AnalysisSettings::read(&conn, 8)
                .unwrap()
                .nothing_to_analyse(),
            Some("No Engine is turned on in Settings.")
        );
    }

    #[test]
    fn the_old_keys_are_ignored_once_a_new_one_is_stored() {
        let conn = synced_db(&[]);
        write_setting(&conn, LEGACY_ENGINES_KEY, r#"["syncbox"]"#).unwrap();
        write_setting(&conn, LEGACY_ASPECTS_KEY, r#"["bitrate"]"#).unwrap();
        write_setting(
            &conn,
            PAIRS_KEY,
            r#"[{"engine":"essentia","aspect":"bpm"}]"#,
        )
        .unwrap();
        // The Engines key is missing, so it falls back to its default.
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap(),
            settings(
                &ALL_ENGINES,
                &[("syncbox", Fingerprint), ("essentia", Bpm)],
                2
            )
        );
    }

    #[test]
    fn says_why_there_is_nothing_to_analyse() {
        assert_eq!(
            settings(&["syncbox"], &[("syncbox", Bitrate)], 1).nothing_to_analyse(),
            None
        );
        assert_eq!(
            settings(&[], &[("syncbox", Bitrate)], 1).nothing_to_analyse(),
            Some("No Engine is turned on in Settings.")
        );
        assert_eq!(
            settings(&["syncbox"], &[], 1).nothing_to_analyse(),
            Some("No Aspect is turned on in Settings.")
        );
        // Pairs only for an Engine that is off.
        assert_eq!(
            settings(&["syncbox"], &[("essentia", Genre)], 1).nothing_to_analyse(),
            Some("No Aspect is turned on in Settings.")
        );
        let unsupported = Some("No enabled Engine supports the Aspects turned on in Settings.");
        // Not normalised: syncbox doesn't compute BPM.
        assert_eq!(
            settings(&["syncbox"], &[("syncbox", Bpm)], 1).nothing_to_analyse(),
            unsupported
        );
        // An unavailable Engine computes nothing.
        let essentia_only = settings(&["essentia"], &[("essentia", Genre)], 1);
        let expected = if engine("essentia").unwrap().unavailable().is_some() {
            unsupported
        } else {
            None
        };
        assert_eq!(essentia_only.nothing_to_analyse(), expected);
    }
}
