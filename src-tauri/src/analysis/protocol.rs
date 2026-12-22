//! The messages between SyncBox and an Analysis Worker: newline-delimited
//! JSON over the worker's stdin and stdout (ADR-0005).
//!
//! The parent writes one [`Job`](super::worker::Job) line to stdin and closes it. The worker
//! writes [`WorkerMessage`] lines to stdout: a `phase` line as each Phase
//! starts, then one `done` or `error` line, then exits.

use std::io::{self, BufRead, Write};

use serde::{Deserialize, Serialize};

use super::Phase;
use super::worker::Outcome;

/// One line from the worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WorkerMessage {
    /// A Phase has started, `elapsed_ms` after the worker read its request.
    #[serde(rename_all = "camelCase")]
    Phase { phase: Phase, elapsed_ms: u64 },
    /// The item ran. Engine and decode failures are inside the [`Outcome`].
    Done { outcome: Outcome },
    /// The worker couldn't run the item at all (a bad request, say).
    Error { message: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("Bad message from the other side: {0}")]
    Json(#[from] serde_json::Error),
}

/// Writes `msg` as one JSON line and flushes it.
pub fn write_line<T: Serialize>(out: &mut impl Write, msg: &T) -> Result<(), ProtocolError> {
    serde_json::to_writer(&mut *out, msg)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

/// Reads the next JSON line, skipping blank ones. `Ok(None)` at the end of
/// the stream.
pub fn read_line<T: for<'de> Deserialize<'de>>(
    input: &mut impl BufRead,
) -> Result<Option<T>, ProtocolError> {
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if !line.trim().is_empty() {
            return Ok(Some(serde_json::from_str(line.trim())?));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::analysis::engine::AspectResult;
    use crate::analysis::worker::Job;
    use crate::analysis::worker::{AspectSplit, EngineAspects, EngineRun};
    use crate::analysis::{Aspect, AspectValue, RankedLabel};

    fn round_trip<T>(msg: &T) -> T
    where
        T: Serialize + for<'de> Deserialize<'de>,
    {
        let mut buf = Vec::new();
        write_line(&mut buf, msg).unwrap();
        assert_eq!(buf.iter().filter(|&&b| b == b'\n').count(), 1, "one line");
        assert_eq!(buf.last(), Some(&b'\n'));
        let mut input = Cursor::new(buf);
        let back = read_line(&mut input).unwrap().unwrap();
        assert!(read_line::<T>(&mut input).unwrap().is_none());
        back
    }

    #[test]
    fn request_round_trips() {
        let job = Job {
            item_id: 7,
            track_id: "t1".into(),
            path: "E:\\Music\\Ünïcødé\ntrack.flac".into(),
            engines: vec![EngineAspects {
                engine: "oximedia".into(),
                aspects: vec![Aspect::Bpm, Aspect::Key],
            }],
            model_dir: Some("C:\\Program Files\\SyncBox\\models".into()),
        };
        assert_eq!(round_trip(&job), job);
    }

    #[test]
    fn phase_messages_round_trip() {
        for phase in [
            Phase::Decoding,
            Phase::Analysing {
                engine: "oximedia".into(),
                aspects: vec![Aspect::Bpm, Aspect::Key],
            },
        ] {
            let msg = WorkerMessage::Phase {
                phase,
                elapsed_ms: 42,
            };
            assert_eq!(round_trip(&msg), msg);
        }
    }

    #[test]
    fn phase_message_wire_format() {
        let mut buf = Vec::new();
        write_line(
            &mut buf,
            &WorkerMessage::Phase {
                phase: Phase::Analysing {
                    engine: "oximedia".into(),
                    aspects: vec![Aspect::Bpm],
                },
                elapsed_ms: 5,
            },
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "{\"type\":\"phase\",\"phase\":{\"phase\":\"analysing\",\"engine\":\"oximedia\",\"aspects\":[\"bpm\"]},\"elapsedMs\":5}\n"
        );
    }

    #[test]
    fn done_messages_round_trip() {
        let ran = WorkerMessage::Done {
            outcome: Outcome::Ran {
                decode_ms: 10,
                runs: vec![
                    EngineRun {
                        engine: "oximedia".into(),
                        version: "0.2.1+sb1".into(),
                        analyse_ms: 20,
                        result: Ok(vec![
                            AspectResult {
                                aspect: Aspect::Bpm,
                                value: AspectValue::Number(124.5),
                                confidence: Some(0.75),
                            },
                            AspectResult {
                                aspect: Aspect::Key,
                                value: AspectValue::Text("F#m".into()),
                                confidence: None,
                            },
                            AspectResult {
                                aspect: Aspect::Genre,
                                value: AspectValue::Ranked(vec![
                                    RankedLabel {
                                        label: "rock".into(),
                                        confidence: 0.5,
                                    },
                                    RankedLabel {
                                        label: "pop".into(),
                                        confidence: 0.25,
                                    },
                                ]),
                                confidence: Some(0.5),
                            },
                        ]),
                        splits: vec![
                            AspectSplit {
                                aspects: vec![Aspect::Bpm, Aspect::Key, Aspect::Genre],
                                ms: 18,
                            },
                            AspectSplit {
                                aspects: vec![Aspect::Energy],
                                ms: 2,
                            },
                        ],
                    },
                    EngineRun {
                        engine: "other".into(),
                        version: "1".into(),
                        analyse_ms: 1,
                        result: Err("Not enough audio".into()),
                        splits: vec![AspectSplit {
                            aspects: vec![Aspect::Bpm],
                            ms: 1,
                        }],
                    },
                ],
                total_ms: 31,
                audio_sec: Some(2.5),
            },
        };
        assert_eq!(round_trip(&ran), ran);

        let failed = WorkerMessage::Done {
            outcome: Outcome::Failed {
                kind: "decode".into(),
                error: "Could not decode the audio file: bad header".into(),
                decode_ms: Some(3),
                total_ms: 3,
            },
        };
        assert_eq!(round_trip(&failed), failed);
    }

    #[test]
    fn error_message_round_trips() {
        let msg = WorkerMessage::Error {
            message: "Unknown Engine: nope".into(),
        };
        assert_eq!(round_trip(&msg), msg);
    }

    #[test]
    fn several_lines_read_in_order_and_blank_lines_are_skipped() {
        let mut buf = Vec::new();
        let msgs = [
            WorkerMessage::Phase {
                phase: Phase::Decoding,
                elapsed_ms: 0,
            },
            WorkerMessage::Error {
                message: "x".into(),
            },
        ];
        write_line(&mut buf, &msgs[0]).unwrap();
        buf.extend(b"\r\n\n");
        write_line(&mut buf, &msgs[1]).unwrap();
        let mut input = Cursor::new(buf);
        let mut read = Vec::new();
        while let Some(m) = read_line::<WorkerMessage>(&mut input).unwrap() {
            read.push(m);
        }
        assert_eq!(read, msgs);
    }

    #[test]
    fn garbage_is_a_json_error() {
        let err =
            read_line::<WorkerMessage>(&mut Cursor::new(b"thread 'main' panicked\n")).unwrap_err();
        assert!(matches!(err, ProtocolError::Json(_)), "{err:?}");
    }
}
