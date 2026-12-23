# SyncBox

A desktop DJ library tool that brings a Rekordbox collection into its own database, plays it back, and (later) pushes selected changes back. A rewrite of mixxxa with no Python sidecar. This file is the project's glossary: the agreed word for each concept, and the words we've decided not to use. It is not a spec.

## Library

**Rekordbox Library**:
The user's Pioneer Rekordbox collection (`master.db` and its analysis files). The external source of truth SyncBox imports from.
_Avoid_: RB collection, the library (ambiguous with Local DB)

**Local DB**:
SyncBox's own database. Holds a copy of the Rekordbox Library plus everything SyncBox computes that Rekordbox doesn't know about. The UI only ever reads from here, never from the Rekordbox Library directly.
_Avoid_: App DB, cache, mirror

**Sync**:
Bringing the Rekordbox Library into the Local DB. One-way: a Sync never writes to Rekordbox.
_Avoid_: Import, resync, refresh, reimport

**Clear Local DB**:
Emptying the Local DB of everything copied from the Rekordbox Library and everything SyncBox computed, keeping only Settings, then running a Sync. Stops a running Reference Lookup and all analysis first. Never touches the Rekordbox Library. Not the Analysis Queue's Clear, which only removes Queue Items.
_Avoid_: Reset, wipe, Clear (alone)

**Write-back**:
The deliberate, user-confirmed act of pushing selected Local DB changes into the Rekordbox Library. The opposite direction to Sync, and never part of it.
_Avoid_: Sync, export, save

**Track**:
One piece of music in the collection.
_Avoid_: Song, content, item, file

**Playlist**:
A named, ordered list of Tracks taken from the Rekordbox Library. Playlists sit in a tree of folders.
_Avoid_: Crate, list, set

**Cue**:
A user-visible marker at a point in a Track, as stored in the Rekordbox Library. What a DJ actually jumps to.
_Avoid_: Marker, point, bookmark

## Playback

**Beat Grid**:
The positions of a Track's beats, as stored by Rekordbox in its analysis files.
_Avoid_: Grid, beat markers, tempo map

**Waveform**:
SyncBox's drawn picture of a Track's loudness over time, made from Peaks. Not the colour waveform Rekordbox stores in its own analysis files, which SyncBox doesn't use yet.
_Avoid_: Wave, preview, overview (the overview is one view of the Waveform)

**Peaks**:
The reduced loudness values SyncBox computes from a Track's decoded audio and keeps in the Local DB, so its Waveform can be redrawn without decoding again.
_Avoid_: Waveform data, samples, cache

**Unplayable Reason**:
Why a Track can't be loaded: it's a streaming Track, its volume is offline, its file is missing, or it has no path. Each reason gets its own user guidance.
_Avoid_: Error, broken track, missing (that's only one reason)

## Analysis

Analysis never writes to the Rekordbox Library. Its results stay in the Local DB; they can only reach Rekordbox through Write-back.

**Analysis Aspect**:
One thing the user chooses to compute for each Track, such as BPM or key. It names what the user wants, not how it is computed.
_Avoid_: Feature, metric

**Engine**:
One implementation that computes Aspects, usually one crate behind an adapter. It has a stable id, a version (the crate version plus the adapter's own) and the Aspects it supports. The built-in `syncbox` Engine computes what SyncBox can work out itself: the bitrate and the Fingerprint. The `essentia` Engine computes genre as a ranked top five of Discogs' 400 styles, using MTG's Discogs-EffNet model behind Essentia's mel front-end reimplemented in Rust, and BPM, key and energy with its own Rust code. An Engine can be unavailable on a machine, such as `essentia` when its model is missing: it can't be turned on and Analyse skips it. The whole Engine is unavailable then, even BPM, key and energy, which don't use the model. Settings turn each Engine on or off, and each (Engine, Aspect) pair on or off: a pair is computed only when both are on, and turning a pair off keeps its stored Analysis Results.
_Avoid_: Backend, provider, analyser

**Analysis Queue**:
The stored list of Tracks waiting to be analysed, or being analysed now. Its Clear removes Queue Items only; emptying the whole Local DB is Clear Local DB.
_Avoid_: Job list, task queue

**Queue Item**:
One Track's entry in the Analysis Queue: pending (shown as queued), running, done, failed, canceled (by Stop, before it ran) or killed (its Analysis Worker was terminated; nothing is written for it). It records, for each Engine, the Aspects to compute with it. A Reference Lookup puts the items for its Fingerprints first, adding the Fingerprint to a queued item that lacks it; a pending item isn't started while its Track has one running.
_Avoid_: Job, task

**Phase**:
The stage a running Queue Item is in: checking the file, decoding, analysing with an Engine (naming the Aspects it is computing at that moment), or saving. Not the same thing as the phases of a Sync.
_Avoid_: Step, stage

**Analysis Worker**:
The child process that decodes and analyses one Queue Item: the SyncBox executable itself, started with a hidden argument. It reports Phases and its result to SyncBox and never touches the Local DB (ADR-0005).
_Avoid_: Sidecar, job runner

**Parallelism**:
How many Queue Items may run at once. Fixed at 1 for now.
_Avoid_: Concurrency, threads, workers

**Analysis Result**:
One Engine's current value of one Aspect for one Track: a number, a text value, or for genre a ranked list of up to five labels, each with a confidence, highest first. Its confidence is the Engine's confidence in the value, or in the top label for a ranked list, where the Engine gives one. A new run replaces it.
_Avoid_: Analysis, score, output

**Fingerprint**:
A compact summary of how a Track sounds, made from its first two minutes, for recognising the same recording whatever its file format or tags. An Aspect of the `syncbox` Engine, stored with the Track's decoded length and never shown. It uses the Chromaprint standard, so AcoustID can look it up (ADR-0009). Not a hash of the file: two files of one recording get closely matching Fingerprints, not equal ones.
_Avoid_: Hash, checksum, signature, audio ID

**Analysis History**:
An append-only log with one row for each Engine run on a Track (or one row for a run that failed before any Engine ran), holding its timings and outcome. Every row of one run shares a run id, and holds the decoded audio length (none when the run didn't decode). A run's Phase Timings hang off it. Used to compare Engines on speed.
_Avoid_: Log, runs, stats

**Phase Timing**:
How long one Phase of one run took. A run has one for each Phase it completed: checking, decoding, saving, and for analysing one for each Engine and group of Aspects the Engine reports as it goes (or one covering all its Aspects, if it reports none). Kept with the run's Analysis History: Clear keeps it, and it is removed only when a Sync removes the Track, or by Clear Local DB. A killed run has none.
_Avoid_: Duration, stat, metric

**Stats tab**:
The Processing tab's view of how fast each Engine is at each Aspect, worked out from Analysis History and its Phase Timings: per Engine version and Aspect group, per Phase, and per Aspect, fastest first. A group of more than one Aspect is shared, since its time covers them together. Runs from before Phase Timings count by their Engine and decoding times only.
_Avoid_: Metrics, dashboard

## Reference

What SyncBox learns about a Track from public databases. It never changes an Analysis Result or the Rekordbox Library.

**Reference Lookup**:
Finding out online which recording a Track is, from its Fingerprint. Only the user starts one, and it is never part of analysis, which works offline (ADR-0010). For each Track it ends in a match, no match, or a failure. A Track without a Fingerprint is fingerprinted by the Analysis Queue first, in the same run; if its Fingerprint doesn't arrive, it is counted and the next lookup tries again. Its Fingerprint goes ahead of whatever else is queued, but a paused Analysis Queue stays paused, and the lookup says so. A Track that already has an answer for its current Fingerprint is skipped. A failure isn't an answer, so the next lookup tries that Track again. The user can also look selected Tracks up again, whatever their answer: the new answer replaces the old one, but a failure keeps the old one. A Match then fetches its Reference Values in the same run; if they can't be fetched, the Match is kept and the next lookup fetches only the values.
_Avoid_: Search, scan, identify, tagging

**Match**:
The recording a Reference Lookup found for a Track: its title and artist as published, and a score from 0 to 1 for how well the Fingerprint fits. Kept with the Fingerprint that was looked up. The user can reject a Match they know is wrong.
_Avoid_: Hit, result (that's an Analysis Result)

**Reference Value**:
A value of one Aspect, such as BPM, key or genre, that a public database publishes for a Track's matched recording: for AcousticBrainz, the median BPM and the most common key of up to five submissions. Published by others, not the truth, and never an Analysis Result, so it never counts in the Stats tab. The Accuracy tab compares Engines with it, but a disagreement isn't an Engine error. A rejected Match's Reference Values aren't shown. Many recordings have none. For MusicBrainz, the genre is its users' genres for the recording, most votes first, or else for its release group.
_Avoid_: Ground truth, expected value, correct BPM

**Accuracy tab**:
The Processing tab's view of how often each Engine version agrees with the Reference BPM, key and genre, with the Tracks where it doesn't. A BPM is a match within 2% of the Reference Value, half or double when within 2% once halved or doubled, and otherwise different. A key is a match when it is the same key, however it is spelled, related when it is the relative, the parallel or a fifth away in the same mode, and otherwise different. A genre is a match when any of the Engine's top five labels equals any MusicBrainz genre, ignoring case, punctuation and spacing (and `&`, `n` and `and`, so `Drum n Bass` is `drum and bass`; an essentia label is compared by its style, after the `---`), related when they share a broad family from a small mapping kept in the code, not comparable when there is no match and no label on one side is in the mapping, and otherwise different. Not comparable Tracks are counted apart, left out of the Tracks compared and the percentages, and never listed as disagreements. Outcomes are worked out each time the tab is read and never stored. Only matched Tracks count: a Rejected Match never does, and a Track whose value doesn't read as a BPM, key or genre list isn't compared. It also shows how many Tracks were looked up and matched, and how many have a Reference BPM, key and genre.
_Avoid_: Correctness, score, error rate

**Rejected**:
A Match the user said is wrong. It stays shown, marked as rejected, and never counts for or against an Engine. Lookups skip the Track until its Fingerprint changes; looking it up again is the only way to replace a rejected Match. Rejecting a Track that is waiting to be looked up again cancels that, and rejecting never changes an Analysis Result.
_Avoid_: Dismissed, ignored, hidden, deleted

**User Key**:
The user's own AcoustID key, which they paste into Settings. AcoustID needs it for every lookup. Not the application key, which identifies SyncBox and is built in.
_Avoid_: API key (there are two), token, password
