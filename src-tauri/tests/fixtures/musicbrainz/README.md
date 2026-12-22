# MusicBrainz fixtures

`src/reference/musicbrainz.rs` reads these with `include_str!` to test how a
response becomes genres. Each is a real answer from the MusicBrainz web
service, fetched in December 2026 with SyncBox's User-Agent and trimmed by hand
to the fields SyncBox reads (id, title, genres, and each release's status, date
and release group):

```
GET https://musicbrainz.org/ws/2/recording/<mbid>?inc=genres+releases+release-groups&fmt=json
GET https://musicbrainz.org/ws/2/release-group/<mbid>?inc=genres&fmt=json
```

| File | Contents |
|---|---|
| `recording_genres.json` | Recording `a7861b79-…` ("Bar a Thym"), with three genres voted on it |
| `recording_no_genres.json` | Recording `0634c6b1-…` ("Overwerked Trs80 Mk2 Edit"), with none, and one official release in release group `5779aa67-4ade-3884-ae87-cedc1e9dcf53` |
| `release_group_genres.json` | That release group ("Computer Games"), with four genres |
| `release_group_no_genres.json` | A release group with no genres |

Genres are MusicBrainz supplementary data, licensed under CC BY-NC-SA 3.0.
