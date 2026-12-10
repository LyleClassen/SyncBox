//! The Engine interface and the static registry of Engines.

use serde::{Deserialize, Serialize};

use super::oximedia::OXIMEDIA;
use super::{Aspect, AspectValue};

/// One Aspect's value from one Engine run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AspectResult {
    pub aspect: Aspect,
    pub value: AspectValue,
    /// 0–1, when the Engine gives one.
    pub confidence: Option<f64>,
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("Not enough audio to analyse: {0}")]
    TooShort(String),
    #[error("{0}")]
    Failed(String),
}

/// An analyser, usually one crate behind an adapter.
///
/// Contract: [`Engine::analyse`] returns results only for Aspects it was
/// asked for, and silently ignores requested Aspects it doesn't support.
pub trait Engine: Send + Sync {
    /// Stable id, stored with every result (e.g. `oximedia`).
    fn id(&self) -> &'static str;
    /// The crate version plus the adapter's own version, stored with every
    /// result so a changed Engine's results can be told apart.
    fn version(&self) -> &'static str;
    fn aspects(&self) -> &'static [Aspect];
    /// Analyses mono PCM in [-1, 1] at `sample_rate`.
    fn analyse(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        aspects: &[Aspect],
    ) -> Result<Vec<AspectResult>, EngineError>;
}

static ENGINES: [&dyn Engine; 1] = [&OXIMEDIA];

/// Every Engine SyncBox has. Adding a crate means adding its adapter here.
pub fn engines() -> &'static [&'static dyn Engine] {
    &ENGINES
}

pub fn engine(id: &str) -> Option<&'static dyn Engine> {
    engines().iter().copied().find(|e| e.id() == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_oximedia() {
        let e = engine("oximedia").expect("oximedia is registered");
        assert_eq!(e.aspects(), &[Aspect::Bpm, Aspect::Key]);
        assert!(e.version().starts_with("0.2.1+"));
        assert!(engine("nope").is_none());
    }
}
