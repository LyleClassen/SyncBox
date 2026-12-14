//! Analyses audio files in Analysis Worker processes, one after another, and
//! prints each Phase and outcome. Build the app first, since the workers are
//! started from it:
//!
//! ```text
//! cargo build && cargo run --example analyse_file -- [--kill-after <ms>] <path>...
//! ```
//!
//! With `--kill-after`, each worker is killed that long after it starts.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use syncbox_lib::analysis::effnet::model_dir;
use syncbox_lib::analysis::engine::engines;
use syncbox_lib::analysis::queue::WorkerSpawner;
use syncbox_lib::analysis::subprocess::ProcessSpawner;
use syncbox_lib::analysis::worker::{EngineAspects, Job};

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let kill_after = if args.peek().is_some_and(|a| a == "--kill-after") {
        args.next();
        let ms = args
            .next()
            .and_then(|a| a.parse().ok())
            .expect("--kill-after <ms>");
        Some(Duration::from_millis(ms))
    } else {
        None
    };
    let paths: Vec<PathBuf> = args.map(PathBuf::from).collect();
    assert!(
        !paths.is_empty(),
        "usage: analyse_file [--kill-after <ms>] <path>..."
    );

    // target/<profile>/examples/analyse_file.exe → target/<profile>/syncbox.exe
    let exe = std::env::current_exe().unwrap();
    let app = exe
        .parent()
        .and_then(|p| p.parent())
        .unwrap()
        .join(format!("syncbox{}", std::env::consts::EXE_SUFFIX));
    assert!(app.exists(), "build the app first: {}", app.display());
    let spawner = ProcessSpawner::new(app);

    for (i, path) in paths.into_iter().enumerate() {
        println!("== {}", path.display());
        let item_id = i as i64;
        let job = Job {
            item_id,
            track_id: String::new(),
            path,
            engines: engines()
                .iter()
                .map(|e| EngineAspects {
                    engine: e.id().into(),
                    aspects: e.aspects().to_vec(),
                })
                .collect(),
            model_dir: Some(model_dir()),
        };
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        spawner.spawn(
            job,
            Box::new(move |phase| println!("{:>7} ms  {phase:?}", start.elapsed().as_millis())),
            Box::new(move |outcome| tx.send(outcome).unwrap()),
        );
        let outcome = match kill_after {
            Some(after) => match rx.recv_timeout(after) {
                Ok(outcome) => outcome,
                Err(_) => {
                    println!(
                        "{:>7} ms  kill: {}",
                        start.elapsed().as_millis(),
                        spawner.kill(item_id)
                    );
                    rx.recv().unwrap()
                }
            },
            None => rx.recv().unwrap(),
        };
        println!("{:>7} ms  {outcome:#?}", start.elapsed().as_millis());
    }
}
