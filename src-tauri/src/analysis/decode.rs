//! Decoding a Track's file to mono PCM for the Engines, with the same decoder
//! as playback (ADR-0002).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rodio::Source;

use crate::playback::error::PlaybackError;
use crate::playback::rodio_deck;

/// Check for cancellation every this many samples.
const CANCEL_CHECK_SAMPLES: usize = 4096;

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("Could not open the audio file: {0}")]
    Open(String),
    #[error("Could not decode the audio file: {0}")]
    Decode(String),
    #[error("The audio file has no samples.")]
    Empty,
    #[error("Cancelled.")]
    Cancelled,
}

/// Decodes the whole file at `path` to mono f32 at the file's own sample rate,
/// averaging each frame's channels. Returns the samples and the rate.
///
/// The whole Track is held in memory: about 64 MB for six minutes at
/// 44.1 kHz. That's fine with one Queue Item running at a time.
pub fn decode_mono(path: &Path, cancel: &AtomicBool) -> Result<(Vec<f32>, u32), DecodeError> {
    let decoder = rodio_deck::open(path).map_err(|e| match e {
        PlaybackError::Open(m) => DecodeError::Open(m),
        other => DecodeError::Decode(other.to_string()),
    })?;
    let channels = usize::from(decoder.channels().get());
    let sample_rate = decoder.sample_rate().get();
    let frames = decoder
        .total_duration()
        .map(|d| (d.as_secs_f64() * f64::from(sample_rate)) as usize)
        .unwrap_or(0);
    let mut mono = Vec::with_capacity(frames);
    let mut sum = 0f32;
    for (i, sample) in decoder.enumerate() {
        if i % CANCEL_CHECK_SAMPLES == 0 && cancel.load(Ordering::Relaxed) {
            return Err(DecodeError::Cancelled);
        }
        sum += sample;
        if (i + 1) % channels == 0 {
            mono.push(sum / channels as f32);
            sum = 0.0;
        }
    }
    if mono.is_empty() {
        return Err(DecodeError::Empty);
    }
    Ok((mono, sample_rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::test_audio::{RATE, wav_samples, write_temp};

    #[test]
    fn averages_channels_to_mono() {
        // Left at +0.5, right at -0.25 → mono at +0.125.
        let samples: Vec<i16> = (0..RATE).flat_map(|_| [16384, -8192]).collect();
        let path = write_temp("decode-stereo.wav", &wav_samples(2, RATE, &samples));
        let (mono, rate) = decode_mono(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(rate, RATE);
        assert_eq!(mono.len(), RATE as usize);
        assert!(
            mono.iter().all(|s| (s - 0.125).abs() < 0.001),
            "{:?}",
            &mono[..4]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_is_an_open_error() {
        let err = decode_mono(Path::new("Z:/not/here.mp3"), &AtomicBool::new(false)).unwrap_err();
        assert!(matches!(err, DecodeError::Open(_)));
    }

    #[test]
    fn cancelled_before_start() {
        let path = write_temp("decode-cancel.wav", &crate::playback::test_audio::wav());
        let err = decode_mono(&path, &AtomicBool::new(true)).unwrap_err();
        assert!(matches!(err, DecodeError::Cancelled));
        let _ = std::fs::remove_file(&path);
    }
}
