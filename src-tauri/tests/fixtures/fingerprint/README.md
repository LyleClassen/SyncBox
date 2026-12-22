# Fingerprint reference fixture

`tests/fingerprint_golden.rs` checks SyncBox's Fingerprint against the one the
official Chromaprint tool, `fpcalc`, gives for the same clip. AcoustID's
database is built from that tool's algorithm, so a Fingerprint far from it would
not be recognised (ADR-0009).

| File | Contents |
|---|---|
| `generate.ts` | Makes the clip |
| `clip.wav` | 15 s of synthetic music, 22.05 kHz mono 16-bit |
| `fpcalc.json` | `fpcalc` 1.6.2's Fingerprint of the clip, compressed and raw |

The clip is seeded random notes with harmonics, a decay on each beat and a little
noise. It is synthetic, so there is no copyrighted audio.

## Tolerance

At most 1% of the bits may differ. `fpcalc` resamples with FFmpeg and SyncBox with
rubato, so a few bits flip. Measured when the fixture was made: 0.25% on the clip,
and 0.3% to 1.5% on three real Tracks (FLAC, WAV and MP3). Unrelated audio differs
in more than 25%. Don't raise the limit to hide a real difference.

Compression has no tolerance: compressing `raw` must give exactly `fingerprint`.

## Regenerating

From this directory, with `fpcalc` from
<https://github.com/acoustid/chromaprint/releases>:

```sh
bun generate.ts
fpcalc -json clip.wav        # "fingerprint"
fpcalc -json -raw clip.wav   # "raw"
```

`generate.ts` always writes the same bytes.
