//! The `essentia` Engine's key estimate, in Rust: spectral peaks, a
//! harmonic pitch class profile (HPCP) and a match against 24 key profiles,
//! in the style of Essentia's `KeyExtractor`. It shares nothing with the
//! `oximedia` Engine's key, so the two can be compared.
//!
//! 1. Resample to 16 kHz ([`mel::resample_to_16k`]).
//! 2. 4096-sample Hann frames (256 ms), hop 2048; frames quieter than
//!    [`SILENCE_DB`] are skipped.
//! 3. Spectral peaks: local maxima of the magnitude spectrum from
//!    [`MIN_FREQ`] to [`MAX_FREQ`], refined by parabolic interpolation; the
//!    strongest [`MAX_PEAKS`] within [`PEAK_RANGE_DB`] of the loudest are
//!    kept (Essentia's `SpectralPeaks`).
//! 4. A 12-bin HPCP, A = 440 Hz: each peak adds its squared magnitude to the
//!    pitch classes within one semitone, weighted by cos², once for each of
//!    [`HARMONICS`] harmonics (the peak taken as harmonic *h* of `f / h`)
//!    with weight [`HARMONIC_DECAY`]^(h-1) (Essentia's `HPCP` with a cosine
//!    window). Each frame's HPCP is normalised to a maximum of 1, the frames
//!    are summed, and the sum normalised again.
//! 5. The Pearson correlation of that chroma with every rotation of the
//!    Krumhansl–Kessler major and minor profiles; the best of the 24 is the
//!    key, and its correlation (clamped to 0–1) is the strength.
//!
//! Like [`mel`], nothing here starts a thread.

use realfft::RealFftPlanner;

use super::engine::EngineError;
use super::key::Key;
use super::mel;

/// The least audio a key is estimated from, in seconds.
pub const MIN_SEC: f64 = 3.0;

const RATE: f64 = mel::TARGET_RATE as f64;
/// Samples per frame: 256 ms, about 3.9 Hz per FFT bin.
const FRAME: usize = 4096;
/// Samples between frames.
const HOP: usize = 2048;
/// Frames whose windowed RMS is below this many dBFS are silence.
const SILENCE_DB: f64 = -70.0;
/// The lowest peak frequency considered, in Hz.
const MIN_FREQ: f64 = 40.0;
/// The highest peak frequency considered, in Hz.
const MAX_FREQ: f64 = 5000.0;
/// The most peaks kept per frame, strongest first.
const MAX_PEAKS: usize = 60;
/// Peaks more than this many dB below the frame's loudest are dropped.
const PEAK_RANGE_DB: f64 = 60.0;
/// The HPCP's reference: the frequency of pitch class A.
const REFERENCE_HZ: f64 = 440.0;
/// How many harmonics each peak is taken as.
const HARMONICS: usize = 4;
/// Each further harmonic's weight relative to the one before.
const HARMONIC_DECAY: f64 = 0.6;
/// How far, in semitones, a peak spreads into neighbouring pitch classes.
const SPREAD: f64 = 1.0;

/// Krumhansl & Kessler (1982), "Tracing the dynamic changes in perceived
/// tonal organization in a spatial representation of musical keys",
/// probe-tone ratings for C major, from C up.
const MAJOR_PROFILE: [f64; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
/// The same study's ratings for C minor, from C up.
const MINOR_PROFILE: [f64; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

/// The key of `pcm` (mono at `rate`) and its strength (0–1). `TooShort`
/// under [`MIN_SEC`] of audio; `Failed` when there is no pitched content
/// (silence, say).
pub fn key(pcm: &[f32], rate: u32) -> Result<(Key, f64), EngineError> {
    if rate == 0 || (pcm.len() as f64) < MIN_SEC * f64::from(rate) {
        return Err(EngineError::TooShort(
            "Needs at least 3 seconds of audio.".into(),
        ));
    }
    let signal = mel::resample_to_16k(pcm, rate).map_err(EngineError::Failed)?;
    let no_pitch = || EngineError::Failed("Found no pitched content.".into());

    let chroma = hpcp(&signal).ok_or_else(no_pitch)?;
    let mut best: Option<(Key, f64)> = None;
    for minor in [false, true] {
        let profile = if minor {
            &MINOR_PROFILE
        } else {
            &MAJOR_PROFILE
        };
        for tonic in 0..12 {
            let rotated: [f64; 12] = std::array::from_fn(|pc| profile[(pc + 12 - tonic) % 12]);
            let r = pearson(&chroma, &rotated);
            if r.is_nan() {
                continue;
            }
            if best.is_none_or(|(_, b)| r > b) {
                best = Some((Key::new(tonic as u8, minor), r));
            }
        }
    }
    let (k, r) = best.ok_or_else(no_pitch)?;
    Ok((k, r.clamp(0.0, 1.0)))
}

/// The HPCP of `signal` (16 kHz) averaged over its frames, C = 0, maximum 1.
/// `None` when no frame had a peak.
fn hpcp(signal: &[f32]) -> Option<[f64; 12]> {
    if signal.len() < FRAME {
        return None;
    }
    let n_frames = (signal.len() - FRAME) / HOP + 1;
    let window: Vec<f32> = (0..FRAME)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FRAME as f32).cos())
        .collect();
    let window_power = window.iter().map(|w| f64::from(w * w)).sum::<f64>() / FRAME as f64;
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FRAME);
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();
    let mut magnitude = vec![0.0f64; spectrum.len()];
    let mut peaks: Vec<(f64, f64)> = Vec::new();
    let bin_hz = RATE / FRAME as f64;
    let lo = ((MIN_FREQ / bin_hz).ceil() as usize).max(1);
    let hi = ((MAX_FREQ / bin_hz).floor() as usize).min(magnitude.len() - 2);
    let mut total = [0.0f64; 12];
    let mut any = false;

    for f in 0..n_frames {
        let start = f * HOP;
        let mut power = 0.0f64;
        for ((x, s), w) in input
            .iter_mut()
            .zip(&signal[start..start + FRAME])
            .zip(&window)
        {
            *x = s * w;
            power += f64::from(*x) * f64::from(*x);
        }
        // RMS of the frame before windowing, near enough.
        let rms = (power / FRAME as f64 / window_power).sqrt();
        if rms <= 0.0 || 20.0 * rms.log10() < SILENCE_DB {
            continue;
        }
        fft.process_with_scratch(&mut input, &mut spectrum, &mut scratch)
            .expect("buffers come from the plan");
        for (m, x) in magnitude.iter_mut().zip(&spectrum) {
            *m = f64::from(x.norm());
        }

        peaks.clear();
        for k in lo..=hi {
            let (a, b, c) = (magnitude[k - 1], magnitude[k], magnitude[k + 1]);
            if b > a && b >= c {
                // Parabolic interpolation through the three bins.
                let denom = a - 2.0 * b + c;
                let offset = if denom == 0.0 {
                    0.0
                } else {
                    (0.5 * (a - c) / denom).clamp(-0.5, 0.5)
                };
                let peak = b - 0.25 * (a - c) * offset;
                peaks.push(((k as f64 + offset) * bin_hz, peak));
            }
        }
        let Some(loudest) = peaks.iter().map(|p| p.1).reduce(f64::max) else {
            continue;
        };
        if loudest <= 0.0 {
            continue;
        }
        let floor = loudest * 10f64.powf(-PEAK_RANGE_DB / 20.0);
        peaks.retain(|p| p.1 >= floor);
        peaks.sort_by(|x, y| y.1.total_cmp(&x.1));
        peaks.truncate(MAX_PEAKS);

        let mut frame = [0.0f64; 12];
        for &(freq, mag) in &peaks {
            let energy = mag * mag;
            for h in 1..=HARMONICS {
                let weight = HARMONIC_DECAY.powi(h as i32 - 1) * energy;
                // Semitones above A, then shifted so C = 0.
                let semis = 12.0 * (freq / h as f64 / REFERENCE_HZ).log2() + 9.0;
                let position = semis.rem_euclid(12.0);
                for (pc, bin) in frame.iter_mut().enumerate() {
                    let mut d = (position - pc as f64).abs();
                    d = d.min(12.0 - d);
                    if d < SPREAD {
                        let c = (std::f64::consts::FRAC_PI_2 * d / SPREAD).cos();
                        *bin += weight * c * c;
                    }
                }
            }
        }
        let max = frame.iter().copied().fold(0.0f64, f64::max);
        if max > 0.0 {
            for (t, v) in total.iter_mut().zip(frame) {
                *t += v / max;
            }
            any = true;
        }
    }

    let max = total.iter().copied().fold(0.0f64, f64::max);
    if !any || max <= 0.0 {
        return None;
    }
    Some(total.map(|v| v / max))
}

/// Pearson's correlation of `x` and `y`; NaN when either is flat.
fn pearson(x: &[f64; 12], y: &[f64; 12]) -> f64 {
    let mx = x.iter().sum::<f64>() / 12.0;
    let my = y.iter().sum::<f64>() / 12.0;
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (a, b) in x.iter().zip(y) {
        let (a, b) = (a - mx, b - my);
        sxy += a * b;
        sxx += a * a;
        syy += b * b;
    }
    if sxx <= f64::EPSILON || syy <= f64::EPSILON {
        return f64::NAN;
    }
    sxy / (sxx * syy).sqrt()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::f32::consts::TAU;

    use super::*;

    /// C–F–G–C, as MIDI notes.
    pub const C_MAJOR: [[u8; 3]; 4] = [[60, 64, 67], [60, 65, 69], [59, 62, 67], [60, 64, 67]];
    /// Am–Dm–E–Am, with the harmonic minor's major V (G#).
    pub const A_MINOR: [[u8; 3]; 4] = [[57, 60, 64], [57, 62, 65], [56, 59, 64], [57, 60, 64]];

    fn hz(midi: f32) -> f32 {
        440.0 * 2f32.powf((midi - 69.0) / 12.0)
    }

    /// A note of 4 harmonics at 1/h amplitude.
    fn note(freq: f32, t: f32) -> f32 {
        (1..=4)
            .map(|h| (TAU * freq * h as f32 * t).sin() / h as f32)
            .sum()
    }

    /// `progression`'s triads (MIDI notes), each an equal share of
    /// `seconds`, over a bass drone an octave below the first chord's first
    /// note, at `rate`.
    pub fn chords(rate: u32, progression: &[[u8; 3]], seconds: f32) -> Vec<f32> {
        let len = (rate as f32 * seconds) as usize;
        let per = len.div_ceil(progression.len());
        let drone = hz(f32::from(progression[0][0]) - 12.0);
        (0..len)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let chord = &progression[i / per];
                let triad: f32 = chord.iter().map(|&m| note(hz(f32::from(m)), t)).sum();
                0.08 * triad + 0.12 * note(drone, t)
            })
            .collect()
    }

    fn transpose(progression: &[[u8; 3]], by: i8) -> Vec<[u8; 3]> {
        progression
            .iter()
            .map(|c| c.map(|m| (m as i8 + by) as u8))
            .collect()
    }

    #[test]
    fn progressions_give_their_key_at_44k1_and_48k() {
        for rate in [44_100, 48_000] {
            for (progression, want) in [
                (C_MAJOR.to_vec(), "C"),
                (A_MINOR.to_vec(), "Am"),
                (transpose(&A_MINOR, -3), "F#m"),
                (transpose(&C_MAJOR, 3), "D#"),
            ] {
                let (k, strength) = key(&chords(rate, &progression, 8.0), rate).unwrap();
                assert_eq!(k.canonical(), want, "{rate} Hz");
                assert!((0.0..=1.0).contains(&strength), "{rate} Hz: {strength}");
            }
        }
    }

    #[test]
    fn too_short_or_no_rate_is_too_short() {
        for (pcm, rate) in [
            (Vec::new(), 44_100),
            (chords(44_100, &A_MINOR, 2.0), 44_100),
            (chords(44_100, &A_MINOR, 8.0), 0),
        ] {
            let err = key(&pcm, rate).unwrap_err();
            assert!(matches!(err, EngineError::TooShort(_)), "{err:?}");
        }
    }

    #[test]
    fn silence_has_no_pitch() {
        let err = key(&vec![0.0; 44_100 * 5], 44_100).unwrap_err();
        assert!(matches!(err, EngineError::Failed(_)), "{err:?}");
    }
}
