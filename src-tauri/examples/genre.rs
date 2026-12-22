//! Runs oximedia-mir's genre classifier on one Track and prints every genre
//! score, not just the top one the app stores. Edit `TRACK` below, then:
//!
//! ```text
//! cargo run --release --example genre
//! ```

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use oximedia_mir::{MirAnalyzer, MirConfig};
use syncbox_lib::analysis::decode::decode_mono;

/// The Track to analyse. Edit me.
const TRACK: &str = r"F:\Music\DJ\DnB\DNB List\1A-Bensley - Fandango.mp3";

fn main() {
    let path = Path::new(TRACK);
    println!("Track: {}", path.display());

    let start = Instant::now();
    let (pcm, rate) = decode_mono(path, &AtomicBool::new(false)).expect("decode failed");
    println!(
        "Decoded {:.1} s of audio at {rate} Hz in {} ms",
        pcm.len() as f64 / f64::from(rate),
        start.elapsed().as_millis()
    );

    // Same trick as the app's adapter: an odd-length buffer stops the crate
    // guessing the mono samples are interleaved stereo.
    let pcm = if pcm.len().is_multiple_of(2) {
        &pcm[..pcm.len().saturating_sub(1)]
    } else {
        &pcm[..]
    };

    let config = MirConfig {
        enable_beat_tracking: false,
        enable_key_detection: false,
        enable_chord_recognition: false,
        enable_melody_extraction: false,
        enable_structure_analysis: false,
        enable_genre_classification: true,
        enable_mood_detection: false,
        enable_spectral_features: false,
        enable_rhythm_features: false,
        enable_harmonic_analysis: false,
        confidence_threshold_genre: 0.0,
        num_channels: 1,
        ..MirConfig::default()
    };

    let start = Instant::now();
    let result = MirAnalyzer::new(config)
        .analyze(pcm, rate as f32)
        .expect("analysis failed");
    println!("Analysed in {} ms\n", start.elapsed().as_millis());

    let Some(genre) = result.genre else {
        println!("oximedia returned no genre result.");
        return;
    };

    let (top, confidence) = genre.top_genre();
    println!("Top genre: {top} ({confidence:.3})\n");

    let mut scores: Vec<_> = genre.genres.iter().collect();
    scores.sort_by(|a, b| b.1.total_cmp(a.1));
    println!("All scores:");
    for (name, score) in scores {
        let bar = "#".repeat((score.clamp(0.0, 1.0) * 40.0).round() as usize);
        println!("  {name:<16} {score:>6.3}  {bar}");
    }
}
