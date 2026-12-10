// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use syncbox_lib::analysis::subprocess;

fn main() {
    // An Analysis Worker: the same executable, run as a child of SyncBox.
    if subprocess::is_worker() {
        std::process::exit(subprocess::worker_main());
    }
    syncbox_lib::run()
}
