pub mod analysis;
pub mod library;
pub mod playback;
pub mod waveform;

use std::sync::Arc;
use std::time::Duration;

use tauri::{Emitter, Manager};

use analysis::events::{QUEUE_CHANGED_EVENT, Throttle, queue_changed};
use analysis::queue::ITEM_FINISHED_EVENT;
use analysis::settings;
use analysis::subprocess::ProcessSpawner;
use analysis::{AnalysisQueue, commands as analyse};
use library::{Library, commands, local_db};
use playback::commands as play;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_log::Builder::new().build())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let conn = local_db::open(&data_dir.join("library.db"))?;
            let library = Library::new(conn);
            let handle = app.handle().clone();
            // About ten queue-changed events a second at most.
            let throttle = Throttle::start(Duration::from_millis(100), {
                let db = library.shared_db();
                let handle = handle.clone();
                move |changes| {
                    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
                    let parallelism = settings::parallelism(&conn) as i64;
                    match queue_changed(&conn, &changes, parallelism) {
                        Ok(event) => {
                            drop(conn);
                            let _ = handle.emit(QUEUE_CHANGED_EVENT, event);
                        }
                        Err(e) => log::warn!("Could not read the Analysis Queue: {e}"),
                    }
                }
            });
            let queue = AnalysisQueue::new(
                library.shared_db(),
                Arc::new(ProcessSpawner::from_current_exe()?),
                std::path::Path::exists,
                move |finished| {
                    let _ = handle.emit(ITEM_FINISHED_EVENT, finished);
                },
                move |change| throttle.notify(change),
            );
            app.manage(library);
            // Pick up the queue left by the last run. Off the main thread,
            // because starting the queue checks a Track's file.
            std::thread::spawn({
                let queue = queue.clone();
                move || {
                    if let Err(e) = queue.resume() {
                        log::warn!("Could not resume the Analysis Queue: {e}");
                    }
                }
            });
            app.manage(queue);
            app.manage(playback::start(app.handle().clone()));
            app.manage(waveform::PeaksWorker::default());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::sync_from_rekordbox,
            commands::sync_if_empty,
            commands::get_playlist_tree,
            commands::get_playlist_tracks,
            commands::get_all_tracks,
            commands::check_track_files,
            play::playback_load,
            play::playback_play,
            play::playback_pause,
            play::playback_toggle,
            play::playback_seek,
            play::playback_set_volume,
            play::playback_state,
            waveform::commands::get_waveform_data,
            analyse::analysis_enqueue,
            analyse::get_analysis_results,
            analyse::analysis_snapshot,
            analyse::analysis_settings_get,
            analyse::analysis_settings_set,
            analyse::analysis_engines,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
