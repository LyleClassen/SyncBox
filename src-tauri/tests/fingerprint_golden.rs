//! Pins SyncBox's Fingerprint to the official `fpcalc` tool's, from the fixture
//! in `tests/fixtures/fingerprint/`. AcoustID only recognises Fingerprints made
//! the way that tool makes them.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde::Deserialize;
use syncbox_lib::analysis::decode::decode_mono;
use syncbox_lib::analysis::fingerprint::{bit_error_rate, compress, fingerprint, raw};

const REFERENCE: &str = include_str!("fixtures/fingerprint/fpcalc.json");

/// The resamplers differ (FFmpeg's against rubato), which flips a few bits:
/// 0.25% when the fixture was made. Unrelated audio differs in over 25%.
const MAX_BIT_ERROR_RATE: f64 = 0.01;

#[derive(Deserialize)]
struct Reference {
    duration: f64,
    fingerprint: String,
    raw: Vec<u32>,
}

fn reference() -> Reference {
    serde_json::from_str(REFERENCE).unwrap()
}

#[test]
fn matches_fpcalc() {
    let clip = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fingerprint/clip.wav");
    let (pcm, rate) = decode_mono(&clip, &AtomicBool::new(false)).unwrap();
    let reference = reference();
    let ours = raw(&pcm, rate).unwrap();
    assert_eq!(ours.len(), reference.raw.len());
    let error = bit_error_rate(&ours, &reference.raw);
    assert!(error <= MAX_BIT_ERROR_RATE, "bit error rate {error}");
    let stored = fingerprint(&pcm, rate).unwrap();
    assert_eq!(stored.fingerprint, compress(&ours));
    assert!((stored.duration_sec - reference.duration).abs() < 0.01);
}

#[test]
fn compresses_exactly_as_fpcalc_does() {
    let reference = reference();
    assert_eq!(compress(&reference.raw), reference.fingerprint);
}
