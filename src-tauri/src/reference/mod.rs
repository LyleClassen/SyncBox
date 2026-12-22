//! Reference Lookup: finding out online which recording a Track is, from its
//! Fingerprint. Started only by the user, and separate from analysis, which
//! never needs the network (ADR-0010).
//!
//! A matched recording's Reference Values are then fetched by its MusicBrainz
//! id only: BPM and key from AcousticBrainz, genres from MusicBrainz. Each
//! source's fetch is tracked apart, so one being down never holds up another.
//!
//! [`ReferenceSource`] and [`ValueSource`] are the seams: tests use fake ones,
//! and nothing else here knows about the services behind them.

pub mod accuracy;
pub mod acousticbrainz;
pub mod acoustid;
pub mod commands;
pub mod genre;
pub mod lookup;
pub mod musicbrainz;
pub mod store;

pub use lookup::ReferenceLookup;

/// What a source needs to recognise a Track.
pub struct Query<'a> {
    /// Compressed, as stored (see [`crate::analysis::fingerprint`]).
    pub fingerprint: &'a str,
    /// The whole Track's decoded length.
    pub duration_sec: f64,
    /// The user's own AcoustID key. Never log it.
    pub user_key: &'a str,
}

/// The recording a source recognised.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    /// The AcoustID the Fingerprint belongs to.
    pub acoustid: String,
    /// 0–1: how well the Fingerprint fits.
    pub score: f64,
    /// The MusicBrainz recording.
    pub recording_id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
}

/// Why a lookup gave no answer. The messages are shown to the user, so they
/// never hold a key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LookupError {
    /// Trying again later may work: no connection, or a busy service.
    #[error("{0}")]
    Retryable(String),
    /// Trying the same Track again won't help.
    #[error("{0}")]
    Permanent(String),
    /// A key was refused, so no other Track can be looked up either.
    #[error("{0}")]
    KeyRefused(String),
}

pub trait ReferenceSource: Send + Sync {
    /// The recording this Fingerprint belongs to, or `None` when the source
    /// answered but knows no recording that fits.
    fn look_up(&self, query: &Query) -> Result<Option<Match>, LookupError>;
}

/// One genre and how many users voted for it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GenreVotes {
    pub label: String,
    pub votes: u32,
}

/// Reference Values a source publishes for one recording, worked out from its
/// submissions. Published by others, so not the truth.
#[derive(Debug, Clone, PartialEq)]
pub struct ReferenceValues {
    pub bpm: Option<f64>,
    /// Canonical, as Analysis Results store keys (`Am`, `F#`).
    pub key: Option<String>,
    /// How many submissions they were worked out from. For genres, the votes
    /// of the genres kept.
    pub submissions: usize,
    /// Most votes first. Only MusicBrainz publishes genres.
    pub genre: Option<Vec<GenreVotes>>,
}

/// Where Reference Values come from. Tests use a fake one (ADR-0010).
pub trait ValueSource: Send + Sync {
    /// The name its values and fetches are stored under.
    fn source(&self) -> &'static str;

    /// Published values for a MusicBrainz recording, or `None` when nothing
    /// is published for it.
    fn values(&self, recording_id: &str) -> Result<Option<ReferenceValues>, LookupError>;
}
