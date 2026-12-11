//! Track analysis: Engines compute Analysis Aspects (BPM, key…) from a Track's
//! decoded audio, one Queue Item at a time, and the results are stored in the
//! Local DB next to each other, one row per Track, Engine and Aspect
//! (ADR-0004). Analysis never writes to the Rekordbox Library.

pub mod commands;
pub mod decode;
pub mod effnet;
pub mod engine;
pub mod events;
pub mod key;
pub mod oximedia;
pub mod protocol;
pub mod queue;
pub mod settings;
pub mod subprocess;
pub mod syncbox;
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
    /// The true average bitrate, in kbps.
    Bitrate,
    /// 0–1: how loud the Track is moment to moment.
    Energy,
    /// Integrated loudness, in dBFS.
    Loudness,
    /// Dynamic range (the crest factor), in dB.
    Dynamics,
    /// No Engine computes it yet, so Settings shows it as unavailable.
    Danceability,
    /// The top genre label, as text.
    Genre,
}

impl Aspect {
    /// Every Aspect, in display order.
    pub const ALL: [Aspect; 8] = [
        Aspect::Bpm,
        Aspect::Key,
        Aspect::Bitrate,
        Aspect::Energy,
        Aspect::Loudness,
        Aspect::Dynamics,
        Aspect::Danceability,
        Aspect::Genre,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bpm => "bpm",
            Self::Key => "key",
            Self::Bitrate => "bitrate",
            Self::Energy => "energy",
            Self::Loudness => "loudness",
            Self::Dynamics => "dynamics",
            Self::Danceability => "danceability",
            Self::Genre => "genre",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s)
    }
}

/// An Analysis Result's value. Key is a canonical key name such as `Am` or
/// `F#` (see [`key::Key::canonical`]) and genre is a label; the rest are
/// numbers.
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
    /// `aspects` are the ones the Engine is computing now: all it was asked
    /// for, or fewer when it reports its steps.
    Analysing {
        engine: String,
        #[serde(default)]
        aspects: Vec<Aspect>,
    },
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
            Self::Analysing { engine, .. } => Some(engine),
            _ => None,
        }
    }

    /// The Aspects being computed, for `Analysing`.
    pub fn aspects(&self) -> Option<&[Aspect]> {
        match self {
            Self::Analysing { aspects, .. } => Some(aspects),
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
        assert_eq!(Aspect::parse("valence"), None);
    }

    #[test]
    fn values_round_trip_through_sql() {
        for v in [AspectValue::Number(128.5), AspectValue::Text("Am".into())] {
            assert_eq!(AspectValue::from_sql(Value::from(v.clone())), Some(v));
        }
        assert_eq!(AspectValue::from_sql(Value::Null), None);
    }
}
