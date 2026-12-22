//! The Engine interface and the static registry of Engines.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::essentia::ESSENTIA;
use super::oximedia::OXIMEDIA;
use super::syncbox::SYNCBOX;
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

/// What an Engine analyses: one Track's file and its decoded audio.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub path: &'a Path,
    /// Mono PCM in [-1, 1] at `sample_rate`. Empty when no Engine in the run
    /// needs it (see [`Engine::needs_pcm`]).
    pub pcm: &'a [f32],
    pub sample_rate: u32,
    /// The Discogs-EffNet model's folder, which the parent resolves and sends
    /// in the Job. `None` outside a worker (tests, examples); an Engine that
    /// needs the model then looks for it itself.
    pub model_dir: Option<&'a Path>,
}

/// An analyser, usually one crate behind an adapter.
///
/// Contract: [`Engine::analyse`] returns results only for Aspects it was
/// asked for, and silently ignores requested Aspects it doesn't support.
/// It may return results for only some of them when the others fail (the
/// failures are dropped); an `Err` throws away the whole run's results.
/// It may call `step` with the Aspects it is starting on, so the queue can
/// show them; an Engine that never calls it shows every requested Aspect.
pub trait Engine: Send + Sync {
    /// Stable id, stored with every result (e.g. `oximedia`).
    fn id(&self) -> &'static str;
    /// The crate version plus the adapter's own version, stored with every
    /// result so a changed Engine's results can be told apart.
    fn version(&self) -> &'static str;
    fn aspects(&self) -> &'static [Aspect];
    /// Whether computing `aspects` needs the decoded audio. When no Engine
    /// in a run needs it, the Track isn't decoded.
    fn needs_pcm(&self, _aspects: &[Aspect]) -> bool {
        true
    }
    /// Why the Engine can't run on this machine (a missing model, say), or
    /// `None` when it can. An unavailable Engine is never queued.
    fn unavailable(&self) -> Option<String> {
        None
    }
    /// The licence of what the Engine runs, when Settings should show it.
    fn licence(&self) -> Option<&'static str> {
        None
    }
    fn analyse(
        &self,
        input: Input,
        aspects: &[Aspect],
        step: &mut dyn FnMut(&[Aspect]),
    ) -> Result<Vec<AspectResult>, EngineError>;
}

static ENGINES: [&dyn Engine; 3] = [&OXIMEDIA, &SYNCBOX, &ESSENTIA];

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
    fn registry_has_oximedia_syncbox_and_essentia() {
        let e = engine("oximedia").expect("oximedia is registered");
        assert_eq!(
            e.aspects(),
            &[
                Aspect::Bpm,
                Aspect::Key,
                Aspect::Energy,
                Aspect::Loudness,
                Aspect::Dynamics,
                Aspect::Genre
            ]
        );
        assert!(e.version().starts_with("0.2.1+"));
        let s = engine("syncbox").expect("syncbox is registered");
        assert_eq!(s.aspects(), &[Aspect::Bitrate, Aspect::Fingerprint]);
        assert_eq!(
            s.version(),
            concat!(env!("CARGO_PKG_VERSION"), "+sb2-chromaprint0.3.0")
        );
        assert!(!s.needs_pcm(&[Aspect::Bitrate]));
        assert!(s.needs_pcm(&[Aspect::Fingerprint]));
        assert!(s.needs_pcm(&[Aspect::Bitrate, Aspect::Fingerprint]));
        let g = engine("essentia").expect("essentia is registered");
        assert_eq!(
            g.aspects(),
            &[Aspect::Bpm, Aspect::Key, Aspect::Energy, Aspect::Genre]
        );
        assert_eq!(g.version(), "discogs-effnet-bsdynamic-1+5");
        assert!(g.needs_pcm(&[Aspect::Bpm]));
        assert!(g.needs_pcm(&[Aspect::Key]));
        assert!(g.needs_pcm(&[Aspect::Energy]));
        assert!(g.needs_pcm(&[Aspect::Genre]));
        assert!(g.licence().is_some_and(|l| l.contains("CC BY-NC-SA 4.0")));
        assert!(engine("nope").is_none());
    }

    #[test]
    fn no_engine_computes_danceability() {
        assert!(
            engines()
                .iter()
                .all(|e| !e.aspects().contains(&Aspect::Danceability))
        );
    }
}
