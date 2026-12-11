//! Essentia's `TensorflowInputMusiCNN` front-end, in Rust: decoded mono PCM
//! to the log-mel patches Discogs-EffNet ([`super::effnet`]) takes. The
//! parameters are Essentia's, cited in `docs/research/genre-classification.md`:
//!
//! 1. Resample to 16 kHz.
//! 2. 512-sample frames, hop 256, the first centred on t = 0 (zero padded).
//! 3. Hann window (not normalised), 512-point power spectrum.
//! 4. 96 Slaney mel bands over 0–8000 Hz, `unit_tri` normalised.
//! 5. `log10(1 + 10000·x)`.
//! 6. 128-frame patches, hop 62, the last partial patch dropped.
//!
//! None of this needs the model, and none of it starts a thread: rubato and
//! realfft run on the calling thread.

use std::f32::consts::PI;
use std::sync::Arc;

use realfft::{RealFftPlanner, RealToComplex};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

use super::effnet::{MEL_BANDS, PATCH_FRAMES};

/// The model's sample rate.
pub const TARGET_RATE: u32 = 16_000;
/// Samples per frame.
pub const FRAME: usize = 512;
/// Samples between frame starts.
pub const HOP: usize = 256;
/// Frames between patch starts.
pub const PATCH_HOP: usize = 62;
/// Power-spectrum bins per frame.
const BINS: usize = FRAME / 2 + 1;
/// The mel bands' upper edge, in Hz.
const MEL_HIGH_HZ: f32 = 8_000.0;
/// The resampler's chunk size, in input frames. The chunk size only trades
/// speed for memory; `process_all` trims the delay whatever it is.
const RESAMPLE_CHUNK: usize = 1024;

/// `pcm` (mono, at `rate`) resampled to [`TARGET_RATE`] with rubato's
/// synchronous FFT resampler, `round(len · 16000 / rate)` samples long so the
/// resampler's delay doesn't change the frame count. Unchanged at 16 kHz.
pub fn resample_to_16k(pcm: &[f32], rate: u32) -> Result<Vec<f32>, String> {
    if rate == TARGET_RATE || pcm.is_empty() {
        return Ok(pcm.to_vec());
    }
    let mut resampler = Fft::<f32>::new(
        rate as usize,
        TARGET_RATE as usize,
        RESAMPLE_CHUNK,
        1,
        FixedSync::Both,
    )
    .map_err(|e| format!("Could not resample from {rate} Hz: {e}"))?;
    let input =
        InterleavedSlice::new(pcm, 1, pcm.len()).map_err(|e| format!("Could not resample: {e}"))?;
    let mut out = resampler
        .process_all(&input, pcm.len(), None)
        .map_err(|e| format!("Could not resample: {e}"))?
        .take_data();
    let len = (pcm.len() as f64 * f64::from(TARGET_RATE) / f64::from(rate)).round() as usize;
    out.resize(len, 0.0);
    Ok(out)
}

/// How many frames `len` samples give: one per hop while the frame's start
/// (`i · 256 − 256`) is inside the signal, as Essentia's `FrameCutter` with
/// `startFromZero=false` (pinned by `tests/essentia_mel_golden.rs`). None
/// for no samples.
pub fn frame_count(len: usize) -> usize {
    if len == 0 { 0 } else { len.div_ceil(HOP) + 1 }
}

/// Frame `i` of `signal`: the samples from `i · 256 − 256`, zero outside it.
fn frame(signal: &[f32], i: usize, out: &mut [f32; FRAME]) {
    let start = (i * HOP) as isize - (FRAME / 2) as isize;
    for (n, x) in out.iter_mut().enumerate() {
        let at = start + n as isize;
        *x = if at >= 0 && (at as usize) < signal.len() {
            signal[at as usize]
        } else {
            0.0
        };
    }
}

/// The frames of `signal`, as [`frame_count`] says.
pub fn frames(signal: &[f32]) -> impl Iterator<Item = [f32; FRAME]> + '_ {
    (0..frame_count(signal.len())).map(|i| {
        let mut f = [0.0; FRAME];
        frame(signal, i, &mut f);
        f
    })
}

/// Essentia's Hann window with `normalized=false`: the symmetric form.
fn hann() -> [f32; FRAME] {
    std::array::from_fn(|n| 0.5 - 0.5 * (2.0 * PI * n as f32 / (FRAME - 1) as f32).cos())
}

/// Slaney's mel scale: linear below 1 kHz, logarithmic above.
fn hz_to_mel(hz: f32) -> f32 {
    const F_SP: f32 = 200.0 / 3.0;
    const MIN_LOG_HZ: f32 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    let logstep = 6.4f32.ln() / 27.0;
    if hz < MIN_LOG_HZ {
        hz / F_SP
    } else {
        min_log_mel + (hz / MIN_LOG_HZ).ln() / logstep
    }
}

fn mel_to_hz(mel: f32) -> f32 {
    const F_SP: f32 = 200.0 / 3.0;
    const MIN_LOG_HZ: f32 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    let logstep = 6.4f32.ln() / 27.0;
    if mel < min_log_mel {
        mel * F_SP
    } else {
        MIN_LOG_HZ * (logstep * (mel - min_log_mel)).exp()
    }
}

/// The frequency of power-spectrum bin `j`, in Hz.
fn bin_hz(j: usize) -> f32 {
    j as f32 * TARGET_RATE as f32 / FRAME as f32
}

/// 96 triangular filters on the Slaney mel scale over 0–8000 Hz, linear in
/// Hz, each scaled to unit area (`unit_tri`).
pub struct MelFilterbank {
    /// `[band][bin]`.
    weights: Vec<[f32; BINS]>,
}

impl MelFilterbank {
    pub fn new() -> Self {
        let (lo, hi) = (hz_to_mel(0.0), hz_to_mel(MEL_HIGH_HZ));
        let edges: Vec<f32> = (0..MEL_BANDS + 2)
            .map(|i| mel_to_hz(lo + (hi - lo) * i as f32 / (MEL_BANDS + 1) as f32))
            .collect();
        let weights = edges
            .windows(3)
            .map(|e| {
                let (f_lo, f_mid, f_hi) = (e[0], e[1], e[2]);
                let height = 2.0 / (f_hi - f_lo);
                std::array::from_fn(|j| {
                    let f = bin_hz(j);
                    let w = if f > f_lo && f <= f_mid {
                        (f - f_lo) / (f_mid - f_lo)
                    } else if f > f_mid && f < f_hi {
                        (f_hi - f) / (f_hi - f_mid)
                    } else {
                        0.0
                    };
                    w * height
                })
            })
            .collect();
        Self { weights }
    }

    /// The mel bands of one power spectrum.
    fn apply(&self, power: &[f32; BINS], out: &mut [f32]) {
        for (band, w) in out.iter_mut().zip(&self.weights) {
            *band = w.iter().zip(power).map(|(w, p)| w * p).sum();
        }
    }
}

impl Default for MelFilterbank {
    fn default() -> Self {
        Self::new()
    }
}

/// The log-mel frames of a 16 kHz signal, row-major, [`MEL_BANDS`] values
/// each, [`frame_count`] rows.
pub fn mel_frames(signal16k: &[f32]) -> Vec<f32> {
    let n = frame_count(signal16k.len());
    let window = hann();
    let bank = MelFilterbank::new();
    let fft: Arc<dyn RealToComplex<f32>> = RealFftPlanner::new().plan_fft_forward(FRAME);
    let mut input = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();
    let mut power = [0.0f32; BINS];
    let mut raw = [0.0f32; FRAME];
    let mut out = vec![0.0f32; n * MEL_BANDS];
    for (i, row) in out.as_chunks_mut::<MEL_BANDS>().0.iter_mut().enumerate() {
        frame(signal16k, i, &mut raw);
        for ((x, r), w) in input.iter_mut().zip(&raw).zip(&window) {
            *x = r * w;
        }
        fft.process_with_scratch(&mut input, &mut spectrum, &mut scratch)
            .expect("buffers are the planned size");
        for (p, c) in power.iter_mut().zip(&spectrum) {
            *p = c.norm_sqr();
        }
        bank.apply(&power, row);
        for m in row.iter_mut() {
            *m = (1.0 + 10_000.0 * *m).log10();
        }
    }
    out
}

/// How many patches `n_frames` mel frames give: 128 frames, hop 62, the last
/// partial patch dropped. 0 when there aren't 128 frames.
pub fn patch_count(n_frames: usize) -> usize {
    if n_frames < PATCH_FRAMES {
        0
    } else {
        (n_frames - PATCH_FRAMES) / PATCH_HOP + 1
    }
}

/// The patches of `n_frames` row-major mel frames, patch-major then
/// frame-major as [`super::effnet::EffnetModel::run`] takes them, and how
/// many there are. `None` when there are fewer frames than one patch.
pub fn patches(mel: &[f32], n_frames: usize) -> Option<(Vec<f32>, usize)> {
    let n = patch_count(n_frames);
    if n == 0 {
        return None;
    }
    let size = PATCH_FRAMES * MEL_BANDS;
    let mut out = Vec::with_capacity(n * size);
    for p in 0..n {
        let start = p * PATCH_HOP * MEL_BANDS;
        out.extend_from_slice(&mel[start..start + size]);
    }
    Some((out, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, rate: u32, seconds: f32) -> Vec<f32> {
        (0..(rate as f32 * seconds) as usize)
            .map(|i| (2.0 * PI * hz * i as f32 / rate as f32).sin() * 0.5)
            .collect()
    }

    #[test]
    fn frames_are_centred_from_t_zero() {
        assert_eq!(frame_count(0), 0);
        assert_eq!(frame_count(1), 2);
        assert_eq!(frame_count(256), 2);
        assert_eq!(frame_count(257), 3);
        assert_eq!(frame_count(16_000), 64);
        let signal = vec![1.0; 1000];
        let all: Vec<_> = frames(&signal).collect();
        assert_eq!(all.len(), 5);
        // Frame 0's first half is the padding before t = 0.
        assert!(all[0][..HOP].iter().all(|&x| x == 0.0));
        assert!(all[0][HOP..].iter().all(|&x| x == 1.0));
        assert!(all[1].iter().all(|&x| x == 1.0));
        // Frame 3 starts at sample 512 and runs past the end (999).
        assert_eq!(all[3][999 - 512], 1.0);
        assert_eq!(all[3][1000 - 512], 0.0);
        // The last frame starts at sample 768, still inside the signal.
        assert_eq!(all[4][999 - 768], 1.0);
        assert_eq!(all[4][1000 - 768], 0.0);
    }

    #[test]
    fn patch_count_drops_the_partial_patch() {
        assert_eq!(patch_count(127), 0);
        assert_eq!(patch_count(128), 1);
        assert_eq!(patch_count(128 + 61), 1);
        assert_eq!(patch_count(128 + 62), 2);
        let mel: Vec<f32> = (0..(128 + 62) * MEL_BANDS).map(|i| i as f32).collect();
        assert!(patches(&mel[..127 * MEL_BANDS], 127).is_none());
        let (p, n) = patches(&mel, 128 + 62).unwrap();
        assert_eq!(n, 2);
        assert_eq!(p.len(), 2 * PATCH_FRAMES * MEL_BANDS);
        // Patch 1 starts at frame 62.
        assert_eq!(p[PATCH_FRAMES * MEL_BANDS], (62 * MEL_BANDS) as f32);
    }

    #[test]
    fn filters_have_unit_area() {
        let bank = MelFilterbank::new();
        assert_eq!(bank.weights.len(), MEL_BANDS);
        let df = bin_hz(1);
        // The lowest bands are narrower than a bin, so sampling them on the
        // bin grid is coarse; check the ones a few bins wide and up.
        for (i, w) in bank.weights.iter().enumerate().skip(20) {
            let area: f32 = w.iter().sum::<f32>() * df;
            assert!((area - 1.0).abs() < 0.1, "band {i}: {area}");
        }
    }

    #[test]
    fn a_1khz_tone_peaks_in_the_band_holding_1khz() {
        let mel = mel_frames(&sine(1000.0, TARGET_RATE, 1.0));
        let n = frame_count(TARGET_RATE as usize);
        assert_eq!(mel.len(), n * MEL_BANDS);
        let row = &mel[(n / 2) * MEL_BANDS..(n / 2 + 1) * MEL_BANDS];
        let peak = (0..MEL_BANDS)
            .max_by(|&a, &b| row[a].total_cmp(&row[b]))
            .unwrap();
        let bank = MelFilterbank::new();
        let bin = (1000.0 / bin_hz(1)).round() as usize;
        let holding = (0..MEL_BANDS)
            .max_by(|&a, &b| bank.weights[a][bin].total_cmp(&bank.weights[b][bin]))
            .unwrap();
        assert!(
            peak.abs_diff(holding) <= 1,
            "peak {peak}, 1 kHz in {holding}"
        );
        assert!(row.iter().all(|m| m.is_finite() && *m >= 0.0));
    }

    #[test]
    fn resamples_to_16k() {
        for rate in [44_100, 48_000, 22_050] {
            let out = resample_to_16k(&sine(440.0, rate, 1.0), rate).unwrap();
            assert_eq!(out.len(), 16_000, "{rate}");
            // The tone survives: about 0.5 peak, mid-signal.
            let peak = out[4000..12_000].iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!((peak - 0.5).abs() < 0.05, "{rate}: {peak}");
        }
        let same = sine(440.0, TARGET_RATE, 0.1);
        assert_eq!(resample_to_16k(&same, TARGET_RATE).unwrap(), same);
    }
}
