//! The built-in `syncbox` Engine: Aspects SyncBox computes itself, with no
//! analysis crate. Today that's the bitrate, read from the file's packets
//! with symphonia (the decoder playback uses), so it needs no decoded audio.

use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;

use symphonia::core::codecs::CODEC_TYPE_NULL;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::engine::{AspectResult, Engine, EngineError, Input};
use super::{Aspect, AspectValue};

pub struct Syncbox;

pub static SYNCBOX: Syncbox = Syncbox;

/// The crate version, then the Engine's own version. Bump the second part
/// whenever the Engine changes what it computes.
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "+sb1");

const ASPECTS: [Aspect; 1] = [Aspect::Bitrate];

impl Engine for Syncbox {
    fn id(&self) -> &'static str {
        "syncbox"
    }

    fn version(&self) -> &'static str {
        VERSION
    }

    fn aspects(&self) -> &'static [Aspect] {
        &ASPECTS
    }

    fn needs_pcm(&self, _aspects: &[Aspect]) -> bool {
        false
    }

    fn analyse(
        &self,
        input: Input,
        aspects: &[Aspect],
        _step: &mut dyn FnMut(&[Aspect]),
    ) -> Result<Vec<AspectResult>, EngineError> {
        if !aspects.contains(&Aspect::Bitrate) {
            return Ok(Vec::new());
        }
        let kbps = average_bitrate_kbps(input.path)?;
        Ok(vec![AspectResult {
            aspect: Aspect::Bitrate,
            value: AspectValue::Number(kbps),
            confidence: None,
        }])
    }
}

/// The true average bitrate of the file's first audio stream, in whole
/// kbps: the sum of its packet bytes, over the stream's duration. More
/// accurate than the container header for VBR files. Ported from mixxxa's
/// `bitrate.ts`, which counted the packets with ffprobe.
pub fn average_bitrate_kbps(path: &Path) -> Result<f64, EngineError> {
    let file = File::open(path).map_err(|e| EngineError::Failed(e.to_string()))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ext.to_ascii_lowercase());
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| EngineError::Failed(format!("Could not read the file: {e}")))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| EngineError::Failed("The file has no audio stream.".into()))?;
    let track_id = track.id;
    let params = track.codec_params.clone();

    let mut bytes = 0u64;
    let mut timestamps = 0u64;
    loop {
        match format.next_packet() {
            Ok(packet) if packet.track_id() == track_id => {
                bytes += packet.data.len() as u64;
                timestamps += packet.dur;
            }
            Ok(_) => {}
            Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            // A chained stream (a new track list) ends the first stream.
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(EngineError::Failed(format!("Could not read a packet: {e}"))),
        }
    }

    // The stream's duration from its header, as mixxxa read it; failing
    // that, the packets' own durations.
    let seconds = match (params.n_frames, params.sample_rate) {
        (Some(frames), Some(rate)) if frames > 0 && rate > 0 => frames as f64 / f64::from(rate),
        _ => params
            .time_base
            .map(|tb| {
                let t = tb.calc_time(timestamps);
                t.seconds as f64 + t.frac
            })
            .unwrap_or(0.0),
    };
    if bytes == 0 {
        return Err(EngineError::Failed(
            "The audio stream has no packets.".into(),
        ));
    }
    if seconds <= 0.0 {
        return Err(EngineError::Failed(
            "Could not tell how long the audio stream is.".into(),
        ));
    }
    Ok((bytes as f64 * 8.0 / seconds / 1000.0).round())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::test_audio::{RATE, aiff, wav_samples, write_temp};

    fn input(path: &Path) -> Input<'_> {
        Input {
            path,
            pcm: &[],
            sample_rate: 0,
            model_dir: None,
        }
    }

    #[test]
    fn pcm_wav_bitrate_is_rate_times_bits_times_channels() {
        // Two seconds of 16-bit stereo at 8 kHz: 8000 × 16 × 2 = 256 kbps.
        let samples = vec![0i16; (RATE * 2 * 2) as usize];
        let path = write_temp("bitrate-stereo.wav", &wav_samples(2, RATE, &samples));
        let results = SYNCBOX
            .analyse(input(&path), &[Aspect::Bitrate], &mut |_| {})
            .unwrap();
        assert_eq!(
            results,
            [AspectResult {
                aspect: Aspect::Bitrate,
                value: AspectValue::Number(256.0),
                confidence: None,
            }]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mono_wav_and_aiff() {
        // 16-bit mono at 8 kHz: 128 kbps.
        let samples = vec![0i16; RATE as usize];
        let wav = write_temp("bitrate-mono.wav", &wav_samples(1, RATE, &samples));
        assert_eq!(average_bitrate_kbps(&wav).unwrap(), 128.0);
        let _ = std::fs::remove_file(&wav);
        let aiff_path = write_temp("bitrate.aiff", &aiff());
        let kbps = average_bitrate_kbps(&aiff_path).unwrap();
        assert!(kbps > 0.0, "{kbps}");
        let _ = std::fs::remove_file(&aiff_path);
    }

    #[test]
    fn only_bitrate_is_computed() {
        assert!(
            SYNCBOX
                .analyse(
                    input(Path::new("Z:/not/here.wav")),
                    &[Aspect::Bpm],
                    &mut |_| {}
                )
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn missing_or_garbage_file_fails() {
        assert!(average_bitrate_kbps(Path::new("Z:/not/here.wav")).is_err());
        let path = write_temp("bitrate-garbage.mp3", b"not audio at all");
        assert!(average_bitrate_kbps(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }
}
