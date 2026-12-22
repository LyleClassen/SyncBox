//! A Track's Fingerprint: Chromaprint's compact summary of how it sounds, in
//! the form AcoustID looks up (ADR-0009). Computed with `rusty-chromaprint`
//! from the decoded audio, so it needs no network.

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use rusty_chromaprint::{Configuration, FingerprintCompressor, Fingerprinter};
use serde::{Deserialize, Serialize};

use super::engine::EngineError;

/// How much of the Track is fingerprinted, from its start: what `fpcalc`
/// does by default, and so what AcoustID's database holds.
pub const MAX_SECONDS: usize = 120;

/// Samples converted and consumed at a time.
const CHUNK: usize = 16_384;

/// The stored value of the `fingerprint` Aspect, as JSON text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fingerprint {
    /// Compressed, as URL-safe base64 without padding: AcoustID's format.
    pub fingerprint: String,
    /// The whole Track's decoded length, not just the part fingerprinted.
    /// AcoustID needs it next to the Fingerprint.
    pub duration_sec: f64,
}

/// Chromaprint's default algorithm, the one AcoustID uses.
fn config() -> Configuration {
    Configuration::preset_test2()
}

/// The Fingerprint of `pcm`, a whole Track as mono audio at `sample_rate`.
pub fn fingerprint(pcm: &[f32], sample_rate: u32) -> Result<Fingerprint, EngineError> {
    let raw = raw(pcm, sample_rate)?;
    Ok(Fingerprint {
        fingerprint: compress(&raw),
        duration_sec: pcm.len() as f64 / f64::from(sample_rate),
    })
}

/// The uncompressed Fingerprint: 32 bits for about every eighth of a second.
pub fn raw(pcm: &[f32], sample_rate: u32) -> Result<Vec<u32>, EngineError> {
    let mut printer = Fingerprinter::new(&config());
    printer
        .start(sample_rate, 1)
        .map_err(|e| EngineError::Failed(format!("Could not fingerprint the audio: {e:?}")))?;
    let used = pcm.len().min(sample_rate as usize * MAX_SECONDS);
    let mut chunk = Vec::with_capacity(CHUNK);
    for samples in pcm[..used].chunks(CHUNK) {
        chunk.clear();
        // The cast saturates, so a full-scale +1.0 becomes `i16::MAX`.
        chunk.extend(samples.iter().map(|s| (s * 32_768.0).round() as i16));
        printer.consume(&chunk);
    }
    printer.finish();
    let raw = printer.fingerprint();
    if raw.is_empty() {
        return Err(EngineError::TooShort(
            "a Fingerprint needs about three seconds.".into(),
        ));
    }
    Ok(raw.to_vec())
}

/// `raw` in AcoustID's text format.
pub fn compress(raw: &[u32]) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(FingerprintCompressor::from(&config()).compress(raw))
}

/// The share of bits that differ between two raw Fingerprints, over the
/// length they share: near 0 for the same recording, near 0.5 for unrelated
/// audio. 1 when either is empty.
pub fn bit_error_rate(a: &[u32], b: &[u32]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 1.0;
    }
    let differing: u32 = a.iter().zip(b).map(|(x, y)| (x ^ y).count_ones()).sum();
    f64::from(differing) / (n as f64 * 32.0)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::f32::consts::TAU;

    use super::*;

    /// A made-up tune: a new three-note chord every half second, picked by
    /// `seed`, so that different seeds sound different.
    pub(crate) fn tune(seed: u32, rate: u32, seconds: u32) -> Vec<f32> {
        (0..rate * seconds)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let step = i / (rate / 2);
                let mut h = seed.wrapping_mul(2_654_435_761) ^ step.wrapping_mul(40_503);
                (0..3)
                    .map(|_| {
                        h = h.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let note = (h >> 16) % 24;
                        let hz = 220.0 * 2f32.powf(note as f32 / 12.0);
                        (TAU * (hz * t).fract()).sin() * 0.2
                    })
                    .sum()
            })
            .collect()
    }

    #[test]
    fn same_audio_at_two_sample_rates_matches_closely() {
        let a = raw(&tune(1, 44_100, 20), 44_100).unwrap();
        let b = raw(&tune(1, 48_000, 20), 48_000).unwrap();
        assert!(a.len().abs_diff(b.len()) <= 1, "{} {}", a.len(), b.len());
        let error = bit_error_rate(&a, &b);
        assert!(error < 0.05, "{error}");
    }

    #[test]
    fn different_audio_does_not_match() {
        let a = raw(&tune(1, 44_100, 20), 44_100).unwrap();
        let b = raw(&tune(2, 44_100, 20), 44_100).unwrap();
        let error = bit_error_rate(&a, &b);
        assert!(error > 0.25, "{error}");
    }

    #[test]
    fn only_the_first_two_minutes_count_but_the_whole_length_is_kept() {
        let rate = 11_025;
        let long = tune(3, rate, 130);
        let whole = fingerprint(&long, rate).unwrap();
        let start = fingerprint(&long[..rate as usize * MAX_SECONDS], rate).unwrap();
        assert_eq!(whole.fingerprint, start.fingerprint);
        assert_eq!(whole.duration_sec, 130.0);
        assert_eq!(start.duration_sec, 120.0);
    }

    #[test]
    fn too_short_or_empty_audio_fails() {
        for pcm in [tune(1, 44_100, 1), Vec::new()] {
            let err = fingerprint(&pcm, 44_100).unwrap_err();
            assert!(matches!(err, EngineError::TooShort(_)), "{err}");
        }
    }

    #[test]
    fn stored_as_camel_case_json() {
        let f = Fingerprint {
            fingerprint: "AQAAAA".into(),
            duration_sec: 2.5,
        };
        assert_eq!(
            serde_json::to_string(&f).unwrap(),
            r#"{"fingerprint":"AQAAAA","durationSec":2.5}"#
        );
    }
}
