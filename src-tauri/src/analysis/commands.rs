//! Tauri commands for analysis.

use std::sync::Arc;

use tauri::{AppHandle, Manager, State};

use super::AnalysisQueue;
use crate::library::Library;
use crate::library::error::LocalDbError;
use crate::library::local_db::{self, Enqueued, ResultRow};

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
