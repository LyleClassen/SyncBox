# Research: more detailed genre classification

Status: research notes, December 2026. Not a decision. Becomes an ADR if a route is chosen.

## Question and context

The genre Aspect currently comes from the `oximedia` Engine (`oximedia-mir =0.2.1`, features `tempo`, `key`, `genre`). The user finds the result "not detailed enough". Their collection is mostly electronic (DnB, for example), and they want subgenre detail. They believe Essentia is good. This note asks how to get a more detailed genre Aspect into SyncBox, and what it would cost.

Constraints from the repo:

- SyncBox is "a rewrite of mixxxa with no Python sidecar" (`CONTEXT.md`, first paragraph).
- Audio is decoded and played in Rust (`symphonia`); the webview never decodes audio (`docs/adr/0002-native-rust-playback.md`).
- Every Engine's Analysis Results go in one narrow table keyed by `(track_id, engine, aspect)` with an untyped `value`. Engine-specific extra data (such as a vector) "will need its own table, or a blob Aspect, later" (`docs/adr/0004-single-narrow-analysis-results-table.md`).
- Each Queue Item is analysed in an Analysis Worker: the SyncBox executable itself, started with a hidden argument. It is explicitly "not a sidecar", with "no second binary to ship". The worker caps rayon to one thread so that Parallelism decides how many cores are used (`docs/adr/0005-analyse-in-a-worker-subprocess.md`).
- An Engine has a stable id, a version (crate version plus adapter version) and a list of supported Aspects. `AspectValue` is `Number(f64)` or `Text(String)` (`src-tauri/src/analysis/engine.rs`, `src-tauri/src/analysis/mod.rs`).
- The worker hands the Engine mono PCM at the file's own sample rate (`Input { pcm, sample_rate }`, `src-tauri/src/analysis/engine.rs`). There is no resampler in the tree today (`src-tauri/Cargo.toml`).

## Current state: why oximedia's genre is coarse

Source: `~/.cargo/registry/src/*/oximedia-mir-0.2.1/` (Apache-2.0, `Cargo.toml` line 39).

- `MirAnalyzer` runs `genre::GenreClassifier::classify` when `enable_genre_classification` is set (`src/lib.rs` lines 460–462).
- The classifier is **six hand-weighted rules, not a trained model**. Its own comment says "Simple rule-based classification (in practice, would use ML model)" (`src/genre/classify.rs` line 31). The only labels it can return are `electronic`, `rock`, `classical`, `jazz`, `hip-hop` and `pop` (lines 33–61). For example, electronic is `spectral_centroid * 0.6 + (1 - zero_crossing_rate) * 0.4`.
- The features are a mean spectral centroid and bandwidth, ZCR, mean frame energy and its standard deviation, an autocorrelation tempo, a "beat strength" and `bandwidth / (centroid + 1)` (`src/genre/features.rs` lines 46–92). The STFT uses 2048/512.
- The features are **not normalised**. The spectral centroid is a mean **FFT bin index** (`compute_spectral_centroid`, `features.rs` lines 97–110), so it runs into the hundreds. Energy is a raw sum of squared magnitudes. These raw values feed rules whose other terms lie in 0–1. So "electronic" (centroid × 0.6) or "rock" (energy × 0.5) will tend to win whatever the music is, and the "confidence" is not a probability. The SyncBox adapter clamps it to 0–1 (`src-tauri/src/analysis/oximedia.rs`, `push` closure). This is an inference from reading the code; it has not been measured across a corpus. `src-tauri/examples/genre.rs` prints all six scores and would show it.
- The crate also has a `subgenre` module. Its electronic list is House, Techno, Drum&Bass, Ambient Techno and Synthwave, and it uses "the same feature vector as the top-level classifier but applies genre-specific discriminant weights" (`src/subgenre.rs` lines 1–17). It is the same hand-tuned approach, it is not reachable through `MirAnalyzer`, and it has five electronic labels.
- `oximedia-mir` has an opt-in `onnx` feature with an `ml::MusicTagger` wrapper (`src/ml.rs`). It only runs inference: "The caller is responsible for the feature extraction pipeline". It also pulls in `oximedia-ml` (`Cargo.toml` `onnx` feature). It brings no model and no mel front-end, so it saves little over using `ort` directly.

**Conclusion:** the coarseness is built in. Six labels from untrained rules over unnormalised features. No configuration of this crate will give DnB-level detail.

## Findings

### 1. Essentia's genre models

All facts below come from the model metadata JSON files next to each model on `https://essentia.upf.edu/models/` and from the models page `https://essentia.upf.edu/models.html`, unless another source is cited.

| Model | Labels | Electronic detail | Input | Formats | Size | Reported metric |
|---|---|---|---|---|---|---|
| **Discogs-EffNet** (`discogs-effnet-bsdynamic-1`) | **400 Discogs styles**, multi-label sigmoid, as `Genre---Style` | **106 `Electronic---*` styles** | 16 kHz mono; mel patches `[n, 128, 96]` | `.pb`, SavedModel, **`.onnx` (dynamic batch)** | ONNX 18.0 MB | ROC-AUC 0.954, PR-AUC 0.206 on Discogs-4M (unreleased, in-house) |
| `genre_discogs400` head on EffNet embeddings | the same 400 | the same 106 | 1280-d EffNet embeddings | `.pb` only | 2.1 MB | the same as above |
| **MAEST** (`discogs-maest-{5,10,20,30}s-*`) | the same 400 (sigmoid output) | the same 106 | 16 kHz; 30 s variant: mel `[1, 1876, 96]` | `.pb`, `.onnx` | ONNX ~343–348 MB | mAP 27 (validation) on Discogs20 (in-house) |
| `mtg_jamendo_genre` (head on EffNet) | 87 | includes `drumnbass`, `dubstep`, `deephouse`, `techno`, `trance`, `breakbeat`, `idm`, `minimal`… | EffNet embeddings | `.pb` only | — | test ROC-AUC 0.88, PR-AUC 0.20 |
| `genre_electronic` (MusiCNN/VGG/VGGish) | **5**: ambient, dnb, house, techno, trance | 5 | 16 kHz, MusiCNN input | `.pb`, tfjs | — | 0.95 5-fold accuracy on **250 excerpts** (in-house) |
| `genre_rosamerica` | 8 (cla, dan, hip, jaz, pop, rhy, roc, spe) | "dance" only | MusiCNN | `.pb`, tfjs | — | 0.92 on 400 tracks |
| `genre_dortmund` | 9 (one is `electronic`) | none | MusiCNN | `.pb`, tfjs | — | 0.51 on 1,820 excerpts |
| `genre_tzanetakis` (GTZAN) | 10 (blu, cla, cou, dis, hip, jaz, met, pop, reg, roc) | none | MusiCNN | `.pb`, tfjs | — | 0.83 on 1,000 excerpts |

Sources: `.../feature-extractors/discogs-effnet/discogs-effnet-bsdynamic-1.json` and `.onnx` (size from HTTP `Content-Length` 18,027,718); `.../classification-heads/genre_discogs400/genre_discogs400-discogs-effnet-1.json`; `.../classification-heads/genre_discogs400/genre_discogs400-discogs-maest-30s-pw-1.json`; `.../feature-extractors/maest/discogs-maest-30s-pw-2.json` and `.onnx` (347,686,293 bytes); `.../classification-heads/mtg_jamendo_genre/mtg_jamendo_genre-discogs-effnet-1.json`; `.../classifiers/genre_{electronic,rosamerica,dortmund,tzanetakis}/*-musicnn-msd-2.json`. The directory listings show which formats exist. Papers: Alonso-Jiménez, Serra and Bogdanov, "Music Representation Learning Based on Editorial Metadata from Discogs", ISMIR 2022 (https://repositori.upf.edu/handle/10230/54473). MAEST: http://hdl.handle.net/10230/58023 and https://github.com/palonso/MAEST.

The 106 electronic styles in Discogs-EffNet include: Drum n Bass, Jungle, Halftime, Breakcore, Breakbeat, Breaks, Progressive Breaks, Dubstep, Grime, UK Garage, Speed Garage, Bassline, House, Deep House, Tech House, Progressive House, Acid House, Electro House, Garage House, Tribal House, Techno, Minimal Techno, Dub Techno, Hard Techno, Deep Techno, Schranz, Trance, Psy-Trance, Goa Trance, Progressive Trance, Hard Trance, Tech Trance, Hardstyle, Hardcore, Happy Hardcore, Gabber, Speedcore, IDM, Ambient, Downtempo, Trip Hop, Electro, EBM, Synthwave, Nu-Disco and Juke. These come from the `classes` array in the JSON above.

**Not in the 400:** Liquid Funk, Neurofunk, Jump-Up, Dancefloor DnB and other DnB sub-styles. On DnB the finest level is "Drum n Bass" vs "Jungle" vs "Halftime" (and Breakcore). Verified by searching the 400 `classes`. Whether Discogs' own style list has these at all is unverified.

Points that matter for SyncBox:

- **The EffNet ONNX model already outputs the 400 style probabilities** (`PartitionedCall:0`, `[n, 400]`, Sigmoid) as well as the 1280-d embedding (`PartitionedCall:1`), according to `discogs-effnet-bsdynamic-1.json`. One 18 MB ONNX file is enough; the `genre_discogs400` head is not needed. Whether the backbone's own outputs and the head's outputs are numerically identical is unverified. They report the same metrics.
- Output is per patch (about 2 s of audio, one patch per 62 frames, about 1 s apart; see preprocessing below). A per-Track genre means averaging the activations over patches. That is what Essentia's examples do (unverified as a fixed rule; it is the usual practice).
- The ROC-AUC/PR-AUC figures are over all 400 styles on an unreleased dataset. No per-style accuracy (for example for Drum n Bass) is published in the metadata. Expect long-tail styles to be noisy, because a PR-AUC of 0.21 is low in absolute terms.

#### Licences (verify before any distribution)

- **Models:** "All the models created by the MTG are licensed under CC BY-NC-SA 4.0" and are "also available under a proprietary license on request" (https://essentia.upf.edu/models.html; https://essentia.upf.edu/licensing_information.html). The HF model cards for MAEST say `cc-by-nc-sa-4.0` (https://huggingface.co/mtg-upf/discogs-maest-30s-pw-129e).
- **Discrepancy:** the `LICENSE` file in the models directory (https://essentia.upf.edu/models/LICENSE) is headed "Creative Commons Attribution-NonCommercial-**NoDerivatives** 4.0" and includes the BY-NC-ND legal text. Yet it links to `by-nc-sa/4.0/legalcode` and says "For a commercial use, the models are also available under proprietary license upon request". Under ND, a converted or fine-tuned model could be a "derivative" that may not be shared. **Both readings forbid commercial use.** Ask MTG which licence applies if SyncBox is ever distributed.
- **Essentia library (C++ and Python):** AGPL-3.0 (GitHub `MTG/essentia` licence: `AGPL-3.0`; source headers say "GNU Affero General Public License"). The licensing page says Affero GPLv3 "for non-commercial applications", with a commercial licence from MTG. The MAEST code repo is also AGPL-3.0.
- **NonCommercial** means "not primarily intended for or directed towards commercial advantage or monetary compensation" (CC licence text in the models `LICENSE` file). A personal, free app on the user's own machine is plausibly fine. A paid or commercially distributed SyncBox is not, without a licence from MTG.

### 2. Integration routes from Rust on Windows

#### (a) Run the Essentia ONNX model in-process with `ort` (or `tract` / `candle`)

- **The model exists as ONNX:** `discogs-effnet-bsdynamic-1.onnx` (18 MB), with input `serving_default_melspectrogram`, shape `["n", 128, 96]` (`discogs-effnet-bsdynamic-1.json`). It does **not** take raw audio. Essentia's mel front-end must be reimplemented in Rust.
- **The preprocessing to reimplement**, from Essentia source (`MTG/essentia` master):
  - Resample to **16 kHz mono** (`inference.sample_rate: 16000` in the JSON). SyncBox decodes at the file's own rate, so it needs a resampler, for example `rubato` 5.1.0, MIT OR Apache-2.0 (crates.io). The models page loads audio with `resampleQuality=4`; matching Essentia's resampler exactly is unverified and probably unnecessary.
  - `FrameCutter` with frameSize **512**, hopSize **256** (`src/algorithms/machinelearning/tensorflowpredicteffnetdiscogs.h`, lines 53–54). The default `startFromZero=false` means the first frame is centred on t=0 (zero-padded). The streaming FrameCutter's `silentFrames` default is `"noise"` (`src/algorithms/standard/framecutter.h`, lines 121, 125).
  - `TensorflowInputMusiCNN` (`src/algorithms/spectral/tensorflowinputmusicnn.cpp`, lines 35–66). Its parameters are hard-coded "to make sure they match the values used on training":
    - Windowing: Hann (default), `normalized=false`, `zeroPhase=true` (default). Zero phase does not change the magnitude spectrum (`windowing.h`, lines 41–48).
    - Spectrum: size 512, giving 257 bins.
    - MelBands: 96 bands, 16 kHz, 0 to 8000 Hz, `slaneyMel` warping, `linear` weighting, `unit_tri` normalisation. The default `type=power` means bands of the **power** spectrum (`melbands.h`, lines 52–61).
    - Then `log10(10000 * mel + 1)`. `UnaryOperator` applies `x * scale + shift` with scale 10000, shift 1 (`unaryoperator.cpp`, lines 130–134), then `log10`.
  - Patches of **128 frames** (about 2.05 s), hop **62 frames** (about 1 s), last partial patch discarded by default (`tensorflowpredicteffnetdiscogs.h`, lines 66–69).
  - MAEST uses the same `TensorflowInputMusiCNN` plus an extra shift/scale step, and much longer patches (`tensorflowpredictmaest.cpp`, lines 45–59, 108–129).
- **`ort`** 2.0.0-rc.15 is MIT OR Apache-2.0 and wraps ONNX Runtime 1.31 (crates.io; https://docs.rs/ort). `download-binaries` and `copy-dylibs` are on by default (`docs/content/setup/cargo-features.mdx` in `pykeio/ort`). The crate "provides its own builds of ONNX Runtime" and prefers static linking. `load-dynamic` loads `onnxruntime.dll` at runtime (`docs/content/setup/linking.mdx`). Windows x64 prebuilt availability is shown by a widget on the docs site that I couldn't read: **unverified, but very likely**. It is still a release candidate.
- **`tract-onnx`** 0.23.11 is pure Rust, MIT OR Apache-2.0, and "loads ONNX and NNEF models, optimises them, and runs them anywhere" (https://github.com/sonos/tract). No native DLL. Whether it supports every operator in this TF-to-ONNX converted EfficientNet is **unverified**; test it by loading the model. `candle-onnx` 0.11.1 (MIT OR Apache-2.0) has the same open question.
- Fit with ADR 0005: inference runs inside the existing Analysis Worker, a new Engine with no new process kind. ORT has its own intra-op thread pool, so the worker should set it to one thread, as it already caps rayon. A native ORT abort only kills the worker, which is exactly what ADR 0005 is for.

#### (b) The Essentia C++ library over FFI

- Essentia's install docs: the C++ library "can be compiled and run correctly on Windows". The easiest way is "cross-compilation on Linux using MinGW", and the resulting binaries "are not compatible with Visual Studio". There is no ready-made Visual Studio project (https://essentia.upf.edu/installing.html). Rust on Windows normally targets MSVC.
- Issues about building on Windows and MSVC remain open (for example https://github.com/MTG/essentia/issues/853 and https://github.com/MTG/essentia/issues/1360).
- It would also need TensorFlow C (or Essentia's newer `OnnxPredict`, which exists in `src/algorithms/machinelearning/onnxpredict.cpp`) linked into the same build. It is AGPL-3.0, which would apply to SyncBox as a whole.
- Verdict: high build cost on Windows, AGPL, and it gives nothing over (a) except an exact front-end.

#### (c) Python `essentia-tensorflow` as a subprocess

- PyPI `essentia` and `essentia-tensorflow` 2.1b6.dev1438 (May 2026) ship wheels for **macOS and manylinux only**. **No release has ever shipped a Windows wheel** (0 `win` files across all 23 releases, from the PyPI JSON API). The docs say for Windows: "Python bindings are not supported yet" (https://essentia.upf.edu/installing.html). mixxxa hit the same wall: "Windows wheels exist for librosa/numpy/scipy (unlike essentia)" (`../mixxxa/AGENTS.md`, line 147).
- The only Windows path is WSL. That is a second runtime the user must install, plus a 292 MB Linux wheel for `essentia-tensorflow`.
- It also conflicts with the project's stated aim ("no Python sidecar", `CONTEXT.md`) and with ADR 0005, which defines the Analysis Worker as the SyncBox executable itself, "not a sidecar".
- Verdict: not viable on Windows. It is useful only as a **reference generator**: run Essentia in WSL or Linux once to produce golden mel spectrograms and activations that test the Rust front-end from route (a).

#### (d) Other Rust-native options

- `oximedia-mir`'s `onnx` feature (`ml::MusicTagger`) is an inference wrapper with no model and no front-end (`src/ml.rs`, lines 1–40). It adds a dependency on `oximedia-ml` and offers nothing over `ort` directly.
- Essentia.js (WASM, used by mixxxa for key and BPM in renderer workers, `../mixxxa/apps/mixxxa/src/mainview/analysis/analysisWorker.ts`) runs in the webview. ADR 0002 rules that out, and no TF.js build of Discogs-EffNet is listed (directory listing of `.../feature-extractors/discogs-effnet/`).
- No Rust crate that ships a trained genre or style model was found (not exhaustively searched; unverified).

### 3. Alternatives (brief)

| Model | Electronic detail | Licence | Practicality |
|---|---|---|---|
| **MAEST** (MTG) | the same 400 Discogs styles, reportedly better than EffNet (mAP 27 vs a different metric; not directly comparable) | CC BY-NC-SA 4.0 (HF card); code AGPL-3.0 | ONNX available, but **~345 MB** and a transformer on 30 s patches: slow on CPU (unverified) |
| **PANNs** (AudioSet, 527 classes) | Electronic music, House, Techno, Dubstep, **Drum and bass**, Electronica, EDM, Ambient, Trance (`metadata/class_labels_indices.csv`, lines 239–247) | code MIT (`qiuqiangkong/audioset_tagging_cnn`); weights **CC BY 4.0** (Zenodo 3987831), so commercial use is OK with attribution | PyTorch, so an ONNX export would be needed (not provided; unverified). Coarser than Discogs (9 electronic labels) |
| **CLAP zero-shot** (`laion/larger_clap_music`) | any text label, e.g. "liquid drum and bass", "neurofunk" | Apache-2.0 (HF card); LAION-AI/CLAP repo CC0-1.0 | needs both audio and text encoders in ONNX, plus its own preprocessing. Zero-shot accuracy on fine subgenres is unknown (unverified). The only option that could name Liquid Funk or Neurofunk without training |
| **MusiCNN** | via the Essentia heads above (5 electronic labels at most) | code ISC (`jordipons/musicnn`); MTG-trained weights NC | small, but the taxonomies are coarse |
| **OMAR-RQ** (MTG, 2025) | embeddings, no genre head checked | `cc-by-nc-sa-4.0` (HF), code AGPL-3.0 | not evaluated |

## Comparison of routes

| Route | Detail | Windows | Fits ADRs | Extra shipped size | Licence | Main risk |
|---|---|---|---|---|---|---|
| Keep oximedia | 6 labels | yes | yes | 0 | Apache-2.0 | is the problem |
| **(a) EffNet ONNX + `ort` + Rust mel front-end** | 400 (106 electronic) | yes (ORT prebuilt; Windows unverified) | yes: new Engine in the existing worker | ~18 MB model + ORT DLL (size unverified, likely tens of MB) | model NC (SA or ND, see discrepancy) | front-end fidelity |
| (a') same with `tract` | same | yes, pure Rust | yes | ~18 MB model only | same | operator support unverified |
| (a'') MAEST ONNX | same 400, maybe more accurate | yes | yes | ~345 MB | NC | size and CPU time |
| (b) Essentia C++ FFI | 400 | hard (MinGW, not MSVC) | yes | Essentia + TF/ORT | **AGPL** + NC | build |
| (c) Python essentia-tensorflow | 400 | **no wheels**; WSL only | **no** (sidecar) | ~300 MB + Python | AGPL + NC | not viable |
| PANNs via ONNX | 9 electronic | yes | yes | ~300 MB for CNN14 (unverified) | CC BY 4.0 (commercial OK) | coarse; DIY export |
| CLAP zero-shot | free text | yes | yes | hundreds of MB (unverified) | Apache-2.0 / CC0 | accuracy unknown |

## Recommendation

Add a second Engine, for example id `effnet`, that runs **`discogs-effnet-bsdynamic-1.onnx` in-process with `ort`** inside the existing Analysis Worker. Reimplement Essentia's `TensorflowInputMusiCNN` front-end in Rust (resample to 16 kHz, 512/256 Hann frames, 96 Slaney mel bands of the power spectrum, `log10(1 + 10000·x)`, 128-frame patches with hop 62). Average the 400 sigmoid outputs over patches. This is the same model family Essentia itself uses for its best genre results. It needs no Python and no AGPL code. It fits ADR 0004 and ADR 0005 unchanged, keeping oximedia's genre alongside for comparison as ADR 0004 intends. It adds about 18 MB of model plus the ONNX Runtime DLL. Store the top style (for example `Electronic---Drum n Bass`) as the genre Aspect with its activation as the confidence. Whether to also keep the top N, or the full 400 vector or the 1280-d embedding, is a separate decision; ADR 0004 says that needs its own table or a blob Aspect.

To get sub-DnB detail (Liquid, Neuro, Jump-Up), which no Essentia taxonomy has, the realistic next step is a **personal classifier on the 1280-d EffNet embedding**. For example, k-nearest-neighbours or logistic regression trained on Tracks the user has already sorted into folders or Playlists. That is a later spec.

Main risks:

1. **Licence.** The models are NonCommercial: CC BY-NC-SA 4.0 per the models page and HF, but the `LICENSE` file says BY-NC-ND. Fine for a personal tool; a blocker for selling or commercially distributing SyncBox without an MTG licence. Do not commit the model file to a public repo without checking the attribution, share-alike and no-derivatives terms. Consider downloading it at first use instead.
2. **Front-end fidelity.** Small differences (mel filter construction, resampler, frame centring, power vs magnitude) shift the activations. Mitigation: a golden test against Essentia's own `TensorflowInputMusiCNN` output, generated once under WSL or Linux with the `essentia` wheel and checked into test fixtures.
3. **Runtime dependency.** `ort` is a release candidate and brings a native ONNX Runtime library (download at build time by default). `tract` would avoid it if it can load the model; try that first, since it costs little to test.
4. **Analysis time per Track.** Not measured. A 3-minute Track is about 11,000 frames, so about 180 patches of 128×96 through an EfficientNet-B0-sized network. Plausibly a few seconds on one CPU thread (**unverified**). Measure it with an `examples/` binary like `src-tauri/examples/genre.rs`, then with Analysis History.
5. **Accuracy on the long tail.** The overall PR-AUC is about 0.21. Expect confusion between neighbouring styles. Show the top 3 with scores rather than trusting the top 1.

## Open questions

- Which licence actually applies to the MTG models (BY-NC-SA or BY-NC-ND)? Will SyncBox ever be distributed commercially? Ask MTG if so.
- Does `tract-onnx` load `discogs-effnet-bsdynamic-1.onnx`? What opset does the model use? (Unverified; the model was not downloaded or inspected.)
- Are the EffNet backbone's 400 outputs the same as the `genre_discogs400` head's? (Unverified.)
- How should several styles be stored: only the top 1 as the genre Aspect, a new "Style" Aspect, or a blob of all 400 (ADR 0004)?
- How much time and memory per Track on the user's machine, and how big is the bundled `onnxruntime.dll`?
- Is a personal embedding classifier (for Liquid, Neuro and so on) wanted? If so, what is the source of labels: folders, Playlists or manual tags?
