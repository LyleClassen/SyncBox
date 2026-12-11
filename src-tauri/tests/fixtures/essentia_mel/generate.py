#!/usr/bin/env python3
"""Regenerate the Essentia mel golden fixture.

Builds a short, deterministic, synthetic 16 kHz clip, runs it through
Essentia's `TensorflowInputMusiCNN` front-end with the FrameCutter that
`TensorflowPredictEffnetDiscogs` uses (frameSize 512, hopSize 256, every other
parameter at its default), and writes:

- clip.f32   the clip, raw little-endian float32
- mel.f32    Essentia's log-mel frames, row-major [frames][96], little-endian float32
- meta.json  versions, shapes, the clip recipe and the FrameCutter parameters

Runs under Linux or WSL only (there are no Windows wheels). See README.md.
Run it from this directory: `python generate.py`.
"""

import json
import platform
from pathlib import Path

import numpy as np

import essentia
import essentia.streaming as es

HERE = Path(__file__).resolve().parent

SAMPLE_RATE = 16_000
SECONDS = 3
SAMPLES = SAMPLE_RATE * SECONDS
SEED = 43
TONES_HZ = [110.0, 440.0, 1000.0, 2500.0, 5000.0, 7500.0]
CHIRP_HZ = (200.0, 6000.0)
NOISE_AMPLITUDE = 0.05
PEAK = 0.8
FRAME_SIZE = 512
HOP_SIZE = 256
MEL_BANDS = 96


def make_clip():
    """Sines across the band, a linear chirp and white noise, peak 0.8."""
    rng = np.random.default_rng(SEED)
    t = np.arange(SAMPLES, dtype=np.float64) / SAMPLE_RATE
    x = np.zeros(SAMPLES, dtype=np.float64)
    for i, hz in enumerate(TONES_HZ):
        phase = rng.uniform(0.0, 2.0 * np.pi)
        x += np.sin(2.0 * np.pi * hz * t + phase) / (i + 1) ** 0.5
    f0, f1 = CHIRP_HZ
    x += 0.5 * np.sin(2.0 * np.pi * (f0 * t + (f1 - f0) * t**2 / (2.0 * SECONDS)))
    x += NOISE_AMPLITUDE * rng.standard_normal(SAMPLES) * np.abs(x).max()
    x *= PEAK / np.abs(x).max()
    clip = x.astype(np.float32)
    # FrameCutter's silentFrames="noise" would inject random noise into a
    # silent frame; make sure there is none.
    for start in range(0, SAMPLES, HOP_SIZE):
        assert np.any(clip[start:start + HOP_SIZE] != 0.0), "silent frame"
    return clip


def run_essentia(clip):
    """VectorInput -> FrameCutter(512/256) -> TensorflowInputMusiCNN -> Pool."""
    pool = essentia.Pool()
    source = es.VectorInput(clip)
    cutter = es.FrameCutter(frameSize=FRAME_SIZE, hopSize=HOP_SIZE)
    mel = es.TensorflowInputMusiCNN()
    source.data >> cutter.signal
    cutter.frame >> mel.frame
    mel.bands >> (pool, "mel")
    essentia.run(source)
    params = {p: cutter.paramValue(p) for p in cutter.parameterNames()}
    return np.asarray(pool["mel"], dtype=np.float32), params


def main():
    clip = make_clip()
    mel, cutter_params = run_essentia(clip)
    n_frames = mel.shape[0]
    print("essentia", essentia.__version__)
    print("frames", n_frames, "shape", mel.shape)
    print("min", mel.min(), "max", mel.max(), "mean", mel.mean())
    assert mel.ndim == 2 and mel.shape[1] == MEL_BANDS
    assert n_frames >= 128, "need at least one full patch"
    assert np.all(np.isfinite(mel))

    clip.astype("<f4").tofile(HERE / "clip.f32")
    mel.astype("<f4").tofile(HERE / "mel.f32")
    meta = {
        "essentia": essentia.__version__,
        "python": platform.python_version(),
        "numpy": np.__version__,
        "sample_rate": SAMPLE_RATE,
        "samples": SAMPLES,
        "frames": n_frames,
        "bands": MEL_BANDS,
        "clip": {
            "seed": SEED,
            "seconds": SECONDS,
            "tones_hz": TONES_HZ,
            "chirp_hz": list(CHIRP_HZ),
            "noise_amplitude": NOISE_AMPLITUDE,
            "peak": PEAK,
        },
        "frame_cutter": cutter_params,
    }
    (HERE / "meta.json").write_text(json.dumps(meta, indent=2) + "\n")


if __name__ == "__main__":
    main()
