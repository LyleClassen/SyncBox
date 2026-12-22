# Keep Reference Values in their own table

Once a Reference Lookup has matched a Track to a MusicBrainz recording, SyncBox fetches the BPM and key AcousticBrainz publishes for it: the median BPM and the most common key of up to five submissions. These Reference Values look like Analysis Results, one value per Track and Aspect, and could have gone in `sb_analysis_result` under an `acousticbrainz` Engine. We keep them out of it. They were published by others, so they aren't an Engine's output, and the Stats tab and any comparison between Engines would count them if they were stored as one (ADR-0010). They also belong to a Match, not to a Track's audio: they're only right while that Match stands, and a rejected Match's values must not be shown.

So they get their own narrow, untyped table, `sb_reference_value`, shaped like the Analysis Results table (ADR-0004): one row per Track, source and Aspect, with an untyped value (a REAL BPM, a canonical TEXT key), the recording it was published for and how many submissions it came from. A new Aspect or another database adds rows, not columns. Beside it, `sb_reference_fetch` keeps how the last fetch for a Track's recording ended: `found`, `none` (AcousticBrainz publishes nothing for it, which is common since it stopped taking submissions in 2022) or `failed`. Without it, a recording with no values could not be told from one never fetched, and every lookup would ask again.

AcousticBrainz sits behind its own interface, `ValueSource`: a recording id in, values, none or an error out. Only the MusicBrainz recording id is sent. Tests use a fake.

## Consequences

- Both tables have `track_id`, so the Sync prune from ADR-0003 covers them.
- Values are only stored for the recording the Track is matched to now. A new answer with another recording, or none, deletes the old values in the same transaction. Rejecting a Match keeps them, but the table never shows a rejected Match's values.
- Values are fetched in the same run as the Match. A Track matched before, without values, is fetched without asking AcoustID again.
- A failed fetch never fails the Match: it is kept and counted apart. Once AcousticBrainz is down, the rest of the run stops asking it and keeps matching, and the next lookup fetches only the values it missed. The Matches it skipped are counted with the failed fetch, so the message at the end gives the real number. AcousticBrainz failures never count towards the two failures in a row that end a run.
- Each source's fetch is tracked apart in `sb_reference_fetch`, so one being down never refetches what another already gave (ADR-0012).
- AcousticBrainz limits requests with headers; when none are left in its window, SyncBox waits for it to reset, at most 60 seconds.
- AcousticBrainz's data is CC0. Its service no longer changes, so the values a recording has now are the values it will have.
