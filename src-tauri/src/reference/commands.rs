//! Tauri commands for Reference Lookup.

use std::sync::Arc;

use tauri::{AppHandle, Manager, State};

use super::ReferenceLookup;
use super::accuracy::{self, AccuracyTrack, ReferenceAccuracy};
use super::lookup::{ReferenceError, Rejected, Started, Status};
use super::store::{self, MatchRow};
use crate::analysis::commands::{EnqueueTarget, known_engines};
use crate::library::Library;

/// Event sent with a [`super::lookup::LookupEvent`] payload as a lookup runs.
pub const REFERENCE_LOOKUP_EVENT: &str = "reference-lookup";

type Lookup<'a> = State<'a, Arc<ReferenceLookup>>;

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ReferenceError> + Send + 'static,
) -> Result<T, ReferenceError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .unwrap_or(Err(ReferenceError::Interrupted))
}

/// Whether lookups can run, and what is still missing.
#[tauri::command]
pub async fn reference_status(lookup: Lookup<'_>) -> Result<Status, ReferenceError> {
    let lookup = lookup.inner().clone();
    blocking(move || Ok(lookup.status()?)).await
}

/// Stores the user's AcoustID key; a blank one removes it.
#[tauri::command]
pub async fn reference_set_user_key(
    lookup: Lookup<'_>,
    key: String,
) -> Result<Status, ReferenceError> {
    let lookup = lookup.inner().clone();
    blocking(move || lookup.set_user_key(&key)).await
}

/// Records that the user agreed to what a lookup sends.
#[tauri::command]
pub async fn reference_confirm(lookup: Lookup<'_>) -> Result<Status, ReferenceError> {
    let lookup = lookup.inner().clone();
    blocking(move || lookup.confirm()).await
}

/// Looks these Tracks up in the background; with `again`, even those that
/// have an answer. Returns as soon as they are waiting; each sends
/// [`REFERENCE_LOOKUP_EVENT`] as it ends.
#[tauri::command]
pub async fn reference_look_up(
    app: AppHandle,
    lookup: Lookup<'_>,
    target: EnqueueTarget,
    again: bool,
) -> Result<Started, ReferenceError> {
    let lookup = lookup.inner().clone();
    blocking(move || {
        let track_ids = target.track_ids(&app.state::<Library>().conn())?;
        lookup.start(&track_ids, again)
    })
    .await
}

/// Marks these Tracks' matches as wrong; those without one are skipped.
#[tauri::command]
pub async fn reference_reject(
    lookup: Lookup<'_>,
    track_ids: Vec<String>,
) -> Result<Rejected, ReferenceError> {
    let lookup = lookup.inner().clone();
    blocking(move || lookup.reject(&track_ids)).await
}

/// Ends the current run, keeping what it found.
#[tauri::command]
pub async fn reference_stop(lookup: Lookup<'_>) -> Result<(), ReferenceError> {
    lookup.stop();
    Ok(())
}

/// The last lookup of each of these Tracks that has one.
#[tauri::command]
pub async fn get_reference_matches(
    app: AppHandle,
    track_ids: Vec<String>,
) -> Result<Vec<MatchRow>, ReferenceError> {
    blocking(move || Ok(store::matches(&app.state::<Library>().conn(), &track_ids)?)).await
}

/// How often each Engine version agrees with the Reference BPM, key and genre.
#[tauri::command]
pub async fn get_reference_accuracy(app: AppHandle) -> Result<ReferenceAccuracy, ReferenceError> {
    blocking(move || {
        let registry = known_engines();
        Ok(accuracy::accuracy(
            &app.state::<Library>().conn(),
            &registry,
        )?)
    })
    .await
}

/// The Tracks where this Engine version's `aspect` doesn't match the
/// Reference Value.
#[tauri::command]
pub async fn get_reference_disagreements(
    app: AppHandle,
    engine: String,
    version: String,
    aspect: String,
) -> Result<Vec<AccuracyTrack>, ReferenceError> {
    blocking(move || {
        Ok(accuracy::disagreements(
            &app.state::<Library>().conn(),
            &engine,
            &version,
            &aspect,
        )?)
    })
    .await
}
