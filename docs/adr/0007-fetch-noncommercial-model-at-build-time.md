# Fetch the NonCommercial Discogs-EffNet model at build time

The genre model, MTG's `discogs-effnet-bsdynamic-1.onnx` and its metadata JSON (the 400 class labels), is never committed. `src-tauri/build.rs` downloads both from `essentia.upf.edu` into the git-ignored `src-tauri/models/` and checks each against a SHA-256 sum pinned in `build.rs`. Tauri then bundles them as resources, so a release build ships them next to the executable. The deciding reason is the licence. The repo is public, and the MTG models are NonCommercial. The models page and the Hugging Face cards say CC BY-NC-SA 4.0, but the `LICENSE` file in the models directory is headed BY-NC-ND (see "Licences" in `docs/research/genre-classification.md`). Both readings allow sharing the file unmodified, with attribution, for non-commercial use, and both forbid commercial use. Keeping the file out of the repo means the source tree holds only a URL and a hash. SyncBox bundles redistribute the file byte for byte (the pin guarantees that), with no conversion or fine-tuning, so the ND reading's "derivative" question doesn't arise for what we ship.

Rejected: committing the model (it would publish an NC model in a public repo, and Git LFS is still a commit); downloading it at first run (it needs network at runtime, adds a failure the user sees, and makes analysis depend on the network); hashing nothing (an upstream change would silently change every Analysis Result).

## Consequences

- The first build needs network access. Later builds skip the download when the files are there and match. A stale or partial file is fetched again.
- A checksum mismatch on a fresh download fails the build, naming the file and both sums. If MTG replaces the file at the same URL, fresh clones break until someone checks the new file and updates the pin in `build.rs`. That is by design.
- `SYNCBOX_MODEL_SRC_DIR` points the build at a folder holding the files, for offline machines or a mirror. The files are still checksum-verified.
- Attribution must ship with the model. The README credits MTG and links the licence; an in-app credit (for example an About page) is a follow-up.
- Any commercial distribution of SyncBox needs a licence from MTG first. MTG offers one on request.
- `build.rs` also runs for `cargo check` and rust-analyzer, so they need the files too. The skip-if-present check makes that a one-off.
