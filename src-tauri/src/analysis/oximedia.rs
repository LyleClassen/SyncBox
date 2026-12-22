//! The `oximedia` Engine: an adapter over the `oximedia-mir` crate. The only
//! file that uses the crate.

use oximedia_mir::energy_contour::{EnergyContourConfig, EnergyMode, extract_energy};
use oximedia_mir::loudness::{DynamicsAnalyzer, LoudnessAnalyzer};
use oximedia_mir::{MirAnalyzer, MirConfig};

use super::engine::{AspectResult, Engine, EngineError, Input};
use super::key::Key;
use super::{Aspect, AspectValue};

pub struct Oximedia;

pub static OXIMEDIA: Oximedia = Oximedia;

/// The crate version, then this adapter's version. Bump the adapter part
/// whenever the adapter changes what it computes.
const VERSION: &str = "0.2.1+sb2";

const ASPECTS: [Aspect; 6] = [
    Aspect::Bpm,
    Aspect::Key,
    Aspect::Energy,
    Aspect::Loudness,
    Aspect::Dynamics,
    Aspect::Genre,
];

/// The Aspects that come from [`MirAnalyzer`]; the rest are computed by
/// the crate's loudness and energy modules directly.
const MIR_ASPECTS: [Aspect; 3] = [Aspect::Bpm, Aspect::Key, Aspect::Genre];

/// The quietest level the dB Aspects report, for digital silence.
const FLOOR_DB: f64 = -120.0;

/// Mean frame energy at or below this many dBFS is energy 0; 0 dBFS is 1.
const ENERGY_RANGE_DB: f64 = 60.0;

/// Builds the config. Every flag is set explicitly, with no
/// `..Default::default()`, so a field added by a crate update is a compile
/// error here rather than a silent change in what runs (and costs).
fn config(aspects: &[Aspect]) -> MirConfig {
    let bpm = aspects.contains(&Aspect::Bpm);
    let key = aspects.contains(&Aspect::Key);
    let genre = aspects.contains(&Aspect::Genre);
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
        enable_genre_classification: genre,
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

    /// Passes the sample rate straight through: the crate works at any rate.
    /// Steps: the MIR Aspects together (one pass computes them all), then
    /// each of the others.
    fn analyse(
        &self,
        input: Input,
        aspects: &[Aspect],
        step: &mut dyn FnMut(&[Aspect]),
    ) -> Result<Vec<AspectResult>, EngineError> {
        let wanted: Vec<Aspect> = ASPECTS
            .into_iter()
            .filter(|a| aspects.contains(a))
            .collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let pcm = input.pcm;
        let rate = input.sample_rate as f32;
        if pcm.is_empty() {
            return Err(EngineError::TooShort("No audio to analyse.".into()));
        }

        let mir: Vec<Aspect> = wanted
            .iter()
            .copied()
            .filter(|a| MIR_ASPECTS.contains(a))
            .collect();
        let result = if mir.is_empty() {
            None
        } else {
            // With `num_channels: 1` the crate still guesses whether an
            // even-length buffer is interleaved stereo, from how alike
            // neighbouring samples are, and halves it if it thinks so. An
            // odd-length buffer is always taken as mono, so drop the last
            // sample.
            step(&mir);
            let odd = if pcm.len().is_multiple_of(2) {
                &pcm[..pcm.len().saturating_sub(1)]
            } else {
                pcm
            };
            Some(
                MirAnalyzer::new(config(&mir))
                    .analyze(odd, rate)
                    .map_err(mir_error)?,
            )
        };

        let mut out = Vec::with_capacity(wanted.len());
        let mut push = |aspect, value, confidence: Option<f32>| {
            out.push(AspectResult {
                aspect,
                value,
                confidence: confidence.map(|c| f64::from(c.clamp(0.0, 1.0))),
            });
        };
        for aspect in wanted {
            if !MIR_ASPECTS.contains(&aspect) {
                step(&[aspect]);
            }
            match aspect {
                Aspect::Bpm => {
                    if let Some(t) = result.as_ref().and_then(|r| r.tempo.as_ref()) {
                        push(
                            aspect,
                            AspectValue::Number(f64::from(t.bpm)),
                            Some(t.confidence),
                        );
                    }
                }
                Aspect::Key => {
                    if let Some(k) = result.as_ref().and_then(|r| r.key.as_ref()) {
                        let name = Key::new(k.root, !k.is_major).canonical();
                        push(aspect, AspectValue::Text(name), Some(k.confidence));
                    }
                }
                Aspect::Genre => {
                    // The top five of the crate's six genre scores.
                    let ranked = result
                        .as_ref()
                        .and_then(|r| r.genre.as_ref())
                        .and_then(|g| {
                            super::ranked(
                                g.genres
                                    .iter()
                                    .map(|(label, &score)| (label.clone(), f64::from(score))),
                            )
                        });
                    if let Some((value, top)) = ranked {
                        // Already clamped to 0–1.
                        push(aspect, value, Some(top as f32));
                    }
                }
                Aspect::Energy => push(aspect, AspectValue::Number(energy(pcm, rate)), None),
                Aspect::Loudness => {
                    let loudness = LoudnessAnalyzer::new(rate)
                        .analyze(pcm)
                        .map_err(mir_error)?;
                    // The crate gives the gated mean RMS on a linear scale.
                    let db = to_db(f64::from(loudness.integrated_loudness));
                    push(aspect, AspectValue::Number(db), None);
                }
                Aspect::Dynamics => {
                    let db = f64::from(DynamicsAnalyzer::new().dynamic_range_db(pcm));
                    push(aspect, AspectValue::Number(db), None);
                }
                Aspect::Bitrate | Aspect::Danceability | Aspect::Fingerprint => {}
            }
        }
        Ok(out)
    }
}

fn mir_error(e: oximedia_mir::MirError) -> EngineError {
    match e {
        oximedia_mir::MirError::InsufficientData(m) => EngineError::TooShort(m),
        other => EngineError::Failed(other.to_string()),
    }
}

/// A linear amplitude in dBFS, no quieter than [`FLOOR_DB`].
fn to_db(amplitude: f64) -> f64 {
    if amplitude > 0.0 {
        (20.0 * amplitude.log10()).max(FLOOR_DB)
    } else {
        FLOOR_DB
    }
}

/// 0–1: the mean of the crate's RMS energy contour, in dBFS, mapped from
/// -[`ENERGY_RANGE_DB`] (0) to 0 dBFS (1).
fn energy(pcm: &[f32], rate: f32) -> f64 {
    let contour = extract_energy(
        pcm,
        &EnergyContourConfig {
            sample_rate: rate,
            window_size: 2048,
            hop_size: 1024,
            mode: EnergyMode::Rms,
        },
    );
    let db = to_db(f64::from(contour.mean_energy()));
    ((db + ENERGY_RANGE_DB) / ENERGY_RANGE_DB).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    const RATE: u32 = 44_100;

    fn input(pcm: &[f32]) -> Input<'_> {
        Input {
            path: std::path::Path::new("test.wav"),
            pcm,
            sample_rate: RATE,
            model_dir: None,
        }
    }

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
            .analyse(input(&click_track(30)), &[Aspect::Bpm], &mut |_| {})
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
            .analyse(input(&a_minor(20)), &[Aspect::Key], &mut |_| {})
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
            .analyse(input(&click_track(10)), &[Aspect::Bpm], &mut |_| {})
            .unwrap();
        assert_eq!(
            results.iter().map(|r| r.aspect).collect::<Vec<_>>(),
            [Aspect::Bpm]
        );
        assert!(
            OXIMEDIA
                .analyse(input(&click_track(10)), &[], &mut |_| {})
                .unwrap()
                .is_empty()
        );
        // Bitrate and danceability aren't oximedia's.
        assert!(
            OXIMEDIA
                .analyse(
                    input(&click_track(10)),
                    &[Aspect::Bitrate, Aspect::Danceability],
                    &mut |_| {},
                )
                .unwrap()
                .is_empty()
        );
    }

    fn number(results: &[AspectResult], aspect: Aspect) -> f64 {
        match results.iter().find(|r| r.aspect == aspect) {
            Some(AspectResult {
                value: AspectValue::Number(n),
                confidence: None,
                ..
            }) => *n,
            other => panic!("{aspect:?}: {other:?}"),
        }
    }

    /// A pure sine at `amplitude`.
    fn sine(amplitude: f32, seconds: u32) -> Vec<f32> {
        (0..(RATE * seconds) as usize)
            .map(|i| amplitude * (TAU * 440.0 * i as f32 / RATE as f32).sin())
            .collect()
    }

    #[test]
    fn energy_loudness_and_dynamics_of_a_sine() {
        let levels = [Aspect::Energy, Aspect::Loudness, Aspect::Dynamics];
        let loud = OXIMEDIA
            .analyse(input(&sine(1.0, 5)), &levels, &mut |_| {})
            .unwrap();
        let quiet = OXIMEDIA
            .analyse(input(&sine(0.1, 5)), &levels, &mut |_| {})
            .unwrap();
        assert_eq!(loud.len(), 3, "{loud:?}");

        // A full-scale sine's RMS is 1/√2: -3 dBFS, energy 0.95.
        let loudness = number(&loud, Aspect::Loudness);
        assert!((loudness + 3.0).abs() < 0.1, "loudness {loudness}");
        let energy = number(&loud, Aspect::Energy);
        assert!((0.9..=1.0).contains(&energy), "energy {energy}");
        // Its crest factor is √2: 3 dB, whatever the level.
        for r in [&loud, &quiet] {
            let dynamics = number(r, Aspect::Dynamics);
            assert!((dynamics - 3.0).abs() < 0.1, "dynamics {dynamics}");
        }
        // 20 dB quieter.
        let quieter = number(&quiet, Aspect::Loudness);
        assert!((quieter - (loudness - 20.0)).abs() < 0.1, "{quieter}");
        assert!(number(&quiet, Aspect::Energy) < energy);
    }

    #[test]
    fn silence_is_the_floor() {
        let silence = vec![0.0; RATE as usize * 3];
        let results = OXIMEDIA
            .analyse(
                input(&silence),
                &[Aspect::Energy, Aspect::Loudness],
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(number(&results, Aspect::Energy), 0.0);
        assert_eq!(number(&results, Aspect::Loudness), FLOOR_DB);
    }

    #[test]
    fn genre_is_up_to_five_ranked_labels() {
        let results = OXIMEDIA
            .analyse(input(&click_track(15)), &[Aspect::Genre], &mut |_| {})
            .unwrap();
        let [r] = results.as_slice() else {
            panic!("{results:?}")
        };
        let AspectValue::Ranked(labels) = &r.value else {
            panic!("{r:?}")
        };
        assert!((1..=5).contains(&labels.len()), "{labels:?}");
        assert!(labels.iter().all(|l| !l.label.is_empty()));
        assert!(
            labels.iter().all(|l| (0.0..=1.0).contains(&l.confidence)),
            "{labels:?}"
        );
        assert!(
            labels
                .windows(2)
                .all(|w| w[0].confidence >= w[1].confidence),
            "{labels:?}"
        );
        assert_eq!(r.confidence, Some(labels[0].confidence));
    }

    #[test]
    fn steps_are_the_mir_pass_then_each_level() {
        let mut steps = Vec::new();
        OXIMEDIA
            .analyse(input(&click_track(5)), &ASPECTS, &mut |s| {
                steps.push(s.to_vec())
            })
            .unwrap();
        use Aspect::*;
        assert_eq!(
            steps,
            [
                vec![Bpm, Key, Genre],
                vec![Energy],
                vec![Loudness],
                vec![Dynamics]
            ]
        );
    }

    #[test]
    fn only_the_needed_mir_flags_are_on() {
        let c = config(&[Aspect::Genre]);
        assert!(c.enable_genre_classification);
        assert!(!c.enable_beat_tracking && !c.enable_key_detection);
        let c = config(&[Aspect::Bpm, Aspect::Energy]);
        assert!(c.enable_beat_tracking);
        assert!(!c.enable_genre_classification && !c.enable_key_detection);
    }
}
