# AcousticBrainz fixtures

`src/reference/acousticbrainz.rs` reads these with `include_str!` to test how a
response becomes Reference Values. Each is an answer from AcousticBrainz's bulk
low-level endpoint, trimmed by hand to the fields SyncBox reads:

```
GET https://acousticbrainz.org/api/v1/low-level?recording_ids=<mbid>:0;<mbid>:1;…&features=rhythm.bpm;tonal.key_key;tonal.key_scale
```

| File | Contents |
|---|---|
| `several.json` | Five real submissions for recording `96685213-a25c-4678-9a13-abd9ec81cf35`, fetched in December 2026: BPMs a little apart, and F minor in four of them against A minor in one |
| `missing_bpm.json` | Two submissions with a key but no usable BPM (one absent, one 0), the key spelt with a flat |
| `missing_key.json` | Two submissions with a BPM but no usable key (one absent, one unreadable) |
| `empty.json` | The answer for a recording AcousticBrainz has nothing for: it is left out |

`missing_bpm.json` and `missing_key.json` are edited from the shape of
`several.json`. AcousticBrainz's data is CC0.
