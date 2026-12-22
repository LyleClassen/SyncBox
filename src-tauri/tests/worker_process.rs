//! Runs real Analysis Worker processes: the `syncbox` binary that Cargo
//! builds for these tests, started by the real `ProcessSpawner`.

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use syncbox_lib::analysis::effnet::{model_dir, model_missing};
use syncbox_lib::analysis::fingerprint::Fingerprint;
use syncbox_lib::analysis::queue::WorkerSpawner;
use syncbox_lib::analysis::subprocess::{FAULT_ENV, ProcessSpawner};
use syncbox_lib::analysis::worker::{EngineAspects, Job, Outcome};
use syncbox_lib::analysis::{Aspect, AspectValue, Phase};

const TIMEOUT: Duration = Duration::from_secs(60);

/// Two seconds of a 440 Hz tone as a 16-bit mono WAV.
fn tone_wav(name: &str) -> PathBuf {
    long_tone_wav(name, 2)
}

/// `seconds` of a 440 Hz tone as a 16-bit mono WAV.
fn long_tone_wav(name: &str, seconds: u32) -> PathBuf {
    let rate: u32 = 22_050;
    let samples: Vec<i16> = (0..rate * seconds)
        .map(|i| {
            let t = i as f32 / rate as f32;
            ((std::f32::consts::TAU * 440.0 * t).sin() * 8000.0) as i16
        })
        .collect();
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + data_len).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * 2).to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(data_len.to_le_bytes());
    for s in samples {
        b.extend(s.to_le_bytes());
    }
    let dir = std::env::temp_dir().join(format!("syncbox-worker-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, b).unwrap();
    path
}

fn spawner() -> ProcessSpawner {
    ProcessSpawner::new(env!("CARGO_BIN_EXE_syncbox"))
}

fn plan(engine: &str, aspects: &[Aspect]) -> EngineAspects {
    EngineAspects {
        engine: engine.into(),
        aspects: aspects.to_vec(),
    }
}

fn job(item_id: i64, path: PathBuf) -> Job {
    Job {
        item_id,
        track_id: format!("t{item_id}"),
        path,
        engines: vec![plan("oximedia", &Aspect::ALL)],
        model_dir: None,
    }
}

/// Starts `job`; returns the Phases seen so far and the outcome channel.
fn start(spawner: &ProcessSpawner, job: Job) -> (Arc<Mutex<Vec<Phase>>>, mpsc::Receiver<Outcome>) {
    let phases = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::channel();
    spawner.spawn(
        job,
        Box::new({
            let phases = phases.clone();
            move |p| phases.lock().unwrap().push(p)
        }),
        Box::new(move |o| tx.send(o).unwrap()),
    );
    (phases, rx)
}

/// oximedia's Aspects at once, or just `step`.
fn oximedia(step: &[Aspect]) -> Phase {
    Phase::Analysing {
        engine: "oximedia".into(),
        aspects: step.to_vec(),
    }
}

/// The first Analysing Phase: every Aspect oximedia was asked for.
fn analysing() -> Phase {
    use Aspect::*;
    oximedia(&[Bpm, Key, Energy, Loudness, Dynamics, Genre])
}

#[test]
fn a_worker_fingerprints_a_file() {
    let job = Job {
        engines: vec![plan("syncbox", &Aspect::ALL)],
        ..job(20, long_tone_wav("fingerprint.wav", 5))
    };
    let (phases, rx) = start(&spawner(), job);
    let outcome = rx.recv_timeout(TIMEOUT).unwrap();
    let Outcome::Ran { runs, .. } = &outcome else {
        panic!("{outcome:?}")
    };
    let results = runs[0].result.as_ref().unwrap();
    let aspects: Vec<_> = results.iter().map(|r| r.aspect).collect();
    assert_eq!(aspects, [Aspect::Bitrate, Aspect::Fingerprint]);
    let AspectValue::Text(json) = &results[1].value else {
        panic!("{results:?}")
    };
    let stored: Fingerprint = serde_json::from_str(json).unwrap();
    assert!(!stored.fingerprint.is_empty());
    assert!((stored.duration_sec - 5.0).abs() < 0.01, "{stored:?}");
    // Each Aspect is timed on its own, for the Stats tab.
    let splits: Vec<&[Aspect]> = runs[0].splits.iter().map(|s| &s.aspects[..]).collect();
    assert_eq!(splits, [&[Aspect::Bitrate], &[Aspect::Fingerprint]]);
    assert_eq!(phases.lock().unwrap()[0], Phase::Decoding);
}

#[test]
fn a_worker_analyses_a_file_and_exits() {
    let spawner = spawner();
    let (phases, rx) = start(&spawner, job(1, tone_wav("ok.wav")));
    let outcome = rx.recv_timeout(TIMEOUT).unwrap();
    let Outcome::Ran {
        runs, audio_sec, ..
    } = &outcome
    else {
        panic!("{outcome:?}")
    };
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].engine, "oximedia");
    use Aspect::*;
    // One Phase Timing for the shared MIR pass, then one per later step.
    let splits: Vec<&[Aspect]> = runs[0].splits.iter().map(|s| &s.aspects[..]).collect();
    assert_eq!(
        splits,
        [&[Bpm, Key, Genre][..], &[Energy], &[Loudness], &[Dynamics]]
    );
    let audio_sec = audio_sec.expect("the file was decoded");
    assert!((audio_sec - 2.0).abs() < 0.01, "{audio_sec}");
    assert_eq!(
        *phases.lock().unwrap(),
        [
            Phase::Decoding,
            analysing(),
            oximedia(&[Bpm, Key, Genre]),
            oximedia(&[Energy]),
            oximedia(&[Loudness]),
            oximedia(&[Dynamics]),
        ]
    );
    // `done` comes after the process has been waited on: nothing to kill.
    assert!(!spawner.kill(1));
}

#[test]
fn a_job_that_needs_no_audio_has_no_audio_length() {
    let job = Job {
        engines: vec![plan("syncbox", &[Aspect::Bitrate])],
        ..job(3, tone_wav("bitrate.wav"))
    };
    let (_, rx) = start(&spawner(), job);
    let outcome = rx.recv_timeout(TIMEOUT).unwrap();
    let Outcome::Ran {
        runs, audio_sec, ..
    } = &outcome
    else {
        panic!("{outcome:?}")
    };
    assert_eq!(*audio_sec, None);
    let splits: Vec<&[Aspect]> = runs[0].splits.iter().map(|s| &s.aspects[..]).collect();
    assert_eq!(splits, [&[Aspect::Bitrate][..]]);
}

#[test]
fn a_missing_file_is_a_decode_failure() {
    let (_, rx) = start(&spawner(), job(1, "Z:/not/here.mp3".into()));
    let outcome = rx.recv_timeout(TIMEOUT).unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed { kind, .. } if kind == "decode"),
        "{outcome:?}"
    );
}

#[test]
fn a_worker_that_panics_aborts_or_exits_fails_with_a_clear_error() {
    for (fault, expect) in [
        ("panic", "injected worker panic"),
        ("abort", "stopped unexpectedly"),
        ("exit", "exit code: 3"),
    ] {
        let spawner = spawner().with_env(FAULT_ENV, fault);
        let (phases, rx) = start(&spawner, job(1, tone_wav(&format!("{fault}.wav"))));
        let outcome = rx.recv_timeout(TIMEOUT).unwrap();
        let Outcome::Failed { kind, error, .. } = &outcome else {
            panic!("{fault}: {outcome:?}")
        };
        assert_eq!(kind, "worker", "{fault}");
        assert!(
            error.starts_with("The analysis worker stopped unexpectedly") && error.contains(expect),
            "{fault}: {error}"
        );
        assert_eq!(*phases.lock().unwrap(), [Phase::Decoding, analysing()]);

        // This process carries on, and so does the next worker.
        let (_, rx) = start(
            &self::spawner(),
            job(2, tone_wav(&format!("{fault}-next.wav"))),
        );
        let next = rx.recv_timeout(TIMEOUT).unwrap();
        assert!(matches!(next, Outcome::Ran { .. }), "{fault}: {next:?}");
    }
}

#[test]
fn kill_terminates_a_running_worker() {
    let spawner = spawner().with_env(FAULT_ENV, "hang");
    let (phases, rx) = start(&spawner, job(7, tone_wav("hang.wav")));
    // Wait until it's stuck analysing.
    let deadline = std::time::Instant::now() + TIMEOUT;
    while !phases.lock().unwrap().contains(&analysing()) {
        assert!(
            std::time::Instant::now() < deadline,
            "never started analysing"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "it hangs"
    );
    assert!(!spawner.kill(8), "no such item");
    assert!(spawner.kill(7));
    let outcome = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed { kind, .. } if kind == "killed"),
        "{outcome:?}"
    );
    assert!(!spawner.kill(7), "it's gone");
}

#[test]
fn kill_terminates_a_running_essentia_item() {
    let dir = model_dir();
    if let Some(reason) = model_missing(&dir) {
        eprintln!(
            "skipping: Discogs-EffNet model not found at {} ({reason})",
            dir.display()
        );
        return;
    }
    let spawner = spawner();
    let job = Job {
        engines: vec![plan("essentia", &[Aspect::Genre])],
        model_dir: Some(dir),
        ..job(9, long_tone_wav("essentia-kill.wav", 60))
    };
    let (phases, rx) = start(&spawner, job);
    let essentia = Phase::Analysing {
        engine: "essentia".into(),
        aspects: vec![Aspect::Genre],
    };
    let deadline = std::time::Instant::now() + TIMEOUT;
    while !phases.lock().unwrap().contains(&essentia) {
        assert!(
            std::time::Instant::now() < deadline,
            "never started analysing"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(*phases.lock().unwrap(), [Phase::Decoding, essentia]);
    assert!(spawner.kill(9));
    let outcome = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed { kind, .. } if kind == "killed"),
        "{outcome:?}"
    );
}
