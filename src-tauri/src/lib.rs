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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info"));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![get_engine_status])
        .run(tauri::generate_context!())
        .expect("failed to run Printer Manager");
}
