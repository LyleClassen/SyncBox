//! The Local DB: SyncBox's own SQLite database (ADR-0001).
//!
//! Tables are split by who owns the data (ADR-0003):
//! - `rb_*` tables hold only data copied from the Rekordbox Library. A Sync
//!   replaces them wholesale.
//! - `sb_*` tables hold data SyncBox computes (Peaks, Beat Grid…). Each has a
//!   `track_id` column holding the Rekordbox Track id. A Sync never touches
//!   them, except to remove rows whose Track no longer exists in Rekordbox.
//!   New `sb_*` tables are picked up automatically; there is no list to update.
//!   `sb_peaks` holds each Track's Peaks; `sb_beat_grid` holds each Track's
//!   Beat Grid as read from its ANLZ file. `sb_analysis_*` hold the Analysis
//!   Queue, Analysis Results, Analysis History and its Phase Timings
//!   (`sb_analysis_phase_timing`, a child of `sb_analysis_history` by
//!   `run_id`). [`analysis_history_for_stats`] and [`analysis_phase_timings`]
//!   load them whole for the Stats tab (`analysis::stats`).
//!   `sb_reference_match` holds each Track's last Reference Lookup.
//!   `sb_reference_value` holds the Reference Values published for a matched
//!   recording (narrow and untyped like Analysis Results, but never mixed with
//!   them, ADR-0011), and `sb_reference_fetch` how fetching them last ended.
//! - `sb_settings` holds Settings as key/value pairs. It has no `track_id`,
//!   so a Sync leaves it alone.
//!
//! Both rules are applied by name, never from a list ([`copied_tables`],
//! [`local_tables`]). Clear Local DB ([`clear_local_db`]) empties every table
//! either rule picks up, so only `sb_settings` (and SQLite's own
//! `sqlite_sequence`) survive it.

use std::path::Path;

use rusqlite::{Connection, Transaction, params};
use serde::Serialize;

use super::snapshot::{PlaylistKind, Snapshot};
use super::sync::{Phase, Progress};
use crate::analysis::worker::EngineAspects;
use crate::analysis::{Aspect, AspectValue};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS rb_playlist (
    id        TEXT PRIMARY KEY,
    name      TEXT NOT NULL,
    kind      INTEGER NOT NULL,   -- 0 playlist, 1 folder, 4 smart
    parent_id TEXT,               -- NULL for top-level nodes
    seq       INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS rb_playlist_entry (
    playlist_id TEXT NOT NULL,
    track_id    TEXT NOT NULL,
    seq         INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS rb_playlist_entry_playlist ON rb_playlist_entry (playlist_id, seq);
CREATE TABLE IF NOT EXISTS rb_track (
    id         TEXT PRIMARY KEY,
    title      TEXT,
    artist_id  TEXT,
    album_id   TEXT,
    key_id     TEXT,
    bpm        REAL,
    length_sec INTEGER,
    bitrate    INTEGER,
    rating     INTEGER,
    file_path  TEXT,
    anlz_path  TEXT                -- absolute path to the ANLZ .DAT file
);
CREATE TABLE IF NOT EXISTS rb_artist (id TEXT PRIMARY KEY, name TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS rb_album  (id TEXT PRIMARY KEY, name TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS rb_key    (id TEXT PRIMARY KEY, name TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS rb_cue (
    id           TEXT PRIMARY KEY,
    track_id     TEXT NOT NULL,
    position_sec REAL NOT NULL,
    end_sec      REAL,
    kind         INTEGER NOT NULL,  -- 0 memory, 1-8 hot cue A-H
    color        TEXT,
    comment      TEXT
);
CREATE INDEX IF NOT EXISTS rb_cue_track ON rb_cue (track_id);
CREATE TABLE IF NOT EXISTS sb_peaks (
    track_id     TEXT PRIMARY KEY,  -- Rekordbox Track id (ADR-0003)
    peaks        BLOB NOT NULL,     -- i16 little-endian, value × 1000
    duration_sec REAL NOT NULL,     -- decoded length
    version      INTEGER NOT NULL   -- Peaks algorithm version
);
CREATE TABLE IF NOT EXISTS sb_beat_grid (
    track_id   TEXT PRIMARY KEY,  -- Rekordbox Track id (ADR-0003)
    anlz_path  TEXT NOT NULL,     -- the ANLZ file this was read from
    anlz_mtime INTEGER NOT NULL,  -- its modified time, ns since UNIX epoch
    beats      BLOB NOT NULL      -- per beat: u32 LE time_ms + u8 beat number (1-4); empty = no Beat Grid
);
CREATE TABLE IF NOT EXISTS sb_analysis_queue (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id    TEXT NOT NULL,     -- Rekordbox Track id (ADR-0003)
    status      TEXT NOT NULL,     -- pending | running | done | failed | canceled | killed
    position    INTEGER,           -- queue order of pending items; set when queued
    phase       TEXT,              -- while running: decoding | analysing | saving
    phase_engine TEXT,             -- the Engine, while analysing
    phase_aspects TEXT,            -- JSON list of the Aspects it is computing, while analysing
    engines     TEXT,              -- JSON list of Engine ids, from Settings when queued; NULL = every Engine
    aspects     TEXT,              -- JSON list of Aspects, likewise; NULL = every Aspect
    engine_aspects TEXT,           -- JSON [{engine, aspects}], from Settings when queued; NULL = read engines/aspects
    error       TEXT,
    queued_at   INTEGER NOT NULL,  -- ms since UNIX epoch
    started_at  INTEGER,
    finished_at INTEGER
);
CREATE INDEX IF NOT EXISTS sb_analysis_queue_status ON sb_analysis_queue (status, id);
CREATE TABLE IF NOT EXISTS sb_analysis_result (
    track_id       TEXT NOT NULL,  -- Rekordbox Track id (ADR-0003)
    engine         TEXT NOT NULL,
    aspect         TEXT NOT NULL,
    value,                         -- untyped: REAL for bpm, canonical TEXT for key (ADR-0004), JSON TEXT for genre (ADR-0008)
    confidence     REAL,
    engine_version TEXT NOT NULL,
    analysed_at    INTEGER NOT NULL,  -- ms since UNIX epoch
    PRIMARY KEY (track_id, engine, aspect)
);
CREATE TABLE IF NOT EXISTS sb_analysis_history (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id       TEXT NOT NULL,  -- Rekordbox Track id (ADR-0003)
    queue_item_id  INTEGER,
    engine         TEXT,           -- NULL when the run failed before any Engine ran
    engine_version TEXT,
    status         TEXT NOT NULL,  -- done | failed
    error_kind     TEXT,           -- an Unplayable Reason kind, decode, engine or worker
    error          TEXT,
    decode_ms      INTEGER,
    analyse_ms     INTEGER,        -- this Engine only
    total_ms       INTEGER,        -- the whole run
    finished_at    INTEGER NOT NULL,
    run_id         INTEGER,        -- shared by every row of one run: the id of its first row; NULL before run ids
    audio_sec      REAL            -- decoded audio length; NULL when the run didn't decode
);
CREATE TABLE IF NOT EXISTS sb_analysis_phase_timing (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id       TEXT NOT NULL,     -- Rekordbox Track id (ADR-0003)
    run_id         INTEGER NOT NULL,  -- sb_analysis_history.run_id
    phase          TEXT NOT NULL,     -- checking | decoding | analysing | saving
    engine         TEXT,              -- analysing only
    engine_version TEXT,              -- analysing only
    aspects        TEXT,              -- JSON list of Aspects, analysing only
    ms             INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sb_analysis_phase_timing_run ON sb_analysis_phase_timing (run_id);
CREATE TABLE IF NOT EXISTS sb_reference_match (
    track_id     TEXT PRIMARY KEY,  -- Rekordbox Track id (ADR-0003)
    status       TEXT NOT NULL,     -- matched | noMatch | failed | rejected
    acoustid     TEXT,              -- matched or rejected only, down to artist
    score        REAL,              -- 0-1
    recording_id TEXT,              -- MusicBrainz recording
    title        TEXT,
    artist       TEXT,
    error        TEXT,              -- failed only
    fingerprint  TEXT NOT NULL,     -- the Fingerprint that was looked up
    looked_up_at INTEGER NOT NULL   -- ms since UNIX epoch
);
CREATE TABLE IF NOT EXISTS sb_reference_value (
    track_id     TEXT NOT NULL,     -- Rekordbox Track id (ADR-0003)
    source       TEXT NOT NULL,     -- 'acousticbrainz'
    aspect       TEXT NOT NULL,     -- 'bpm' | 'key'
    value,                          -- untyped (ADR-0004): REAL bpm, canonical TEXT key
    recording_id TEXT NOT NULL,     -- the MusicBrainz recording it was published for
    submissions  INTEGER NOT NULL,  -- how many submissions it was worked out from
    fetched_at   INTEGER NOT NULL,  -- ms since UNIX epoch
    PRIMARY KEY (track_id, source, aspect)
);
CREATE TABLE IF NOT EXISTS sb_reference_fetch (
    track_id     TEXT NOT NULL,     -- Rekordbox Track id (ADR-0003)
    source       TEXT NOT NULL,     -- 'acousticbrainz'
    recording_id TEXT NOT NULL,     -- the recording it was fetched for
    status       TEXT NOT NULL,     -- found | none | failed
    error        TEXT,              -- failed only
    fetched_at   INTEGER NOT NULL,  -- ms since UNIX epoch
    PRIMARY KEY (track_id, source)
);
CREATE TABLE IF NOT EXISTS sb_settings (
    key   TEXT PRIMARY KEY,       -- no track_id, so a Sync leaves it alone
    value TEXT NOT NULL           -- JSON
);
"#;

/// Send progress at most this many times per phase.
const PROGRESS_STEPS: usize = 100;

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    init(&conn)?;
    Ok(conn)
}

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA)?;
    migrate(conn)
}

/// Brings a Local DB made by an older SyncBox up to [`SCHEMA`]. `CREATE TABLE
/// IF NOT EXISTS` never adds columns to a table that already exists.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    // Filled in by the next Sync; until then these Tracks show no Beat Grid.
    add_column(conn, "rb_track", "anlz_path", "TEXT")?;
    add_column(conn, "sb_analysis_queue", "phase", "TEXT")?;
    add_column(conn, "sb_analysis_queue", "phase_engine", "TEXT")?;
    add_column(conn, "sb_analysis_queue", "phase_aspects", "TEXT")?;
    add_column(conn, "sb_analysis_queue", "engines", "TEXT")?;
    add_column(conn, "sb_analysis_queue", "aspects", "TEXT")?;
    add_column(conn, "sb_analysis_queue", "position", "INTEGER")?;
    add_column(conn, "sb_analysis_queue", "engine_aspects", "TEXT")?;
    // Older history rows keep NULL: they were saved before run ids.
    add_column(conn, "sb_analysis_history", "run_id", "INTEGER")?;
    add_column(conn, "sb_analysis_history", "audio_sec", "REAL")?;
    // Here rather than in SCHEMA, which runs before `position` is added.
    // The trigger gives an item inserted without a position (by an older
    // SyncBox, or a test) a place at the back.
    conn.execute_batch(
        "UPDATE sb_analysis_queue SET position = id WHERE position IS NULL;
         CREATE INDEX IF NOT EXISTS sb_analysis_queue_order ON sb_analysis_queue (status, position);
         CREATE TRIGGER IF NOT EXISTS sb_analysis_queue_position
         AFTER INSERT ON sb_analysis_queue WHEN NEW.position IS NULL
         BEGIN UPDATE sb_analysis_queue SET position = NEW.id WHERE id = NEW.id; END;",
    )?;
    // After the columns it reads exist.
    super::remove_oximedia::remove_oximedia(conn)?;
    Ok(())
}

/// Adds a nullable column to `table` unless it already has it.
fn add_column(conn: &Connection, table: &str, column: &str, ty: &str) -> rusqlite::Result<()> {
    let has: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
        [table, column],
        |r| r.get(0),
    )?;
    if !has {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {ty}"), [])?;
    }
    Ok(())
}

pub fn is_empty(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM rb_track) AND NOT EXISTS (SELECT 1 FROM rb_playlist)",
        [],
        |r| r.get(0),
    )
}

/// Insert `rows`, reporting progress for `phase` every so often.
fn insert_all<T>(
    tx: &Transaction,
    sql: &str,
    rows: &[T],
    phase: Option<Phase>,
    progress: &mut dyn FnMut(Progress),
    bind: impl Fn(&mut rusqlite::Statement, &T) -> rusqlite::Result<usize>,
) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare(sql)?;
    let total = rows.len();
    let step = (total / PROGRESS_STEPS).max(1);
    for (i, row) in rows.iter().enumerate() {
        if let Some(phase) = phase
            && i % step == 0
        {
            progress(Progress::new(phase, i, total));
        }
        bind(&mut stmt, row)?;
    }
    if let Some(phase) = phase {
        progress(Progress::new(phase, total, total));
    }
    Ok(())
}

/// Replace every Rekordbox-copied table with `snapshot` and prune SyncBox-only
/// rows for Tracks that no longer exist, all in one transaction. On error the
/// transaction rolls back and the Local DB is left as it was.
///
/// Reports the tracks and cues phases.
pub fn replace_library(
    conn: &mut Connection,
    snapshot: &Snapshot,
    progress: &mut dyn FnMut(Progress),
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for table in copied_tables(&tx)? {
        tx.execute(&format!("DELETE FROM \"{table}\""), [])?;
    }

    insert_all(
        &tx,
        "INSERT INTO rb_playlist (id, name, kind, parent_id, seq) VALUES (?1, ?2, ?3, ?4, ?5)",
        &snapshot.playlists,
        None,
        progress,
        |s, p| s.execute(params![p.id, p.name, p.kind.as_i64(), p.parent_id, p.seq]),
    )?;
    insert_all(
        &tx,
        "INSERT INTO rb_playlist_entry (playlist_id, track_id, seq) VALUES (?1, ?2, ?3)",
        &snapshot.entries,
        None,
        progress,
        |s, e| s.execute(params![e.playlist_id, e.track_id, e.seq]),
    )?;
    for (table, rows) in [
        ("rb_artist", &snapshot.artists),
        ("rb_album", &snapshot.albums),
        ("rb_key", &snapshot.keys),
    ] {
        insert_all(
            &tx,
            &format!("INSERT INTO {table} (id, name) VALUES (?1, ?2)"),
            rows,
            None,
            progress,
            |s, n| s.execute(params![n.id, n.name]),
        )?;
    }
    insert_all(
        &tx,
        "INSERT INTO rb_track (id, title, artist_id, album_id, key_id, bpm, length_sec, bitrate, rating, file_path, anlz_path)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        &snapshot.tracks,
        Some(Phase::Tracks),
        progress,
        |s, t| {
            s.execute(params![
                t.id, t.title, t.artist_id, t.album_id, t.key_id, t.bpm, t.length_sec, t.bitrate,
                t.rating, t.file_path, t.anlz_path
            ])
        },
    )?;
    insert_all(
        &tx,
        "INSERT INTO rb_cue (id, track_id, position_sec, end_sec, kind, color, comment)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        &snapshot.cues,
        Some(Phase::Cues),
        progress,
        |s, c| {
            s.execute(params![
                c.id,
                c.track_id,
                c.position_sec,
                c.end_sec,
                c.kind,
                c.color,
                c.comment
            ])
        },
    )?;

    prune_local_rows(&tx)?;
    tx.commit()
}

/// The SyncBox-only tables: every `sb_*` table with a `track_id` column.
pub fn local_tables(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT m.name FROM sqlite_master m
         WHERE m.type = 'table' AND m.name LIKE 'sb\\_%' ESCAPE '\\'
           AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) WHERE name = 'track_id')
         ORDER BY m.name",
    )?;
    stmt.query_map([], |r| r.get(0))?.collect()
}

/// The tables copied from the Rekordbox Library: every `rb_*` table.
pub fn copied_tables(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master
         WHERE type = 'table' AND name LIKE 'rb\\_%' ESCAPE '\\'
         ORDER BY name",
    )?;
    stmt.query_map([], |r| r.get(0))?.collect()
}

/// Clear Local DB: empties every table copied from the Rekordbox Library
/// ([`copied_tables`]) and every table SyncBox computes ([`local_tables`]),
/// in one transaction. Settings are kept; only the stored queue pause is
/// lifted. On error the transaction rolls back and nothing is deleted.
///
/// `sqlite_sequence` matches neither rule, so it is kept: Queue Item ids
/// (`AUTOINCREMENT`) are never reused, so work started before the clear
/// can't report as a new item.
pub fn clear_local_db(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    let mut tables = copied_tables(&tx)?;
    tables.extend(local_tables(&tx)?);
    for table in tables {
        tx.execute(&format!("DELETE FROM \"{table}\""), [])?;
    }
    crate::analysis::settings::set_paused(&tx, false)?;
    tx.commit()
}

/// Gives the space a [`clear_local_db`] freed back to the disk. Must run
/// outside a transaction. A failure is only logged: the Local DB is fine
/// either way, just bigger than it needs to be.
pub fn reclaim_space(conn: &Connection) {
    let reclaimed = conn
        .execute_batch("VACUUM")
        .and_then(|()| conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())));
    if let Err(e) = reclaimed {
        log::warn!("Could not give the cleared Local DB's space back to the disk: {e}");
    }
}

/// Remove SyncBox-only rows whose Track is no longer in the Rekordbox Library.
fn prune_local_rows(tx: &Transaction) -> rusqlite::Result<()> {
    for table in local_tables(tx)? {
        tx.execute(
            &format!("DELETE FROM \"{table}\" WHERE track_id NOT IN (SELECT id FROM rb_track)"),
            [],
        )?;
    }
    Ok(())
}

// ── Reads ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaylistNodeKind {
    Playlist,
    Folder,
    Smart,
}

impl From<PlaylistKind> for PlaylistNodeKind {
    fn from(kind: PlaylistKind) -> Self {
        match kind {
            PlaylistKind::Playlist => Self::Playlist,
            PlaylistKind::Folder => Self::Folder,
            PlaylistKind::Smart => Self::Smart,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistNode {
    pub id: String,
    pub name: String,
    pub kind: PlaylistNodeKind,
    pub children: Vec<PlaylistNode>,
}

/// A Track as the UI shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackRow {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub bpm: Option<f64>,
    /// Rekordbox key name (e.g. `Am`), or empty.
    pub key: String,
    /// Length in seconds.
    pub length: Option<i64>,
    /// Bitrate in kbps.
    pub bitrate: Option<i64>,
    pub rating: Option<i64>,
    pub file_path: Option<String>,
}

pub fn playlist_tree(conn: &Connection) -> rusqlite::Result<Vec<PlaylistNode>> {
    struct Row {
        id: String,
        name: String,
        kind: PlaylistKind,
        parent_id: Option<String>,
    }
    let mut stmt =
        conn.prepare("SELECT id, name, kind, parent_id FROM rb_playlist ORDER BY seq, id")?;
    let rows: Vec<Row> = stmt
        .query_map([], |r| {
            Ok(Row {
                id: r.get(0)?,
                name: r.get(1)?,
                kind: PlaylistKind::from_i64(r.get(2)?),
                parent_id: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;

    fn children(rows: &[Row], parent: Option<&str>) -> Vec<PlaylistNode> {
        rows.iter()
            .filter(|r| r.parent_id.as_deref() == parent)
            .map(|r| PlaylistNode {
                id: r.id.clone(),
                name: r.name.clone(),
                kind: r.kind.into(),
                children: children(rows, Some(&r.id)),
            })
            .collect()
    }
    // Nodes whose parent is missing are shown at the top level rather than lost.
    let ids: std::collections::HashSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    let mut tree = children(&rows, None);
    for orphan in rows
        .iter()
        .filter(|r| r.parent_id.as_deref().is_some_and(|p| !ids.contains(p)))
    {
        tree.push(PlaylistNode {
            id: orphan.id.clone(),
            name: orphan.name.clone(),
            kind: orphan.kind.into(),
            children: children(&rows, Some(&orphan.id)),
        });
    }
    Ok(tree)
}

const TRACK_SELECT: &str = "
    SELECT t.id, t.title, a.name, al.name, t.bpm, k.name, t.length_sec, t.bitrate, t.rating, t.file_path
    FROM rb_track t
    LEFT JOIN rb_artist a ON a.id = t.artist_id
    LEFT JOIN rb_album al ON al.id = t.album_id
    LEFT JOIN rb_key k ON k.id = t.key_id";

fn track_row(r: &rusqlite::Row) -> rusqlite::Result<TrackRow> {
    Ok(TrackRow {
        id: r.get(0)?,
        title: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        artist: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
        album: r.get(3)?,
        bpm: r.get(4)?,
        key: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        length: r.get(6)?,
        bitrate: r.get(7)?,
        rating: r.get(8)?,
        file_path: r.get(9)?,
    })
}

/// What playback needs to know about a Track: its raw Rekordbox file path
/// and the length Rekordbox stored, in seconds. `None` if there's no such Track.
pub fn track_source(
    conn: &Connection,
    track_id: &str,
) -> rusqlite::Result<Option<(Option<String>, Option<u64>)>> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT file_path, length_sec FROM rb_track WHERE id = ?1",
        [track_id],
        |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<i64>>(1)?.map(|s| s.max(0) as u64),
            ))
        },
    )
    .optional()
}

/// Each Track's raw Rekordbox file path. A Track that doesn't exist gets
/// `None`, the same as one with no path.
pub fn track_file_paths(
    conn: &Connection,
    track_ids: Vec<String>,
) -> rusqlite::Result<Vec<(String, Option<String>)>> {
    use rusqlite::OptionalExtension;
    let mut stmt = conn.prepare("SELECT file_path FROM rb_track WHERE id = ?1")?;
    track_ids
        .into_iter()
        .map(|id| {
            let path = stmt
                .query_row([&id], |r| r.get::<_, Option<String>>(0))
                .optional()?
                .flatten();
            Ok((id, path))
        })
        .collect()
}

/// A Playlist's Tracks in Playlist order. Folders have none.
pub fn playlist_tracks(conn: &Connection, playlist_id: &str) -> rusqlite::Result<Vec<TrackRow>> {
    let sql = format!(
        "{TRACK_SELECT} JOIN rb_playlist_entry e ON e.track_id = t.id
         WHERE e.playlist_id = ?1 ORDER BY e.seq"
    );
    conn.prepare(&sql)?
        .query_map([playlist_id], track_row)?
        .collect()
}

pub fn all_tracks(conn: &Connection) -> rusqlite::Result<Vec<TrackRow>> {
    let sql = format!("{TRACK_SELECT} ORDER BY t.title COLLATE NOCASE, t.id");
    conn.prepare(&sql)?.query_map([], track_row)?.collect()
}

// ── Peaks ────────────────────────────────────────────────────────────────────

/// A Track's stored Peaks (encoded) and duration in seconds, if they were
/// computed with algorithm `version`. Peaks from another version count as
/// missing.
pub fn read_peaks(
    conn: &Connection,
    track_id: &str,
    version: i64,
) -> rusqlite::Result<Option<(Vec<u8>, f64)>> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT peaks, duration_sec FROM sb_peaks WHERE track_id = ?1 AND version = ?2",
        params![track_id, version],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// Whether a Track has Peaks from algorithm `version`.
pub fn has_peaks(conn: &Connection, track_id: &str, version: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sb_peaks WHERE track_id = ?1 AND version = ?2)",
        params![track_id, version],
        |r| r.get(0),
    )
}

/// Stores a Track's Peaks, replacing any it had. Writes nothing if the Track
/// is no longer in the Local DB (a Sync removed it while Peaks were being
/// computed), so no orphan row is left. Returns whether a row was written.
pub fn write_peaks(
    conn: &Connection,
    track_id: &str,
    peaks: &[u8],
    duration_sec: f64,
    version: i64,
) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "INSERT OR REPLACE INTO sb_peaks (track_id, peaks, duration_sec, version)
         SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM rb_track WHERE id = ?1)",
        params![track_id, peaks, duration_sec, version],
    )?;
    Ok(n > 0)
}

// ── Beat Grid ────────────────────────────────────────────────────────────────

/// A Track's ANLZ file path, as the last Sync copied it. `None` if the Track
/// doesn't exist or Rekordbox hasn't analysed it.
pub fn track_anlz_path(conn: &Connection, track_id: &str) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            "SELECT anlz_path FROM rb_track WHERE id = ?1",
            [track_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

/// A Track's stored Beat Grid: the ANLZ path and modified time it was read
/// from, and the encoded beats (empty if that file has no Beat Grid).
pub fn read_beat_grid(
    conn: &Connection,
    track_id: &str,
) -> rusqlite::Result<Option<(String, i64, Vec<u8>)>> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT anlz_path, anlz_mtime, beats FROM sb_beat_grid WHERE track_id = ?1",
        [track_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
}

/// Stores a Track's Beat Grid, replacing any it had. Like [`write_peaks`],
/// writes nothing if the Track is no longer in the Local DB. Returns whether
/// a row was written.
pub fn write_beat_grid(
    conn: &Connection,
    track_id: &str,
    anlz_path: &str,
    anlz_mtime: i64,
    beats: &[u8],
) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "INSERT OR REPLACE INTO sb_beat_grid (track_id, anlz_path, anlz_mtime, beats)
         SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM rb_track WHERE id = ?1)",
        params![track_id, anlz_path, anlz_mtime, beats],
    )?;
    Ok(n > 0)
}

/// A Cue as the UI shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CueRow {
    pub id: String,
    pub position_sec: f64,
    /// End of a loop, if the Cue is a loop.
    pub end_sec: Option<f64>,
    /// 0 = memory Cue, 1–8 = hot Cue slot A–H.
    pub kind: i64,
    /// `#RRGGBB`, if Rekordbox gave the Cue a colour.
    pub color: Option<String>,
    pub comment: Option<String>,
}

/// A Track's Cues in position order.
pub fn track_cues(conn: &Connection, track_id: &str) -> rusqlite::Result<Vec<CueRow>> {
    conn.prepare(
        "SELECT id, position_sec, end_sec, kind, color, comment FROM rb_cue
         WHERE track_id = ?1 ORDER BY position_sec, id",
    )?
    .query_map([track_id], |r| {
        Ok(CueRow {
            id: r.get(0)?,
            position_sec: r.get(1)?,
            end_sec: r.get(2)?,
            kind: r.get(3)?,
            color: r.get(4)?,
            comment: r.get(5)?,
        })
    })?
    .collect()
}

// ── Settings ─────────────────────────────────────────────────────────────────

/// A stored Setting's JSON, or `None` if it was never set.
pub fn read_setting(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    conn.query_row("SELECT value FROM sb_settings WHERE key = ?1", [key], |r| {
        r.get(0)
    })
    .optional()
}

pub fn write_setting(conn: &Connection, key: &str, json: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO sb_settings (key, value) VALUES (?1, ?2)",
        [key, json],
    )?;
    Ok(())
}

// ── Analysis ─────────────────────────────────────────────────────────────────

/// What adding Tracks to the Analysis Queue did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Enqueued {
    /// Newly queued.
    pub queued: usize,
    /// Left out because every result they need is already stored at the
    /// current Engine version.
    pub skipped: usize,
    /// Already pending or running, so left alone.
    pub already: usize,
}

/// One Engine a Queue Item may run: its id, its current version, and the
/// Aspects to compute with it (the enabled ones it supports).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WantedEngine {
    pub id: String,
    pub version: String,
    pub aspects: Vec<Aspect>,
}

/// Adds a pending Queue Item for each Track, to compute what `wanted` asks
/// for, all in one transaction. Skips Tracks not in the Local DB, and Tracks
/// that already have a pending or running item.
///
/// Without `force`, each (Engine, Aspect) pair already stored for the Track
/// at the Engine's current version is left out of its item: the item runs
/// only the Engines with something left to do, each only for the Aspects
/// that Engine still lacks (another Engine may still compute the same
/// Aspect). A Track with nothing left is counted as skipped. With `force`,
/// stored results are ignored.
///
/// Each item stores its plan in `engine_aspects`, and also the merged
/// `engines` and `aspects` lists an older SyncBox reads.
pub fn enqueue_analysis(
    conn: &mut Connection,
    track_ids: &[String],
    wanted: &[WantedEngine],
    force: bool,
    now: i64,
) -> rusqlite::Result<Enqueued> {
    enqueue_analysis_items(conn, track_ids, wanted, force, now).map(|(counts, _)| counts)
}

/// A Track that has a pending or running Queue Item after
/// [`enqueue_analysis_items`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedTrack {
    pub track_id: String,
    pub item_id: i64,
    /// Queued just now, rather than already pending or running.
    pub is_new: bool,
}

/// [`enqueue_analysis`], also returning each Track that now has a pending or
/// running Queue Item, with that item's id: the new ones and those that
/// were already active.
pub fn enqueue_analysis_items(
    conn: &mut Connection,
    track_ids: &[String],
    wanted: &[WantedEngine],
    force: bool,
    now: i64,
) -> rusqlite::Result<(Enqueued, Vec<QueuedTrack>)> {
    use std::collections::{HashMap, HashSet};
    let tx = conn.transaction()?;
    let mut counts = Enqueued {
        queued: 0,
        skipped: 0,
        already: 0,
    };
    let mut items = Vec::new();
    {
        // One read of each table rather than three lookups per Track: a
        // bulk queue lists thousands.
        let known = known_track_ids(&tx)?;
        let active: HashMap<String, i64> = tx
            .prepare(
                "SELECT track_id, id FROM sb_analysis_queue WHERE status IN ('pending', 'running')",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        // Each Track's stored (Engine, Aspect) pairs at the wanted version.
        let mut stored: HashMap<String, HashSet<(String, String)>> = HashMap::new();
        if !force {
            let mut stmt = tx.prepare(
                "SELECT track_id, engine, aspect, engine_version FROM sb_analysis_result",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let (engine, version): (String, String) = (r.get(1)?, r.get(3)?);
                if wanted
                    .iter()
                    .any(|e| e.id == engine && e.version == version)
                {
                    stored
                        .entry(r.get(0)?)
                        .or_default()
                        .insert((engine, r.get(2)?));
                }
            }
        }
        let mut position = next_position(&tx)?;
        let mut insert = tx.prepare(
            "INSERT INTO sb_analysis_queue
                 (track_id, status, queued_at, engines, aspects, position, engine_aspects)
             VALUES (?1, 'pending', ?2, ?3, ?4, ?5, ?6)",
        )?;
        let none = HashSet::new();
        // A Track may be listed twice (a Playlist can hold it twice).
        let mut seen = HashSet::new();
        for id in track_ids {
            if !seen.insert(id.as_str()) || !known.contains(id) {
                continue;
            }
            if let Some(&item_id) = active.get(id) {
                counts.already += 1;
                items.push(QueuedTrack {
                    track_id: id.clone(),
                    item_id,
                    is_new: false,
                });
                continue;
            }
            let have = stored.get(id).unwrap_or(&none);
            let plan: Vec<EngineAspects> = wanted
                .iter()
                .filter_map(|e| {
                    let aspects: Vec<Aspect> = Aspect::ALL
                        .into_iter()
                        .filter(|a| e.aspects.contains(a))
                        .filter(|a| !have.contains(&(e.id.clone(), a.as_str().to_owned())))
                        .collect();
                    (!aspects.is_empty()).then(|| EngineAspects {
                        engine: e.id.clone(),
                        aspects,
                    })
                })
                .collect();
            if plan.is_empty() {
                counts.skipped += 1;
                continue;
            }
            let (engines, aspects) = old_shape(&plan);
            insert.execute(params![id, now, engines, aspects, position, to_json(&plan)])?;
            items.push(QueuedTrack {
                track_id: id.clone(),
                item_id: tx.last_insert_rowid(),
                is_new: true,
            });
            position += 1;
            counts.queued += 1;
        }
    }
    tx.commit()?;
    Ok((counts, items))
}

/// The ids of every Track in the Local DB, in one read.
pub fn known_track_ids(conn: &Connection) -> rusqlite::Result<std::collections::HashSet<String>> {
    conn.prepare("SELECT id FROM rb_track")?
        .query_map([], |r| r.get(0))?
        .collect()
}

/// A plan in the old shape, for an older SyncBox: the JSON lists of its
/// Engines, and of every Aspect any of them computes.
fn old_shape(plan: &[EngineAspects]) -> (String, String) {
    let engines: Vec<&str> = plan.iter().map(|p| p.engine.as_str()).collect();
    let aspects: Vec<Aspect> = Aspect::ALL
        .into_iter()
        .filter(|a| plan.iter().any(|p| p.aspects.contains(a)))
        .collect();
    (to_json(&engines), to_json(&aspects))
}

/// A pending or running Queue Item, with what it was queued to run, stored
/// as for a [`ClaimedItem`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveItem {
    pub item_id: i64,
    pub track_id: String,
    pub is_running: bool,
    /// Its place in queue order.
    pub position: Option<i64>,
    pub engine_aspects: Option<Vec<EngineAspects>>,
    pub engines: Option<Vec<String>>,
    pub aspects: Option<Vec<Aspect>>,
}

/// Every pending or running Queue Item, oldest first, in one read.
pub fn active_analysis_items(conn: &Connection) -> rusqlite::Result<Vec<ActiveItem>> {
    conn.prepare(
        "SELECT id, track_id, status, position, engine_aspects, engines, aspects
         FROM sb_analysis_queue WHERE status IN ('pending', 'running') ORDER BY id",
    )?
    .query_map([], |r| {
        Ok(ActiveItem {
            item_id: r.get(0)?,
            track_id: r.get(1)?,
            is_running: r.get::<_, String>(2)? == "running",
            position: r.get(3)?,
            engine_aspects: from_json(r.get(4)?),
            engines: from_json(r.get(5)?),
            aspects: from_json(r.get(6)?),
        })
    })?
    .collect()
}

/// Adds one pending Queue Item at the back of the queue, to run `plan`, and
/// returns its id. It checks neither the Track nor its other items.
pub fn insert_pending_item(
    conn: &Connection,
    track_id: &str,
    plan: &[EngineAspects],
    now: i64,
) -> rusqlite::Result<i64> {
    let (engines, aspects) = old_shape(plan);
    conn.execute(
        "INSERT INTO sb_analysis_queue
             (track_id, status, queued_at, engines, aspects, position, engine_aspects)
         VALUES (?1, 'pending', ?2, ?3, ?4, ?5, ?6)",
        params![
            track_id,
            now,
            engines,
            aspects,
            next_position(conn)?,
            to_json(plan)
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Replaces a pending Queue Item's plan, in both stored shapes. Returns
/// whether it was still pending.
pub fn set_pending_plan(
    conn: &Connection,
    item_id: i64,
    plan: &[EngineAspects],
) -> rusqlite::Result<bool> {
    let (engines, aspects) = old_shape(plan);
    Ok(conn.execute(
        "UPDATE sb_analysis_queue SET engine_aspects = ?2, engines = ?3, aspects = ?4
         WHERE id = ?1 AND status = 'pending'",
        params![item_id, to_json(plan), engines, aspects],
    )? > 0)
}

/// Puts these Queue Items ahead of every other pending item, in this order,
/// leaving the others in their order behind them. Ids that aren't pending,
/// and repeats, are ignored. Positions are renumbered from the lowest
/// pending one, writing only the rows whose position changes. Returns
/// whether the queue order changed.
pub fn put_pending_first(conn: &Connection, first: &[i64]) -> rusqlite::Result<bool> {
    use std::collections::{HashMap, HashSet};
    let pending: Vec<(i64, Option<i64>)> = conn
        .prepare(
            "SELECT id, position FROM sb_analysis_queue WHERE status = 'pending'
             ORDER BY position, id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let is_pending: HashSet<i64> = pending.iter().map(|(id, _)| *id).collect();
    let mut placed = HashSet::new();
    let mut order: Vec<i64> = first
        .iter()
        .copied()
        .filter(|id| is_pending.contains(id) && placed.insert(*id))
        .collect();
    order.extend(
        pending
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| !placed.contains(id)),
    );
    let moved = order.iter().zip(&pending).any(|(id, (was, _))| id != was);
    let start = pending.iter().filter_map(|(_, p)| *p).min().unwrap_or(1);
    let positions: HashMap<i64, Option<i64>> = pending.into_iter().collect();
    let mut set = conn.prepare("UPDATE sb_analysis_queue SET position = ?2 WHERE id = ?1")?;
    for (position, id) in (start..).zip(&order) {
        if positions[id] != Some(position) {
            set.execute(params![id, position])?;
        }
    }
    Ok(moved)
}

/// The ids of a Playlist's Tracks, in Playlist order. Folders have none.
pub fn playlist_track_ids(conn: &Connection, playlist_id: &str) -> rusqlite::Result<Vec<String>> {
    conn.prepare(
        "SELECT e.track_id FROM rb_playlist_entry e JOIN rb_track t ON t.id = e.track_id
         WHERE e.playlist_id = ?1 ORDER BY e.seq",
    )?
    .query_map([playlist_id], |r| r.get(0))?
    .collect()
}

/// The ids of every Track, in All Tracks order.
pub fn all_track_ids(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT id FROM rb_track ORDER BY title COLLATE NOCASE, id")?
        .query_map([], |r| r.get(0))?
        .collect()
}

/// A Queue Item that has just been marked running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedItem {
    pub item_id: i64,
    pub track_id: String,
    /// The raw Rekordbox file path.
    pub file_path: Option<String>,
    /// Each Engine it was queued with and the Aspects to run with it. `None`
    /// for an item queued by an older SyncBox (or an unreadable value): then
    /// `engines` and `aspects` say what to run.
    pub engine_aspects: Option<Vec<EngineAspects>>,
    /// The old shape, read only when `engine_aspects` is `None`: the Engines
    /// and Aspects it was queued with. `None` for an item queued before they
    /// were stored, which runs every Engine for every Aspect.
    pub engines: Option<Vec<String>>,
    pub aspects: Option<Vec<Aspect>>,
}

/// The position after every Queue Item's: the back of the queue.
fn next_position(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(position), 0) + 1 FROM sb_analysis_queue",
        [],
        |r| r.get(0),
    )
}

/// Marks the first pending Queue Item in queue order running and returns it, with its
/// Track's file path. An item whose Track already has a running item is
/// passed over, so two items for one Track never run at once. `None` when
/// nothing can be claimed.
pub fn claim_next_analysis(
    conn: &mut Connection,
    now: i64,
) -> rusqlite::Result<Option<ClaimedItem>> {
    use rusqlite::OptionalExtension;
    let tx = conn.transaction()?;
    let item = tx
        .query_row(
            "SELECT q.id, q.track_id, t.file_path, q.engines, q.aspects, q.engine_aspects
             FROM sb_analysis_queue q
             LEFT JOIN rb_track t ON t.id = q.track_id
             WHERE q.status = 'pending'
               AND NOT EXISTS (SELECT 1 FROM sb_analysis_queue r
                               WHERE r.track_id = q.track_id AND r.status = 'running')
             ORDER BY q.position, q.id LIMIT 1",
            [],
            |r| {
                Ok(ClaimedItem {
                    item_id: r.get(0)?,
                    track_id: r.get(1)?,
                    file_path: r.get(2)?,
                    engines: from_json(r.get(3)?),
                    aspects: from_json(r.get(4)?),
                    engine_aspects: from_json(r.get(5)?),
                })
            },
        )
        .optional()?;
    if let Some(item) = &item {
        tx.execute(
            "UPDATE sb_analysis_queue SET status = 'running', started_at = ?2 WHERE id = ?1",
            params![item.item_id, now],
        )?;
    }
    tx.commit()?;
    Ok(item)
}

fn to_json<T: Serialize + ?Sized>(v: &T) -> String {
    serde_json::to_string(v).expect("a list of strings serialises")
}

/// A stored JSON list, or `None` when it's missing or unreadable.
fn from_json<T: serde::de::DeserializeOwned>(s: Option<String>) -> Option<T> {
    serde_json::from_str(&s?).ok()
}

/// Puts Queue Items left running (by a previous run of SyncBox that quit or
/// crashed) back to pending. Returns how many.
pub fn reset_running_analysis(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE sb_analysis_queue
         SET status = 'pending', started_at = NULL, phase = NULL, phase_engine = NULL, phase_aspects = NULL
         WHERE status = 'running'",
        [],
    )
}

/// Whether any Queue Item is pending or running.
pub fn analysis_active(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sb_analysis_queue WHERE status IN ('pending', 'running'))",
        [],
        |r| r.get(0),
    )
}

/// Marks every pending Queue Item canceled. Returns how many.
pub fn cancel_pending_analysis(conn: &Connection, now: i64) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE sb_analysis_queue SET status = 'canceled', finished_at = ?1
         WHERE status = 'pending'",
        [now],
    )
}

/// Marks these Queue Items canceled, those still pending. Running and
/// finished ones are left alone. Returns how many.
pub fn cancel_pending_items(conn: &Connection, ids: &[i64], now: i64) -> rusqlite::Result<usize> {
    let mut canceled = 0;
    for chunk in ids.chunks(ID_CHUNK) {
        let marks = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "UPDATE sb_analysis_queue SET status = 'canceled', finished_at = ?
             WHERE status = 'pending' AND id IN ({marks})"
        );
        let values = std::iter::once(now).chain(chunk.iter().copied());
        canceled += conn.execute(&sql, rusqlite::params_from_iter(values))?;
    }
    Ok(canceled)
}

/// These Queue Items' statuses. An id with no row was removed from the
/// queue, so it is missing from the map.
pub fn analysis_item_statuses(
    conn: &Connection,
    ids: &[i64],
) -> rusqlite::Result<std::collections::HashMap<i64, String>> {
    let mut statuses = std::collections::HashMap::new();
    for chunk in ids.chunks(ID_CHUNK) {
        let marks = vec!["?"; chunk.len()].join(", ");
        let sql = format!("SELECT id, status FROM sb_analysis_queue WHERE id IN ({marks})");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(chunk), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        for row in rows {
            let (id, status) = row?;
            statuses.insert(id, status);
        }
    }
    Ok(statuses)
}

/// Queue Item ids per statement, well under SQLite's limit on parameters.
const ID_CHUNK: usize = 500;

/// Removes every pending Queue Item. Returns how many.
pub fn clear_pending_analysis(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM sb_analysis_queue WHERE status = 'pending'", [])
}

/// Removes a pending Queue Item. Returns whether it was pending.
pub fn remove_pending_analysis(conn: &Connection, item_id: i64) -> rusqlite::Result<bool> {
    Ok(conn.execute(
        "DELETE FROM sb_analysis_queue WHERE id = ?1 AND status = 'pending'",
        [item_id],
    )? > 0)
}

/// Removes every done, failed, canceled and killed Queue Item. Their
/// Analysis History stays. Returns how many.
pub fn clear_finished_analysis(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM sb_analysis_queue WHERE status IN ('done', 'failed', 'canceled', 'killed')",
        [],
    )
}

/// Puts failed Queue Items back at the end of the queue, in the order they
/// were queued, with the Engines and Aspects they were queued with. A Track
/// with several failed items gets its newest back; the older ones are
/// removed. A Track that is already pending or running is left alone, and
/// its failed items are removed too. A failed item with an empty plan is left
/// failed: there is nothing to retry. Returns how many were put back.
pub fn retry_failed_analysis(conn: &mut Connection) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let ids: Vec<i64> = tx
        .prepare(
            "SELECT MAX(id) FROM sb_analysis_queue
             WHERE status = 'failed' AND track_id NOT IN (
                 SELECT track_id FROM sb_analysis_queue WHERE status IN ('pending', 'running'))
               -- Not an item left with nothing to do (see `remove_oximedia`).
               AND COALESCE(engine_aspects, '') <> '[]'
             GROUP BY track_id ORDER BY MAX(id)",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut position = next_position(&tx)?;
    {
        let mut retry = tx.prepare(
            "UPDATE sb_analysis_queue
             SET status = 'pending', error = NULL, started_at = NULL, finished_at = NULL,
                 phase = NULL, phase_engine = NULL, phase_aspects = NULL, position = ?2
             WHERE id = ?1",
        )?;
        for id in &ids {
            retry.execute(params![id, position])?;
            position += 1;
        }
    }
    tx.execute(
        "DELETE FROM sb_analysis_queue WHERE status = 'failed' AND track_id IN (
             SELECT track_id FROM sb_analysis_queue WHERE status IN ('pending', 'running'))",
        [],
    )?;
    tx.commit()?;
    Ok(ids.len())
}

/// Where to move a pending Queue Item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QueueMove {
    /// Before the item ahead of it.
    Up,
    /// After the item behind it.
    Down,
    /// Ahead of every pending item: it runs next.
    Front,
}

/// Moves a pending Queue Item in queue order. Returns whether it moved: not
/// when it isn't pending, or is already at that end.
pub fn move_pending_analysis(
    conn: &mut Connection,
    item_id: i64,
    to: QueueMove,
) -> rusqlite::Result<bool> {
    use rusqlite::OptionalExtension;
    let tx = conn.transaction()?;
    let Some(position): Option<i64> = tx
        .query_row(
            "SELECT position FROM sb_analysis_queue WHERE id = ?1 AND status = 'pending'",
            [item_id],
            |r| r.get(0),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let neighbour = |sql: &str| -> rusqlite::Result<Option<(i64, i64)>> {
        tx.query_row(sql, [position], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
    };
    let moved = match to {
        QueueMove::Front => {
            let first: i64 = tx.query_row(
                "SELECT MIN(position) FROM sb_analysis_queue WHERE status = 'pending'",
                [],
                |r| r.get(0),
            )?;
            let moved = first < position;
            if moved {
                tx.execute(
                    "UPDATE sb_analysis_queue SET position = ?2 WHERE id = ?1",
                    params![item_id, first - 1],
                )?;
            }
            moved
        }
        QueueMove::Up | QueueMove::Down => {
            let other = neighbour(if to == QueueMove::Up {
                "SELECT id, position FROM sb_analysis_queue
                 WHERE status = 'pending' AND position < ?1 ORDER BY position DESC LIMIT 1"
            } else {
                "SELECT id, position FROM sb_analysis_queue
                 WHERE status = 'pending' AND position > ?1 ORDER BY position LIMIT 1"
            })?;
            if let Some((other_id, other_position)) = other {
                let mut set =
                    tx.prepare("UPDATE sb_analysis_queue SET position = ?2 WHERE id = ?1")?;
                set.execute(params![item_id, other_position])?;
                set.execute(params![other_id, position])?;
            }
            other.is_some()
        }
    };
    tx.commit()?;
    Ok(moved)
}

/// Stores the Phase a running Queue Item is in.
pub fn set_analysis_phase(
    conn: &Connection,
    item_id: i64,
    phase: &crate::analysis::Phase,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE sb_analysis_queue SET phase = ?2, phase_engine = ?3, phase_aspects = ?4 WHERE id = ?1",
        params![item_id, phase.as_str(), phase.engine(), phase.aspects().map(to_json)],
    )?;
    Ok(())
}

/// One Analysis Result to store.
#[derive(Debug, Clone, PartialEq)]
pub struct NewResult {
    pub engine: String,
    pub engine_version: String,
    pub aspect: &'static str,
    pub value: rusqlite::types::Value,
    pub confidence: Option<f64>,
}

/// One Analysis History row to append.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewHistory {
    pub engine: Option<String>,
    pub engine_version: Option<String>,
    /// `done` or `failed`.
    pub status: &'static str,
    pub error_kind: Option<String>,
    pub error: Option<String>,
    pub decode_ms: Option<u64>,
    pub analyse_ms: Option<u64>,
    pub total_ms: Option<u64>,
}

/// How a Queue Item ended, to record in one go.
#[derive(Debug, Clone, PartialEq)]
pub struct FinishedItem {
    pub item_id: i64,
    pub track_id: String,
    /// `done`, `failed` or `killed`.
    pub status: &'static str,
    pub error: Option<String>,
    pub results: Vec<NewResult>,
    pub history: Vec<NewHistory>,
    /// The decoded audio's length; `None` when the run didn't decode.
    pub audio_sec: Option<f64>,
    /// The run's Phase Timings, in Phase order.
    pub timings: Vec<NewPhaseTiming>,
    pub now: i64,
}

/// One Phase Timing to append.
#[derive(Debug, Clone, PartialEq)]
pub struct NewPhaseTiming {
    /// `checking`, `decoding`, `analysing` or `saving`.
    pub phase: &'static str,
    /// The Engine, its version and the group of Aspects, when analysing.
    pub engine: Option<String>,
    pub engine_version: Option<String>,
    pub aspects: Option<Vec<Aspect>>,
    pub ms: u64,
}

/// Stores a finished Queue Item's results (replacing earlier ones from the
/// same Engine), appends its history and Phase Timings under a new run id,
/// and sets its status, in one transaction. A run with no history writes no
/// Phase Timings. Writes nothing if the Track is no longer in the Local DB (a
/// Sync removed it while it ran). Returns whether anything was written.
pub fn finish_analysis(conn: &mut Connection, item: &FinishedItem) -> rusqlite::Result<bool> {
    let tx = conn.transaction()?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM rb_track WHERE id = ?1)",
        [&item.track_id],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(false);
    }
    {
        let mut result = tx.prepare(
            "INSERT OR REPLACE INTO sb_analysis_result
             (track_id, engine, aspect, value, confidence, engine_version, analysed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for r in &item.results {
            result.execute(params![
                item.track_id,
                r.engine,
                r.aspect,
                r.value,
                r.confidence,
                r.engine_version,
                item.now
            ])?;
        }
        let mut history = tx.prepare(
            "INSERT INTO sb_analysis_history
             (track_id, queue_item_id, engine, engine_version, status, error_kind, error,
              decode_ms, analyse_ms, total_ms, finished_at, audio_sec)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        // The run's rows, first and last: the first one's id is the run id.
        let mut rows: Option<(i64, i64)> = None;
        for h in &item.history {
            history.execute(params![
                item.track_id,
                item.item_id,
                h.engine,
                h.engine_version,
                h.status,
                h.error_kind,
                h.error,
                h.decode_ms.map(|v| v as i64),
                h.analyse_ms.map(|v| v as i64),
                h.total_ms.map(|v| v as i64),
                item.now,
                item.audio_sec
            ])?;
            let id = tx.last_insert_rowid();
            rows = Some(rows.map_or((id, id), |(first, _)| (first, id)));
        }
        if let Some((run_id, last)) = rows {
            tx.execute(
                "UPDATE sb_analysis_history SET run_id = ?1 WHERE id BETWEEN ?1 AND ?2",
                [run_id, last],
            )?;
            let mut timing = tx.prepare(
                "INSERT INTO sb_analysis_phase_timing
                 (track_id, run_id, phase, engine, engine_version, aspects, ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for t in &item.timings {
                timing.execute(params![
                    item.track_id,
                    run_id,
                    t.phase,
                    t.engine,
                    t.engine_version,
                    t.aspects.as_deref().map(to_json),
                    t.ms as i64
                ])?;
            }
        }
    }
    tx.execute(
        "UPDATE sb_analysis_queue
         SET status = ?2, error = ?3, finished_at = ?4, phase = NULL, phase_engine = NULL, phase_aspects = NULL
         WHERE id = ?1",
        params![item.item_id, item.status, item.error, item.now],
    )?;
    tx.commit()?;
    Ok(true)
}

/// A stored Analysis Result as the UI shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultRow {
    pub track_id: String,
    pub engine: String,
    pub aspect: String,
    /// A number, a string, or a ranked label array (`[{label, confidence}]`,
    /// highest first). A ranked Aspect is always an array, even when stored
    /// as plain text from before ranked values.
    pub value: serde_json::Value,
    pub confidence: Option<f64>,
}

/// The stored Analysis Results of these Tracks, in request order, for the
/// track table. Fingerprints are left out: they are kilobytes each and never
/// shown.
pub fn analysis_results(
    conn: &Connection,
    track_ids: &[String],
) -> rusqlite::Result<Vec<ResultRow>> {
    use rusqlite::types::Value;
    let mut stmt = conn.prepare(
        "SELECT engine, aspect, value, confidence FROM sb_analysis_result
         WHERE track_id = ?1 AND aspect <> ?2 ORDER BY engine, aspect",
    )?;
    let mut out = Vec::new();
    for id in track_ids {
        let rows = stmt.query_map([id.as_str(), Aspect::Fingerprint.as_str()], |r| {
            let aspect: String = r.get(1)?;
            let confidence: Option<f64> = r.get(3)?;
            // The Aspect decides how its value reads back (ADR-0008).
            let value =
                AspectValue::from_sql(Aspect::parse(&aspect), r.get::<_, Value>(2)?, confidence)
                    .and_then(|v| serde_json::to_value(v).ok())
                    .unwrap_or(serde_json::Value::Null);
            Ok(ResultRow {
                track_id: id.clone(),
                engine: r.get(0)?,
                aspect,
                value,
                confidence,
            })
        })?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

/// How many recent Queue Items the time-remaining estimate averages over.
const RECENT_ITEMS: i64 = 20;

/// The Analysis Queue at a glance, for the Processing tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueSummary {
    pub running: i64,
    pub queued: i64,
    pub done: i64,
    pub failed: i64,
    pub canceled: i64,
    pub killed: i64,
    /// `running`, `paused` or `idle` (nothing queued or running).
    pub state: &'static str,
    /// Items finished in the current batch: since the oldest queued or
    /// running item was queued. 0 when the queue is idle.
    pub batch_finished: i64,
    /// Finished, running and queued items in the current batch.
    pub batch_total: i64,
    /// How long the most recent done items took, newest first, in ms.
    pub recent_ms: Vec<i64>,
    /// When each running item started, ms since the UNIX epoch.
    pub running_started_at: Vec<i64>,
    /// How many items may run at once.
    pub parallelism: i64,
}

/// The queue's summary. `paused` is whether the queue is paused.
pub fn analysis_summary(
    conn: &Connection,
    parallelism: i64,
    paused: bool,
) -> rusqlite::Result<QueueSummary> {
    let (running, queued, done, failed, canceled, killed, batch_finished) = conn.query_row(
        "WITH batch AS (
                 SELECT MIN(queued_at) AS since FROM sb_analysis_queue
                 WHERE status IN ('pending', 'running'))
             SELECT
                 COALESCE(SUM(status = 'running'), 0),
                 COALESCE(SUM(status = 'pending'), 0),
                 COALESCE(SUM(status = 'done'), 0),
                 COALESCE(SUM(status = 'failed'), 0),
                 COALESCE(SUM(status = 'canceled'), 0),
                 COALESCE(SUM(status = 'killed'), 0),
                 COALESCE(SUM(status IN ('done', 'failed', 'canceled', 'killed')
                              AND finished_at >= (SELECT since FROM batch)), 0)
             FROM sb_analysis_queue",
        [],
        |r| -> rusqlite::Result<(i64, i64, i64, i64, i64, i64, i64)> {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        },
    )?;
    let recent_ms = conn
        .prepare(
            "SELECT finished_at - started_at FROM sb_analysis_queue
             WHERE status = 'done' AND started_at IS NOT NULL AND finished_at IS NOT NULL
             ORDER BY finished_at DESC, id DESC LIMIT ?1",
        )?
        .query_map([RECENT_ITEMS], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let running_started_at = conn
        .prepare(
            "SELECT started_at FROM sb_analysis_queue
             WHERE status = 'running' AND started_at IS NOT NULL ORDER BY id",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(QueueSummary {
        running,
        queued,
        done,
        failed,
        canceled,
        killed,
        state: match (running + queued > 0, paused) {
            (false, _) => "idle",
            (true, true) => "paused",
            (true, false) => "running",
        },
        batch_finished,
        batch_total: batch_finished + running + queued,
        recent_ms,
        running_started_at,
        parallelism,
    })
}

/// Which Queue Items the Processing tab lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QueueFilter {
    #[default]
    All,
    Running,
    Queued,
    Done,
    Failed,
    /// Canceled and killed items.
    Stopped,
}

impl QueueFilter {
    fn statuses(self) -> &'static str {
        match self {
            Self::All => "'pending', 'running', 'done', 'failed', 'canceled', 'killed'",
            Self::Running => "'running'",
            Self::Queued => "'pending'",
            Self::Done => "'done'",
            Self::Failed => "'failed'",
            Self::Stopped => "'canceled', 'killed'",
        }
    }
}

/// One Queue Item as the Processing tab shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueItemRow {
    pub id: i64,
    pub track_id: String,
    pub title: String,
    pub artist: String,
    /// `queued`, `running`, `done`, `failed`, `canceled` or `killed`.
    pub status: String,
    /// While running: `decoding`, `analysing` or `saving`.
    pub phase: Option<String>,
    /// The Engine, while analysing.
    pub engine: Option<String>,
    /// The Aspects the Engine is computing, while analysing.
    pub aspects: Option<Vec<Aspect>>,
    pub error: Option<String>,
    pub queued_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

const QUEUE_ITEM_SELECT: &str = "
    SELECT q.id, q.track_id, t.title, a.name,
           CASE q.status WHEN 'pending' THEN 'queued' ELSE q.status END,
           q.phase, q.phase_engine, q.error, q.queued_at, q.started_at, q.finished_at,
           q.phase_aspects
    FROM sb_analysis_queue q
    LEFT JOIN rb_track t ON t.id = q.track_id
    LEFT JOIN rb_artist a ON a.id = t.artist_id";

fn queue_item_row(r: &rusqlite::Row) -> rusqlite::Result<QueueItemRow> {
    Ok(QueueItemRow {
        id: r.get(0)?,
        track_id: r.get(1)?,
        title: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
        artist: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        status: r.get(4)?,
        phase: r.get(5)?,
        engine: r.get(6)?,
        aspects: from_json(r.get(11)?),
        error: r.get(7)?,
        queued_at: r.get(8)?,
        started_at: r.get(9)?,
        finished_at: r.get(10)?,
    })
}

/// A page of Queue Items matching `filter`, and how many match in all.
/// Running items come first, then queued ones in queue order, then finished
/// ones, most recent first.
pub fn analysis_items(
    conn: &Connection,
    filter: QueueFilter,
    offset: i64,
    limit: i64,
) -> rusqlite::Result<(i64, Vec<QueueItemRow>)> {
    let statuses = filter.statuses();
    let total = conn.query_row(
        &format!("SELECT COUNT(*) FROM sb_analysis_queue WHERE status IN ({statuses})"),
        [],
        |r| r.get(0),
    )?;
    let items = conn
        .prepare(&format!(
            "{QUEUE_ITEM_SELECT}
             WHERE q.status IN ({statuses})
             ORDER BY CASE q.status WHEN 'running' THEN 0 WHEN 'pending' THEN 1 ELSE 2 END,
                      CASE q.status WHEN 'running' THEN q.id
                                    WHEN 'pending' THEN q.position
                                    ELSE -COALESCE(q.finished_at, 0) END,
                      q.id DESC
             LIMIT ?1 OFFSET ?2"
        ))?
        .query_map([limit.max(0), offset.max(0)], queue_item_row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok((total, items))
}

/// These Queue Items, in id order. Ids no longer in the queue are left out.
pub fn analysis_items_by_id(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<QueueItemRow>> {
    let mut stmt = conn.prepare(&format!("{QUEUE_ITEM_SELECT} WHERE q.id = ?1"))?;
    let mut sorted = ids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = Vec::new();
    for id in sorted {
        if let Some(row) = stmt.query_map([id], queue_item_row)?.next().transpose()? {
            out.push(row);
        }
    }
    Ok(out)
}

/// One Analysis History row, as the Stats tab needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct StatsHistoryRow {
    /// `None` for rows saved before run ids.
    pub run_id: Option<i64>,
    pub track_id: String,
    pub queue_item_id: Option<i64>,
    pub finished_at: i64,
    /// `None` when the run failed before any Engine ran.
    pub engine: Option<String>,
    pub engine_version: Option<String>,
    /// `done` or `failed`.
    pub status: String,
    pub decode_ms: Option<u64>,
    pub analyse_ms: Option<u64>,
    /// `None` when the run didn't decode, or was saved before run ids.
    pub audio_sec: Option<f64>,
}

/// Every Analysis History row, in id order.
pub fn analysis_history_for_stats(conn: &Connection) -> rusqlite::Result<Vec<StatsHistoryRow>> {
    conn.prepare(
        "SELECT run_id, track_id, queue_item_id, finished_at, engine, engine_version, status,
                decode_ms, analyse_ms, audio_sec
         FROM sb_analysis_history ORDER BY id",
    )?
    .query_map([], |r| {
        Ok(StatsHistoryRow {
            run_id: r.get(0)?,
            track_id: r.get(1)?,
            queue_item_id: r.get(2)?,
            finished_at: r.get(3)?,
            engine: r.get(4)?,
            engine_version: r.get(5)?,
            status: r.get(6)?,
            decode_ms: r.get::<_, Option<i64>>(7)?.map(|v| v.max(0) as u64),
            analyse_ms: r.get::<_, Option<i64>>(8)?.map(|v| v.max(0) as u64),
            audio_sec: r.get(9)?,
        })
    })?
    .collect()
}

/// One Phase Timing, as the Stats tab needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct StatsTimingRow {
    pub run_id: i64,
    /// `checking`, `decoding`, `analysing` or `saving`.
    pub phase: String,
    /// The Engine, its version and its group of Aspects, when analysing.
    pub engine: Option<String>,
    pub engine_version: Option<String>,
    /// Aspect names. Ones this SyncBox doesn't know are kept as stored, so
    /// old data never breaks the Stats tab. Empty when not analysing.
    pub aspects: Vec<String>,
    pub ms: u64,
}

/// Every Phase Timing, in id order.
pub fn analysis_phase_timings(conn: &Connection) -> rusqlite::Result<Vec<StatsTimingRow>> {
    conn.prepare(
        "SELECT run_id, phase, engine, engine_version, aspects, ms
         FROM sb_analysis_phase_timing ORDER BY id",
    )?
    .query_map([], |r| {
        let aspects: Vec<String> = from_json(r.get(4)?).unwrap_or_default();
        Ok(StatsTimingRow {
            run_id: r.get(0)?,
            phase: r.get(1)?,
            engine: r.get(2)?,
            engine_version: r.get(3)?,
            aspects: aspects
                .into_iter()
                .map(|a| Aspect::parse(&a).map_or(a, |a| a.as_str().to_string()))
                .collect(),
            ms: r.get::<_, i64>(5)?.max(0) as u64,
        })
    })?
    .collect()
}

#[cfg(test)]
pub mod test_support {
    //! A small Local DB for tests in other modules.

    use super::*;
    use crate::library::snapshot::{Named, Track};

    /// A Snapshot of these Tracks; each Track's file is `E:/Music/<id>.mp3`.
    pub fn snapshot_of(track_ids: &[&str]) -> Snapshot {
        Snapshot {
            tracks: track_ids
                .iter()
                .map(|id| Track {
                    id: (*id).into(),
                    title: Some(format!("Title {id}")),
                    artist_id: Some("a1".into()),
                    file_path: Some(format!("E:/Music/{id}.mp3")),
                    ..Default::default()
                })
                .collect(),
            artists: vec![Named {
                id: "a1".into(),
                name: "Artist".into(),
            }],
            ..Default::default()
        }
    }

    /// An in-memory Local DB synced with [`snapshot_of`] these Tracks.
    pub fn synced_db(track_ids: &[&str]) -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
        resync(&mut conn, track_ids);
        conn
    }

    /// Syncs `conn` again so only these Tracks remain.
    pub fn resync(conn: &mut Connection, track_ids: &[&str]) {
        replace_library(conn, &snapshot_of(track_ids), &mut |_| {}).unwrap();
    }

    pub fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::snapshot::{Cue, Named, Playlist, PlaylistEntry, Track};

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
        conn
    }

    fn track(id: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            title: Some(title.into()),
            artist_id: Some("a1".into()),
            key_id: Some("k1".into()),
            bpm: Some(128.0),
            ..Default::default()
        }
    }

    fn snapshot(track_ids: &[&str]) -> Snapshot {
        Snapshot {
            playlists: vec![
                Playlist {
                    id: "f".into(),
                    name: "Folder".into(),
                    kind: PlaylistKind::Folder,
                    parent_id: None,
                    seq: 1,
                },
                Playlist {
                    id: "p2".into(),
                    name: "Second".into(),
                    kind: PlaylistKind::Playlist,
                    parent_id: Some("f".into()),
                    seq: 2,
                },
                Playlist {
                    id: "p1".into(),
                    name: "First".into(),
                    kind: PlaylistKind::Playlist,
                    parent_id: Some("f".into()),
                    seq: 1,
                },
                Playlist {
                    id: "s".into(),
                    name: "Smart".into(),
                    kind: PlaylistKind::Smart,
                    parent_id: None,
                    seq: 2,
                },
            ],
            entries: track_ids
                .iter()
                .rev()
                .enumerate()
                .map(|(i, id)| PlaylistEntry {
                    playlist_id: "p1".into(),
                    track_id: (*id).into(),
                    seq: i as i64 + 1,
                })
                .collect(),
            tracks: track_ids
                .iter()
                .map(|id| track(id, &format!("Title {id}")))
                .collect(),
            artists: vec![Named {
                id: "a1".into(),
                name: "Artist".into(),
            }],
            albums: vec![],
            keys: vec![Named {
                id: "k1".into(),
                name: "Am".into(),
            }],
            cues: track_ids
                .iter()
                .map(|id| Cue {
                    id: format!("c-{id}"),
                    track_id: (*id).into(),
                    position_sec: 1.0,
                    end_sec: None,
                    kind: 1,
                    color: None,
                    comment: None,
                })
                .collect(),
        }
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn sync(conn: &mut Connection, snapshot: &Snapshot) {
        replace_library(conn, snapshot, &mut |_| {}).unwrap();
    }

    #[test]
    fn finds_only_sb_tables_with_track_id() {
        assert_eq!(
            local_tables(&db()).unwrap(),
            [
                "sb_analysis_history",
                "sb_analysis_phase_timing",
                "sb_analysis_queue",
                "sb_analysis_result",
                "sb_beat_grid",
                "sb_peaks",
                "sb_reference_fetch",
                "sb_reference_match",
                "sb_reference_value"
            ]
        );
    }

    #[test]
    fn sync_replaces_copied_tables_and_keeps_local_rows() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1", "t2", "t3"]));
        conn.execute_batch(
            "INSERT INTO sb_peaks VALUES ('t1', x'00', 1.0, 1), ('t2', x'01', 1.0, 1);
             INSERT INTO sb_beat_grid VALUES ('t2', 'a.DAT', 1, x''), ('t3', 'b.DAT', 1, x'');
             INSERT INTO sb_settings VALUES ('volume', '0.5');
             INSERT INTO sb_analysis_queue (track_id, status, queued_at)
                 VALUES ('t1', 'done', 1), ('t2', 'pending', 1);
             INSERT INTO sb_analysis_result (track_id, engine, aspect, value, engine_version, analysed_at)
                 VALUES ('t1', 'essentia', 'bpm', 128.0, 'v', 1),
                        ('t2', 'essentia', 'bpm', 90.0, 'v', 1);
             INSERT INTO sb_analysis_history (track_id, status, finished_at)
                 VALUES ('t1', 'done', 1), ('t2', 'done', 1);
             INSERT INTO sb_analysis_phase_timing (track_id, run_id, phase, ms)
                 VALUES ('t1', 1, 'checking', 1), ('t2', 2, 'checking', 1);",
        )
        .unwrap();

        // t2 is deleted in Rekordbox; t4 is new.
        sync(&mut conn, &snapshot(&["t1", "t3", "t4"]));

        assert_eq!(count(&conn, "SELECT COUNT(*) FROM rb_track"), 3);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM rb_cue"), 3);
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM rb_track WHERE id = 't2'"),
            0
        );
        // SyncBox-only rows for surviving Tracks are kept; rows for t2 are removed.
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM sb_peaks WHERE track_id = 't1'"),
            1
        );
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM sb_peaks WHERE track_id = 't2'"),
            0
        );
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sb_beat_grid"), 1);
        for table in [
            "sb_analysis_queue",
            "sb_analysis_result",
            "sb_analysis_history",
            "sb_analysis_phase_timing",
        ] {
            assert_eq!(
                count(
                    &conn,
                    &format!("SELECT COUNT(*) FROM {table} WHERE track_id = 't1'")
                ),
                1,
                "{table} keeps t1"
            );
            assert_eq!(
                count(
                    &conn,
                    &format!("SELECT COUNT(*) FROM {table} WHERE track_id = 't2'")
                ),
                0,
                "{table} drops t2"
            );
        }
        // Tables without a track_id are never touched.
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sb_settings"), 1);
    }

    #[test]
    fn failed_sync_leaves_previous_local_db() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1", "t2"]));
        conn.execute("INSERT INTO sb_peaks VALUES ('t2', x'00', 1.0, 1)", [])
            .unwrap();

        // A duplicate Cue id violates the primary key part-way through the Sync.
        let mut bad = snapshot(&["t1"]);
        bad.cues.push(bad.cues[0].clone());
        assert!(replace_library(&mut conn, &bad, &mut |_| {}).is_err());

        assert_eq!(count(&conn, "SELECT COUNT(*) FROM rb_track"), 2);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM rb_cue"), 2);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sb_peaks"), 1);
    }

    #[test]
    fn reads_tree_in_order() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        let tree = playlist_tree(&conn).unwrap();
        let names: Vec<_> = tree.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["Folder", "Smart"]);
        assert_eq!(tree[0].kind, PlaylistNodeKind::Folder);
        assert_eq!(tree[1].kind, PlaylistNodeKind::Smart);
        let children: Vec<_> = tree[0].children.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(children, ["First", "Second"]);
    }

    #[test]
    fn reads_playlist_tracks_in_entry_order() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1", "t2", "t3"]));
        let ids: Vec<_> = playlist_tracks(&conn, "p1")
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, ["t3", "t2", "t1"]);
        let t = &playlist_tracks(&conn, "p1").unwrap()[0];
        assert_eq!(
            (t.artist.as_str(), t.key.as_str(), t.album.as_deref()),
            ("Artist", "Am", None)
        );
        assert!(playlist_tracks(&conn, "f").unwrap().is_empty());
    }

    #[test]
    fn reports_tracks_and_cues_progress() {
        let mut conn = db();
        let mut seen = Vec::new();
        replace_library(&mut conn, &snapshot(&["t1", "t2"]), &mut |p| seen.push(p)).unwrap();
        let last = |phase| {
            seen.iter()
                .rev()
                .find(|p| p.phase == phase)
                .copied()
                .unwrap()
        };
        assert_eq!(
            (last(Phase::Tracks).done, last(Phase::Tracks).total),
            (2, 2)
        );
        assert_eq!((last(Phase::Cues).done, last(Phase::Cues).total), (2, 2));
    }

    #[test]
    fn reads_file_paths_in_request_order() {
        let mut conn = db();
        let mut snap = snapshot(&["t1", "t2"]);
        snap.tracks[1].file_path = Some("E:/Music/b.mp3".into());
        sync(&mut conn, &snap);
        let paths = track_file_paths(&conn, vec!["t2".into(), "t1".into(), "gone".into()]).unwrap();
        assert_eq!(
            paths,
            [
                ("t2".to_owned(), Some("E:/Music/b.mp3".to_owned())),
                ("t1".to_owned(), None),
                ("gone".to_owned(), None),
            ]
        );
    }

    #[test]
    fn empty_until_first_sync() {
        let mut conn = db();
        assert!(is_empty(&conn).unwrap());
        sync(&mut conn, &snapshot(&["t1"]));
        assert!(!is_empty(&conn).unwrap());
    }

    #[test]
    fn track_source_for_playback() {
        let mut conn = db();
        let mut snap = snapshot(&["t1", "t2"]);
        snap.tracks[0].file_path = Some("E:\\Music\\a.aiff".into());
        snap.tracks[0].length_sec = Some(245);
        sync(&mut conn, &snap);
        assert_eq!(
            track_source(&conn, "t1").unwrap(),
            Some((Some("E:\\Music\\a.aiff".into()), Some(245)))
        );
        assert_eq!(track_source(&conn, "t2").unwrap(), Some((None, None)));
        assert_eq!(track_source(&conn, "nope").unwrap(), None);
    }

    #[test]
    fn peaks_round_trip() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        assert!(!has_peaks(&conn, "t1", 1).unwrap());
        assert!(write_peaks(&conn, "t1", &[1, 2, 3, 4], 245.5, 1).unwrap());
        assert!(has_peaks(&conn, "t1", 1).unwrap());
        assert_eq!(
            read_peaks(&conn, "t1", 1).unwrap(),
            Some((vec![1, 2, 3, 4], 245.5))
        );
        // Writing again replaces the row.
        assert!(write_peaks(&conn, "t1", &[9], 1.0, 1).unwrap());
        assert_eq!(read_peaks(&conn, "t1", 1).unwrap(), Some((vec![9], 1.0)));
    }

    #[test]
    fn peaks_from_another_version_count_as_missing() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        write_peaks(&conn, "t1", &[1, 2], 1.0, 1).unwrap();
        assert!(!has_peaks(&conn, "t1", 2).unwrap());
        assert_eq!(read_peaks(&conn, "t1", 2).unwrap(), None);
    }

    #[test]
    fn peaks_for_unknown_track_are_not_written() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        assert!(!write_peaks(&conn, "gone", &[1, 2], 1.0, 1).unwrap());
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sb_peaks"), 0);
    }

    #[test]
    fn beat_grid_round_trip() {
        let mut conn = db();
        let mut snap = snapshot(&["t1", "t2"]);
        snap.tracks[0].anlz_path = Some("C:/rb/share/ANLZ0000.DAT".into());
        sync(&mut conn, &snap);
        assert_eq!(
            track_anlz_path(&conn, "t1").unwrap().as_deref(),
            Some("C:/rb/share/ANLZ0000.DAT")
        );
        assert_eq!(track_anlz_path(&conn, "t2").unwrap(), None);
        assert_eq!(track_anlz_path(&conn, "nope").unwrap(), None);

        assert_eq!(read_beat_grid(&conn, "t1").unwrap(), None);
        assert!(write_beat_grid(&conn, "t1", "a.DAT", 42, &[1, 2, 3, 4, 5]).unwrap());
        assert_eq!(
            read_beat_grid(&conn, "t1").unwrap(),
            Some(("a.DAT".into(), 42, vec![1, 2, 3, 4, 5]))
        );
        // Writing again replaces the row; an empty grid is stored too.
        assert!(write_beat_grid(&conn, "t1", "a.DAT", 43, &[]).unwrap());
        assert_eq!(
            read_beat_grid(&conn, "t1").unwrap(),
            Some(("a.DAT".into(), 43, vec![]))
        );
    }

    #[test]
    fn beat_grid_for_unknown_track_is_not_written() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        assert!(!write_beat_grid(&conn, "gone", "a.DAT", 1, &[1]).unwrap());
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sb_beat_grid"), 0);
    }

    #[test]
    fn migrates_old_rb_track_without_anlz_path() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE rb_track (
                id TEXT PRIMARY KEY, title TEXT, artist_id TEXT, album_id TEXT, key_id TEXT,
                bpm REAL, length_sec INTEGER, bitrate INTEGER, rating INTEGER, file_path TEXT
             );
             INSERT INTO rb_track (id, title) VALUES ('old', 'Old');",
        )
        .unwrap();
        init(&conn).unwrap();
        // Running init again is a no-op.
        init(&conn).unwrap();
        assert_eq!(track_anlz_path(&conn, "old").unwrap(), None);
        let mut snap = snapshot(&["t1"]);
        snap.tracks[0].anlz_path = Some("x.DAT".into());
        sync(&mut conn, &snap);
        assert_eq!(
            track_anlz_path(&conn, "t1").unwrap().as_deref(),
            Some("x.DAT")
        );
    }

    #[test]
    fn migrates_old_analysis_queue_without_phase() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE sb_analysis_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT, track_id TEXT NOT NULL,
                status TEXT NOT NULL, error TEXT, queued_at INTEGER NOT NULL,
                started_at INTEGER, finished_at INTEGER
             );
             INSERT INTO sb_analysis_queue (track_id, status, queued_at) VALUES ('t1', 'running', 1);",
        )
        .unwrap();
        init(&conn).unwrap();
        init(&conn).unwrap();
        let phase = crate::analysis::Phase::Analysing {
            engine: "essentia".into(),
            aspects: vec![Aspect::Bpm],
        };
        set_analysis_phase(&conn, 1, &phase).unwrap();
        let stored: (String, String, String) = conn
            .query_row(
                "SELECT phase, phase_engine, phase_aspects FROM sb_analysis_queue WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            stored,
            ("analysing".into(), "essentia".into(), r#"["bpm"]"#.into())
        );
        reset_running_analysis(&conn).unwrap();
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM sb_analysis_queue WHERE phase IS NULL AND phase_engine IS NULL AND phase_aspects IS NULL"
            ),
            1
        );
    }

    #[test]
    fn migrates_old_analysis_history_without_run_id() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE sb_analysis_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT, track_id TEXT NOT NULL,
                queue_item_id INTEGER, engine TEXT, engine_version TEXT,
                status TEXT NOT NULL, error_kind TEXT, error TEXT,
                decode_ms INTEGER, analyse_ms INTEGER, total_ms INTEGER,
                finished_at INTEGER NOT NULL
             );
             INSERT INTO sb_analysis_history (track_id, status, finished_at) VALUES ('t1', 'done', 1);",
        )
        .unwrap();
        init(&conn).unwrap();
        init(&conn).unwrap();
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM sb_analysis_history WHERE run_id IS NULL AND audio_sec IS NULL"
            ),
            1,
            "older rows have no run id"
        );
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM sb_analysis_phase_timing"),
            0
        );
    }

    #[test]
    fn reads_track_cues_in_position_order() {
        let mut conn = db();
        let mut snap = snapshot(&["t1", "t2"]);
        snap.cues.push(Cue {
            id: "c-early".into(),
            track_id: "t1".into(),
            position_sec: 0.5,
            end_sec: Some(4.5),
            kind: 0,
            color: Some("#FF0000".into()),
            comment: Some("Loop".into()),
        });
        sync(&mut conn, &snap);
        let cues = track_cues(&conn, "t1").unwrap();
        let ids: Vec<_> = cues.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["c-early", "c-t1"]);
        assert_eq!(cues[0].end_sec, Some(4.5));
        assert_eq!(cues[0].color.as_deref(), Some("#FF0000"));
        assert!(track_cues(&conn, "nope").unwrap().is_empty());
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| (*s).to_owned()).collect()
    }

    fn wanted(engine: &str, aspects: &[Aspect]) -> WantedEngine {
        WantedEngine {
            id: engine.into(),
            version: "v1".into(),
            aspects: aspects.to_vec(),
        }
    }

    fn any_engine() -> Vec<WantedEngine> {
        vec![wanted("essentia", &Aspect::ALL)]
    }

    #[test]
    fn queue_items_keep_the_engines_and_aspects_they_were_queued_with() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1", "t2"]));
        enqueue_analysis(
            &mut conn,
            &ids(&["t1"]),
            &[wanted("fake", &[Aspect::Key])],
            false,
            1,
        )
        .unwrap();
        // Queued by a SyncBox from before Engines and Aspects were stored.
        conn.execute(
            "INSERT INTO sb_analysis_queue (track_id, status, queued_at) VALUES ('t2', 'pending', 1)",
            [],
        )
        .unwrap();
        let first = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        assert_eq!(
            first.engine_aspects,
            Some(vec![plan("fake", &[Aspect::Key])])
        );
        assert_eq!(first.engines, Some(ids(&["fake"])));
        assert_eq!(first.aspects, Some(vec![Aspect::Key]));
        let old = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        assert_eq!(
            (old.engine_aspects, old.engines, old.aspects),
            (None, None, None)
        );
    }

    fn plan(engine: &str, aspects: &[Aspect]) -> EngineAspects {
        EngineAspects {
            engine: engine.into(),
            aspects: aspects.to_vec(),
        }
    }

    #[test]
    fn enqueue_leaves_out_a_stored_aspect_for_that_engine_only() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        conn.execute_batch(
            "INSERT INTO sb_analysis_result (track_id, engine, aspect, value, engine_version, analysed_at)
                 VALUES ('t1', 'a', 'bpm', 120.0, 'v1', 1);",
        )
        .unwrap();
        let wanted = [
            wanted("a", &[Aspect::Bpm, Aspect::Key]),
            wanted("b", &[Aspect::Bpm, Aspect::Genre]),
        ];
        enqueue_analysis(&mut conn, &ids(&["t1"]), &wanted, false, 1).unwrap();
        let item = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        assert_eq!(
            item.engine_aspects,
            Some(vec![
                plan("a", &[Aspect::Key]),
                plan("b", &[Aspect::Bpm, Aspect::Genre]),
            ])
        );
        // The old shape merges them.
        assert_eq!(item.engines, Some(ids(&["a", "b"])));
        assert_eq!(
            item.aspects,
            Some(vec![Aspect::Bpm, Aspect::Key, Aspect::Genre])
        );
    }

    #[test]
    fn enqueue_leaves_out_an_engine_with_every_aspect_stored() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        conn.execute_batch(
            "INSERT INTO sb_analysis_result (track_id, engine, aspect, value, engine_version, analysed_at)
                 VALUES ('t1', 'a', 'bpm', 120.0, 'v1', 1),
                        ('t1', 'a', 'key', 'Am', 'v1', 1);",
        )
        .unwrap();
        let wanted = [
            wanted("a", &[Aspect::Bpm, Aspect::Key]),
            wanted("b", &[Aspect::Bpm]),
        ];
        enqueue_analysis(&mut conn, &ids(&["t1"]), &wanted, false, 1).unwrap();
        let item = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        assert_eq!(item.engine_aspects, Some(vec![plan("b", &[Aspect::Bpm])]));
        assert_eq!(item.engines, Some(ids(&["b"])));
        assert_eq!(item.aspects, Some(vec![Aspect::Bpm]));
    }

    #[test]
    fn settings_round_trip_and_survive_a_sync() {
        let mut conn = db();
        assert_eq!(read_setting(&conn, "analysis.parallelism").unwrap(), None);
        write_setting(&conn, "analysis.parallelism", "3").unwrap();
        write_setting(&conn, "analysis.parallelism", "4").unwrap();
        sync(&mut conn, &snapshot(&["t1"]));
        assert_eq!(
            read_setting(&conn, "analysis.parallelism")
                .unwrap()
                .as_deref(),
            Some("4")
        );
    }

    #[test]
    fn enqueue_skips_unknown_and_active_tracks() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1", "t2"]));
        assert_eq!(
            enqueue_analysis(
                &mut conn,
                &ids(&["t1", "gone", "t2"]),
                &any_engine(),
                false,
                5
            )
            .unwrap(),
            Enqueued {
                queued: 2,
                skipped: 0,
                already: 0
            }
        );
        assert_eq!(
            enqueue_analysis(&mut conn, &ids(&["t1"]), &any_engine(), false, 6).unwrap(),
            Enqueued {
                queued: 0,
                skipped: 0,
                already: 1
            }
        );
        // Once finished, a Track can be queued again.
        conn.execute(
            "UPDATE sb_analysis_queue SET status = 'done' WHERE track_id = 't1'",
            [],
        )
        .unwrap();
        assert_eq!(
            enqueue_analysis(&mut conn, &ids(&["t1"]), &any_engine(), false, 7)
                .unwrap()
                .queued,
            1
        );
    }

    #[test]
    fn claims_oldest_pending_first_and_resets_running() {
        let mut conn = db();
        let mut snap = snapshot(&["t1", "t2"]);
        snap.tracks[1].file_path = Some("E:/b.mp3".into());
        sync(&mut conn, &snap);
        enqueue_analysis(&mut conn, &ids(&["t2", "t1"]), &any_engine(), false, 1).unwrap();

        let first = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        assert_eq!(
            (first.track_id.as_str(), first.file_path.as_deref()),
            ("t2", Some("E:/b.mp3"))
        );
        let second = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        assert_eq!(second.track_id, "t1");
        assert_eq!(claim_next_analysis(&mut conn, 2).unwrap(), None);

        assert_eq!(reset_running_analysis(&conn).unwrap(), 2);
        assert_eq!(
            claim_next_analysis(&mut conn, 3).unwrap().unwrap().item_id,
            first.item_id
        );
    }

    #[test]
    fn finish_writes_results_history_and_status() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        enqueue_analysis(&mut conn, &ids(&["t1"]), &any_engine(), false, 1).unwrap();
        let item = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        let finished = FinishedItem {
            item_id: item.item_id,
            track_id: "t1".into(),
            status: "done",
            error: None,
            results: vec![
                NewResult {
                    engine: "essentia".into(),
                    engine_version: "v1".into(),
                    aspect: "bpm",
                    value: rusqlite::types::Value::Real(124.0),
                    confidence: Some(0.9),
                },
                NewResult {
                    engine: "essentia".into(),
                    engine_version: "v1".into(),
                    aspect: "key",
                    value: rusqlite::types::Value::Text("Am".into()),
                    confidence: None,
                },
            ],
            history: vec![
                NewHistory {
                    engine: Some("essentia".into()),
                    status: "done",
                    decode_ms: Some(10),
                    analyse_ms: Some(20),
                    total_ms: Some(31),
                    ..Default::default()
                },
                NewHistory {
                    engine: Some("other".into()),
                    status: "done",
                    ..Default::default()
                },
            ],
            audio_sec: Some(2.5),
            timings: vec![
                NewPhaseTiming {
                    phase: "checking",
                    engine: None,
                    engine_version: None,
                    aspects: None,
                    ms: 1,
                },
                NewPhaseTiming {
                    phase: "analysing",
                    engine: Some("essentia".into()),
                    engine_version: Some("v1".into()),
                    aspects: Some(vec![Aspect::Bpm, Aspect::Key]),
                    ms: 20,
                },
            ],
            now: 3,
        };
        assert!(finish_analysis(&mut conn, &finished).unwrap());
        assert!(finish_analysis(&mut conn, &finished).unwrap());

        // Each finish is one run: its history rows share a run id, which
        // its Phase Timings carry.
        let runs: Vec<(i64, i64, f64)> = conn
            .prepare(
                "SELECT run_id, COUNT(*), audio_sec FROM sb_analysis_history
                 GROUP BY run_id ORDER BY run_id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert_ne!(runs[0].0, runs[1].0);
        assert!(
            runs.iter().all(|&(_, n, sec)| n == 2 && sec == 2.5),
            "{runs:?}"
        );
        type Timing = (
            i64,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            i64,
        );
        let timings: Vec<Timing> = conn
            .prepare(
                "SELECT run_id, phase, engine, engine_version, aspects, ms
                 FROM sb_analysis_phase_timing WHERE track_id = 't1' ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let run = |run_id: i64| {
            [
                (run_id, "checking".into(), None, None, None, 1),
                (
                    run_id,
                    "analysing".into(),
                    Some("essentia".into()),
                    Some("v1".into()),
                    Some(r#"["bpm","key"]"#.into()),
                    20,
                ),
            ]
        };
        assert_eq!(timings, [run(runs[0].0), run(runs[1].0)].concat());

        let results = analysis_results(&conn, &ids(&["t1", "gone"])).unwrap();
        assert_eq!(results.len(), 2, "re-running replaces results");
        assert_eq!(results[0].value, serde_json::json!(124.0));
        assert_eq!(results[1].value, serde_json::json!("Am"));
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM sb_analysis_history"),
            4,
            "history is appended"
        );
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM sb_analysis_queue WHERE status = 'done' AND finished_at = 3"
            ),
            1
        );
    }

    #[test]
    fn fingerprints_are_left_out_of_the_track_tables_results() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        conn.execute_batch(
            "INSERT INTO sb_analysis_result (track_id, engine, aspect, value, engine_version, analysed_at)
             VALUES ('t1', 'syncbox', 'bitrate', 320.0, 'v1', 1),
                    ('t1', 'syncbox', 'fingerprint', '{}', 'v1', 1);",
        )
        .unwrap();
        let results = analysis_results(&conn, &ids(&["t1"])).unwrap();
        let aspects: Vec<_> = results.iter().map(|r| r.aspect.as_str()).collect();
        assert_eq!(aspects, ["bitrate"]);
    }

    #[test]
    fn ranked_genre_round_trips_as_a_json_array() {
        use crate::analysis::RankedLabel;
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        enqueue_analysis(&mut conn, &ids(&["t1"]), &any_engine(), false, 1).unwrap();
        let item = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        let labels = vec![
            RankedLabel {
                label: "Electronic---Drum n Bass".into(),
                confidence: 0.625,
            },
            RankedLabel {
                label: "Electronic---Jungle".into(),
                confidence: 0.25,
            },
        ];
        let finished = FinishedItem {
            item_id: item.item_id,
            track_id: "t1".into(),
            status: "done",
            error: None,
            results: vec![NewResult {
                engine: "essentia".into(),
                engine_version: "v1".into(),
                aspect: "genre",
                value: AspectValue::Ranked(labels).into(),
                confidence: Some(0.625),
            }],
            history: Vec::new(),
            audio_sec: None,
            timings: Vec::new(),
            now: 3,
        };
        assert!(finish_analysis(&mut conn, &finished).unwrap());

        let results = analysis_results(&conn, &ids(&["t1"])).unwrap();
        assert_eq!(
            results[0].value,
            serde_json::json!([
                {"label": "Electronic---Drum n Bass", "confidence": 0.625},
                {"label": "Electronic---Jungle", "confidence": 0.25},
            ])
        );
        assert_eq!(results[0].confidence, Some(0.625));
    }

    #[test]
    fn essentia_energy_sits_next_to_another_engines_energy() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        let energy = |engine: &str, version: &str, value: f64| NewResult {
            engine: engine.into(),
            engine_version: version.into(),
            aspect: "energy",
            value: rusqlite::types::Value::Real(value),
            confidence: None,
        };
        let finish = |conn: &mut Connection, now: i64, results: Vec<NewResult>| {
            enqueue_analysis(conn, &ids(&["t1"]), &any_engine(), false, now).unwrap();
            let item = claim_next_analysis(conn, now).unwrap().unwrap();
            let finished = FinishedItem {
                item_id: item.item_id,
                track_id: "t1".into(),
                status: "done",
                error: None,
                results,
                history: Vec::new(),
                audio_sec: None,
                timings: Vec::new(),
                now,
            };
            assert!(finish_analysis(conn, &finished).unwrap());
        };
        finish(
            &mut conn,
            1,
            vec![
                energy("other", "1", 0.7),
                energy("essentia", "discogs-effnet-bsdynamic-1+3", 0.4),
            ],
        );
        let rows = |conn: &Connection| -> Vec<(String, String, f64, String)> {
            conn.prepare(
                "SELECT engine, aspect, value, engine_version FROM sb_analysis_result
                 WHERE track_id = 't1' ORDER BY engine",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        let expected = |essentia: f64| {
            vec![
                (
                    "essentia".to_string(),
                    "energy".to_string(),
                    essentia,
                    "discogs-effnet-bsdynamic-1+3".to_string(),
                ),
                (
                    "other".to_string(),
                    "energy".to_string(),
                    0.7,
                    "1".to_string(),
                ),
            ]
        };
        assert_eq!(rows(&conn), expected(0.4));

        // A later essentia-only run replaces only essentia's energy.
        conn.execute(
            "UPDATE sb_analysis_queue SET status = 'done' WHERE track_id = 't1'",
            [],
        )
        .unwrap();
        finish(
            &mut conn,
            2,
            vec![energy("essentia", "discogs-effnet-bsdynamic-1+3", 0.5)],
        );
        assert_eq!(rows(&conn), expected(0.5));

        let results = analysis_results(&conn, &ids(&["t1"])).unwrap();
        let read: Vec<_> = results
            .iter()
            .map(|r| (r.engine.as_str(), r.aspect.as_str(), r.value.clone()))
            .collect();
        assert_eq!(
            read,
            [
                ("essentia", "energy", serde_json::json!(0.5)),
                ("other", "energy", serde_json::json!(0.7)),
            ]
        );
    }

    #[test]
    fn essentia_key_sits_next_to_another_engines_key() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        let key = |engine: &str, version: &str, value: &str| NewResult {
            engine: engine.into(),
            engine_version: version.into(),
            aspect: "key",
            value: rusqlite::types::Value::Text(value.into()),
            confidence: Some(0.8),
        };
        enqueue_analysis(&mut conn, &ids(&["t1"]), &any_engine(), false, 1).unwrap();
        let item = claim_next_analysis(&mut conn, 1).unwrap().unwrap();
        let finished = FinishedItem {
            item_id: item.item_id,
            track_id: "t1".into(),
            status: "done",
            error: None,
            results: vec![
                key("other", "1", "Am"),
                key("essentia", "discogs-effnet-bsdynamic-1+5", "C"),
            ],
            history: Vec::new(),
            audio_sec: None,
            timings: Vec::new(),
            now: 1,
        };
        assert!(finish_analysis(&mut conn, &finished).unwrap());

        let results = analysis_results(&conn, &ids(&["t1"])).unwrap();
        let read: Vec<_> = results
            .iter()
            .map(|r| (r.engine.as_str(), r.aspect.as_str(), r.value.clone()))
            .collect();
        assert_eq!(
            read,
            [
                ("essentia", "key", serde_json::json!("C")),
                ("other", "key", serde_json::json!("Am")),
            ]
        );
    }

    #[test]
    fn a_legacy_plain_text_genre_reads_back_as_one_label() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1"]));
        conn.execute_batch(
            "INSERT INTO sb_analysis_result (track_id, engine, aspect, value, confidence, engine_version, analysed_at)
                 VALUES ('t1', 'essentia', 'genre', 'rock', 0.4, 'v1', 1),
                        ('t1', 'essentia', 'key', 'Am', 0.4, 'v1', 1);",
        )
        .unwrap();
        let results = analysis_results(&conn, &ids(&["t1"])).unwrap();
        assert_eq!(
            results[0].value,
            serde_json::json!([{"label": "rock", "confidence": 0.4}])
        );
        assert_eq!(results[1].value, serde_json::json!("Am"));
    }

    #[test]
    fn finish_for_removed_track_writes_nothing() {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1", "t2"]));
        enqueue_analysis(&mut conn, &ids(&["t2"]), &any_engine(), false, 1).unwrap();
        let item = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        sync(&mut conn, &snapshot(&["t1"]));
        let finished = FinishedItem {
            item_id: item.item_id,
            track_id: "t2".into(),
            status: "done",
            error: None,
            results: vec![NewResult {
                engine: "essentia".into(),
                engine_version: "v1".into(),
                aspect: "bpm",
                value: rusqlite::types::Value::Real(124.0),
                confidence: None,
            }],
            history: vec![NewHistory {
                status: "done",
                ..Default::default()
            }],
            audio_sec: Some(1.0),
            timings: vec![NewPhaseTiming {
                phase: "checking",
                engine: None,
                engine_version: None,
                aspects: None,
                ms: 1,
            }],
            now: 3,
        };
        assert!(!finish_analysis(&mut conn, &finished).unwrap());
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sb_analysis_result"), 0);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sb_analysis_history"), 0);
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM sb_analysis_phase_timing"),
            0
        );
    }

    /// A queue of: t1 done (took 40 ms, before this batch), t2 failed and t3
    /// done (both in this batch), t4 running, t5 and t6 pending.
    fn queue_db() -> Connection {
        let conn = test_support::synced_db(&["t1", "t2", "t3", "t4", "t5", "t6"]);
        conn.execute_batch(
            "INSERT INTO sb_analysis_queue
                 (id, track_id, status, phase, phase_engine, error, queued_at, started_at, finished_at)
             VALUES
                 (1, 't1', 'done', NULL, NULL, NULL, 1, 10, 50),
                 (2, 't2', 'failed', NULL, NULL, 'Could not decode', 100, 110, 120),
                 (3, 't3', 'done', NULL, NULL, NULL, 100, 120, 140),
                 (4, 't4', 'running', 'analysing', 'essentia', NULL, 100, 140, NULL),
                 (5, 't5', 'pending', NULL, NULL, NULL, 100, NULL, NULL),
                 (6, 't6', 'pending', NULL, NULL, NULL, 100, NULL, NULL);
             UPDATE sb_analysis_queue SET phase_aspects = '[\"bpm\",\"key\"]' WHERE id = 4;",
        )
        .unwrap();
        conn
    }

    #[test]
    fn summarises_the_queue_and_the_current_batch() {
        let conn = queue_db();
        assert_eq!(
            analysis_summary(&conn, 1, false).unwrap(),
            QueueSummary {
                running: 1,
                queued: 2,
                done: 2,
                failed: 1,
                canceled: 0,
                killed: 0,
                state: "running",
                batch_finished: 2,
                batch_total: 5,
                recent_ms: vec![20, 40],
                running_started_at: vec![140],
                parallelism: 1,
            }
        );
    }

    #[test]
    fn an_idle_queue_has_no_batch() {
        let conn = test_support::synced_db(&["t1"]);
        let summary = analysis_summary(&conn, 1, true).unwrap();
        assert_eq!((summary.batch_finished, summary.batch_total), (0, 0));
        assert!(summary.recent_ms.is_empty());
        assert_eq!(
            summary.state, "idle",
            "a pause on an empty queue shows idle"
        );
    }

    #[test]
    fn a_paused_queue_with_items_says_so() {
        let conn = queue_db();
        assert_eq!(analysis_summary(&conn, 1, true).unwrap().state, "paused");
    }

    #[test]
    fn canceled_and_killed_items_are_counted_and_listed_as_stopped() {
        let conn = queue_db();
        conn.execute_batch(
            "UPDATE sb_analysis_queue SET status = 'canceled', finished_at = 150 WHERE id = 5;
             UPDATE sb_analysis_queue SET status = 'killed', finished_at = 160 WHERE id = 4;",
        )
        .unwrap();
        let summary = analysis_summary(&conn, 1, false).unwrap();
        assert_eq!((summary.canceled, summary.killed), (1, 1));
        assert_eq!(
            (summary.batch_finished, summary.batch_total),
            (4, 5),
            "stopped items count as finished in the batch"
        );
        let (total, items) = analysis_items(&conn, QueueFilter::Stopped, 0, 100).unwrap();
        assert_eq!(total, 2);
        assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), [4, 5]);
    }

    /// Pending Tracks in queue order.
    fn queued(conn: &Connection) -> Vec<String> {
        let (_, items) = analysis_items(conn, QueueFilter::Queued, 0, 100).unwrap();
        items.into_iter().map(|i| i.track_id).collect()
    }

    #[test]
    fn moves_pending_items_in_queue_order() {
        let mut conn = test_support::synced_db(&["t1", "t2", "t3", "t4"]);
        enqueue_analysis(
            &mut conn,
            &ids(&["t1", "t2", "t3", "t4"]),
            &any_engine(),
            false,
            1,
        )
        .unwrap();
        let id = |t: &str| -> i64 {
            conn.query_row(
                "SELECT id FROM sb_analysis_queue WHERE track_id = ?1",
                [t],
                |r| r.get(0),
            )
            .unwrap()
        };
        let (t1, t3, t4) = (id("t1"), id("t3"), id("t4"));
        assert!(move_pending_analysis(&mut conn, t3, QueueMove::Up).unwrap());
        assert_eq!(queued(&conn), ["t1", "t3", "t2", "t4"]);
        assert!(move_pending_analysis(&mut conn, t3, QueueMove::Down).unwrap());
        assert_eq!(queued(&conn), ["t1", "t2", "t3", "t4"]);
        assert!(move_pending_analysis(&mut conn, t4, QueueMove::Front).unwrap());
        assert_eq!(queued(&conn), ["t4", "t1", "t2", "t3"]);
        // At an end already.
        assert!(!move_pending_analysis(&mut conn, t4, QueueMove::Up).unwrap());
        assert!(!move_pending_analysis(&mut conn, t4, QueueMove::Front).unwrap());
        assert!(!move_pending_analysis(&mut conn, t3, QueueMove::Down).unwrap());
        // New items join at the back.
        enqueue_analysis(&mut conn, &ids(&["t1"]), &any_engine(), false, 1).unwrap();
        conn.execute(
            "UPDATE sb_analysis_queue SET status = 'done' WHERE id = ?1",
            [t1],
        )
        .unwrap();
        assert_eq!(queued(&conn), ["t4", "t2", "t3"]);
        assert_eq!(
            claim_next_analysis(&mut conn, 2).unwrap().unwrap().item_id,
            t4
        );
        // A running item can't move.
        assert!(!move_pending_analysis(&mut conn, t4, QueueMove::Down).unwrap());
    }

    #[test]
    fn puts_pending_items_first_in_the_order_given() {
        let tracks = ["t1", "t2", "t3", "t4", "t5"];
        let mut conn = test_support::synced_db(&tracks);
        enqueue_analysis(&mut conn, &ids(&tracks), &any_engine(), false, 1).unwrap();
        let id = |t: &str| -> i64 {
            conn.query_row(
                "SELECT id FROM sb_analysis_queue WHERE track_id = ?1",
                [t],
                |r| r.get(0),
            )
            .unwrap()
        };
        let (t1, t2, t4, t5) = (id("t1"), id("t2"), id("t4"), id("t5"));
        // t1 runs, so it can't move; t4 is given twice.
        let claimed = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        assert_eq!(claimed.item_id, t1);
        assert!(put_pending_first(&conn, &[t5, t1, t4, t5, 999]).unwrap());
        assert_eq!(queued(&conn), ["t5", "t4", "t2", "t3"]);
        // Already first in that order: nothing moves or is written.
        conn.execute_batch(
            "CREATE TABLE writes (n INTEGER);
             CREATE TRIGGER count_writes AFTER UPDATE OF position ON sb_analysis_queue
             BEGIN INSERT INTO writes VALUES (1); END;",
        )
        .unwrap();
        assert!(!put_pending_first(&conn, &[t5, t4]).unwrap());
        assert!(!put_pending_first(&conn, &[]).unwrap());
        assert_eq!(test_support::count(&conn, "SELECT COUNT(*) FROM writes"), 0);
        // Only rows whose position changes are written.
        assert!(put_pending_first(&conn, &[t2]).unwrap());
        assert_eq!(queued(&conn), ["t2", "t5", "t4", "t3"]);
        assert_eq!(test_support::count(&conn, "SELECT COUNT(*) FROM writes"), 3);
        // New items still join at the back.
        conn.execute(
            "UPDATE sb_analysis_queue SET status = 'done' WHERE id = ?1",
            [t1],
        )
        .unwrap();
        enqueue_analysis(&mut conn, &ids(&["t1"]), &any_engine(), true, 1).unwrap();
        assert_eq!(queued(&conn), ["t2", "t5", "t4", "t3", "t1"]);
    }

    #[test]
    fn an_item_is_not_claimed_while_its_track_runs_another() {
        let mut conn = test_support::synced_db(&["t1", "t2"]);
        enqueue_analysis(&mut conn, &ids(&["t1", "t2"]), &any_engine(), false, 1).unwrap();
        let first = claim_next_analysis(&mut conn, 2).unwrap().unwrap();
        assert_eq!(first.track_id, "t1");
        let follow_up = insert_pending_item(&conn, "t1", &[], 3).unwrap();
        assert!(put_pending_first(&conn, &[follow_up]).unwrap());
        assert_eq!(queued(&conn), ["t1", "t2"]);
        let next = claim_next_analysis(&mut conn, 4).unwrap().unwrap();
        assert_eq!(next.track_id, "t2", "t1's follow-up waits");
        assert!(claim_next_analysis(&mut conn, 5).unwrap().is_none());
        conn.execute(
            "UPDATE sb_analysis_queue SET status = 'done' WHERE id = ?1",
            [first.item_id],
        )
        .unwrap();
        let last = claim_next_analysis(&mut conn, 6).unwrap().unwrap();
        assert_eq!(last.item_id, follow_up);
    }

    #[test]
    fn retry_puts_each_tracks_newest_failure_back_at_the_end() {
        let mut conn = test_support::synced_db(&["t1", "t2", "t3", "t4"]);
        conn.execute_batch(
            "INSERT INTO sb_analysis_queue (id, track_id, status, error, queued_at, started_at, finished_at, engines)
             VALUES
                 (1, 't1', 'failed', 'old', 1, 2, 3, NULL),
                 (2, 't2', 'failed', 'boom', 1, 2, 3, '[\"essentia\"]'),
                 (3, 't1', 'failed', 'new', 1, 2, 3, NULL),
                 (4, 't3', 'failed', 'boom', 1, 2, 3, NULL),
                 (5, 't3', 'pending', NULL, 1, NULL, NULL, NULL),
                 (6, 't4', 'pending', NULL, 1, NULL, NULL, NULL);",
        )
        .unwrap();
        assert_eq!(retry_failed_analysis(&mut conn).unwrap(), 2);
        assert_eq!(queued(&conn), ["t3", "t4", "t2", "t1"]);
        type Row = (i64, String, Option<String>, Option<i64>, Option<String>);
        let rows: Vec<Row> = conn
            .prepare(
                "SELECT id, status, error, started_at, engines FROM sb_analysis_queue
                 WHERE id IN (2, 3) ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                (
                    2,
                    "pending".into(),
                    None,
                    None,
                    Some("[\"essentia\"]".into())
                ),
                (3, "pending".into(), None, None, None),
            ]
        );
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM sb_analysis_queue WHERE status = 'failed'"
            ),
            0,
            "older failures of a retried or queued Track are removed"
        );
    }

    #[test]
    fn clears_finished_and_pending_items() {
        let conn = queue_db();
        conn.execute(
            "INSERT INTO sb_analysis_history (track_id, queue_item_id, status, finished_at)
             VALUES ('t1', 1, 'done', 50)",
            [],
        )
        .unwrap();
        assert_eq!(clear_finished_analysis(&conn).unwrap(), 3);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM sb_analysis_history"), 1);
        assert!(remove_pending_analysis(&conn, 5).unwrap());
        assert!(!remove_pending_analysis(&conn, 4).unwrap(), "4 is running");
        assert_eq!(clear_pending_analysis(&conn).unwrap(), 1);
        let left: Vec<String> = conn
            .prepare("SELECT status FROM sb_analysis_queue")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(left, ["running"]);
    }

    #[test]
    fn lists_running_then_queued_then_most_recently_finished() {
        let conn = queue_db();
        let (total, items) = analysis_items(&conn, QueueFilter::All, 0, 100).unwrap();
        assert_eq!(total, 6);
        let order: Vec<(i64, &str)> = items.iter().map(|i| (i.id, i.status.as_str())).collect();
        assert_eq!(
            order,
            [
                (4, "running"),
                (5, "queued"),
                (6, "queued"),
                (3, "done"),
                (2, "failed"),
                (1, "done"),
            ]
        );
        let running = &items[0];
        assert_eq!(
            (
                running.title.as_str(),
                running.artist.as_str(),
                running.phase.as_deref(),
                running.engine.as_deref(),
                running.started_at
            ),
            (
                "Title t4",
                "Artist",
                Some("analysing"),
                Some("essentia"),
                Some(140)
            )
        );
        assert_eq!(running.aspects, Some(vec![Aspect::Bpm, Aspect::Key]));
        assert_eq!(items[1].aspects, None);
        assert_eq!(items[4].error.as_deref(), Some("Could not decode"));
    }

    #[test]
    fn pages_and_filters_queue_items() {
        let conn = queue_db();
        let (total, page) = analysis_items(&conn, QueueFilter::All, 2, 2).unwrap();
        assert_eq!(total, 6);
        assert_eq!(page.iter().map(|i| i.id).collect::<Vec<_>>(), [6, 3]);

        let ids = |f| {
            let (total, items) = analysis_items(&conn, f, 0, 100).unwrap();
            (total, items.iter().map(|i| i.id).collect::<Vec<_>>())
        };
        assert_eq!(ids(QueueFilter::Running), (1, vec![4]));
        assert_eq!(ids(QueueFilter::Queued), (2, vec![5, 6]));
        assert_eq!(ids(QueueFilter::Done), (2, vec![3, 1]));
        assert_eq!(ids(QueueFilter::Failed), (1, vec![2]));
    }

    #[test]
    fn reads_queue_items_by_id() {
        let conn = queue_db();
        let items = analysis_items_by_id(&conn, &[5, 99, 2, 5]).unwrap();
        assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), [2, 5]);
    }

    // ── Clear Local DB ───────────────────────────────────────────────────────

    /// Every table either naming rule picks up.
    fn cleared_tables(conn: &Connection) -> Vec<String> {
        let mut tables = copied_tables(conn).unwrap();
        tables.extend(local_tables(conn).unwrap());
        tables
    }

    fn rows(conn: &Connection, table: &str) -> i64 {
        count(conn, &format!("SELECT COUNT(*) FROM \"{table}\""))
    }

    /// A synced Local DB with a row in every table and every Setting stored,
    /// the queue paused.
    fn full_db() -> Connection {
        let mut conn = db();
        sync(&mut conn, &snapshot(&["t1", "t2"]));
        conn.execute_batch(
            "INSERT INTO rb_album VALUES ('al1', 'Album');
             INSERT INTO sb_peaks VALUES ('t1', x'00', 1.0, 1);
             INSERT INTO sb_beat_grid VALUES ('t1', 'a.DAT', 1, x'');
             INSERT INTO sb_analysis_queue (track_id, status, queued_at) VALUES ('t1', 'done', 1);
             INSERT INTO sb_analysis_result VALUES ('t1', 'syncbox', 'bitrate', 320, NULL, 'v1', 1);
             INSERT INTO sb_analysis_history (track_id, status, finished_at, run_id) VALUES ('t1', 'done', 1, 1);
             INSERT INTO sb_analysis_phase_timing (track_id, run_id, phase, ms) VALUES ('t1', 1, 'checking', 1);
             INSERT INTO sb_reference_match (track_id, status, fingerprint, looked_up_at) VALUES ('t1', 'noMatch', 'fp', 1);
             INSERT INTO sb_reference_value VALUES ('t1', 'acousticbrainz', 'bpm', 128.0, 'r1', 3, 1);
             INSERT INTO sb_reference_fetch (track_id, source, recording_id, status, fetched_at) VALUES ('t1', 'acousticbrainz', 'r1', 'found', 1);",
        )
        .unwrap();
        crate::analysis::settings::AnalysisSettings {
            engines: vec!["syncbox".into()],
            pairs: vec![crate::analysis::settings::AspectPair::new(
                "syncbox",
                Aspect::Bitrate,
            )],
            parallelism: 3,
        }
        .write(&conn)
        .unwrap();
        crate::reference::store::set_user_key(&conn, "user-key").unwrap();
        crate::reference::store::set_consented(&conn).unwrap();
        crate::analysis::settings::set_paused(&conn, true).unwrap();
        conn
    }

    fn settings_without_pause(conn: &Connection) -> Vec<(String, String)> {
        conn.prepare("SELECT key, value FROM sb_settings WHERE key != ?1 ORDER BY key")
            .unwrap()
            .query_map([crate::analysis::settings::PAUSED_KEY], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn finds_every_rb_table() {
        assert_eq!(
            copied_tables(&db()).unwrap(),
            [
                "rb_album",
                "rb_artist",
                "rb_cue",
                "rb_key",
                "rb_playlist",
                "rb_playlist_entry",
                "rb_track"
            ]
        );
    }

    #[test]
    fn clear_empties_every_table_and_keeps_settings() {
        let mut conn = full_db();
        for table in cleared_tables(&conn) {
            assert!(rows(&conn, &table) > 0, "{table} should start with rows");
        }
        let settings = settings_without_pause(&conn);
        // Engines, pairs, pairs known, Parallelism, user key and consent.
        assert_eq!(settings.len(), 6, "{settings:?}");

        clear_local_db(&mut conn).unwrap();

        for table in cleared_tables(&conn) {
            assert_eq!(rows(&conn, &table), 0, "{table} should be empty");
        }
        assert!(is_empty(&conn).unwrap());
        assert_eq!(settings_without_pause(&conn), settings);
        assert!(!crate::analysis::settings::paused(&conn));
        assert_eq!(
            crate::reference::store::user_key(&conn).unwrap().as_deref(),
            Some("user-key")
        );
        assert!(crate::reference::store::consented(&conn).unwrap());
    }

    #[test]
    fn clear_finds_new_tables_by_the_naming_rule() {
        let mut conn = full_db();
        conn.execute_batch(
            "CREATE TABLE sb_future (track_id TEXT, v INTEGER);
             CREATE TABLE rb_future (id TEXT);
             CREATE TABLE other (track_id TEXT);
             INSERT INTO sb_future VALUES ('t1', 1);
             INSERT INTO rb_future VALUES ('x');
             INSERT INTO other VALUES ('t1');",
        )
        .unwrap();
        clear_local_db(&mut conn).unwrap();
        assert_eq!(rows(&conn, "sb_future"), 0);
        assert_eq!(rows(&conn, "rb_future"), 0);
        assert_eq!(rows(&conn, "other"), 1);
    }

    #[test]
    fn failed_clear_leaves_the_local_db_as_it_was() {
        let mut conn = full_db();
        let before: Vec<(String, i64)> = cleared_tables(&conn)
            .into_iter()
            .map(|t| {
                let n = rows(&conn, &t);
                (t, n)
            })
            .collect();
        // Fails once some tables are already emptied (they're cleared in
        // name order, rb_* first).
        conn.execute_batch(
            "CREATE TRIGGER no_delete BEFORE DELETE ON sb_peaks
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .unwrap();

        assert!(clear_local_db(&mut conn).is_err());

        for (table, n) in before {
            assert_eq!(rows(&conn, &table), n, "{table}");
        }
        assert!(crate::analysis::settings::paused(&conn));
    }

    #[test]
    fn queue_item_ids_are_not_reused_after_a_clear() {
        let mut conn = full_db();
        let old_max = count(&conn, "SELECT MAX(id) FROM sb_analysis_queue");
        clear_local_db(&mut conn).unwrap();
        reclaim_space(&conn);
        sync(&mut conn, &snapshot(&["t1"]));
        enqueue_analysis(&mut conn, &ids(&["t1"]), &any_engine(), true, 2).unwrap();
        let new_id = count(&conn, "SELECT MAX(id) FROM sb_analysis_queue");
        assert!(new_id > old_max, "{new_id} should be after {old_max}");
    }

    #[test]
    fn reclaiming_space_never_fails() {
        let conn = db();
        reclaim_space(&conn);
        // Inside a transaction VACUUM can't run; that is logged, not raised.
        conn.execute_batch("BEGIN").unwrap();
        reclaim_space(&conn);
    }
}
