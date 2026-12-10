//! Tauri commands for analysis.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use super::AnalysisQueue;
use super::queue::PARALLELISM;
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
) -> Result<Enqueued, LocalDbError> {
    let queue = queue.inner().clone();
    // Off the main thread: starting the queue checks a Track's file, which
    // can be slow on a network drive.
    tauri::async_runtime::spawn_blocking(move || Ok(queue.enqueue(&track_ids)?))
        .await
        .unwrap_or(Err(LocalDbError::Interrupted))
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
            summary: local_db::analysis_summary(&conn, PARALLELISM)?,
            total,
            offset: range.offset,
            items,
        })
    })
    .await
    .unwrap_or(Err(LocalDbError::Interrupted))
}
