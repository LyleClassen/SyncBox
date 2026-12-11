//! Runs the `essentia` Engine's pipeline on one file and prints its top
//! Discogs styles and how long each stage took:
//!
//! ```text
//! cargo run --release --example essentia_genre -- <path>
//! ```
//!
//! Use `--release`: a debug build of tract is many times slower.

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use syncbox_lib::analysis::decode::decode_mono;
use syncbox_lib::analysis::effnet::model_dir;
use syncbox_lib::analysis::essentia::top_styles;
use syncbox_lib::analysis::{AspectValue, ranked};

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: essentia_genre <path>");

    let start = Instant::now();
    let (pcm, rate) = decode_mono(path.as_ref(), &AtomicBool::new(false)).expect("decoding");
    let decode = start.elapsed();

    let (styles, t) = top_styles(&pcm, rate, &model_dir()).expect("analysing");
    let Some((AspectValue::Ranked(top), _)) = ranked(styles) else {
        panic!("no styles")
    };
    for l in &top {
        println!("{:<40}  {:.2}", l.label, l.confidence);
    }
    println!();
    println!(
        "audio:     {:.1} s at {rate} Hz, {} patches",
        pcm.len() as f64 / f64::from(rate),
        t.patches
    );
    println!("decode:    {}", ms(decode));
    println!("resample:  {}", ms(t.resample));
    println!("mel:       {}", ms(t.mel));
    println!("inference: {}", ms(t.inference));
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}
