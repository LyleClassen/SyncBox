//! Reference Lookup: finding out online which recording a Track is, from its
//! Fingerprint. Started only by the user, and separate from analysis, which
//! never needs the network (ADR-0010).
//!
//! [`ReferenceSource`] is the seam: tests use a fake one, and nothing else
//! here knows about the services behind it.

pub mod acoustid;
pub mod commands;
pub mod lookup;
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
