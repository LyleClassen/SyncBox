//! Pins the Rust mel front-end ([`syncbox_lib::analysis::mel`]) to Essentia's
//! own `TensorflowInputMusiCNN` output (FrameCutter 512/256), from the fixture
//! in `tests/fixtures/essentia_mel/` that `generate.py` there made. Small
//! differences in the mel filters, the frame centring or power vs. magnitude
//! would quietly shift the genre activations; this catches them.

use syncbox_lib::analysis::effnet::{MEL_BANDS, PATCH_FRAMES};
use syncbox_lib::analysis::mel;

const CLIP: &[u8] = include_bytes!("fixtures/essentia_mel/clip.f32");
const MEL: &[u8] = include_bytes!("fixtures/essentia_mel/mel.f32");
const META: &str = include_str!("fixtures/essentia_mel/meta.json");

/// The tolerance, in log10 mel units: `|rust − essentia| ≤ ATOL + RTOL·|essentia|`.
/// Both sides use float32 FFTs (realfft against Essentia's), so they drift by
/// about 1e-5 relative, which `log10(1 + 1e4·x)` compresses further. A wrong
/// filter edge, power vs. magnitude or a frame-offset error is 0.1 to several
/// units off.
const ATOL: f32 = 1e-3;
const RTOL: f32 = 1e-3;

fn decode(bytes: &[u8]) -> Vec<f32> {
    assert_eq!(bytes.len() % 4, 0, "not whole float32s");
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// Checks `rust` against `essentia` element by element, both row-major
/// `[frame][band]`, and reports the worst mismatch on failure.
fn assert_close(what: &str, rust: &[f32], essentia: &[f32]) {
    assert_eq!(rust.len(), essentia.len(), "{what}: lengths");
    let mut worst = (0.0f32, 0usize);
    let mut outside = 0usize;
    for (i, (&r, &e)) in rust.iter().zip(essentia).enumerate() {
        assert!(r.is_finite(), "{what}: non-finite at {i}: {r}");
        let err = (r - e).abs();
        if err > worst.0 {
            worst = (err, i);
        }
        if err > ATOL + RTOL * e.abs() {
            outside += 1;
        }
    }
    let (err, i) = worst;
    let (frame, band) = (i / MEL_BANDS, i % MEL_BANDS);
    assert!(
        outside == 0,
        "{what}: {outside} of {} values outside tolerance; worst {err} at frame {frame}, \
         band {band} (rust {}, essentia {})",
        rust.len(),
        rust[i],
        essentia[i],
    );
    eprintln!("{what}: max abs error {err} at frame {frame}, band {band}");
}

#[test]
fn mel_frames_match_essentia() {
    let clip = decode(CLIP);
    let expected = decode(MEL);
    let meta: serde_json::Value = serde_json::from_str(META).unwrap();
    assert_eq!(meta["sample_rate"], mel::TARGET_RATE);
    assert_eq!(meta["samples"], clip.len());
    assert_eq!(meta["bands"], MEL_BANDS);
    assert_eq!(expected.len() % MEL_BANDS, 0);
    let n = expected.len() / MEL_BANDS;
    assert_eq!(meta["frames"], n);

    // Already 16 kHz, so this is the identity.
    let signal = mel::resample_to_16k(&clip, mel::TARGET_RATE).unwrap();
    assert_eq!(mel::frame_count(signal.len()), n, "frame count");
    let rust = mel::mel_frames(&signal);
    assert_close("frames", &rust, &expected);

    // The first patch, end to end.
    let (patches, count) = mel::patches(&rust, n).unwrap();
    assert!(count >= 1);
    let size = PATCH_FRAMES * MEL_BANDS;
    assert_close("first patch", &patches[..size], &expected[..size]);
}
