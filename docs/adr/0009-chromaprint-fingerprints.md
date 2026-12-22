# Use Chromaprint for Fingerprints

SyncBox stores a Fingerprint for each Track, to identify its recording online and, later, to find duplicates. It uses Chromaprint, computed in-process with `rusty-chromaprint` (pinned `=0.3.0`), a pure-Rust port. The deciding reason is AcoustID: it is the open database that turns a Fingerprint into a MusicBrainz recording, and it accepts only Chromaprint's. Shazam's method was not an option. It is proprietary, and it is made for short, noisy recordings, while Chromaprint is made for whole files and near-identical audio.

To match what AcoustID holds, SyncBox does what the official `fpcalc` tool does by default: Chromaprint's default algorithm (the crate's `preset_test2`) over the first 120 seconds.

The port was checked against `fpcalc` 1.6.2: 0.25% of bits differ on the test fixture, and 0.3% to 1.5% on three real Tracks (FLAC, WAV and MP3), against more than 25% for unrelated audio. A test holds the fixture to 1%.

The alternatives in Rust were `chromaprint-next`, also pure Rust but with a single release, and bindings to the C library, which would add a native build. Shipping `fpcalc` itself would be the kind of sidecar SyncBox avoids.

The Fingerprint is an Aspect of the `syncbox` Engine, so the queue, Settings and Stats tab treat it like any other. Its value is JSON text in the narrow results table (ADR-0004, ADR-0008): the compressed Fingerprint in AcoustID's format, and the whole Track's decoded length, which AcoustID also asks for.

## Consequences

- Analysing with the `syncbox` Engine now decodes the Track, unless only the bitrate is asked for.
- A Fingerprint is a few kilobytes, far more than other results, so the query behind the track table leaves it out.
- Two mixes that share their first two minutes get the same Fingerprint. The stored length helps tell them apart, but duplicate detection may need more.
- The crate's version is part of the Engine version, because a change in its output would make new Fingerprints differ from stored ones.
- Settings stored before this change list only the pairs that were on, so the Fingerprint pair is turned on until Settings that know about it are stored.
