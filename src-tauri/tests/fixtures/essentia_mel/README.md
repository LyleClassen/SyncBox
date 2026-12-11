# Essentia mel golden fixture

`tests/essentia_mel_golden.rs` checks the Rust mel front-end (`src/analysis/mel.rs`)
against this fixture: Essentia's own `TensorflowInputMusiCNN` output.

| File | Contents |
|---|---|
| `generate.py` | Makes the clip, runs Essentia, writes the files below |
| `clip.f32` | 3 s of synthetic 16 kHz mono audio, raw little-endian float32 (48 000 samples) |
| `mel.f32` | Essentia's log-mel frames, row-major `[frames][96]`, raw little-endian float32 |
| `meta.json` | Versions, shapes, the clip recipe and the FrameCutter parameters used |

## The clip

Six sines (110, 440, 1000, 2500, 5000 and 7500 Hz, seeded random phases), a
200→6000 Hz linear chirp and low-level white noise, from
`numpy.random.default_rng(43)`, scaled to a 0.8 peak. It puts energy in the
narrow low bands, the mid bands and the top bands near 8 kHz. It has no silent
frame, because FrameCutter's default `silentFrames="noise"` would inject random
noise into one. It is synthetic, so there is no copyrighted audio.

## Essentia's network

`VectorInput → FrameCutter(frameSize=512, hopSize=256) → TensorflowInputMusiCNN → Pool`,
the FrameCutter that `TensorflowPredictEffnetDiscogs` uses, every other parameter
at its default (`startFromZero=false`, `lastFrameToEndOfFile=false`,
`validFrameThresholdRatio=0`). Frames, not patches, are stored: patches are
slices of the frames, and the test checks the first patch from them.

## Tolerance

Per element, `|rust − essentia| ≤ 1e-3 + 1e-3·|essentia|`, in log10 mel units,
and the frame count must match exactly. Both sides use float32 FFTs, so they
drift slightly; a wrong filter edge, power vs. magnitude or a frame offset is
0.1 to several units off. Measured max abs error when the fixture was made:
4.0e-4 (essentia 2.1-beta6-dev). Loosen the tolerance only on evidence of FFT
drift, never to hide a structural difference.

## Regenerating

There are no Windows wheels, so run this under Linux or WSL, from this directory:

```sh
python3 -m venv .venv && .venv/bin/pip install essentia numpy
.venv/bin/python generate.py
```

(`uv venv .venv && uv pip install --python .venv/bin/python essentia numpy` works
where `python3-venv` isn't installed.) The output is deterministic: running it
twice gives byte-identical `clip.f32` and `mel.f32`. Don't commit `.venv`.

If a regenerated fixture fails the test, fix `mel.rs` to match Essentia and bump
the second part of `VERSION` in `src/analysis/essentia.rs`.
