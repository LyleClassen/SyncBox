# Analyse in a worker subprocess so Kill can free CPU

Each running Queue Item is decoded and analysed in an Analysis Worker: a child process started from the SyncBox executable itself, with a hidden `--analysis-worker` argument. The deciding reason is Kill. `oximedia-mir`'s `analyze()` has no cancellation or progress callback, and a Rust thread can't be killed, so with analysis on threads a Kill could only stop queued items while running ones kept burning CPU until they finished. Terminating a process frees its CPU at once. The second reason is containment: the release build has `panic = "abort"`, so a panic in a crate on a thread would take down the whole app, and a native abort would do so in any build. In a child process it fails only that Queue Item.

This is not a sidecar. There is no second binary to ship and no IPC server: the parent writes one request as a line of JSON to the worker's stdin and reads newline-delimited JSON back from its stdout (a message as each Phase starts, then the result or an error). The worker never opens the Local DB; only the parent writes results, so a killed or crashed worker can't leave a partial write. Each worker caps rayon's global pool (which `oximedia-mir` uses) to one thread, so that Parallelism, not rayon, decides how many cores analysis uses.

## Consequences

- Each Queue Item pays for a process start (a few milliseconds) and copies its results through JSON. Both are small next to decoding and analysing a whole Track.
- The decoded audio lives in the worker, so it is freed when the worker exits, rather than by the app's allocator.
- A worker's panic message reaches the parent only through stderr, which the parent keeps the end of for the item's error.
- `main` must check for the worker argument before starting Tauri.
- Tests run real workers from the binary Cargo builds for integration tests. Debug builds read `SYNCBOX_WORKER_FAULT` so tests can make a worker panic, abort, exit or hang.

## Update, 2026-12-23

`oximedia-mir` and its Engine were removed. The decision still holds: Kill still needs a process to terminate, as tract inference has no cancellation either, and containment still matters for `panic = "abort"` and native aborts. The rayon cap was removed with it, as nothing the worker runs uses rayon any more. Each worker analyses on one thread, so Parallelism alone still decides how many cores analysis uses.
