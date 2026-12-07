mod database;
mod monitoring;
mod ping;
mod snmp;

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
async fn get_engine_status(state: tauri::State<'_, monitoring::MonitoringState>) -> EngineStatus {
    let monitoring_started = state.snapshot.read().await.running;
    EngineStatus {
        application: "Printer Manager",
        version: env!("CARGO_PKG_VERSION"),
        engine: "Rust",
        monitoring_started,
        database_connected: false,
    }
}

/// Inspect an existing SQLite file without modifying it.
/// Call once for the primary Print Shop database and once for consumables.db.
#[tauri::command]
fn inspect_sqlite_database(path: String) -> Result<database::DatabaseInspection, String> {
    database::inspect_database(&path)
}



/// Check printer reachability using TCP/9100 followed by the system ping fallback.
#[tauri::command]
async fn ping_printer(ip: String) -> Result<ping::PingResult, String> {
    tauri::async_runtime::spawn_blocking(move || ping::check_printer(&ip))
        .await
        .map_err(|error| format!("Ping worker failed: {error}"))?
}


/// Check a batch of printer addresses concurrently, capped at ten active probes.
/// The caller supplies the addresses, so this command does not depend on SQLite.
#[tauri::command]
async fn ping_printers(ips: Vec<String>) -> Vec<Result<ping::PingResult, String>> {
    let mut workers = tokio::task::JoinSet::new();
    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(10));

    for ip in ips {
        let semaphore = semaphore.clone();
        workers.spawn(async move {
            let permit = match semaphore.acquire_owned().await {
                Ok(permit) => permit,
                Err(error) => return Err(format!("Ping worker unavailable: {error}")),
            };
            tauri::async_runtime::spawn_blocking(move || {
                let _permit = permit;
                ping::check_printer(&ip)
            })
            .await
            .map_err(|error| format!("Ping worker failed: {error}"))?
        });
    }

    let mut results = Vec::new();
    while let Some(result) = workers.join_next().await {
        results.push(match result {
            Ok(result) => result,
            Err(error) => Err(format!("Ping task failed: {error}")),
        });
    }
    results
}

/// Read printer counters, serial, toner, trays and status through SNMPv1.
#[tauri::command]
async fn snmp_probe_printer(ip: String) -> Result<snmp::PrinterSnmpInfo, String> {
    tauri::async_runtime::spawn_blocking(move || snmp::probe_printer(&ip))
        .await
        .map_err(|error| format!("SNMP worker failed: {error}"))?
}

/// Read one SNMP OID for diagnostics. Uses the legacy defaults (public, UDP/161, SNMPv1).
#[tauri::command]
async fn snmp_get_value(ip: String, oid: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        snmp::snmp_get_one(&ip, &oid, "public", 1_000, 1)
    })
    .await
    .ok()
    .flatten()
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
        .manage(monitoring::MonitoringState::default())
        .invoke_handler(tauri::generate_handler![
            get_engine_status,
            inspect_sqlite_database,
            ping_printer,
            ping_printers,
            snmp_probe_printer,
            snmp_get_value,
            monitoring::start_monitoring,
            monitoring::stop_monitoring,
            monitoring::get_monitoring_status
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Printer Manager");
}
