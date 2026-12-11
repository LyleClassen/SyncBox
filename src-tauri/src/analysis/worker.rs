//! Running one Queue Item: decode the Track once, then run each Engine on the
//! same buffer. Runs inside the Analysis Worker process (see
//! [`super::subprocess`]). Touches the filesystem but never the Local DB; the
//! queue writes the [`Outcome`].

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::decode::{DecodeError, decode_mono};
use super::engine::{AspectResult, Engine, Input};
use super::{Aspect, Phase};

/// One Queue Item to run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub item_id: i64,
    pub track_id: String,
    pub path: PathBuf,
    /// Engine ids, as in [`super::engine::engine`].
    pub engines: Vec<String>,
    pub aspects: Vec<Aspect>,
    /// The Discogs-EffNet model's folder, resolved by the parent from the
    /// app's install (see [`super::effnet::model_dir`]).
    #[serde(default)]
    pub model_dir: Option<PathBuf>,
}

/// One Engine's part of a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineRun {
    pub engine: String,
    pub version: String,
    pub analyse_ms: u64,
    /// The results, or the Engine's error message.
    pub result: Result<Vec<AspectResult>, String>,
}

/// What running a Queue Item produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Outcome {
    /// The file decoded and each Engine ran (some may have failed).
    Ran {
        decode_ms: u64,
        runs: Vec<EngineRun>,
        total_ms: u64,
    },
    /// Nothing was analysed. `kind` is an Unplayable Reason kind, `decode`,
    /// `worker` or `killed`.
    Failed {
        kind: String,
        error: String,
        decode_ms: Option<u64>,
        total_ms: u64,
    },
}

/// The `kind` of a killed worker's [`Outcome::Failed`].
pub const KILLED_KIND: &str = "killed";

impl Outcome {
    /// Whether the worker was killed rather than finishing.
    pub fn was_killed(&self) -> bool {
        matches!(self, Self::Failed { kind, .. } if kind == KILLED_KIND)
    }
}

fn ms(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

/// Runs every Engine that supports one of the requested Aspects, each asked
/// only for the Aspects it supports, on one decode of `job`'s file. The file
/// is decoded only if one of those Engines needs the audio (`decode_ms` is 0
/// otherwise). Calls `on_phase` as each Phase starts.
pub fn run_job(
    job: &Job,
    engines: &[&dyn Engine],
    cancel: &AtomicBool,
    on_phase: &mut dyn FnMut(Phase),
) -> Outcome {
    let start = Instant::now();
    let planned: Vec<(&dyn Engine, Vec<Aspect>)> = engines
        .iter()
        .filter_map(|&engine| {
            let aspects: Vec<Aspect> = job
                .aspects
                .iter()
                .copied()
                .filter(|a| engine.aspects().contains(a))
                .collect();
            (!aspects.is_empty()).then_some((engine, aspects))
        })
        .collect();

    let (pcm, rate) = if planned.iter().any(|(e, a)| e.needs_pcm(a)) {
        on_phase(Phase::Decoding);
        match decode_mono(&job.path, cancel) {
            Ok(decoded) => decoded,
            Err(e) => {
                return Outcome::Failed {
                    kind: match e {
                        DecodeError::Cancelled => "cancelled",
                        _ => "decode",
                    }
                    .into(),
                    error: e.to_string(),
                    decode_ms: Some(ms(start)),
                    total_ms: ms(start),
                };
            }
        }
    } else {
        (Vec::new(), 0)
    };
    let decode_ms = ms(start);
    let input = Input {
        path: &job.path,
        pcm: &pcm,
        sample_rate: rate,
        model_dir: job.model_dir.as_deref(),
    };

    let runs = planned
        .into_iter()
        .map(|(engine, aspects)| {
            // Every planned Aspect first, then each step the Engine reports,
            // skipping a step that names the same Aspects as the last.
            let mut last = aspects.clone();
            on_phase(Phase::Analysing {
                engine: engine.id().into(),
                aspects: last.clone(),
            });
            let mut step = |now: &[Aspect]| {
                if now != last.as_slice() {
                    last = now.to_vec();
                    on_phase(Phase::Analysing {
                        engine: engine.id().into(),
                        aspects: last.clone(),
                    });
                }
            };
            let analyse_start = Instant::now();
            let result = engine
                .analyse(input, &aspects, &mut step)
                .map_err(|e| e.to_string());
            EngineRun {
                engine: engine.id().into(),
                version: engine.version().into(),
                analyse_ms: ms(analyse_start),
                result,
            }
        })
        .collect();
    Outcome::Ran {
        decode_ms,
        runs,
        total_ms: ms(start),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::AspectValue;
    use crate::analysis::engine::EngineError;
    use crate::playback::test_audio::{wav, write_temp};

    struct Fake {
        id: &'static str,
        aspects: &'static [Aspect],
        fail: bool,
    }

    impl Engine for Fake {
        fn id(&self) -> &'static str {
            self.id
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn aspects(&self) -> &'static [Aspect] {
            self.aspects
        }
        fn analyse(
            &self,
            input: Input,
            aspects: &[Aspect],
            step: &mut dyn FnMut(&[Aspect]),
        ) -> Result<Vec<AspectResult>, EngineError> {
            if self.fail {
                return Err(EngineError::Failed("boom".into()));
            }
            // One step per Aspect.
            for &a in aspects {
                step(&[a]);
            }
            Ok(aspects
                .iter()
                .map(|&aspect| AspectResult {
                    aspect,
                    value: AspectValue::Number(input.pcm.len() as f64),
                    confidence: None,
                })
                .collect())
        }
    }

    /// An Engine that reads only the file, like the bitrate.
    struct FileOnly;

    impl Engine for FileOnly {
        fn id(&self) -> &'static str {
            "file-only"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn aspects(&self) -> &'static [Aspect] {
            &[Aspect::Bitrate]
        }
        fn needs_pcm(&self, _: &[Aspect]) -> bool {
            false
        }
        fn analyse(
            &self,
            input: Input,
            _: &[Aspect],
            _: &mut dyn FnMut(&[Aspect]),
        ) -> Result<Vec<AspectResult>, EngineError> {
            Ok(vec![AspectResult {
                aspect: Aspect::Bitrate,
                value: AspectValue::Text(input.path.display().to_string()),
                confidence: None,
            }])
        }
    }

    #[test]
    fn no_decode_when_no_engine_needs_the_audio() {
        // The path doesn't exist, so a decode would fail the item.
        let mut phases = Vec::new();
        let outcome = run_job(
            &job("Z:/not/here.wav".into(), &[Aspect::Bitrate]),
            &[&FileOnly],
            &AtomicBool::new(false),
            &mut |p| phases.push(p),
        );
        let Outcome::Ran { runs, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(
            phases,
            [Phase::Analysing {
                engine: "file-only".into(),
                aspects: vec![Aspect::Bitrate],
            }]
        );
        assert!(runs[0].result.is_ok());
    }

    #[test]
    fn one_decode_when_any_engine_needs_the_audio() {
        let path = write_temp("worker-mixed.wav", &wav());
        let bpm = Fake {
            id: "bpm",
            aspects: &[Aspect::Bpm],
            fail: false,
        };
        let mut phases = Vec::new();
        let outcome = run_job(
            &job(path.clone(), &[Aspect::Bpm, Aspect::Bitrate]),
            &[&FileOnly, &bpm],
            &AtomicBool::new(false),
            &mut |p| phases.push(p),
        );
        assert_eq!(phases.first(), Some(&Phase::Decoding));
        let Outcome::Ran { runs, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(runs.len(), 2);
        let _ = std::fs::remove_file(&path);
    }

    fn job(path: PathBuf, aspects: &[Aspect]) -> Job {
        Job {
            item_id: 1,
            track_id: "t1".into(),
            path,
            engines: Vec::new(),
            aspects: aspects.to_vec(),
            model_dir: None,
        }
    }

    #[test]
    fn each_engine_gets_only_its_aspects() {
        let path = write_temp("worker-engines.wav", &wav());
        let bpm_only = Fake {
            id: "bpm-only",
            aspects: &[Aspect::Bpm],
            fail: false,
        };
        let key_only = Fake {
            id: "key-only",
            aspects: &[Aspect::Key],
            fail: true,
        };
        let outcome = run_job(
            &job(path.clone(), &[Aspect::Bpm]),
            &[&bpm_only, &key_only],
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let Outcome::Ran { runs, .. } = outcome else {
            panic!("{outcome:?}")
        };
        // key-only supports none of the requested Aspects, so it doesn't run.
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].engine, "bpm-only");
        let results = runs[0].result.as_ref().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].value, AspectValue::Number(8000.0));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reports_decoding_then_each_engine_that_runs() {
        let path = write_temp("worker-phases.wav", &wav());
        let a = Fake {
            id: "a",
            aspects: &[Aspect::Bpm],
            fail: false,
        };
        let idle = Fake {
            id: "idle",
            aspects: &[],
            fail: false,
        };
        let b = Fake {
            id: "b",
            aspects: &[Aspect::Key],
            fail: true,
        };
        let mut phases = Vec::new();
        run_job(
            &job(path.clone(), &Aspect::ALL),
            &[&a, &idle, &b],
            &AtomicBool::new(false),
            &mut |p| phases.push(p),
        );
        let analysing = |e: &str, a: Aspect| Phase::Analysing {
            engine: e.into(),
            aspects: vec![a],
        };
        assert_eq!(
            phases,
            [
                Phase::Decoding,
                analysing("a", Aspect::Bpm),
                analysing("b", Aspect::Key)
            ]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reports_every_planned_aspect_then_each_step() {
        let path = write_temp("worker-steps.wav", &wav());
        let both = Fake {
            id: "both",
            aspects: &[Aspect::Bpm, Aspect::Key],
            fail: false,
        };
        let mut phases = Vec::new();
        run_job(
            &job(path.clone(), &Aspect::ALL),
            &[&both],
            &AtomicBool::new(false),
            &mut |p| phases.push(p),
        );
        let aspects: Vec<_> = phases.iter().filter_map(Phase::aspects).collect();
        assert_eq!(
            aspects,
            [
                &[Aspect::Bpm, Aspect::Key][..],
                &[Aspect::Bpm],
                &[Aspect::Key]
            ]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn engine_errors_are_kept_per_engine() {
        let path = write_temp("worker-fail.wav", &wav());
        let bad = Fake {
            id: "bad",
            aspects: &[Aspect::Key],
            fail: true,
        };
        let Outcome::Ran { runs, .. } = run_job(
            &job(path.clone(), &Aspect::ALL),
            &[&bad],
            &AtomicBool::new(false),
            &mut |_| {},
        ) else {
            panic!()
        };
        assert_eq!(runs[0].result, Err("boom".into()));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn undecodable_file_fails() {
        let bpm = Fake {
            id: "bpm",
            aspects: &[Aspect::Bpm],
            fail: false,
        };
        let outcome = run_job(
            &job("Z:/not/here.mp3".into(), &Aspect::ALL),
            &[&bpm],
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert!(
            matches!(&outcome, Outcome::Failed { kind, .. } if kind == "decode"),
            "{outcome:?}"
        );
    }
}
