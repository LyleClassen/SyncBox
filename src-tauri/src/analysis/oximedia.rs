//! The `oximedia` Engine: an adapter over the `oximedia-mir` crate. The only
//! file that uses the crate.

use oximedia_mir::{MirAnalyzer, MirConfig};

use super::engine::{AspectResult, Engine, EngineError};
use super::key::Key;
use super::{Aspect, AspectValue};

pub struct Oximedia;

pub static OXIMEDIA: Oximedia = Oximedia;

/// The crate version, then this adapter's version. Bump the adapter part
/// whenever the adapter changes what it computes.
const VERSION: &str = "0.2.1+sb1";

const ASPECTS: [Aspect; 2] = [Aspect::Bpm, Aspect::Key];

/// Builds the config. Every flag is set explicitly, with no
/// `..Default::default()`, so a field added by a crate update is a compile
/// error here rather than a silent change in what runs (and costs).
fn config(aspects: &[Aspect]) -> MirConfig {
    let bpm = aspects.contains(&Aspect::Bpm);
    let key = aspects.contains(&Aspect::Key);
    MirConfig {
        window_size: 2048,
        hop_size: 512,
        min_tempo: 60.0,
        max_tempo: 200.0,
        // The crate runs tempo detection only as part of beat tracking.
        enable_beat_tracking: bpm,
        enable_key_detection: key,
        enable_chord_recognition: false,
        enable_melody_extraction: false,
        enable_structure_analysis: false,
        enable_genre_classification: false,
        enable_mood_detection: false,
        enable_spectral_features: false,
        enable_rhythm_features: false,
        enable_harmonic_analysis: false,
        confidence_threshold_tempo: 0.0,
        confidence_threshold_key: 0.0,
        confidence_threshold_chord: 0.0,
        confidence_threshold_genre: 0.0,
        confidence_threshold_mood: 0.0,
        num_channels: 1,
    }
}

impl Engine for Oximedia {
    fn id(&self) -> &'static str {
        "oximedia"
    }

    fn version(&self) -> &'static str {
        VERSION
    }

    fn aspects(&self) -> &'static [Aspect] {
        &ASPECTS
    }

    /// Passes `sample_rate` straight through: the crate works at any rate.
    fn analyse(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        aspects: &[Aspect],
    ) -> Result<Vec<AspectResult>, EngineError> {
        let wanted: Vec<Aspect> = ASPECTS
            .into_iter()
            .filter(|a| aspects.contains(a))
            .collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        // With `num_channels: 1` the crate still guesses whether an
        // even-length buffer is interleaved stereo, from how alike
        // neighbouring samples are, and halves it if it thinks so. An
        // odd-length buffer is always taken as mono, so drop the last sample.
        let pcm = if pcm.len().is_multiple_of(2) {
            &pcm[..pcm.len().saturating_sub(1)]
        } else {
            pcm
        };
        let result = MirAnalyzer::new(config(&wanted))
            .analyze(pcm, sample_rate as f32)
            .map_err(|e| match e {
                oximedia_mir::MirError::InsufficientData(m) => EngineError::TooShort(m),
                other => EngineError::Failed(other.to_string()),
            })?;

        let mut out = Vec::with_capacity(wanted.len());
        for aspect in wanted {
            match aspect {
                Aspect::Bpm => {
                    if let Some(t) = &result.tempo {
                        out.push(AspectResult {
                            aspect,
                            value: AspectValue::Number(f64::from(t.bpm)),
                            confidence: Some(f64::from(t.confidence)),
                        });
                    }
                }
                Aspect::Key => {
                    if let Some(k) = &result.key {
                        out.push(AspectResult {
                            aspect,
                            value: AspectValue::Text(Key::new(k.root, !k.is_major).canonical()),
                            confidence: Some(f64::from(k.confidence)),
                        });
                    }
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    const RATE: u32 = 44_100;

    /// Short decaying noise-free clicks every half second: 120 BPM.
    fn click_track(seconds: u32) -> Vec<f32> {
        let len = (RATE * seconds) as usize;
        let period = (RATE / 2) as usize;
        (0..len)
            .map(|i| {
                let t = i % period;
                if t < 2000 {
                    let env = (-(t as f32) / 300.0).exp();
                    env * (TAU * 1000.0 * t as f32 / RATE as f32).sin()
                } else {
                    0.0
                }
            })
            .collect()
    }

    /// A tone with a few harmonics.
    fn note(freq: f32, i: usize) -> f32 {
        let t = i as f32 / RATE as f32;
        (1..=4)
            .map(|h| (TAU * freq * h as f32 * t).sin() / h as f32)
            .sum()
    }

    /// The A natural-minor scale, dwelling on the tonic and the triad.
    fn a_minor(seconds: u32) -> Vec<f32> {
        // A3 B3 C4 D4 E4 F4 G4, with A and the A-minor triad held longest.
        const A3: f32 = 220.0;
        let steps: [(f32, u32); 10] = [
            (0.0, 4),
            (2.0, 1),
            (3.0, 2),
            (5.0, 1),
            (7.0, 2),
            (8.0, 1),
            (10.0, 1),
            (12.0, 2),
            (7.0, 2),
            (3.0, 2),
        ];
        let step_len = RATE as usize / 4;
        let mut out = Vec::with_capacity((RATE * seconds) as usize);
        'outer: loop {
            for &(semitones, beats) in &steps {
                let freq = A3 * 2f32.powf(semitones / 12.0);
                for _ in 0..(step_len * beats as usize) {
                    let i = out.len();
                    // A drone on the tonic under every note.
                    out.push(0.2 * (note(freq, i) + 0.6 * note(A3 / 2.0, i)));
                    if out.len() >= (RATE * seconds) as usize {
                        break 'outer;
                    }
                }
            }
        }
        out
    }

    #[test]
    fn click_track_at_120_bpm() {
        let results = OXIMEDIA
            .analyse(&click_track(30), RATE, &[Aspect::Bpm])
            .unwrap();
        let [r] = results.as_slice() else {
            panic!("{results:?}")
        };
        let AspectValue::Number(bpm) = r.value else {
            panic!("{r:?}")
        };
        assert!((bpm - 120.0).abs() < 1.0, "bpm {bpm}");
    }

    #[test]
    fn a_minor_is_8a() {
        let results = OXIMEDIA
            .analyse(&a_minor(20), RATE, &[Aspect::Key])
            .unwrap();
        let [r] = results.as_slice() else {
            panic!("{results:?}")
        };
        assert_eq!(r.value, AspectValue::Text("Am".into()));
        assert_eq!(Key::new(9, true).camelot(), "8A");
    }

    #[test]
    fn only_requested_aspects_come_back() {
        let results = OXIMEDIA
            .analyse(&click_track(10), RATE, &[Aspect::Bpm])
            .unwrap();
        assert_eq!(
            results.iter().map(|r| r.aspect).collect::<Vec<_>>(),
            [Aspect::Bpm]
        );
        assert!(
            OXIMEDIA
                .analyse(&click_track(10), RATE, &[])
                .unwrap()
                .is_empty()
        );
    }
}
