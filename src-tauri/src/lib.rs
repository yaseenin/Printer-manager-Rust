mod database;

use serde::Serialize;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Serialize)]
struct EngineStatus {
    application: &'static str,
    version: &'static str,
    engine: &'static str,
    monitoring_started: bool,
    database_connected: bool,
}

#[tauri::command]
fn get_engine_status() -> EngineStatus {
    EngineStatus {
        application: "Printer Manager",
        version: env!("CARGO_PKG_VERSION"),
        engine: "Rust",
        monitoring_started: false,
        database_connected: false,
    }
}

/// Inspect an existing SQLite file without modifying it.
/// Call once for the primary Print Shop database and once for consumables.db.
#[tauri::command]
fn inspect_sqlite_database(path: String) -> Result<database::DatabaseInspection, String> {
    database::inspect_database(&path)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info"));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_engine_status,
            inspect_sqlite_database
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Printer Manager");
}
