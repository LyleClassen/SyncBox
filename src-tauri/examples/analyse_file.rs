//! Runs the analysis worker on one audio file and prints what it found:
//! `cargo run --release --example analyse_file -- <path>`.

use std::sync::atomic::AtomicBool;

use syncbox_lib::analysis::Aspect;
use syncbox_lib::analysis::engine::engines;
use syncbox_lib::analysis::worker::{Job, run_job};

fn main() {
    let path = std::env::args().nth(1).expect("usage: analyse_file <path>");
    let job = Job {
        item_id: 0,
        track_id: String::new(),
        path: path.into(),
        aspects: Aspect::ALL.to_vec(),
    };
    println!("{:#?}", run_job(&job, engines(), &AtomicBool::new(false)));
}
