//! Analysis Settings: which Engines run, which Analysis Aspects are
//! computed, and the Parallelism. Stored in `sb_settings`, which a Sync
//! leaves alone, one key each.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::Aspect;
use super::engine::engines;
use crate::library::local_db::{read_setting, write_setting};

pub const ENGINES_KEY: &str = "analysis.engines";
pub const ASPECTS_KEY: &str = "analysis.aspects";
pub const PARALLELISM_KEY: &str = "analysis.parallelism";
/// Whether the Analysis Queue is paused. Not a Setting the user picks, but
/// kept here so a restart can come back paused.
pub const PAUSED_KEY: &str = "analysis.paused";

/// Parallelism until the user picks one (no more than the cores).
pub const DEFAULT_PARALLELISM: usize = 2;

/// How many CPU cores this machine has: the most Parallelism allowed.
pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisSettings {
    /// Enabled Engine ids, in registry order.
    pub engines: Vec<String>,
    /// Enabled Aspects, in [`Aspect::ALL`] order.
    pub aspects: Vec<Aspect>,
    /// How many Queue Items may run at once: 1 up to the cores.
    pub parallelism: usize,
}

impl AnalysisSettings {
    /// Every Engine and every Aspect, with the default Parallelism.
    pub fn defaults(cores: usize) -> Self {
        Self {
            engines: engines().iter().map(|e| e.id().into()).collect(),
            aspects: Aspect::ALL.to_vec(),
            parallelism: DEFAULT_PARALLELISM,
        }
        .normalised(cores)
    }

    /// Drops Engines that aren't registered and duplicates, puts Engines and
    /// Aspects in their canonical order, and clamps Parallelism to 1 up to
    /// `cores`.
    pub fn normalised(self, cores: usize) -> Self {
        Self {
            engines: engines()
                .iter()
                .map(|e| e.id())
                .filter(|id| self.engines.iter().any(|e| e == id))
                .map(Into::into)
                .collect(),
            aspects: Aspect::ALL
                .into_iter()
                .filter(|a| self.aspects.contains(a))
                .collect(),
            parallelism: self.parallelism.clamp(1, cores.max(1)),
        }
    }

    /// The stored Settings. A key never set, or unreadable, gets its default.
    pub fn read(conn: &Connection, cores: usize) -> rusqlite::Result<Self> {
        let defaults = Self::defaults(cores);
        let json = |key| -> rusqlite::Result<Option<serde_json::Value>> {
            Ok(read_setting(conn, key)?.and_then(|s| serde_json::from_str(&s).ok()))
        };
        let strings =
            |v: serde_json::Value| -> Option<Vec<String>> { serde_json::from_value(v).ok() };
        Ok(Self {
            engines: json(ENGINES_KEY)?
                .and_then(strings)
                .unwrap_or(defaults.engines),
            // An Aspect this SyncBox doesn't know (stored by a newer one) is
            // left out, rather than losing the whole list.
            aspects: json(ASPECTS_KEY)?
                .and_then(strings)
                .map(|v| v.iter().filter_map(|a| Aspect::parse(a)).collect())
                .unwrap_or(defaults.aspects),
            parallelism: json(PARALLELISM_KEY)?
                .and_then(|v| v.as_u64())
                .map_or(defaults.parallelism, |n| n as usize),
        }
        .normalised(cores))
    }

    /// Stores every key, in one transaction.
    pub fn write(&self, conn: &Connection) -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        write_setting(&tx, ENGINES_KEY, &to_json(&self.engines))?;
        write_setting(&tx, ASPECTS_KEY, &to_json(&self.aspects))?;
        write_setting(&tx, PARALLELISM_KEY, &to_json(&self.parallelism))?;
        tx.commit()
    }

    /// Why Analyse can't run with these Settings, or `None` if it can.
    pub fn nothing_to_analyse(&self) -> Option<&'static str> {
        if self.engines.is_empty() {
            return Some("No Engine is turned on in Settings.");
        }
        if self.aspects.is_empty() {
            return Some("No Aspect is turned on in Settings.");
        }
        let supported = engines()
            .iter()
            .filter(|e| self.engines.iter().any(|id| id == e.id()))
            .filter(|e| e.unavailable().is_none())
            .any(|e| self.aspects.iter().any(|a| e.aspects().contains(a)));
        if !supported {
            return Some("No enabled Engine supports the Aspects turned on in Settings.");
        }
        None
    }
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

    fn settings(engines: &[&str], aspects: &[Aspect], parallelism: usize) -> AnalysisSettings {
        AnalysisSettings {
            engines: engines.iter().map(|s| (*s).to_owned()).collect(),
            aspects: aspects.to_vec(),
            parallelism,
        }
    }

    #[test]
    fn defaults_to_everything_and_parallelism_two() {
        let conn = synced_db(&[]);
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap(),
            settings(&["oximedia", "syncbox", "essentia"], &Aspect::ALL, 2)
        );
        // Never more than the cores.
        assert_eq!(AnalysisSettings::read(&conn, 1).unwrap().parallelism, 1);
    }

    #[test]
    fn round_trips_through_the_local_db() {
        let conn = synced_db(&[]);
        let s = settings(&[], &[Aspect::Key], 5);
        s.write(&conn).unwrap();
        assert_eq!(AnalysisSettings::read(&conn, 8).unwrap(), s);
        // The Parallelism is clamped to this machine's cores when read.
        assert_eq!(AnalysisSettings::read(&conn, 4).unwrap().parallelism, 4);
    }

    #[test]
    fn normalising_drops_unknown_engines_and_clamps_parallelism() {
        let s = settings(
            &["nope", "oximedia", "oximedia"],
            &[Aspect::Key, Aspect::Bpm],
            0,
        );
        assert_eq!(
            s.normalised(4),
            settings(&["oximedia"], &[Aspect::Bpm, Aspect::Key], 1)
        );
        assert_eq!(settings(&[], &[], 99).normalised(6).parallelism, 6);
    }

    #[test]
    fn unreadable_or_unknown_values_fall_back() {
        let conn = synced_db(&[]);
        write_setting(&conn, ENGINES_KEY, "not json").unwrap();
        write_setting(&conn, ASPECTS_KEY, r#"["key", "valence"]"#).unwrap();
        write_setting(&conn, PARALLELISM_KEY, r#""three""#).unwrap();
        assert_eq!(
            AnalysisSettings::read(&conn, 8).unwrap(),
            settings(&["oximedia", "syncbox", "essentia"], &[Aspect::Key], 2)
        );
    }

    #[test]
    fn says_why_there_is_nothing_to_analyse() {
        assert_eq!(
            settings(&["oximedia"], &[Aspect::Bpm], 1).nothing_to_analyse(),
            None
        );
        assert_eq!(
            settings(&[], &[Aspect::Bpm], 1).nothing_to_analyse(),
            Some("No Engine is turned on in Settings.")
        );
        assert_eq!(
            settings(&["oximedia"], &[], 1).nothing_to_analyse(),
            Some("No Aspect is turned on in Settings.")
        );
        // No Engine computes danceability; bitrate is only syncbox's.
        let unsupported = Some("No enabled Engine supports the Aspects turned on in Settings.");
        assert_eq!(
            settings(&["oximedia", "syncbox"], &[Aspect::Danceability], 1).nothing_to_analyse(),
            unsupported
        );
        assert_eq!(
            settings(&["oximedia"], &[Aspect::Bitrate], 1).nothing_to_analyse(),
            unsupported
        );
    }
}
