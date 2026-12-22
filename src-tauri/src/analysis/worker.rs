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
    /// Each Engine to run, with the Aspects to run it for.
    pub engines: Vec<EngineAspects>,
    /// The Discogs-EffNet model's folder, resolved by the parent from the
    /// app's install (see [`super::effnet::model_dir`]).
    #[serde(default)]
    pub model_dir: Option<PathBuf>,
}

/// One Engine of a Queue Item and the Aspects to run with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineAspects {
    /// The Engine's id, as in [`super::engine::engine`].
    pub engine: String,
    /// In [`Aspect::ALL`] order.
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
    /// How long each group of Aspects took, in the order the Engine reported
    /// them through `step`: one split covering every Aspect if it never
    /// stepped. A failed Engine keeps the splits it reached.
    #[serde(default)]
    pub splits: Vec<AspectSplit>,
}

/// How long an Engine spent on one group of Aspects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AspectSplit {
    pub aspects: Vec<Aspect>,
    pub ms: u64,
}

/// What running a Queue Item produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Outcome {
    /// The file decoded and each Engine ran (some may have failed).
    Ran {
        decode_ms: u64,
        runs: Vec<EngineRun>,
        total_ms: u64,
        /// The decoded audio's length in seconds; `None` when nothing needed
        /// the audio, so the file wasn't decoded.
        #[serde(default)]
        audio_sec: Option<f64>,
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

/// Runs each of the job's Engines with its own Aspects, in the job's order,
/// on one decode of `job`'s file. `engines` is where the job's Engine ids are
/// looked up; an id not in it is skipped. Each Engine is asked only for the
/// Aspects it supports, and one left with none doesn't run. The file is
/// decoded only if one of the Engines that run needs the audio (`decode_ms`
/// is 0 otherwise, and `audio_sec` is `None`). Calls `on_phase` as each
/// Phase starts.
pub fn run_job(
    job: &Job,
    engines: &[&dyn Engine],
    cancel: &AtomicBool,
    on_phase: &mut dyn FnMut(Phase),
) -> Outcome {
    let start = Instant::now();
    let planned: Vec<(&dyn Engine, Vec<Aspect>)> = job
        .engines
        .iter()
        .filter_map(|ea| {
            let engine = *engines.iter().find(|e| e.id() == ea.engine)?;
            let aspects: Vec<Aspect> = ea
                .aspects
                .iter()
                .copied()
                .filter(|a| engine.aspects().contains(a))
                .collect();
            (!aspects.is_empty()).then_some((engine, aspects))
        })
        .collect();

    let needs_pcm = planned.iter().any(|(e, a)| e.needs_pcm(a));
    let (pcm, rate) = if needs_pcm {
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
    let audio_sec = (needs_pcm && rate > 0).then(|| pcm.len() as f64 / f64::from(rate));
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
            let analyse_start = Instant::now();
            // A Phase Timing per group of Aspects: `last` is the open
            // group, started at `open_start`. The first step relabels it
            // rather than closing it, so the time before the first step
            // goes to the first group the Engine reports.
            let mut open_start = analyse_start;
            let mut stepped = false;
            let mut splits = Vec::new();
            let mut step = |now: &[Aspect]| {
                if now != last.as_slice() {
                    let closed = std::mem::replace(&mut last, now.to_vec());
                    if stepped {
                        splits.push(AspectSplit {
                            aspects: closed,
                            ms: ms(open_start),
                        });
                        open_start = Instant::now();
                    }
                    on_phase(Phase::Analysing {
                        engine: engine.id().into(),
                        aspects: last.clone(),
                    });
                }
                stepped = true;
            };
            let result = engine
                .analyse(input, &aspects, &mut step)
                .map_err(|e| e.to_string());
            splits.push(AspectSplit {
                aspects: last,
                ms: ms(open_start),
            });
            EngineRun {
                engine: engine.id().into(),
                version: engine.version().into(),
                analyse_ms: ms(analyse_start),
                result,
                splits,
            }
        })
        .collect();
    Outcome::Ran {
        decode_ms,
        runs,
        total_ms: ms(start),
        audio_sec,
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
            &job("Z:/not/here.wav".into(), &[Aspect::Bitrate], &[&FileOnly]),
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
            &job(
                path.clone(),
                &[Aspect::Bpm, Aspect::Bitrate],
                &[&FileOnly, &bpm],
            ),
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

    /// A job asking each of `engines` for every one of `aspects`.
    fn job(path: PathBuf, aspects: &[Aspect], engines: &[&dyn Engine]) -> Job {
        planned_job(
            path,
            &engines
                .iter()
                .map(|e| (e.id(), aspects))
                .collect::<Vec<_>>(),
        )
    }

    /// A job asking each Engine for its own Aspects.
    fn planned_job(path: PathBuf, plan: &[(&str, &[Aspect])]) -> Job {
        Job {
            item_id: 1,
            track_id: "t1".into(),
            path,
            engines: plan
                .iter()
                .map(|(engine, aspects)| EngineAspects {
                    engine: (*engine).into(),
                    aspects: aspects.to_vec(),
                })
                .collect(),
            model_dir: None,
        }
    }

    #[test]
    fn each_engine_runs_only_its_own_aspects() {
        let path = write_temp("worker-own-aspects.wav", &wav());
        let a = Fake {
            id: "a",
            aspects: &[Aspect::Bpm, Aspect::Key],
            fail: false,
        };
        let b = Fake {
            id: "b",
            aspects: &[Aspect::Bpm, Aspect::Key],
            fail: false,
        };
        let mut phases = Vec::new();
        let outcome = run_job(
            &planned_job(
                path.clone(),
                &[("a", &[Aspect::Bpm]), ("b", &[Aspect::Key])],
            ),
            &[&a, &b],
            &AtomicBool::new(false),
            &mut |p| phases.push(p),
        );
        let _ = std::fs::remove_file(&path);
        let Outcome::Ran { runs, .. } = outcome else {
            panic!("{outcome:?}")
        };
        let got: Vec<_> = runs
            .iter()
            .map(|r| {
                let results: Vec<Aspect> = r
                    .result
                    .as_ref()
                    .unwrap()
                    .iter()
                    .map(|x| x.aspect)
                    .collect();
                let splits: Vec<Vec<Aspect>> = r.splits.iter().map(|s| s.aspects.clone()).collect();
                (r.engine.as_str(), results, splits)
            })
            .collect();
        assert_eq!(
            got,
            [
                ("a", vec![Aspect::Bpm], vec![vec![Aspect::Bpm]]),
                ("b", vec![Aspect::Key], vec![vec![Aspect::Key]]),
            ]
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
    }

    #[test]
    fn an_engine_not_in_the_lookup_list_is_skipped() {
        let path = write_temp("worker-unknown.wav", &wav());
        let a = Fake {
            id: "a",
            aspects: &[Aspect::Bpm],
            fail: false,
        };
        let outcome = run_job(
            &planned_job(
                path.clone(),
                &[("gone", &[Aspect::Bpm]), ("a", &[Aspect::Bpm])],
            ),
            &[&a],
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let _ = std::fs::remove_file(&path);
        let Outcome::Ran { runs, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].engine, "a");
    }

    /// A job asking an Engine for an Aspect it doesn't support leaves that
    /// Aspect out, and an Engine left with none doesn't run.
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
            &job(path.clone(), &[Aspect::Bpm], &[&bpm_only, &key_only]),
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
            &job(path.clone(), &Aspect::ALL, &[&a, &idle, &b]),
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
            &job(path.clone(), &Aspect::ALL, &[&both]),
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
            &job(path.clone(), &Aspect::ALL, &[&bad]),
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
            &job("Z:/not/here.mp3".into(), &Aspect::ALL, &[&bpm]),
            &[&bpm],
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert!(
            matches!(&outcome, Outcome::Failed { kind, .. } if kind == "decode"),
            "{outcome:?}"
        );
    }

    /// An Engine that reports these steps, in order, then fails or not.
    struct Stepper {
        steps: &'static [&'static [Aspect]],
        fail: bool,
    }

    impl Engine for Stepper {
        fn id(&self) -> &'static str {
            "stepper"
        }
        fn version(&self) -> &'static str {
            "1"
        }
        fn aspects(&self) -> &'static [Aspect] {
            &[Aspect::Bpm, Aspect::Key, Aspect::Energy]
        }
        fn analyse(
            &self,
            _: Input,
            _: &[Aspect],
            step: &mut dyn FnMut(&[Aspect]),
        ) -> Result<Vec<AspectResult>, EngineError> {
            for s in self.steps {
                step(s);
            }
            if self.fail {
                return Err(EngineError::Failed("boom".into()));
            }
            Ok(Vec::new())
        }
    }

    /// The Aspect groups of each Engine's splits, and the audio length.
    fn splits(engines: &[&dyn Engine], aspects: &[Aspect]) -> (Vec<Vec<Vec<Aspect>>>, Option<f64>) {
        // Tests run in parallel: one file each.
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = write_temp(&format!("worker-splits-{n}.wav"), &wav());
        let outcome = run_job(
            &job(path.clone(), aspects, engines),
            engines,
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let _ = std::fs::remove_file(&path);
        let Outcome::Ran {
            runs, audio_sec, ..
        } = outcome
        else {
            panic!("{outcome:?}")
        };
        let groups = runs
            .into_iter()
            .map(|r| r.splits.into_iter().map(|s| s.aspects).collect())
            .collect();
        (groups, audio_sec)
    }

    const BPM_KEY_ENERGY: [Aspect; 3] = [Aspect::Bpm, Aspect::Key, Aspect::Energy];

    #[test]
    fn splits_follow_each_reported_step() {
        let stepper = Stepper {
            steps: &[&[Aspect::Bpm, Aspect::Key], &[Aspect::Energy]],
            fail: false,
        };
        let (groups, audio_sec) = splits(&[&stepper], &BPM_KEY_ENERGY);
        assert_eq!(
            groups,
            [vec![vec![Aspect::Bpm, Aspect::Key], vec![Aspect::Energy]]]
        );
        // `wav()` is 8000 samples at 8 kHz.
        let audio_sec = audio_sec.unwrap();
        assert!((audio_sec - 1.0).abs() < 1e-9, "{audio_sec}");
    }

    #[test]
    fn a_repeated_step_is_one_split() {
        let stepper = Stepper {
            steps: &[&[Aspect::Bpm], &[Aspect::Bpm], &[Aspect::Key]],
            fail: false,
        };
        let (groups, _) = splits(&[&stepper], &BPM_KEY_ENERGY);
        assert_eq!(groups, [vec![vec![Aspect::Bpm], vec![Aspect::Key]]]);
    }

    #[test]
    fn an_engine_that_never_steps_gets_one_split() {
        let outcome = run_job(
            &job("Z:/not/here.wav".into(), &[Aspect::Bitrate], &[&FileOnly]),
            &[&FileOnly],
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let Outcome::Ran { runs, .. } = outcome else {
            panic!("{outcome:?}")
        };
        let groups: Vec<_> = runs[0].splits.iter().map(|s| s.aspects.clone()).collect();
        assert_eq!(groups, [vec![Aspect::Bitrate]]);
    }

    #[test]
    fn a_first_step_naming_every_aspect_is_one_split() {
        // Like essentia, which steps once with the one Aspect it was asked for.
        let stepper = Stepper {
            steps: &[&BPM_KEY_ENERGY],
            fail: false,
        };
        let (groups, _) = splits(&[&stepper], &BPM_KEY_ENERGY);
        assert_eq!(groups, [vec![BPM_KEY_ENERGY.to_vec()]]);

        // A later, different step still closes it.
        let stepper = Stepper {
            steps: &[&BPM_KEY_ENERGY, &[Aspect::Energy]],
            fail: false,
        };
        let (groups, _) = splits(&[&stepper], &BPM_KEY_ENERGY);
        assert_eq!(
            groups,
            [vec![BPM_KEY_ENERGY.to_vec(), vec![Aspect::Energy]]]
        );
    }

    #[test]
    fn a_failed_engine_keeps_its_splits() {
        let stepper = Stepper {
            steps: &[&[Aspect::Bpm], &[Aspect::Key]],
            fail: true,
        };
        let (groups, _) = splits(&[&stepper], &BPM_KEY_ENERGY);
        assert_eq!(groups, [vec![vec![Aspect::Bpm], vec![Aspect::Key]]]);
    }

    #[test]
    fn no_audio_length_without_a_decode() {
        let outcome = run_job(
            &job("Z:/not/here.wav".into(), &[Aspect::Bitrate], &[&FileOnly]),
            &[&FileOnly],
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert!(
            matches!(
                outcome,
                Outcome::Ran {
                    audio_sec: None,
                    ..
                }
            ),
            "{outcome:?}"
        );
    }
}
