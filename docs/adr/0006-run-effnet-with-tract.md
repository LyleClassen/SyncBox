# Run Discogs-EffNet with tract, on one thread

The Discogs-EffNet genre model (`discogs-effnet-bsdynamic-1.onnx`, see `docs/research/genre-classification.md`) runs in-process with `tract-onnx` (pinned `=0.23.10`), a pure-Rust ONNX runtime. The deciding reason is that it works with nothing native to ship. tract loads the model as it is, optimises it with a symbolic batch (the graph's own `batch_size`, so one plan serves any patch count), and gives `[n, 400]` activations and `[n, 1280]` embeddings. On the dev machine, a release build of `examples/effnet_spike.rs` measured:

```text
model:   …\src-tauri\models\discogs-effnet-bsdynamic-1.onnx
input:   melspectrogram [8, 128, 96]
output:  activations [8, 400]
output:  embeddings [8, 1280]
threads: 1
load:    117.0 ms
run:     min 282.4 ms, mean 298.6 ms over 3 runs (35.3 ms per patch)
```

One patch alone took 32 ms. 180 patches, about a 3-minute Track, took 7.7 s (43 ms per patch). The example's release executable, which links tract and little else, is 17.9 MB, an upper bound on what tract adds to SyncBox.

`ort` was the fallback and was not needed. It is a release candidate, and it brings ONNX Runtime, a native library that would have to be bundled and found by the Analysis Worker. tract was not benchmarked against it. `candle-onnx` was not tried.

Inference is single-threaded. tract's only thread pool is behind its `multithread-mm` feature, which stays off, so a run uses the calling thread. That fits ADR-0005: inference will run inside the Analysis Worker, next to the rayon cap, and Parallelism alone sets how many cores analysis uses.

## Consequences

- No DLL to ship: the model and its labels are the only new files in the bundle (ADR-0007).
- Each worker pays about 120 ms to load and optimise the model, once per Queue Item. That is small next to inference (seconds per Track).
- Model loading belongs in the worker, not the app, so a tract failure only fails that Queue Item.
- The ONNX graph's names are `melspectrogram`, `activations` and `embeddings`. The metadata JSON's `schema` gives the TensorFlow names (`serving_default_melspectrogram`, `PartitionedCall:0/1`), so only its `classes` are read.
- Debug builds of tract are many times slower; time it only in release builds.
- tract's version, like oximedia-mir's, will belong in the Engine version once an Engine uses it.

## Update, 2026-12-23

`oximedia-mir` and the rayon cap are gone, so the mentions of them above are historical. Inference is still single-threaded, and Parallelism alone sets how many cores analysis uses.
