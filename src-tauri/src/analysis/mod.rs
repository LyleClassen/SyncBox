//! Track analysis: Engines compute Analysis Aspects (BPM, key…) from a Track's
//! decoded audio, one Queue Item at a time, and the results are stored in the
//! Local DB next to each other, one row per Track, Engine and Aspect
//! (ADR-0004). Analysis never writes to the Rekordbox Library.

pub mod commands;
pub mod decode;
pub mod engine;
pub mod events;
pub mod key;
pub mod oximedia;
pub mod protocol;
pub mod queue;
pub mod settings;
pub mod subprocess;
pub mod worker;

use rusqlite::types::Value;
use serde::{Deserialize, Serialize};

pub use queue::AnalysisQueue;

/// One thing an Engine can compute for a Track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Aspect {
    Bpm,
    Key,
}

impl Aspect {
    pub const ALL: [Aspect; 2] = [Aspect::Bpm, Aspect::Key];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bpm => "bpm",
            Self::Key => "key",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s)
    }
}

/// An Analysis Result's value. BPM is a number; key is a canonical key name
/// such as `Am` or `F#` (see [`key::Key::canonical`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AspectValue {
    Number(f64),
    Text(String),
}

impl From<AspectValue> for Value {
    fn from(v: AspectValue) -> Self {
        match v {
            AspectValue::Number(n) => Value::Real(n),
            AspectValue::Text(s) => Value::Text(s),
        }
    }
}

impl AspectValue {
    /// Reads a stored value back. `None` for NULL or a blob.
    pub fn from_sql(v: Value) -> Option<Self> {
        match v {
            Value::Real(n) => Some(Self::Number(n)),
            Value::Integer(n) => Some(Self::Number(n as f64)),
            Value::Text(s) => Some(Self::Text(s)),
            Value::Null | Value::Blob(_) => None,
        }
    }
}

/// The stage a running Queue Item is in. The Analysis Worker reports
/// `Decoding` and `Analysing`; the queue itself sets `Saving`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum Phase {
    Decoding,
    Analysing { engine: String },
    Saving,
}

impl Phase {
    /// The name stored in `sb_analysis_queue.phase`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Decoding => "decoding",
            Self::Analysing { .. } => "analysing",
            Self::Saving => "saving",
        }
    }

    /// The Engine, for `Analysing`.
    pub fn engine(&self) -> Option<&str> {
        match self {
            Self::Analysing { engine } => Some(engine),
            _ => None,
        }
    }
}

/// Milliseconds since the UNIX epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspects_round_trip_their_names() {
        for a in Aspect::ALL {
            assert_eq!(Aspect::parse(a.as_str()), Some(a));
        }
        assert_eq!(Aspect::parse("danceability"), None);
    }

    #[test]
    fn values_round_trip_through_sql() {
        for v in [AspectValue::Number(128.5), AspectValue::Text("Am".into())] {
            assert_eq!(AspectValue::from_sql(Value::from(v.clone())), Some(v));
        }
        assert_eq!(AspectValue::from_sql(Value::Null), None);
    }
}
