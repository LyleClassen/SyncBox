# Take genres from MusicBrainz, not AcousticBrainz

AcousticBrainz's high-level data includes genre classifiers, so it looked like the place to get a published genre beside the BPM and key it already gives (ADR-0011). We don't use them. They are old models trained on small datasets (GTZAN, Rosamerica, Dortmund) with a handful of broad classes, run once on whatever audio a submitter had, and AcousticBrainz stopped taking submissions in 2022. SyncBox's own Engines already guess genre from the audio, and better. What they can't give is what people say the recording is.

MusicBrainz can: its users vote genres onto recordings and release groups. The matched recording's id is already known, so SyncBox asks MusicBrainz for that recording's genres, most votes first. Few recordings have any, so when it has none SyncBox asks for its release group's: that of the earliest official release, or else the first listed. That takes a second request, since a recording lookup doesn't include its release groups' genres.

Genres are stored as Reference Values with source `musicbrainz` and Aspect `genre`, the value a JSON list of labels and votes. MusicBrainz is a second `ValueSource`, beside AcousticBrainz, and `sb_reference_fetch` tracks each source's fetch apart.

## Consequences

- At most one request a second to MusicBrainz, as its rate limit asks, with a User-Agent of SyncBox's name, version and repository URL and nothing personal. Only the recording or release group id is sent.
- A Track matched before gets its genres on the next lookup, without asking AcoustID again. If MusicBrainz is down, the Match and AcousticBrainz's values are kept and only the genres are fetched next time; MusicBrainz failures never count towards the failures that end a run.
- Votes aren't a confidence, so the "Genre · MusicBrainz" column shows labels without percentages, and sorts by the top label, then its votes.
- MusicBrainz's core data is CC0, but genres come from tags, which are supplementary data under CC BY-NC-SA 3.0. SyncBox credits MusicBrainz in Settings and the README.
- Genres change as people vote, so a recording's genres can go stale; looking it up again refreshes them.
