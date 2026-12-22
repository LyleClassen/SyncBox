//! Tauri commands for analysis.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use super::engine::engines;
use super::events;
use super::queue::{QueueAction, QueueError};
use super::settings::{self, AnalysisSettings};
use super::stats::{self, AnalysisStats, KnownEngine, StatsScope};
use super::{AnalysisQueue, Aspect};
use crate::library::Library;
use crate::library::error::LocalDbError;
use crate::library::local_db::{
    self, Enqueued, QueueFilter, QueueItemRow, QueueSummary, ResultRow,
};

/// The Tracks to analyse or look up.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum EnqueueTarget {
    /// These Tracks.
    Tracks {
        #[serde(rename = "trackIds")]
        track_ids: Vec<String>,
    },
    /// A Playlist's Tracks.
    Playlist {
        #[serde(rename = "playlistId")]
        playlist_id: String,
    },
    /// Every Track.
    All,
}

impl EnqueueTarget {
    /// The Tracks' ids, in the order their list shows them.
    pub fn track_ids(self, conn: &rusqlite::Connection) -> rusqlite::Result<Vec<String>> {
        match self {
            Self::Tracks { track_ids } => Ok(track_ids),
            Self::Playlist { playlist_id } => local_db::playlist_track_ids(conn, &playlist_id),
            Self::All => local_db::all_track_ids(conn),
        }
    }
}

/// Adds Tracks to the Analysis Queue in one transaction and returns what
/// was queued and skipped. With `force`, stored results are ignored. The
/// queue starts in the background, so this returns as soon as the items are
/// stored, even for thousands of Tracks; each one sends
/// [`super::queue::ITEM_FINISHED_EVENT`] as it ends.
#[tauri::command]
pub async fn analysis_enqueue(
    app: AppHandle,
    queue: State<'_, Arc<AnalysisQueue>>,
    target: EnqueueTarget,
    force: bool,
) -> Result<Enqueued, QueueError> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let track_ids = target.track_ids(&app.state::<Library>().conn())?;
        let enqueued = queue.store(&track_ids, force)?;
        // Starting checks a Track's file, which can be slow on a network
        // drive, and fails unplayable ones one by one: not worth waiting for.
        std::thread::spawn(move || queue.pump());
        Ok(enqueued)
    })
    .await
    .unwrap_or(Err(QueueError::Interrupted))
}

/// Runs one of the Processing tab's queue controls and returns how many
/// Queue Items it changed.
#[tauri::command]
pub async fn analysis_control(
    queue: State<'_, Arc<AnalysisQueue>>,
    action: QueueAction,
) -> Result<usize, QueueError> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let changed = queue.apply(action)?;
        // As for `analysis_enqueue`: starting items checks their files.
        std::thread::spawn(move || queue.pump());
        Ok(changed)
    })
    .await
    .unwrap_or(Err(QueueError::Interrupted))
}

/// The stored analysis Settings: the Engines and (Engine, Aspect) pairs
/// turned on, and the Parallelism.
#[tauri::command]
pub async fn analysis_settings_get(
    queue: State<'_, Arc<AnalysisQueue>>,
) -> Result<AnalysisSettings, QueueError> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || Ok(queue.settings()?))
        .await
        .unwrap_or(Err(QueueError::Interrupted))
}

/// Stores analysis Settings and returns them as stored (put in range). A new
/// Parallelism applies to the running queue at once.
#[tauri::command]
pub async fn analysis_settings_set(
    queue: State<'_, Arc<AnalysisQueue>>,
    settings: AnalysisSettings,
) -> Result<AnalysisSettings, QueueError> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || Ok(queue.set_settings(settings)?))
        .await
        .unwrap_or(Err(QueueError::Interrupted))
}

/// One Engine in the registry.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub id: &'static str,
    pub version: &'static str,
    /// The Aspects it can compute.
    pub aspects: &'static [Aspect],
    /// Why it can't run on this machine (a missing model), or `None`. It
    /// can't be turned on then.
    pub unavailable_reason: Option<String>,
    /// The licence of what it runs, when Settings should show it.
    pub licence: Option<&'static str>,
}

/// What the Settings tab offers.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineCatalog {
    pub engines: Vec<EngineInfo>,
    /// Every Aspect SyncBox knows, in display order.
    pub aspects: Vec<Aspect>,
    /// The most Parallelism allowed.
    pub cores: usize,
}

/// The Engine registry, every Aspect, and this machine's cores.
#[tauri::command]
pub fn analysis_engines() -> EngineCatalog {
    EngineCatalog {
        engines: engines()
            .iter()
            .map(|e| EngineInfo {
                id: e.id(),
                version: e.version(),
                aspects: e.aspects(),
                unavailable_reason: e.unavailable(),
                licence: e.licence(),
            })
            .collect(),
        aspects: Aspect::ALL.to_vec(),
        cores: settings::cores(),
    }
}

/// These Tracks' stored Analysis Results.
#[tauri::command]
pub async fn get_analysis_results(
    app: AppHandle,
    track_ids: Vec<String>,
) -> Result<Vec<ResultRow>, LocalDbError> {
    tauri::async_runtime::spawn_blocking(move || {
        Ok(local_db::analysis_results(
            &app.state::<Library>().conn(),
            &track_ids,
        )?)
    })
    .await
    .unwrap_or(Err(LocalDbError::Interrupted))
}

/// The most Queue Items one snapshot returns.
const MAX_PAGE: i64 = 500;

/// Which Queue Items to return, by position in the filtered list.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Range {
    pub offset: i64,
    pub limit: i64,
}

/// A page of the Analysis Queue for the Processing tab.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueSnapshot {
    pub summary: QueueSummary,
    /// How many items match the filter.
    pub total: i64,
    pub offset: i64,
    pub items: Vec<QueueItemRow>,
}

/// The queue's summary and one page of its items (at most 500), so the
/// Processing tab never loads thousands of rows at once.
#[tauri::command]
pub async fn analysis_snapshot(
    app: AppHandle,
    filter: QueueFilter,
    range: Range,
) -> Result<QueueSnapshot, LocalDbError> {
    tauri::async_runtime::spawn_blocking(move || {
        let library = app.state::<Library>();
        let conn = library.conn();
        let limit = range.limit.clamp(0, MAX_PAGE);
        let (total, items) = local_db::analysis_items(&conn, filter, range.offset, limit)?;
        Ok(QueueSnapshot {
            summary: events::summary(&conn)?,
            total,
            offset: range.offset,
            items,
        })
    })
    .await
    .unwrap_or(Err(LocalDbError::Interrupted))
}

/// The registered Engines, as the Stats and Accuracy tabs need them.
pub fn known_engines() -> Vec<KnownEngine<'static>> {
    engines()
        .iter()
        .map(|e| KnownEngine {
            id: e.id(),
            version: e.version(),
            aspects: e.aspects(),
        })
        .collect()
}

/// How fast each Engine is at each Aspect, for the Processing tab's Stats.
#[tauri::command]
pub async fn analysis_stats(
    app: AppHandle,
    scope: StatsScope,
) -> Result<AnalysisStats, LocalDbError> {
    tauri::async_runtime::spawn_blocking(move || {
        let registry = known_engines();
        Ok(stats::analysis_stats(
            &app.state::<Library>().conn(),
            scope,
            &registry,
        )?)
    })
    .await
    .unwrap_or(Err(LocalDbError::Interrupted))
}
