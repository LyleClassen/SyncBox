# Keep online lookups separate from analysis

A Reference Lookup sends a Track's Fingerprint to AcoustID to find out which recording it is. It could have been an Engine, since it also produces facts about a Track. We keep it out of analysis: it isn't an Engine, an Aspect or a Queue Item, and it runs on a background thread in the main SyncBox process rather than in the Analysis Worker. The deciding reason is that analysis works offline, and should keep doing so (ADR-0007 rejected a first-run download for the same reason). A lookup also differs in kind. It is slow because services limit requests, not because it needs CPU, so Parallelism doesn't apply, and there is nothing to kill. And what it finds was published by someone else, so storing it as an Analysis Result would mix it into the comparison between Engines.

The user starts every lookup. The first one asks them to agree to what is sent: the Fingerprint, the Track's length and public recording ids, never file names, paths or Playlists.

Everything online sits behind one interface, `ReferenceSource`: a Fingerprint and a length in; a match, no match or an error out. Tests use a fake, so none of them needs the network.

## AcoustID's keys

- The **application key** identifies SyncBox. The build reads it from `ACOUSTID_CLIENT_KEY`, or from a git-ignored `.env`, and compiles it in, as AcoustID tells developers to. It is not a secret, but the repo is public, so it isn't committed. Without it the build works and lookups show as unavailable.
- The **user key** belongs to the user, who pastes it into Settings. AcoustID requires one from 1 January 2027, so SyncBox always does. It is stored in the Local DB as plain text and is never sent to the webview or logged.

Both are sent as headers, so they stay out of URLs. AcoustID's own error messages aren't shown, in case one ever repeats a key. The HTTP client logs the raw bytes of a request at trace level, so its logging is limited to warnings.

## Consequences

- Matches have their own table, `sb_reference_match`, with one row per Track. The Sync prune from ADR-0003 covers it.
- A refused key ends the whole run, and no Track is marked as failed for it.
- There is no stored queue of lookups. Each answer is stored as it arrives, and starting again skips the Tracks that have one, so stopping or closing SyncBox loses nothing. A run never starts by itself after a restart, because the user starts every lookup.
- A busy service or a lost connection makes the run wait 5 seconds, then twice as long each time, up to 160. After that the Track is marked as failed. If the next Track fails too, the run ends and leaves the rest as they were. Tracks that failed before go last, so they can't hold up the others.
- An answer, a rejected Match included, is only replaced when the user looks the Track up again or its Fingerprint changes. A failure never replaces an answer, even when looking up again.
- Lookups are only as available as AcoustID, whose free service is for non-commercial use.

## Amendment: fingerprinting first

A lookup used to skip a Track without a Fingerprint, and the user had to analyse it first. Now the lookup asks the Analysis Queue for that Track's `syncbox` Fingerprint and waits for it in the same run, looking up the Tracks that already have one meanwhile. The lookup is still not a Queue Item: it only adds Queue Items for the Fingerprint alone, whatever the Analysis Settings say, and doesn't change them. Analysis still works offline and never starts a lookup.

- A lookup's Fingerprint items go ahead of every other pending item, in the lookup's order; those an earlier start of the same run is already waiting for stay first.
- A Track already queued has the Fingerprint added to its item if it lacks it, keeping the rest of its plan, and the item moves forward. The item is still the user's.
- A Track already running with the Fingerprint is waited for. One running without it gets a follow-up item for the Fingerprint alone, which the lookup created; a pending item isn't claimed while its Track has a running one.
- Stopping the lookup never cancels an item the user queued, even one the Fingerprint was added to.
- A paused Analysis Queue stays paused; the lookup's progress says so while Tracks wait for their Fingerprint, and Pause and Resume tell the lookup at once.
- If a Track's Fingerprint doesn't arrive (its Queue Item failed, or was killed, removed or canceled), it is counted, nothing is stored for it, and the next lookup tries again.
- Stopping the lookup, or a run ending early, cancels the pending Queue Items it created. A running item finishes and keeps its Fingerprint; items the user queued are left alone.
- Clear Local DB drops a run that is waiting.
- After a restart, any items left over are ordinary Queue Items, paused like the rest, and no lookup resumes.
- The two sides never call each other while holding their own lock: the queue tells the lookup only that an item ended, and the lookup reads item statuses from the Local DB.
