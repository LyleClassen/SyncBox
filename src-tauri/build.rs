//! Fetches MTG's Discogs-EffNet model into `models/` before Tauri bundles it
//! (ADR-0007), then runs `tauri_build`.
//!
//! The model is CC BY-NC and the repo is public, so it is never committed:
//! `models/` is git-ignored and filled here, checked against pinned SHA-256
//! sums. `tauri_build` checks that every `bundle.resources` path exists, so
//! the fetch must come first.
//!
//! Set `SYNCBOX_MODEL_SRC_DIR` to a folder holding the files to copy them from
//! there instead of downloading (offline machines, mirrors). They are still
//! checksum-verified.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const BASE_URL: &str = "https://essentia.upf.edu/models/feature-extractors/discogs-effnet/";

/// `(file name, SHA-256)`. The ONNX file is 18,027,718 bytes.
const MODEL_FILES: [(&str, &str); 2] = [
    (
        "discogs-effnet-bsdynamic-1.onnx",
        "a280825b334797cf677939db8cd5762c0392aedd0ca6415dbc1cd083f045e43c",
    ),
    (
        "discogs-effnet-bsdynamic-1.json",
        "a2e85b2e7372d5f8e0f35bdd6aeae1139f101087d183d0b2fb60b0ea0f01a0ff",
    ),
];

const SRC_DIR_VAR: &str = "SYNCBOX_MODEL_SRC_DIR";

/// SyncBox's AcoustID application key, for Reference Lookup. Without it the
/// build works, and lookups show as unavailable.
const ACOUSTID_VAR: &str = "ACOUSTID_CLIENT_KEY";

fn main() {
    acoustid_key();
    fetch_model();
    tauri_build::build()
}

/// Passes on the AcoustID key from the environment, or else from the
/// git-ignored `.env` in the repo root. Never prints it as a message.
fn acoustid_key() {
    println!("cargo:rerun-if-env-changed={ACOUSTID_VAR}");
    let env_file = Path::new("../.env");
    // Watching a file that doesn't exist would run this on every build.
    if env_file.exists() {
        println!("cargo:rerun-if-changed=../.env");
    }
    let from_file = || {
        let text = fs::read_to_string(env_file).ok()?;
        text.lines()
            .filter_map(|line| line.split_once('='))
            .find(|(name, _)| name.trim() == ACOUSTID_VAR)
            .map(|(_, value)| value.trim().trim_matches(['"', '\'']).to_owned())
    };
    let key = std::env::var(ACOUSTID_VAR)
        .ok()
        .filter(|k| !k.trim().is_empty())
        .or_else(from_file)
        .unwrap_or_default();
    println!("cargo:rustc-env=SYNCBOX_ACOUSTID_APP_KEY={}", key.trim());
}

fn fetch_model() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let dir = manifest_dir.join("models");
    fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("creating {}: {e}", dir.display()));

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed={SRC_DIR_VAR}");
    let src_dir = std::env::var_os(SRC_DIR_VAR).map(PathBuf::from);

    for (name, expected) in MODEL_FILES {
        println!("cargo:rerun-if-changed=models/{name}");
        let dest = dir.join(name);
        // A stale or partial file heals itself; only a fresh mismatch is fatal.
        if sha256_file(&dest).ok().as_deref() == Some(expected) {
            continue;
        }
        let part = dir.join(format!("{name}.part"));
        let source = match &src_dir {
            Some(src) => {
                let from = src.join(name);
                fs::copy(&from, &part)
                    .unwrap_or_else(|e| panic!("copying {} ({SRC_DIR_VAR}): {e}", from.display()));
                from.display().to_string()
            }
            None => {
                let url = format!("{BASE_URL}{name}");
                download(&url, &part);
                url
            }
        };
        let actual =
            sha256_file(&part).unwrap_or_else(|e| panic!("reading {}: {e}", part.display()));
        if actual != expected {
            let _ = fs::remove_file(&part);
            panic!(
                "{name}: checksum mismatch\n  expected sha256 {expected}\n  got      sha256 {actual}\n  \
                 from {source}\nThe upstream file may have changed; verify it and update the pin in \
                 src-tauri/build.rs."
            );
        }
        // The rename keeps a killed build from leaving a truncated file.
        fs::rename(&part, &dest)
            .unwrap_or_else(|e| panic!("moving {} into place: {e}", part.display()));
    }

    // Lets the lib, its tests and the examples find the model without a bundle.
    println!("cargo:rustc-env=SYNCBOX_DEV_MODEL_DIR={}", dir.display());
}

fn download(url: &str, to: &Path) {
    let fail = |e: &dyn std::fmt::Display| -> ! {
        let _ = fs::remove_file(to);
        panic!(
            "downloading {url}: {e}\nThe first build needs network access to fetch the model \
             (or set {SRC_DIR_VAR} to a folder holding the files)."
        )
    };
    let mut response = ureq::get(url).call().unwrap_or_else(|e| fail(&e));
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .reader();
    let mut file = fs::File::create(to).unwrap_or_else(|e| fail(&e));
    io::copy(&mut reader, &mut file).unwrap_or_else(|e| fail(&e));
    file.flush().unwrap_or_else(|e| fail(&e));
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
