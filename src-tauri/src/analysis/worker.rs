//! Running one Queue Item: decode the Track once, then run each Engine on the
//! same buffer. Runs inside the Analysis Worker process (see
//! [`super::subprocess`]). Touches the filesystem but never the Local DB; the
//! queue writes the [`Outcome`].

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::decode::{DecodeError, decode_mono};
use super::engine::{AspectResult, Engine};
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

/// Decodes `job`'s file and runs every Engine that supports one of the
/// requested Aspects, each asked only for the Aspects it supports. Calls
/// `on_phase` as each Phase starts.
pub fn run_job(
    job: &Job,
    engines: &[&dyn Engine],
    cancel: &AtomicBool,
    on_phase: &mut dyn FnMut(Phase),
) -> Outcome {
    let start = Instant::now();
    on_phase(Phase::Decoding);
    let (pcm, rate) = match decode_mono(&job.path, cancel) {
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
    };
    let decode_ms = ms(start);

    let runs = engines
        .iter()
        .filter_map(|engine| {
            let aspects: Vec<Aspect> = job
                .aspects
                .iter()
                .copied()
                .filter(|a| engine.aspects().contains(a))
                .collect();
            if aspects.is_empty() {
                return None;
            }
            on_phase(Phase::Analysing {
                engine: engine.id().into(),
            });
            let analyse_start = Instant::now();
            let result = engine
                .analyse(&pcm, rate, &aspects)
                .map_err(|e| e.to_string());
            Some(EngineRun {
                engine: engine.id().into(),
                version: engine.version().into(),
                analyse_ms: ms(analyse_start),
                result,
            })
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
            pcm: &[f32],
            _: u32,
            aspects: &[Aspect],
        ) -> Result<Vec<AspectResult>, EngineError> {
            if self.fail {
                return Err(EngineError::Failed("boom".into()));
            }
            Ok(aspects
                .iter()
                .map(|&aspect| AspectResult {
                    aspect,
                    value: AspectValue::Number(pcm.len() as f64),
                    confidence: None,
                })
                .collect())
        }
    }

    fn job(path: PathBuf, aspects: &[Aspect]) -> Job {
        Job {
            item_id: 1,
            track_id: "t1".into(),
            path,
            engines: Vec::new(),
            aspects: aspects.to_vec(),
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
        let analysing = |e: &str| Phase::Analysing { engine: e.into() };
        assert_eq!(phases, [Phase::Decoding, analysing("a"), analysing("b")]);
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
        let outcome = run_job(
            &job("Z:/not/here.mp3".into(), &Aspect::ALL),
            &[],
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert!(
            matches!(&outcome, Outcome::Failed { kind, .. } if kind == "decode"),
            "{outcome:?}"
        );
    }
}
