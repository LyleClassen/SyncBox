# SyncBox

A desktop DJ library tool (Tauri + Rust + React) that Syncs a Rekordbox Library into its own Local DB and plays it back. See [CONTEXT.md](CONTEXT.md) for vocabulary and [docs/specs](docs/specs) for specs.

## Building

Requires Rust, [Bun](https://bun.sh) and the [Tauri prerequisites](https://tauri.app/start/prerequisites/).

`rbox` reads Rekordbox's encrypted `master.db` through a bundled SQLCipher, which builds OpenSSL from source. On Windows that needs a full Perl:

```powershell
winget install StrawberryPerl.StrawberryPerl
# Git Bash's Perl comes first on PATH and can't build OpenSSL, so point the build at Strawberry's:
$env:OPENSSL_SRC_PERL = "C:\Strawberry\perl\bin\perl.exe"
```

The first build is slow: OpenSSL and diesel (with 128-column tables, enabled by `rbox`) take several minutes and a lot of RAM. Later builds are cached.

```sh
bun install
bun run tauri dev
```

The first build also downloads MTG's Discogs-EffNet genre model (about 18 MB) from `essentia.upf.edu` into `src-tauri/models/`, which git ignores, and checks it against pinned SHA-256 sums. Without network access, put `discogs-effnet-bsdynamic-1.onnx` and `discogs-effnet-bsdynamic-1.json` in a folder and set `SYNCBOX_MODEL_SRC_DIR` to it.

### AcoustID key (optional)

Reference Lookup needs SyncBox's AcoustID application key at build time. Set `ACOUSTID_CLIENT_KEY`, or put `ACOUSTID_CLIENT_KEY=...` in a `.env` file in the repo root, which git ignores. After creating `.env` for the first time, touch `src-tauri/build.rs` so Cargo notices it. Without a key everything else works, and lookups show as unavailable. Each user also adds their own user key in Settings.

## Testing

```sh
bun run test        # UI unit tests (Camelot, track rows)
cd src-tauri
cargo test --lib
# Dev-only: Sync your real master.db (opened read-only) into a throwaway Local DB
cargo run --example sync_real
# Load the genre model and time it on dummy patches: [n=8] [runs=3]
cargo run --release --example effnet_spike
# Print the essentia Engine's top five genres for one file, with timings
cargo run --release --example essentia_genre -- <path>
```

## Third-party models

SyncBox bundles [Discogs-EffNet](https://essentia.upf.edu/models.html#discogs-effnet) by the Music Technology Group, Universitat Pompeu Fabra (Alonso-Jiménez, Serra and Bogdanov, "Music Representation Learning Based on Editorial Metadata from Discogs", ISMIR 2022). It is licensed for non-commercial use only ([CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/); see [MTG's licence file](https://essentia.upf.edu/models/LICENSE)). It isn't in this repo; the build fetches it. See [ADR-0007](docs/adr/0007-fetch-noncommercial-model-at-build-time.md).

## Third-party services

Reference Lookup identifies recordings with [AcoustID](https://acoustid.org/), which is free for non-commercial use. Its data is licensed under [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/). See [ADR-0010](docs/adr/0010-online-lookups-separate-from-analysis.md).

BPM and key are published values from [AcousticBrainz](https://acousticbrainz.org/), whose data is [CC0](https://creativecommons.org/publicdomain/zero/1.0/). It stopped taking submissions in 2022, so many recordings have none. They are shown next to SyncBox's own Analysis Results, never mixed into them. See [ADR-0011](docs/adr/0011-reference-values-table.md).

Genres come from [MusicBrainz](https://musicbrainz.org/), as voted on by its users: the recording's, or else its release group's. Genres are MusicBrainz supplementary data, licensed under [CC BY-NC-SA 3.0](https://creativecommons.org/licenses/by-nc-sa/3.0/); MusicBrainz asks to be credited. See [ADR-0012](docs/adr/0012-genres-from-musicbrainz.md).
