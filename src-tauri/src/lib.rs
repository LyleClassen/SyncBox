pub mod analysis;
pub mod library;
pub mod playback;
pub mod reference;
pub mod waveform;
pub mod window;

use std::sync::Arc;
use std::time::Duration;

use tauri::{Emitter, Manager};

use analysis::events::{QUEUE_CHANGED_EVENT, Throttle, queue_changed};
use analysis::queue::ITEM_FINISHED_EVENT;
use analysis::subprocess::ProcessSpawner;
use analysis::{AnalysisQueue, commands as analyse};
use library::{Library, commands, local_db};
use playback::commands as play;
use reference::acousticbrainz::AcousticBrainz;
use reference::acoustid::{self, AcoustId};
use reference::commands::{self as refer, REFERENCE_LOOKUP_EVENT};
use reference::lookup::Backoff;
use reference::musicbrainz::MusicBrainz;
use reference::{ReferenceLookup, ReferenceSource, ValueSource};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_log::Builder::new()
                // At trace level the HTTP client logs the bytes it sends, and
                // those hold the AcoustID keys.
                .level_for("ureq", log::LevelFilter::Warn)
                .level_for("ureq_proto", log::LevelFilter::Warn)
                .level_for("rustls", log::LevelFilter::Warn)
                .build(),
        )
        .setup(|app| {
            // First, so a later start-up error never leaves the window hidden.
            if let Err(e) = window::place_main_window(app) {
                log::warn!("Could not place the main window: {e}");
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                }
            }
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
                    match queue_changed(&conn, &changes) {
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
            let handle = app.handle().clone();
            app.manage(ReferenceLookup::new(
                library.shared_db(),
                queue.clone(),
                acoustid::app_key().map(|k| Box::new(AcoustId::new(k)) as Box<dyn ReferenceSource>),
                vec![
                    Box::new(AcousticBrainz::new()) as Box<dyn ValueSource>,
                    Box::new(MusicBrainz::new()),
                ],
                Backoff::default(),
                move |event| {
                    let _ = handle.emit(REFERENCE_LOOKUP_EVENT, event);
                },
            ));
            app.manage(library);
            // Pick up the queue left by the last run, paused.
            std::thread::spawn({
                let queue = queue.clone();
                move || {
                    if let Err(e) = queue.restore() {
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
            commands::clear_local_db,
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
            analyse::analysis_control,
            analyse::analysis_stats,
            refer::reference_status,
            refer::reference_set_user_key,
            refer::reference_confirm,
            refer::reference_look_up,
            refer::reference_stop,
            refer::reference_reject,
            refer::get_reference_matches,
            refer::get_reference_accuracy,
            refer::get_reference_disagreements,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
