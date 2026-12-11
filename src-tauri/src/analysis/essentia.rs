//! The `essentia` Engine: genre as a ranked top 5 of Discogs' 400 styles,
//! from MTG's Discogs-EffNet model ([`super::effnet`]) on Essentia's
//! `TensorflowInputMusiCNN` mel front-end, reimplemented in Rust
//! ([`super::mel`]). No Essentia code runs; the name is the model family's.
//!
//! Everything runs on the calling thread: rubato and realfft start no
//! threads, tract is built without `multithread-mm`, and nothing here uses
//! rayon. So inference uses one thread, as the Analysis Worker expects
//! ([`super::subprocess::RAYON_THREADS`]).

use std::path::Path;
use std::time::{Duration, Instant};

use super::effnet::{self, CLASS_COUNT, EffnetModel, MEL_BANDS, PATCH_FRAMES};
use super::engine::{AspectResult, Engine, EngineError, Input};
use super::{Aspect, mel};

pub struct Essentia;

pub static ESSENTIA: Essentia = Essentia;

/// The model, then the Engine's own version. Bump the second part whenever
/// the front-end or the ranking changes what is computed.
const VERSION: &str = "discogs-effnet-bsdynamic-1+2";

const ASPECTS: [Aspect; 1] = [Aspect::Genre];

/// Patches per model run, so a long mix never holds every patch's
/// intermediate tensors at once.
const BATCH: usize = 64;

impl Engine for Essentia {
    fn id(&self) -> &'static str {
        "essentia"
    }

    fn version(&self) -> &'static str {
        VERSION
    }

    fn aspects(&self) -> &'static [Aspect] {
        &ASPECTS
    }

    fn unavailable(&self) -> Option<String> {
        effnet::model_missing(&effnet::model_dir())
    }

    fn licence(&self) -> Option<&'static str> {
        Some(effnet::LICENCE)
    }

    fn analyse(
        &self,
        input: Input,
        aspects: &[Aspect],
        step: &mut dyn FnMut(&[Aspect]),
    ) -> Result<Vec<AspectResult>, EngineError> {
        if !aspects.contains(&Aspect::Genre) {
            return Ok(Vec::new());
        }
        step(&[Aspect::Genre]);
        let dir = input
            .model_dir
            .map_or_else(effnet::model_dir, Path::to_path_buf);
        let (styles, _) = top_styles(input.pcm, input.sample_rate, &dir)?;
        let (value, top) = super::ranked(styles)
            .ok_or_else(|| EngineError::Failed("The model gave no style activations.".into()))?;
        Ok(vec![AspectResult {
            aspect: Aspect::Genre,
            value,
            confidence: Some(top),
        }])
    }
}

/// How long each stage of [`top_styles`] took.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timings {
    pub resample: Duration,
    /// Framing, the power spectra, the mel bands and the patches.
    pub mel: Duration,
    /// Loading the model and running it.
    pub inference: Duration,
    /// How many patches the model ran.
    pub patches: usize,
}

/// Every Discogs style (`Genre---Style`) with its sigmoid activation averaged
/// over the Track's patches, in the model's label order, and how long each
/// stage took. `pcm` is mono at `rate`; `model_dir` holds the model.
///
/// Too-short audio is found before the model is read, so it needs no model.
pub fn top_styles(
    pcm: &[f32],
    rate: u32,
    model_dir: &Path,
) -> Result<(Vec<(String, f64)>, Timings), EngineError> {
    let too_short = || EngineError::TooShort("Needs at least about 2 seconds of audio.".into());
    if pcm.is_empty() || rate == 0 {
        return Err(too_short());
    }
    let mut timings = Timings::default();

    let start = Instant::now();
    let signal = mel::resample_to_16k(pcm, rate).map_err(EngineError::Failed)?;
    timings.resample = start.elapsed();

    let start = Instant::now();
    let n_frames = mel::frame_count(signal.len());
    if mel::patch_count(n_frames) == 0 {
        return Err(too_short());
    }
    let frames = mel::mel_frames(&signal);
    drop(signal);
    let (patches, n) = mel::patches(&frames, n_frames).ok_or_else(too_short)?;
    drop(frames);
    timings.mel = start.elapsed();
    timings.patches = n;

    let start = Instant::now();
    if let Some(reason) = effnet::model_missing(model_dir) {
        return Err(EngineError::Failed(reason));
    }
    let model = EffnetModel::load(model_dir)
        .map_err(|e| EngineError::Failed(format!("Could not load the model: {e:#}")))?;
    let size = PATCH_FRAMES * MEL_BANDS;
    let mut sums = vec![0.0f64; CLASS_COUNT];
    for batch in patches.chunks(BATCH * size) {
        let out = model
            .run(batch, batch.len() / size)
            .map_err(|e| EngineError::Failed(format!("The model failed: {e:#}")))?;
        for row in out.activations.rows() {
            for (sum, a) in sums.iter_mut().zip(row) {
                *sum += f64::from(*a);
            }
        }
    }
    timings.inference = start.elapsed();

    let styles = model
        .labels()
        .iter()
        .cloned()
        .zip(sums.into_iter().map(|s| s / n as f64))
        .collect();
    Ok((styles, timings))
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;
    use crate::analysis::effnet::model_or_skip;
    use crate::analysis::{AspectValue, MAX_RANKED};

    /// Noise plus a 220 Hz tone, `seconds` long at `rate`.
    fn audio(rate: u32, seconds: f32) -> Vec<f32> {
        let mut state: u32 = 0x9e37_79b9;
        (0..(rate as f32 * seconds) as usize)
            .map(|i| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (state >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                0.3 * (TAU * 220.0 * i as f32 / rate as f32).sin() + 0.2 * noise
            })
            .collect()
    }

    fn input<'a>(pcm: &'a [f32], rate: u32, dir: Option<&'a Path>) -> Input<'a> {
        Input {
            path: Path::new("test.wav"),
            pcm,
            sample_rate: rate,
            model_dir: dir,
        }
    }

    fn genre(pcm: &[f32], rate: u32, dir: &Path) -> Result<Vec<AspectResult>, EngineError> {
        ESSENTIA.analyse(input(pcm, rate, Some(dir)), &[Aspect::Genre], &mut |_| {})
    }

    #[test]
    fn too_short_audio_is_too_short() {
        // No model needed: the length is checked first.
        let nowhere = Path::new("Z:/no/model/here");
        for pcm in [audio(44_100, 1.0), Vec::new()] {
            let err = genre(&pcm, 44_100, nowhere).unwrap_err();
            assert!(matches!(err, EngineError::TooShort(_)), "{err:?}");
        }
    }

    #[test]
    fn a_missing_model_fails_with_the_reason() {
        let err = genre(&audio(16_000, 3.0), 16_000, Path::new("Z:/no/model/here")).unwrap_err();
        assert!(
            matches!(&err, EngineError::Failed(m) if m.contains("model is missing")),
            "{err:?}"
        );
    }

    #[test]
    fn only_requested_aspects_are_returned() {
        // Never touches the model: the folder doesn't exist.
        let pcm = audio(44_100, 4.0);
        let nowhere = Path::new("Z:/no/model/here");
        for aspects in [&[Aspect::Bpm][..], &[]] {
            let mut steps = 0;
            let r = ESSENTIA
                .analyse(input(&pcm, 44_100, Some(nowhere)), aspects, &mut |_| {
                    steps += 1
                })
                .unwrap();
            assert!(r.is_empty());
            assert_eq!(steps, 0);
        }
    }

    #[test]
    fn ranks_five_styles_at_44k1_and_48k() {
        let Some(dir) = model_or_skip() else { return };
        let labels = EffnetModel::load(&dir).unwrap().labels().to_vec();
        for rate in [44_100, 48_000] {
            // About 4 s: two patches, which keeps a debug build of tract
            // tolerable.
            let pcm = audio(rate, 4.0);
            let mut steps = Vec::new();
            let results = ESSENTIA
                .analyse(
                    input(&pcm, rate, Some(&dir)),
                    &[Aspect::Bpm, Aspect::Genre],
                    &mut |s| steps.push(s.to_vec()),
                )
                .unwrap();
            assert_eq!(steps, [vec![Aspect::Genre]]);
            assert_eq!(results.len(), 1, "{rate}: only genre");
            let r = &results[0];
            assert_eq!(r.aspect, Aspect::Genre);
            let AspectValue::Ranked(ranked) = &r.value else {
                panic!("{rate}: {:?}", r.value)
            };
            assert_eq!(ranked.len(), MAX_RANKED, "{rate}");
            assert!(
                ranked
                    .windows(2)
                    .all(|w| w[0].confidence >= w[1].confidence),
                "{rate}: {ranked:?}"
            );
            assert!(
                ranked
                    .iter()
                    .all(|l| (0.0..=1.0).contains(&l.confidence) && labels.contains(&l.label)),
                "{rate}: {ranked:?}"
            );
            assert_eq!(r.confidence, Some(ranked[0].confidence));
        }
    }

    #[test]
    fn top_styles_averages_every_class_over_the_patches() {
        let Some(dir) = model_or_skip() else { return };
        let (styles, t) = top_styles(&audio(16_000, 4.0), 16_000, &dir).unwrap();
        assert_eq!(styles.len(), CLASS_COUNT);
        assert_eq!(t.patches, 2);
        assert!(styles.iter().all(|(_, a)| (0.0..=1.0).contains(a)));
    }
}
