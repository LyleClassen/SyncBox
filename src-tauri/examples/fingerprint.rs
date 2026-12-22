//! Prints a file's Fingerprint and how long decoding and fingerprinting took,
//! as `analyse_file` does for the Engines. Give two files to see how closely
//! they match. Run it in a release build for real timings:
//!
//! `cargo run --release --example fingerprint -- <file> [<file>]`

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use syncbox_lib::analysis::decode::decode_mono;
use syncbox_lib::analysis::fingerprint::{bit_error_rate, compress, raw};

fn main() {
    let raws: Vec<Vec<u32>> = std::env::args()
        .skip(1)
        .map(|file| {
            let start = Instant::now();
            let (pcm, rate) = decode_mono(Path::new(&file), &AtomicBool::new(false)).unwrap();
            let decoded = start.elapsed();
            let start = Instant::now();
            let raw = raw(&pcm, rate).unwrap();
            let text = compress(&raw);
            println!(
                "{:.1} s at {rate} Hz, decoded in {decoded:.0?}, fingerprinted in {:.0?}, {} bytes\n{text}",
                pcm.len() as f64 / f64::from(rate),
                start.elapsed(),
                text.len()
            );
            raw
        })
        .collect();
    if let [a, b] = &raws[..] {
        println!("bit error rate: {:.4}", bit_error_rate(a, b));
    }
}
