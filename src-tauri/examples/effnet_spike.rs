//! Loads the Discogs-EffNet model with tract, runs it on dummy mel patches and
//! prints the output shapes and how long it took (ADR-0006):
//!
//! ```text
//! cargo run --release --example effnet_spike -- [n=8] [runs=3]
//! ```
//!
//! Use `--release`: a debug build of tract is many times slower. The patches
//! are deterministic noise shaped like real input (`log10(1 + 10000·x)`), so
//! the top style means nothing.

use std::time::{Duration, Instant};

use syncbox_lib::analysis::effnet::{
    CLASS_COUNT, EMBEDDING_SIZE, EffnetModel, INPUT_NAME, MEL_BANDS, MODEL_FILE, OUTPUT_NAMES,
    PATCH_FRAMES, model_dir,
};

fn main() {
    let mut args = std::env::args().skip(1);
    let n: usize = args.next().map_or(8, |a| a.parse().expect("n: a number"));
    let runs: usize = args
        .next()
        .map_or(3, |a| a.parse().expect("runs: a number"));
    assert!(n > 0 && runs > 0, "usage: effnet_spike [n=8] [runs=3]");

    let dir = model_dir();
    println!("model:   {}", dir.join(MODEL_FILE).display());

    let start = Instant::now();
    let model = EffnetModel::load(&dir).expect("loading the model");
    let load = start.elapsed();

    // A simple LCG, so there is no `rand` dependency.
    let mut state: u32 = 0x1234_5678;
    let patches: Vec<f32> = (0..n * PATCH_FRAMES * MEL_BANDS)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = (state >> 8) as f32 / (1u32 << 24) as f32 * 1e-3;
            (1.0 + 10_000.0 * x).log10()
        })
        .collect();

    let mut times = Vec::with_capacity(runs);
    let mut out = None;
    for _ in 0..runs {
        let start = Instant::now();
        out = Some(model.run(&patches, n).expect("running the model"));
        times.push(start.elapsed());
    }
    let out = out.unwrap();

    println!("input:   {INPUT_NAME} [{n}, {PATCH_FRAMES}, {MEL_BANDS}]");
    println!("output:  {} {:?}", OUTPUT_NAMES[0], out.activations.shape());
    println!("output:  {} {:?}", OUTPUT_NAMES[1], out.embeddings.shape());
    println!("threads: 1");
    println!("load:    {}", ms(load));
    let min = *times.iter().min().unwrap();
    let mean = times.iter().sum::<Duration>() / runs as u32;
    println!(
        "run:     min {}, mean {} over {runs} runs ({} per patch)",
        ms(min),
        ms(mean),
        ms(min / n as u32)
    );
    let (top, score) = out
        .activations
        .row(0)
        .iter()
        .copied()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    println!("top style of patch 0: {} ({score:.3})", model.labels()[top]);

    assert_eq!(out.activations.shape(), [n, CLASS_COUNT]);
    assert_eq!(out.embeddings.shape(), [n, EMBEDDING_SIZE]);
    assert!(out.activations.iter().all(|a| (0.0..=1.0).contains(a)));
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}
