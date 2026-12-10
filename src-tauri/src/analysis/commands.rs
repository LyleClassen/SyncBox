//! Tauri commands for analysis.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use super::engine::engines;
use super::queue::QueueError;
use super::settings::{self, AnalysisSettings};
use super::{AnalysisQueue, Aspect};
use crate::library::Library;
use crate::library::error::LocalDbError;
use crate::library::local_db::{
    self, Enqueued, QueueFilter, QueueItemRow, QueueSummary, ResultRow,
};

/// Adds these Tracks to the Analysis Queue. Returns once they're stored;
/// analysis runs in the background and sends
/// [`super::queue::ITEM_FINISHED_EVENT`] as each one ends.
#[tauri::command]
pub async fn analyse_tracks(
    queue: State<'_, Arc<AnalysisQueue>>,
    track_ids: Vec<String>,
) -> Result<Enqueued, QueueError> {
    let queue = queue.inner().clone();
    // Off the main thread: starting the queue checks a Track's file, which
    // can be slow on a network drive.
    tauri::async_runtime::spawn_blocking(move || queue.enqueue(&track_ids))
        .await
        .unwrap_or(Err(QueueError::Interrupted))
}

/// The stored analysis Settings.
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
            summary: local_db::analysis_summary(&conn, settings::parallelism(&conn) as i64)?,
            total,
            offset: range.offset,
            items,
        })
    })
    .await
    .unwrap_or(Err(LocalDbError::Interrupted))
}
