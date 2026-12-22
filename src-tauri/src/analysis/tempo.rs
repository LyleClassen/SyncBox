//! The `essentia` Engine's tempo estimate, in Rust: an onset-strength
//! envelope, its autocorrelation, and a harmonic sum over a fine BPM grid,
//! in the style of Essentia's and librosa's classic estimators. It shares
//! nothing with the `oximedia` Engine's BPM, so the two can be compared.
//!
//! 1. Resample to 16 kHz ([`mel::resample_to_16k`]).
//! 2. 1024-sample Hann frames, hop 128: 125 envelope frames per second.
//! 3. Magnitudes compressed with `ln(1 + 1000·|X|)`; the onset strength is
//!    the spectral flux, the half-wave rectified rise from the last frame.
//! 4. A moving average of about 0.5 s is subtracted and the result half-wave
//!    rectified again, then its mean removed.
//! 5. The biased autocorrelation (not divided by the overlap), via an FFT.
//! 6. Every tempo from [`MIN_BPM`] to [`MAX_BPM`] in 0.01 BPM steps scores
//!    the sum of the autocorrelation at 1–4 beats (linearly interpolated).
//!    The best only settles the octave (a tempo or its half or double).
//! 7. Within ±2% of it, the unbiased autocorrelation summed over every beat
//!    in the first half of the envelope sets the tempo, to 0.01 BPM.
//!
//! Like [`mel`], nothing here starts a thread.

use realfft::RealFftPlanner;

use super::engine::EngineError;
use super::mel;

/// The slowest tempo reported. Slower material comes out doubled.
pub const MIN_BPM: f64 = 78.0;
/// The fastest tempo reported. Faster material comes out halved.
pub const MAX_BPM: f64 = 185.0;
/// The least audio a tempo is estimated from, in seconds.
pub const MIN_SEC: f64 = 6.0;

const RATE: f64 = mel::TARGET_RATE as f64;
/// Samples per onset frame.
const FRAME: usize = 1024;
/// Samples between onset frames.
const HOP: usize = 128;
/// Envelope frames per second.
const FPS: f64 = RATE / HOP as f64;
/// The detrending moving average's length, in envelope frames (about 0.5 s).
const DETREND: usize = 63;
/// How many beat multiples each candidate tempo sums.
const HARMONICS: usize = 4;
/// The BPM grid's step, and the rounding of the result.
const STEP_BPM: f64 = 0.01;
/// How far either side of the coarse tempo the refinement looks, as a
/// fraction of it.
const REFINE: f64 = 0.02;

/// The tempo of `pcm` (mono at `rate`), in BPM between [`MIN_BPM`] and
/// [`MAX_BPM`], rounded to 0.01. `TooShort` under [`MIN_SEC`] of audio;
/// `Failed` when there are no onsets to find a beat in (silence, say).
pub fn bpm(pcm: &[f32], rate: u32) -> Result<f64, EngineError> {
    if rate == 0 || (pcm.len() as f64) < MIN_SEC * f64::from(rate) {
        return Err(EngineError::TooShort(
            "Needs at least 6 seconds of audio.".into(),
        ));
    }
    let signal = mel::resample_to_16k(pcm, rate).map_err(EngineError::Failed)?;
    let no_beat = || EngineError::Failed("Found no beat.".into());

    let envelope = onset_envelope(&signal);
    if envelope.iter().all(|&x| x == 0.0) {
        return Err(no_beat());
    }
    let envelope = detrend(&envelope);
    if envelope.iter().all(|&x| x == 0.0) {
        return Err(no_beat());
    }
    let acf = autocorrelation(&envelope);

    // The biased autocorrelation picks the octave: it favours the shortest
    // lag that fits, so the fundamental beats its half tempo.
    let coarse = |t: f64| -> f64 {
        let lag = FPS * 60.0 / t;
        (1..=HARMONICS).map(|k| at(&acf, k as f64 * lag)).sum()
    };
    let (best, best_score) = argmax(MIN_BPM, MAX_BPM, coarse);
    if best_score.is_nan() || best_score <= 0.0 {
        return Err(no_beat());
    }

    // That same slope pulls the peak towards faster tempos, so the tempo
    // itself comes from the unbiased autocorrelation, summed over every beat
    // multiple in the first half of the envelope, near the octave found.
    let n = acf.len() as f64;
    let fine = |t: f64| -> f64 {
        let lag = FPS * 60.0 / t;
        let beats = ((n / 2.0) / lag).floor().max(1.0) as usize;
        (1..=beats)
            .map(|k| {
                let l = k as f64 * lag;
                at(&acf, l) / (n - l)
            })
            .sum()
    };
    let low = (best * (1.0 - REFINE)).max(MIN_BPM);
    let high = (best * (1.0 + REFINE)).min(MAX_BPM);
    let (best, _) = argmax(low, high, fine);
    Ok((best / STEP_BPM).round() / (1.0 / STEP_BPM))
}

/// The best-scoring tempo from `low` to `high` on the [`STEP_BPM`] grid,
/// and its score.
fn argmax(low: f64, high: f64, score: impl Fn(f64) -> f64) -> (f64, f64) {
    let steps = ((high - low) / STEP_BPM).round() as usize;
    let (mut best, mut best_score) = (low, f64::NEG_INFINITY);
    for i in 0..=steps {
        let t = low + i as f64 * STEP_BPM;
        let s = score(t);
        if s > best_score {
            (best, best_score) = (t, s);
        }
    }
    (best, best_score)
}

/// The spectral flux of `signal` (16 kHz), one value per hop.
fn onset_envelope(signal: &[f32]) -> Vec<f64> {
    if signal.len() < FRAME {
        return Vec::new();
    }
    let n_frames = (signal.len() - FRAME) / HOP + 1;
    let window: Vec<f32> = (0..FRAME)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FRAME as f32).cos())
        .collect();
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FRAME);
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();
    let mut previous: Option<Vec<f64>> = None;
    let mut current = vec![0.0f64; spectrum.len()];
    let mut envelope = Vec::with_capacity(n_frames);
    for f in 0..n_frames {
        let start = f * HOP;
        for ((x, s), w) in input
            .iter_mut()
            .zip(&signal[start..start + FRAME])
            .zip(&window)
        {
            *x = s * w;
        }
        fft.process_with_scratch(&mut input, &mut spectrum, &mut scratch)
            .expect("buffers come from the plan");
        for (c, x) in current.iter_mut().zip(&spectrum) {
            *c = (1.0 + 1000.0 * f64::from(x.norm())).ln();
        }
        let flux = previous.as_ref().map_or(0.0, |p| {
            current.iter().zip(p).map(|(c, p)| (c - p).max(0.0)).sum()
        });
        envelope.push(flux);
        match &mut previous {
            Some(p) => p.copy_from_slice(&current),
            None => previous = Some(current.clone()),
        }
    }
    envelope
}

/// `envelope` minus its centred moving average, half-wave rectified, then
/// with its mean removed so the autocorrelation has no constant floor.
fn detrend(envelope: &[f64]) -> Vec<f64> {
    let n = envelope.len();
    let half = DETREND / 2;
    let mut prefix = Vec::with_capacity(n + 1);
    prefix.push(0.0);
    for x in envelope {
        prefix.push(prefix.last().unwrap() + x);
    }
    let mut out: Vec<f64> = (0..n)
        .map(|i| {
            let lo = i.saturating_sub(half);
            let hi = (i + half + 1).min(n);
            let mean = (prefix[hi] - prefix[lo]) / (hi - lo) as f64;
            (envelope[i] - mean).max(0.0)
        })
        .collect();
    let mean = out.iter().sum::<f64>() / n.max(1) as f64;
    for x in &mut out {
        *x -= mean;
    }
    out
}

/// The biased autocorrelation of `x` at lags `0..x.len()`, by FFT.
fn autocorrelation(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    let size = (2 * n).next_power_of_two();
    let mut planner = RealFftPlanner::<f64>::new();
    let forward = planner.plan_fft_forward(size);
    let inverse = planner.plan_fft_inverse(size);
    let mut buf = forward.make_input_vec();
    buf[..n].copy_from_slice(x);
    let mut spectrum = forward.make_output_vec();
    forward
        .process(&mut buf, &mut spectrum)
        .expect("buffers come from the plan");
    for c in &mut spectrum {
        *c = realfft::num_complex::Complex::new(c.norm_sqr(), 0.0);
    }
    let mut out = inverse.make_output_vec();
    inverse
        .process(&mut spectrum, &mut out)
        .expect("buffers come from the plan");
    out.truncate(n);
    let scale = 1.0 / size as f64;
    for v in &mut out {
        *v *= scale;
    }
    out
}

/// `acf` at a fractional lag, linearly interpolated; 0 past its end.
fn at(acf: &[f64], lag: f64) -> f64 {
    let i = lag.floor() as usize;
    if i + 1 >= acf.len() {
        return 0.0;
    }
    let frac = lag - i as f64;
    acf[i] * (1.0 - frac) + acf[i + 1] * frac
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The most a click track's estimate may be off by, in BPM.
    const TOLERANCE_BPM: f64 = 0.2;

    /// A 10 ms decaying noise burst on every beat at `bpm`, over light
    /// background noise, `seconds` long at `rate`.
    pub fn click_track(rate: u32, bpm: f64, seconds: f64) -> Vec<f32> {
        let mut state: u32 = 0x1234_5678;
        let mut noise = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let len = (f64::from(rate) * seconds) as usize;
        let mut pcm: Vec<f32> = (0..len).map(|_| 0.01 * noise()).collect();
        let click = (f64::from(rate) * 0.01) as usize;
        let period = f64::from(rate) * 60.0 / bpm;
        let mut beat = 0.0f64;
        while (beat as usize) < len {
            let start = beat.round() as usize;
            for j in 0..click.min(len.saturating_sub(start)) {
                let decay = (-5.0 * j as f32 / click as f32).exp();
                pcm[start + j] += 0.8 * decay * noise();
            }
            beat += period;
        }
        pcm
    }

    #[test]
    fn click_tracks_give_their_tempo() {
        for rate in [44_100, 48_000] {
            for want in [120.0, 174.0, 128.5] {
                let got = bpm(&click_track(rate, want, 30.0), rate).unwrap();
                assert!(
                    (got - want).abs() <= TOLERANCE_BPM,
                    "{rate} Hz: want {want}, got {got}"
                );
            }
        }
    }

    #[test]
    fn slow_material_is_doubled_into_range() {
        let got = bpm(&click_track(44_100, 60.0, 30.0), 44_100).unwrap();
        assert!((got - 120.0).abs() <= TOLERANCE_BPM, "got {got}");
    }

    #[test]
    fn too_short_or_no_rate_is_too_short() {
        for (pcm, rate) in [
            (Vec::new(), 44_100),
            (click_track(44_100, 120.0, 3.0), 44_100),
            (click_track(44_100, 120.0, 10.0), 0),
        ] {
            let err = bpm(&pcm, rate).unwrap_err();
            assert!(matches!(err, EngineError::TooShort(_)), "{err:?}");
        }
    }

    #[test]
    fn silence_has_no_beat() {
        let err = bpm(&vec![0.0; 44_100 * 10], 44_100).unwrap_err();
        assert!(matches!(err, EngineError::Failed(_)), "{err:?}");
    }
}
