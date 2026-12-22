//! The Analysis Worker: a child process that runs one Queue Item (ADR-0005).
//!
//! It is the SyncBox executable started with [`WORKER_ARG`], not a sidecar:
//! `main` sees the argument and calls [`worker_main`] instead of starting the
//! app. The worker never opens the Local DB. It reads one [`Job`] from stdin,
//! reports Phases and the [`Outcome`] on stdout (see [`super::protocol`]),
//! and exits. [`ProcessSpawner`] is the parent's side.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use super::Phase;
use super::engine::{Engine, engine};
use super::protocol::{ProtocolError, WorkerMessage, read_line, write_line};
use super::queue::{DoneFn, PhaseFn, WorkerSpawner};
use super::worker::{Job, Outcome, run_job};

/// The hidden argument that makes the SyncBox executable an Analysis Worker.
pub const WORKER_ARG: &str = "--analysis-worker";

/// rayon threads per worker. `oximedia-mir` uses rayon, and every worker is
/// its own process with its own pool, so without a cap each one would start
/// a thread per core. With one, Parallelism alone decides how many cores
/// analysis uses. tract, which runs the Discogs-EffNet model
/// ([`super::effnet`]), is built without its `multithread-mm` feature, so it
/// runs on the calling thread and needs no cap of its own (ADR-0006).
pub const RAYON_THREADS: usize = 1;

/// The most of a crashed worker's stderr kept in its error message.
const STDERR_TAIL_CHARS: usize = 600;

/// Whether this process was started as an Analysis Worker.
pub fn is_worker() -> bool {
    std::env::args_os().nth(1).is_some_and(|a| a == WORKER_ARG)
}

/// The worker process's `main`. Returns the exit code.
pub fn worker_main() -> i32 {
    // Fails only if the pool was already built, which can't happen this early.
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(RAYON_THREADS)
        .build_global();
    match serve(&mut io::stdin().lock(), &mut io::stdout().lock()) {
        Ok(()) => 0,
        // The parent has gone; there is nobody to tell.
        Err(_) => 1,
    }
}

/// Reads one request from `input`, runs it, and writes Phase messages and
/// the final message to `out`.
pub fn serve(input: &mut impl BufRead, out: &mut impl Write) -> Result<(), ProtocolError> {
    let job: Job = match read_line(input) {
        Ok(Some(job)) => job,
        Ok(None) => return reply_error(out, "No request was sent."),
        Err(e) => return reply_error(out, &format!("Bad request: {e}")),
    };
    let mut engines: Vec<&dyn Engine> = Vec::with_capacity(job.engines.len());
    for ea in &job.engines {
        match engine(&ea.engine) {
            Some(e) => engines.push(e),
            None => return reply_error(out, &format!("Unknown Engine: {}", ea.engine)),
        }
    }
    let start = Instant::now();
    let mut write_error = None;
    let outcome = run_job(&job, &engines, &AtomicBool::new(false), &mut |phase| {
        #[cfg(debug_assertions)]
        let fault_phase = phase.clone();
        if write_error.is_none() {
            let msg = WorkerMessage::Phase {
                phase,
                elapsed_ms: start.elapsed().as_millis() as u64,
            };
            write_error = write_line(out, &msg).err();
        }
        #[cfg(debug_assertions)]
        inject_fault(&fault_phase);
    });
    if let Some(e) = write_error {
        return Err(e);
    }
    write_line(out, &WorkerMessage::Done { outcome })
}

fn reply_error(out: &mut impl Write, message: &str) -> Result<(), ProtocolError> {
    write_line(
        out,
        &WorkerMessage::Error {
            message: message.into(),
        },
    )
}

/// The variable that [`inject_fault`] reads.
pub const FAULT_ENV: &str = "SYNCBOX_WORKER_FAULT";

/// Test hook, in debug builds only: with [`FAULT_ENV`] set to `panic`,
/// `abort`, `exit` or `hang`, the worker misbehaves that way as it starts
/// analysing, so tests can check how the parent copes.
#[cfg(debug_assertions)]
fn inject_fault(phase: &Phase) {
    if !matches!(phase, Phase::Analysing { .. }) {
        return;
    }
    match std::env::var(FAULT_ENV).as_deref() {
        Ok("panic") => panic!("injected worker panic"),
        Ok("abort") => std::process::abort(),
        Ok("exit") => std::process::exit(3),
        Ok("hang") => loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        },
        _ => {}
    }
}

/// An [`Outcome`] for a worker that didn't produce one.
pub fn worker_failed(error: &str) -> Outcome {
    Outcome::Failed {
        kind: "worker".into(),
        error: error.into(),
        decode_ms: None,
        total_ms: 0,
    }
}

/// The [`Outcome`] of a worker that was killed.
pub fn killed() -> Outcome {
    Outcome::Failed {
        kind: super::worker::KILLED_KIND.into(),
        error: "The analysis was killed.".into(),
        decode_ms: None,
        total_ms: 0,
    }
}

struct Running {
    child: Child,
    killed: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs each Queue Item in its own Analysis Worker process.
pub struct ProcessSpawner {
    program: PathBuf,
    env: Vec<(String, String)>,
    running: Arc<Mutex<HashMap<i64, Running>>>,
}

impl ProcessSpawner {
    /// Starts workers from `program`, which must handle [`WORKER_ARG`].
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            env: Vec::new(),
            running: Arc::default(),
        }
    }

    /// Starts workers from the running executable.
    pub fn from_current_exe() -> io::Result<Self> {
        Ok(Self::new(std::env::current_exe()?))
    }

    /// Sets an environment variable for every worker started from now on.
    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.arg(WORKER_ARG)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // A dev build is a console program; don't flash a window.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd
    }
}

impl WorkerSpawner for ProcessSpawner {
    fn spawn(&self, job: Job, mut on_phase: PhaseFn, done: DoneFn) {
        let mut child = match self.command().spawn() {
            Ok(child) => child,
            Err(e) => {
                return done(worker_failed(&format!(
                    "Could not start the analysis worker: {e}"
                )));
            }
        };
        let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            return done(worker_failed("The analysis worker has no stdio."));
        };
        let item_id = job.item_id;
        lock(&self.running).insert(
            item_id,
            Running {
                child,
                killed: false,
            },
        );

        let running = Arc::clone(&self.running);
        let done = Arc::new(Mutex::new(Some(done)));
        let in_thread = Arc::clone(&done);
        let spawned = std::thread::Builder::new()
            .name("syncbox-analysis-worker".into())
            .spawn(move || {
                // Drained on its own thread so a chatty worker can't fill the
                // pipe and block.
                let stderr = std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let _ = stderr.read_to_end(&mut buf);
                    String::from_utf8_lossy(&buf).into_owned()
                });
                let sent = write_line(&mut stdin, &job);
                drop(stdin);
                let mut end = None;
                if sent.is_ok() {
                    let mut reader = BufReader::new(stdout);
                    loop {
                        match read_line::<WorkerMessage>(&mut reader) {
                            Ok(Some(WorkerMessage::Phase { phase, .. })) => on_phase(phase),
                            Ok(Some(msg)) => end = Some(msg),
                            Ok(None) => break,
                            Err(ProtocolError::Json(e)) => {
                                log::warn!("Bad line from analysis worker: {e}");
                            }
                            Err(ProtocolError::Io(_)) => break,
                        }
                    }
                }
                let entry = lock(&running).remove(&item_id);
                let (status, was_killed) = match entry {
                    Some(mut r) => (r.child.wait().ok(), r.killed),
                    None => (None, false),
                };
                let stderr = stderr.join().unwrap_or_default();
                let outcome = if was_killed {
                    killed()
                } else {
                    match end {
                        Some(WorkerMessage::Done { outcome }) => outcome,
                        Some(WorkerMessage::Error { message }) => worker_failed(&message),
                        _ => worker_failed(&crash_message(status, &stderr)),
                    }
                };
                if let Some(done) = lock(&in_thread).take() {
                    done(outcome);
                }
            });
        if let Err(e) = spawned {
            if let Some(mut r) = lock(&self.running).remove(&item_id) {
                let _ = r.child.kill();
                let _ = r.child.wait();
            }
            if let Some(done) = lock(&done).take() {
                done(worker_failed(&format!(
                    "Could not start the analysis worker: {e}"
                )));
            }
        }
    }

    fn kill(&self, item_id: i64) -> bool {
        match lock(&self.running).get_mut(&item_id) {
            Some(r) => {
                r.killed = true;
                if let Err(e) = r.child.kill() {
                    log::warn!("Could not kill the analysis worker: {e}");
                }
                true
            }
            None => false,
        }
    }
}

/// Why a worker ended without a final message, for the Queue Item's error.
fn crash_message(status: Option<std::process::ExitStatus>, stderr: &str) -> String {
    let mut msg = match status {
        Some(s) => format!("The analysis worker stopped unexpectedly ({s})."),
        None => "The analysis worker stopped unexpectedly.".into(),
    };
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        let skip = stderr.chars().count().saturating_sub(STDERR_TAIL_CHARS);
        let tail: String = stderr.chars().skip(skip).collect();
        msg.push(' ');
        if skip > 0 {
            msg.push('…');
        }
        msg.push_str(&tail);
    }
    msg
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::analysis::Aspect;
    use crate::analysis::worker::EngineAspects;
    use crate::playback::test_audio::{wav, write_temp};

    fn replies(request: &[u8]) -> Vec<WorkerMessage> {
        let mut out = Vec::new();
        serve(&mut Cursor::new(request), &mut out).unwrap();
        let mut input = Cursor::new(out);
        let mut msgs = Vec::new();
        while let Some(m) = read_line(&mut input).unwrap() {
            msgs.push(m);
        }
        msgs
    }

    fn request(job: &Job) -> Vec<u8> {
        let mut buf = Vec::new();
        write_line(&mut buf, job).unwrap();
        buf
    }

    fn job(path: PathBuf, engines: &[&str]) -> Job {
        Job {
            item_id: 1,
            track_id: "t1".into(),
            path,
            engines: engines
                .iter()
                .map(|e| EngineAspects {
                    engine: (*e).into(),
                    aspects: Aspect::ALL.to_vec(),
                })
                .collect(),
            model_dir: None,
        }
    }

    #[test]
    fn serves_phases_then_the_outcome() {
        let path = write_temp("subprocess-serve.wav", &wav());
        let msgs = replies(&request(&job(path.clone(), &["oximedia"])));
        let phases: Vec<&Phase> = msgs
            .iter()
            .filter_map(|m| match m {
                WorkerMessage::Phase { phase, .. } => Some(phase),
                _ => None,
            })
            .collect();
        assert_eq!(phases[0], &Phase::Decoding);
        assert!(
            phases[1..].iter().all(|p| p.engine() == Some("oximedia")),
            "{phases:?}"
        );
        assert_eq!(phases[1].aspects().map(<[_]>::len), Some(6), "{phases:?}");
        let Some(WorkerMessage::Done {
            outcome: Outcome::Ran { runs, .. },
        }) = msgs.last()
        else {
            panic!("{msgs:?}")
        };
        assert_eq!(runs[0].engine, "oximedia");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_unknown_engine_is_an_error() {
        let msgs = replies(&request(&job("x.wav".into(), &["nope"])));
        assert_eq!(
            msgs,
            [WorkerMessage::Error {
                message: "Unknown Engine: nope".into()
            }]
        );
    }

    #[test]
    fn a_bad_or_missing_request_is_an_error() {
        for (input, start) in [
            (&b"not json\n"[..], "Bad request: "),
            (&b""[..], "No request was sent."),
        ] {
            let msgs = replies(input);
            let [WorkerMessage::Error { message }] = msgs.as_slice() else {
                panic!("{msgs:?}")
            };
            assert!(message.starts_with(start), "{message}");
        }
    }

    #[test]
    fn a_crash_message_keeps_the_end_of_stderr() {
        let long = format!("{}thread 'main' panicked: boom", "x".repeat(2000));
        let msg = crash_message(None, &long);
        assert!(msg.starts_with("The analysis worker stopped unexpectedly."));
        assert!(msg.ends_with("panicked: boom"), "{msg}");
        assert!(msg.chars().count() < STDERR_TAIL_CHARS + 60);
        assert_eq!(
            crash_message(None, "  \n"),
            "The analysis worker stopped unexpectedly."
        );
    }

    #[test]
    fn a_missing_program_fails_the_item() {
        let spawner = ProcessSpawner::new("Z:/not/a/syncbox.exe");
        let (tx, rx) = std::sync::mpsc::channel();
        spawner.spawn(
            job("x.wav".into(), &["oximedia"]),
            Box::new(|_| {}),
            Box::new(move |o| tx.send(o).unwrap()),
        );
        let outcome = rx.recv().unwrap();
        assert!(
            matches!(&outcome, Outcome::Failed { kind, error, .. }
                if kind == "worker" && error.starts_with("Could not start")),
            "{outcome:?}"
        );
        assert!(!spawner.kill(1));
    }
}
