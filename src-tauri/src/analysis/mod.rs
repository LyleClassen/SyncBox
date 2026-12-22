//! Track analysis: Engines compute Analysis Aspects (BPM, key…) from a Track's
//! decoded audio, one Queue Item at a time, and the results are stored in the
//! Local DB next to each other, one row per Track, Engine and Aspect
//! (ADR-0004). Analysis never writes to the Rekordbox Library.

pub mod commands;
pub mod decode;
pub mod effnet;
pub mod engine;
pub mod essentia;
pub mod events;
pub mod fingerprint;
pub mod key;
pub mod mel;
pub mod oximedia;
pub mod protocol;
pub mod queue;
pub mod settings;
pub mod stats;
pub mod subprocess;
pub mod syncbox;
pub mod tempo;
pub mod tonality;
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
    /// Up to five ranked labels, highest confidence first.
    Genre,
    /// How the Track sounds, for recognising it: JSON text (see
    /// [`fingerprint::Fingerprint`]). Never shown, and left out of the
    /// results the track table loads.
    Fingerprint,
}

impl Aspect {
    /// Every Aspect, in display order.
    pub const ALL: [Aspect; 9] = [
        Aspect::Bpm,
        Aspect::Key,
        Aspect::Bitrate,
        Aspect::Energy,
        Aspect::Loudness,
        Aspect::Dynamics,
        Aspect::Danceability,
        Aspect::Genre,
        Aspect::Fingerprint,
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
            Self::Fingerprint => "fingerprint",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s)
    }

    /// Whether this Aspect's value is a ranked label list (ADR-0008).
    pub fn is_ranked(self) -> bool {
        matches!(self, Self::Genre)
    }
}

/// One entry of a ranked label list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankedLabel {
    pub label: String,
    /// 0–1.
    pub confidence: f64,
}

/// The most labels a ranked Aspect keeps.
pub const MAX_RANKED: usize = 5;

/// The top [`MAX_RANKED`] labels, highest confidence first, each clamped to
/// 0–1 (NaN scores are dropped, ties go by label so the order is stable).
/// Returns the value and the top confidence, for `AspectResult.confidence`;
/// `None` when there are no scores.
pub fn ranked(scores: impl IntoIterator<Item = (String, f64)>) -> Option<(AspectValue, f64)> {
    let mut labels: Vec<RankedLabel> = scores
        .into_iter()
        .filter(|(_, c)| !c.is_nan())
        .map(|(label, c)| RankedLabel {
            label,
            confidence: c.clamp(0.0, 1.0),
        })
        .collect();
    labels.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| a.label.cmp(&b.label))
    });
    labels.truncate(MAX_RANKED);
    let top = labels.first()?.confidence;
    Some((AspectValue::Ranked(labels), top))
}

/// An Analysis Result's value. Key is a canonical key name such as `Am` or
/// `F#` (see [`key::Key::canonical`]) and genre is a ranked label list; the
/// rest are numbers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AspectValue {
    Number(f64),
    Text(String),
    /// Highest confidence first. Stored as JSON text (ADR-0008).
    Ranked(Vec<RankedLabel>),
}

impl From<AspectValue> for Value {
    fn from(v: AspectValue) -> Self {
        match v {
            AspectValue::Number(n) => Value::Real(n),
            AspectValue::Text(s) => Value::Text(s),
            AspectValue::Ranked(labels) => {
                Value::Text(serde_json::to_string(&labels).expect("ranked labels serialize"))
            }
        }
    }
}

impl AspectValue {
    /// Reads a stored value of `aspect` back. A ranked Aspect's text is its
    /// JSON list or, from before ranked values, a single plain label, which
    /// becomes a one-label list with the row's `confidence`. `None` for NULL
    /// or a blob.
    pub fn from_sql(aspect: Option<Aspect>, v: Value, confidence: Option<f64>) -> Option<Self> {
        match v {
            Value::Real(n) => Some(Self::Number(n)),
            Value::Integer(n) => Some(Self::Number(n as f64)),
            Value::Text(s) if aspect.is_some_and(Aspect::is_ranked) => Some(Self::Ranked(
                serde_json::from_str(&s).unwrap_or_else(|_| {
                    vec![RankedLabel {
                        label: s,
                        confidence: confidence.unwrap_or(0.0),
                    }]
                }),
            )),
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

    fn label(label: &str, confidence: f64) -> RankedLabel {
        RankedLabel {
            label: label.into(),
            confidence,
        }
    }

    #[test]
    fn values_round_trip_through_sql() {
        let cases = [
            (Aspect::Bpm, AspectValue::Number(128.5)),
            (Aspect::Key, AspectValue::Text("Am".into())),
            (
                Aspect::Genre,
                AspectValue::Ranked(vec![label("Electronic---Jungle", 0.6), label("rock", 0.2)]),
            ),
        ];
        for (aspect, v) in cases {
            let stored = Value::from(v.clone());
            assert_eq!(
                AspectValue::from_sql(Some(aspect), stored, Some(0.6)),
                Some(v)
            );
        }
        assert_eq!(
            AspectValue::from_sql(Some(Aspect::Bpm), Value::Null, None),
            None
        );
    }

    #[test]
    fn ranked_values_are_stored_as_json_text() {
        let v = AspectValue::Ranked(vec![label("rock", 0.5)]);
        assert_eq!(
            Value::from(v),
            Value::Text(r#"[{"label":"rock","confidence":0.5}]"#.into())
        );
    }

    #[test]
    fn a_legacy_plain_genre_is_a_one_label_list() {
        assert_eq!(
            AspectValue::from_sql(Some(Aspect::Genre), Value::Text("rock".into()), Some(0.4)),
            Some(AspectValue::Ranked(vec![label("rock", 0.4)]))
        );
        // Key text is never read as a list.
        assert_eq!(
            AspectValue::from_sql(Some(Aspect::Key), Value::Text("Am".into()), Some(0.4)),
            Some(AspectValue::Text("Am".into()))
        );
    }

    #[test]
    fn ranked_keeps_the_top_five_clamped() {
        let scores = [
            ("a", 0.1),
            ("b", 1.5),
            ("c", 0.3),
            ("d", f64::NAN),
            ("e", -0.2),
            ("f", 0.3),
            ("g", 0.2),
        ]
        .map(|(l, c)| (l.to_string(), c));
        let (value, top) = ranked(scores).unwrap();
        assert_eq!(top, 1.0);
        assert_eq!(
            value,
            AspectValue::Ranked(vec![
                label("b", 1.0),
                label("c", 0.3),
                label("f", 0.3),
                label("g", 0.2),
                label("a", 0.1),
            ])
        );
        assert_eq!(ranked(Vec::new()), None);
    }
}
