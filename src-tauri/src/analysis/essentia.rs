//! The `essentia` Engine: genre as a ranked top 5 of Discogs' 400 styles,
//! from MTG's Discogs-EffNet model ([`super::effnet`]) on Essentia's
//! `TensorflowInputMusiCNN` mel front-end, reimplemented in Rust
//! ([`super::mel`]). No Essentia code runs; the name is the model family's.
//!
//! It also computes BPM ([`super::tempo`]), key ([`super::tonality`]) and
//! energy (0–1, [`energy`]) with its own code, which needs no model and
//! shares nothing with the `oximedia` Engine's BPM, key and energy. The
//! Engine is still unavailable as a whole when the model is missing.
//!
//! Each Aspect is its own step. When one fails (BPM on too-short audio, say)
//! the others' results are still returned; only when every requested Aspect
//! fails does `analyse` fail.
//!
//! Everything runs on the calling thread: rubato and realfft start no
//! threads, tract is built without `multithread-mm`, and nothing here uses
//! rayon. So inference uses one thread, as the Analysis Worker expects
//! ([`super::subprocess::RAYON_THREADS`]).

use std::path::Path;
use std::time::{Duration, Instant};

use super::effnet::{self, CLASS_COUNT, EffnetModel, MEL_BANDS, PATCH_FRAMES};
use super::engine::{AspectResult, Engine, EngineError, Input};
use super::{Aspect, AspectValue, mel, tempo, tonality};

pub struct Essentia;

pub static ESSENTIA: Essentia = Essentia;

/// The model, then the Engine's own version. Bump the second part whenever
/// the front-end or the ranking changes what is computed.
const VERSION: &str = "discogs-effnet-bsdynamic-1+5";

const ASPECTS: [Aspect; 4] = [Aspect::Bpm, Aspect::Key, Aspect::Energy, Aspect::Genre];

/// Length of one energy frame, in seconds. Frames overlap by half.
const ENERGY_FRAME_SEC: f64 = 0.05;

/// Frames quieter than this many dBFS are silence and left out of energy,
/// so leading and trailing silence and breakdowns don't drag it down.
const ENERGY_GATE_DB: f64 = -70.0;

/// A mean frame level at or below minus this many dBFS is energy 0; 0 dBFS
/// is 1.
const ENERGY_RANGE_DB: f64 = 60.0;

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
        let mut out = Vec::new();
        let mut failed = Vec::new();
        for aspect in ASPECTS.into_iter().filter(|a| aspects.contains(a)) {
            step(&[aspect]);
            match compute(input, aspect) {
                Ok(r) => out.push(r),
                Err(e) => failed.push((aspect, e)),
            }
        }
        if out.is_empty() {
            if let Some((_, e)) = failed.into_iter().next() {
                return Err(e);
            }
        } else {
            for (aspect, e) in failed {
                log::warn!("essentia dropped {}: {e}", aspect.as_str());
            }
        }
        Ok(out)
    }
}

/// One of [`ASPECTS`] for `input`.
fn compute(input: Input, aspect: Aspect) -> Result<AspectResult, EngineError> {
    let number = |v: f64| AspectResult {
        aspect,
        value: AspectValue::Number(v),
        confidence: None,
    };
    match aspect {
        Aspect::Bpm => Ok(number(tempo::bpm(input.pcm, input.sample_rate)?)),
        Aspect::Key => {
            let (k, strength) = tonality::key(input.pcm, input.sample_rate)?;
            Ok(AspectResult {
                aspect,
                value: AspectValue::Text(k.canonical()),
                confidence: Some(strength),
            })
        }
        Aspect::Energy => Ok(number(energy(input.pcm, input.sample_rate)?)),
        Aspect::Genre => {
            // Only genre touches the model.
            let dir = input
                .model_dir
                .map_or_else(effnet::model_dir, Path::to_path_buf);
            let (styles, _) = top_styles(input.pcm, input.sample_rate, &dir)?;
            let (value, top) = super::ranked(styles).ok_or_else(|| {
                EngineError::Failed("The model gave no style activations.".into())
            })?;
            Ok(AspectResult {
                aspect,
                value,
                confidence: Some(top),
            })
        }
        other => unreachable!("essentia doesn't compute {other:?}"),
    }
}

/// dBFS of an amplitude, floored at -120.
fn to_db(amplitude: f64) -> f64 {
    if amplitude <= 1e-6 {
        -120.0
    } else {
        (20.0 * amplitude.log10()).max(-120.0)
    }
}

/// 0–1, louder is higher: the mean level in dBFS of the Track's non-silent
/// frames (RMS over [`ENERGY_FRAME_SEC`], half overlapping, gated at
/// [`ENERGY_GATE_DB`]), mapped from -[`ENERGY_RANGE_DB`]..0 to 0..1.
/// Digital silence is 0. `pcm` is mono at `rate`; no model is used.
pub fn energy(pcm: &[f32], rate: u32) -> Result<f64, EngineError> {
    let frame = (f64::from(rate) * ENERGY_FRAME_SEC) as usize;
    if pcm.is_empty() || rate == 0 || frame == 0 || pcm.len() < frame {
        return Err(EngineError::TooShort(
            "Needs at least 50 milliseconds of audio.".into(),
        ));
    }
    let hop = (frame / 2).max(1);
    let (mut sum, mut count) = (0.0f64, 0usize);
    let mut start = 0;
    while start + frame <= pcm.len() {
        let power = pcm[start..start + frame]
            .iter()
            .map(|&x| f64::from(x) * f64::from(x))
            .sum::<f64>()
            / frame as f64;
        let db = to_db(power.sqrt());
        if db >= ENERGY_GATE_DB {
            sum += db;
            count += 1;
        }
        start += hop;
    }
    if count == 0 {
        return Ok(0.0);
    }
    let mean = sum / count as f64;
    Ok(((mean + ENERGY_RANGE_DB) / ENERGY_RANGE_DB).clamp(0.0, 1.0))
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
    use crate::analysis::MAX_RANKED;
    use crate::analysis::effnet::model_or_skip;
    use crate::analysis::tempo::tests::click_track;
    use crate::analysis::tonality::tests::{A_MINOR, C_MAJOR, chords};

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
        for aspects in [&[Aspect::Loudness][..], &[]] {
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
    fn energy_alone_needs_no_model() {
        let pcm = audio(44_100, 2.0);
        let mut steps = Vec::new();
        let r = ESSENTIA
            .analyse(
                input(&pcm, 44_100, Some(Path::new("Z:/no/model/here"))),
                &[Aspect::Energy],
                &mut |s| steps.push(s.to_vec()),
            )
            .unwrap();
        assert_eq!(steps, [vec![Aspect::Energy]]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].aspect, Aspect::Energy);
        assert!(
            matches!(r[0].value, AspectValue::Number(_)),
            "{:?}",
            r[0].value
        );
        assert_eq!(r[0].confidence, None);
    }

    #[test]
    fn energy_is_0_to_1_and_louder_is_higher() {
        let rate = 44_100;
        let sine = |amp: f32| -> Vec<f32> {
            (0..rate as usize)
                .map(|i| amp * (TAU * 440.0 * i as f32 / rate as f32).sin())
                .collect()
        };
        let quiet = energy(&sine(0.05), rate).unwrap();
        let loud = energy(&sine(0.8), rate).unwrap();
        assert!((0.0..=1.0).contains(&quiet), "quiet {quiet}");
        assert!((0.0..=1.0).contains(&loud), "loud {loud}");
        assert!(loud > quiet, "loud {loud} quiet {quiet}");
        let mix = energy(&audio(rate, 1.0), rate).unwrap();
        assert!((0.0..=1.0).contains(&mix), "mix {mix}");
        assert_eq!(energy(&vec![0.0; rate as usize], rate).unwrap(), 0.0);
    }

    #[test]
    fn too_short_or_empty_audio_fails_energy() {
        let nowhere = Path::new("Z:/no/model/here");
        for pcm in [Vec::new(), vec![0.5f32; 10]] {
            let err = ESSENTIA
                .analyse(
                    input(&pcm, 44_100, Some(nowhere)),
                    &[Aspect::Energy],
                    &mut |_| {},
                )
                .unwrap_err();
            assert!(matches!(err, EngineError::TooShort(_)), "{err:?}");
        }
        let err = energy(&audio(44_100, 1.0), 0).unwrap_err();
        assert!(matches!(err, EngineError::TooShort(_)), "{err:?}");
    }

    #[test]
    fn bpm_alone_needs_no_model() {
        let pcm = click_track(44_100, 120.0, 10.0);
        let mut steps = Vec::new();
        let r = ESSENTIA
            .analyse(
                input(&pcm, 44_100, Some(Path::new("Z:/no/model/here"))),
                &[Aspect::Bpm],
                &mut |s| steps.push(s.to_vec()),
            )
            .unwrap();
        assert_eq!(steps, [vec![Aspect::Bpm]]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].aspect, Aspect::Bpm);
        let AspectValue::Number(bpm) = r[0].value else {
            panic!("{:?}", r[0].value)
        };
        assert!((bpm - 120.0).abs() <= 0.2, "{bpm}");
        assert_eq!(r[0].confidence, None);
    }

    #[test]
    fn too_short_audio_fails_bpm_but_keeps_energy() {
        let nowhere = Path::new("Z:/no/model/here");
        let pcm = audio(44_100, 3.0);
        let mut steps = Vec::new();
        let r = ESSENTIA
            .analyse(
                input(&pcm, 44_100, Some(nowhere)),
                &[Aspect::Bpm, Aspect::Energy],
                &mut |s| steps.push(s.to_vec()),
            )
            .unwrap();
        assert_eq!(steps, [vec![Aspect::Bpm], vec![Aspect::Energy]]);
        let aspects: Vec<_> = r.iter().map(|r| r.aspect).collect();
        assert_eq!(aspects, [Aspect::Energy]);

        for (pcm, rate) in [
            (pcm, 44_100),
            (Vec::new(), 44_100),
            (audio(44_100, 10.0), 0),
        ] {
            let err = ESSENTIA
                .analyse(
                    input(&pcm, rate, Some(nowhere)),
                    &[Aspect::Bpm],
                    &mut |_| {},
                )
                .unwrap_err();
            assert!(matches!(err, EngineError::TooShort(_)), "{err:?}");
        }
    }

    #[test]
    fn silence_fails_bpm() {
        let pcm = vec![0.0f32; 44_100 * 10];
        let err = ESSENTIA
            .analyse(
                input(&pcm, 44_100, Some(Path::new("Z:/no/model/here"))),
                &[Aspect::Bpm],
                &mut |_| {},
            )
            .unwrap_err();
        assert!(matches!(err, EngineError::Failed(_)), "{err:?}");
    }

    #[test]
    fn key_alone_needs_no_model() {
        let pcm = chords(44_100, &A_MINOR, 8.0);
        let mut steps = Vec::new();
        let r = ESSENTIA
            .analyse(
                input(&pcm, 44_100, Some(Path::new("Z:/no/model/here"))),
                &[Aspect::Key],
                &mut |s| steps.push(s.to_vec()),
            )
            .unwrap();
        assert_eq!(steps, [vec![Aspect::Key]]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].aspect, Aspect::Key);
        assert_eq!(r[0].value, AspectValue::Text("Am".into()));
        let c = r[0].confidence.expect("key has a confidence");
        assert!((0.0..=1.0).contains(&c), "{c}");
    }

    #[test]
    fn c_major_and_a_minor_progressions_give_their_key() {
        let nowhere = Path::new("Z:/no/model/here");
        for rate in [44_100, 48_000] {
            for (progression, want) in [(&C_MAJOR, "C"), (&A_MINOR, "Am")] {
                let pcm = chords(rate, progression, 8.0);
                let r = ESSENTIA
                    .analyse(
                        input(&pcm, rate, Some(nowhere)),
                        &[Aspect::Key],
                        &mut |_| {},
                    )
                    .unwrap();
                assert_eq!(r[0].value, AspectValue::Text(want.into()), "{rate} Hz");
            }
        }
    }

    #[test]
    fn too_short_audio_fails_key_but_keeps_energy() {
        let nowhere = Path::new("Z:/no/model/here");
        let pcm = chords(44_100, &A_MINOR, 1.0);
        let mut steps = Vec::new();
        let r = ESSENTIA
            .analyse(
                input(&pcm, 44_100, Some(nowhere)),
                &[Aspect::Key, Aspect::Energy],
                &mut |s| steps.push(s.to_vec()),
            )
            .unwrap();
        assert_eq!(steps, [vec![Aspect::Key], vec![Aspect::Energy]]);
        let aspects: Vec<_> = r.iter().map(|r| r.aspect).collect();
        assert_eq!(aspects, [Aspect::Energy]);

        let err = ESSENTIA
            .analyse(
                input(&pcm, 44_100, Some(nowhere)),
                &[Aspect::Key],
                &mut |_| {},
            )
            .unwrap_err();
        assert!(matches!(err, EngineError::TooShort(_)), "{err:?}");
    }

    #[test]
    fn bpm_key_energy_and_genre_run_as_four_steps() {
        let Some(dir) = model_or_skip() else { return };
        // Long enough for BPM.
        let pcm = audio(44_100, 8.0);
        let mut steps = Vec::new();
        let results = ESSENTIA
            .analyse(input(&pcm, 44_100, Some(&dir)), &ASPECTS, &mut |s| {
                steps.push(s.to_vec())
            })
            .unwrap();
        assert_eq!(
            steps,
            [
                vec![Aspect::Bpm],
                vec![Aspect::Key],
                vec![Aspect::Energy],
                vec![Aspect::Genre]
            ]
        );
        let aspects: Vec<_> = results.iter().map(|r| r.aspect).collect();
        assert_eq!(aspects, ASPECTS);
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
                    &[Aspect::Loudness, Aspect::Genre],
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
