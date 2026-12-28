mod api;
mod analytics_recorder;
mod database;
mod database_backup;
mod consumables;
mod monitoring;
mod performance_logging;
mod ping;
mod snmp;
mod snmp_monitoring;
mod store;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, WindowEvent};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;

struct LoggingGuard(WorkerGuard);

fn fallback_tray_icon() -> tauri::image::Image<'static> {
    let mut rgba = vec![0_u8; 32 * 32 * 4];
    for y in 2..30 {
        for x in 2..30 {
            let i = (y * 32 + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[37, 99, 235, 255]);
        }
    }
    // Simple white printer glyph, generated in RGBA so no external icon file is required.
    for y in 9..23 {
        for x in 7..25 {
            let i = (y * 32 + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
    for y in 5..12 {
        for x in 10..22 {
            let i = (y * 32 + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
    for y in 17..26 {
        for x in 10..22 {
            let i = (y * 32 + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
    for y in 19..21 {
        for x in 12..20 {
            let i = (y * 32 + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[37, 99, 235, 255]);
        }
    }
    tauri::image::Image::new_owned(rgba, 32, 32)
}

#[derive(Debug, Serialize)]
struct EngineStatus {
    application: &'static str,
    version: &'static str,
    engine: &'static str,
    monitoring_started: bool,
    database_connected: bool,
}

#[tauri::command]
async fn get_engine_status(
    state: tauri::State<'_, monitoring::MonitoringState>,
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<EngineStatus, String> {
    let monitoring_started = state.snapshot.read().await.running;
    Ok(EngineStatus {
        application: "Printer Manager",
        version: env!("CARGO_PKG_VERSION"),
        engine: "Rust",
        monitoring_started,
        database_connected: databases.primary_exists(),
    })
}

#[tauri::command]
async fn set_monitoring_paused(
    paused: bool,
    app: tauri::AppHandle,
    databases: tauri::State<'_, store::DatabasePaths>,
    snmp_state: tauri::State<'_, snmp_monitoring::SnmpMonitoringState>,
    analytics_state: tauri::State<'_, analytics_recorder::AnalyticsRecorderState>,
    readings: tauri::State<'_, snmp_monitoring::SharedPrinterReadings>,
) -> Result<(), String> {
    if paused {
        snmp_monitoring::stop(snmp_state.inner()).await?;
        analytics_recorder::stop(analytics_state.inner()).await?;
    } else {
        snmp_monitoring::start(databases.inner().clone(), snmp_state.inner(), readings.inner().clone(), app.clone()).await?;
        analytics_recorder::start(databases.inner().clone(), analytics_state.inner(), readings.inner().clone()).await?;
    }
    Ok(())
}

/// Inspect an existing SQLite file without modifying it.
/// Call once for the primary Print Shop database and once for consumables.db.
#[tauri::command]
fn inspect_sqlite_database(path: String) -> Result<database::DatabaseInspection, String> {
    database::inspect_database(&path)
}



/// Check printer reachability using TCP/9100 followed by the system ping fallback.
/// Open the configured printer's HTTP interface in the operating system's default browser.
#[tauri::command]
async fn open_printer_web_ui(ip: String) -> Result<(), String> {
    let address: std::net::IpAddr = ip.trim().parse()
        .map_err(|_| "Printer IP address is invalid. Enter a valid IPv4 or IPv6 address.".to_string())?;
    let host = match address {
        std::net::IpAddr::V4(value) => value.to_string(),
        std::net::IpAddr::V6(value) => format!("[{value}]"),
    };
    let url = format!("http://{host}");

    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("cmd")
        .arg("/C").arg("start").arg("").arg(&url).spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(&url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open").arg(&url).spawn();

    result.map(|_| ()).map_err(|error| format!("Could not open printer web interface: {error}"))
}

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
    tauri::async_runtime::spawn_blocking(move || {
        let ping = ping::check_printer(&ip)?;
        if !ping.online {
            return Err(format!("SNMP skipped: printer is offline according to ping ({})", ping.method));
        }
        snmp::probe_printer(&ip)
    })
        .await
        .map_err(|error| format!("SNMP worker failed: {error}"))?
}

/// Read one SNMP OID for diagnostics. Uses the legacy defaults (public, UDP/161, SNMPv1).

#[derive(Debug, Serialize)]
struct SnmpStoredResult {
    info: snmp::PrinterSnmpInfo,
    serial_saved: bool,
    serial_message: Option<String>,
}

/// Probe one configured machine and persist its serial only if the existing
/// machines table already contains a serial column.
#[tauri::command]
async fn snmp_probe_and_store_printer(
    machine_id: i64,
    ip: String,
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<SnmpStoredResult, String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let ping = ping::check_printer(&ip)?;
        if !ping.online {
            return Err(format!("SNMP skipped: printer is offline according to ping ({})", ping.method));
        }
        let info = snmp::probe_printer(&ip)?;
        let mut serial_saved = false;
        let mut serial_message = None;

        if let Some(serial) = info.serial_number.as_deref() {
            match store::save_detected_serial(&paths, machine_id, &ip, serial) {
                Ok(true) => serial_saved = true,
                Ok(false) => serial_message = Some(
                    "The existing machines table has no serial column; database schema was left unchanged.".to_string()
                ),
                Err(error) => serial_message = Some(error),
            }
        }

        Ok(SnmpStoredResult { info, serial_saved, serial_message })
    })
    .await
    .map_err(|error| format!("SNMP/database worker failed: {error}"))?
}

#[tauri::command]
async fn snmp_get_value(ip: String, oid: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        match ping::check_printer(&ip) {
            Ok(status) if status.online => snmp::snmp_get_one(&ip, &oid, "public", 1_000, 1),
            _ => None,
        }
    })
    .await
    .ok()
    .flatten()
}


#[tauri::command]
async fn get_dashboard_data(databases: tauri::State<'_, store::DatabasePaths>) -> Result<serde_json::Value, String> {
    let started = std::time::Instant::now();
    let paths = databases.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || store::dashboard(&paths)).await.map_err(|e| e.to_string())?;
    performance_logging::record(format!("dashboard_query name=summary duration_ms={}", started.elapsed().as_millis()));
    result
}
#[tauri::command]
async fn get_machine_list(
    databases: tauri::State<'_, store::DatabasePaths>,
    readings: tauri::State<'_, snmp_monitoring::SharedPrinterReadings>,
) -> Result<serde_json::Value, String> {
    let started = std::time::Instant::now();
    let paths = databases.inner().clone();
    let cached_online = readings.inner().cached_online_statuses(std::time::Duration::from_secs(10));
    let result = tauri::async_runtime::spawn_blocking(move || store::machine_list_with_online_cache(&paths, &cached_online)).await.map_err(|e| e.to_string())?;
    performance_logging::record(format!("dashboard_query name=machine_list duration_ms={}", started.elapsed().as_millis()));
    result
}
#[tauri::command]
async fn get_dashboard_refresh_data(
    days: i64,
    databases: tauri::State<'_, store::DatabasePaths>,
    readings: tauri::State<'_, snmp_monitoring::SharedPrinterReadings>,
) -> Result<serde_json::Value, String> {
    if !(1..=365).contains(&days) {
        return Err("Analytics range must be between 1 and 365 days".into());
    }
    let started = std::time::Instant::now();
    let paths = databases.inner().clone();
    let cached_online = readings
        .inner()
        .cached_online_statuses(std::time::Duration::from_secs(10));
    let result = tauri::async_runtime::spawn_blocking(move || {
        store::machine_list_and_analytics_daily(&paths, &cached_online, days)
    })
    .await
    .map_err(|error| error.to_string())?;
    performance_logging::record(format!(
        "dashboard_query name=dashboard_refresh days={} duration_ms={}",
        days,
        started.elapsed().as_millis()
    ));
    result
}
#[tauri::command]
async fn add_printer(
    name: String,
    ip: String,
    brand: String,
    model: String,
    is_color: i64,
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<i64, String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store::insert_machine(&paths, &name, &ip, &brand, &model, is_color)
    })
    .await
    .map_err(|error| format!("Add-printer worker failed: {error}"))?
}

#[tauri::command]
async fn update_printer(
    machine_id: i64,
    name: String,
    ip: String,
    brand: String,
    model: String,
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<(), String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store::update_machine(&paths, machine_id, &name, &ip, &brand, &model)
    }).await.map_err(|error| format!("Update-printer worker failed: {error}"))?
}

#[tauri::command]
async fn deactivate_printer(
    machine_id: i64,
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<(), String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store::deactivate_machine(&paths, machine_id))
        .await.map_err(|error| format!("Deactivate-printer worker failed: {error}"))?
}

#[tauri::command]
async fn get_printer_history(
    machine_id: i64,
    days: i64,
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<serde_json::Value, String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store::machine_history(&paths, machine_id, days))
        .await.map_err(|error| format!("Printer-history worker failed: {error}"))?
}

#[tauri::command]
async fn save_printer_icon(
    machine_id: i64,
    data_url: String,
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<(), String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store::save_printer_icon(&paths, machine_id, &data_url))
        .await
        .map_err(|error| format!("Printer icon worker failed: {error}"))?
}

#[tauri::command]
async fn get_reports_data(databases: tauri::State<'_, store::DatabasePaths>) -> Result<serde_json::Value, String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store::reports(&paths)).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn get_analytics_report(
    start_date: String,
    end_date: String,
    machine_id: Option<i64>,
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<serde_json::Value, String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store::analytics_report(&paths, &start_date, &end_date, machine_id)
    }).await.map_err(|error| format!("Analytics report worker failed: {error}"))?
}

#[tauri::command]
async fn get_analytics_daily(days: i64, databases: tauri::State<'_, store::DatabasePaths>) -> Result<serde_json::Value, String> {
    if !(1..=365).contains(&days) { return Err("Analytics range must be between 1 and 365 days".into()); }
    let started = std::time::Instant::now();
    let paths = databases.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || store::analytics_daily(&paths, days)).await.map_err(|e| e.to_string())?;
    performance_logging::record(format!("dashboard_query name=analytics_daily days={} duration_ms={}", days, started.elapsed().as_millis()));
    result
}
#[tauri::command]
async fn get_analytics_heatmap(days: i64, databases: tauri::State<'_, store::DatabasePaths>) -> Result<serde_json::Value, String> {
    if !(1..=365).contains(&days) { return Err("Heatmap range must be between 1 and 365 days".into()); }
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store::analytics_heatmap(&paths, days)).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn get_analytics_live(
    databases: tauri::State<'_, store::DatabasePaths>,
    analytics_state: tauri::State<'_, analytics_recorder::AnalyticsRecorderState>,
) -> Result<serde_json::Value, String> {
    let paths = databases.inner().clone();
    let app_started_at = analytics_state.started_at();
    tauri::async_runtime::spawn_blocking(move || store::analytics_live(&paths, app_started_at)).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn get_analytics_live_detail(
    databases: tauri::State<'_, store::DatabasePaths>,
    analytics_state: tauri::State<'_, analytics_recorder::AnalyticsRecorderState>,
) -> Result<serde_json::Value, String> {
    let paths = databases.inner().clone();
    let app_started_at = analytics_state.started_at();
    tauri::async_runtime::spawn_blocking(move || {
        store::analytics_live_detail(&paths, app_started_at)
    }).await.map_err(|error| format!("Live analytics worker failed: {error}"))?
}

#[tauri::command]
async fn get_analytics_peak(databases: tauri::State<'_, store::DatabasePaths>) -> Result<serde_json::Value, String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store::analytics_peak(&paths)).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn get_consumables_data(databases: tauri::State<'_, store::DatabasePaths>) -> Result<serde_json::Value, String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || consumables::list(&paths.consumables, &paths.primary)).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn get_consumable_logs(databases: tauri::State<'_, store::DatabasePaths>) -> Result<serde_json::Value, String> {
    let path = databases.consumables.clone();
    tauri::async_runtime::spawn_blocking(move || consumables::logs(&path)).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn seed_machine_consumables(machine_id: i64, current_counter: i64, databases: tauri::State<'_, store::DatabasePaths>) -> Result<usize, String> {
    let path = databases.consumables.clone();
    tauri::async_runtime::spawn_blocking(move || consumables::seed(&path, machine_id, current_counter)).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn update_consumable_note(machine_id: i64, code: String, note: String, databases: tauri::State<'_, store::DatabasePaths>) -> Result<(), String> {
    let path = databases.consumables.clone();
    tauri::async_runtime::spawn_blocking(move || consumables::update_note(&path, machine_id, &code, &note)).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn reset_consumable(machine_id: i64, code: String, new_counter: i64, note: String, databases: tauri::State<'_, store::DatabasePaths>) -> Result<(), String> {
    let path = databases.consumables.clone();
    tauri::async_runtime::spawn_blocking(move || consumables::reset(&path, machine_id, &code, new_counter, &note)).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn record_consumable_action(
    machine_id: i64,
    code: String,
    action: String,
    note: String,
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<i64, String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        consumables::record_action(
            &paths.consumables,
            &paths.primary,
            machine_id,
            &code,
            &action,
            &note,
        )
    })
    .await
    .map_err(|error| format!("Consumable action worker failed: {error}"))?
}

#[tauri::command]
async fn run_database_write_test(
    databases: tauri::State<'_, store::DatabasePaths>,
) -> Result<serde_json::Value, String> {
    let paths = databases.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store::database_write_diagnostics(&paths))
        .await
        .map_err(|error| format!("Database diagnostics worker failed: {error}"))?
}

#[tauri::command]
fn get_database_paths(databases: tauri::State<'_, store::DatabasePaths>) -> serde_json::Value {
    store::database_status(databases.inner())
}


#[tauri::command]
async fn create_database_backup(
    databases: tauri::State<'_, store::DatabasePaths>,
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let paths = databases.inner().clone();
    let root = app.path().app_data_dir().map_err(|error| error.to_string())?.join("backups");
    tauri::async_runtime::spawn_blocking(move || database_backup::backup_now(&paths, &root))
        .await
        .map_err(|error| format!("Database backup worker failed: {error}"))?
}

#[tauri::command]
fn get_database_backups(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let root = app.path().app_data_dir().map_err(|error| error.to_string())?.join("backups");
    Ok(database_backup::list_backups(&root))
}

#[tauri::command]
fn schedule_database_restore(backup_id: String, app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let root = app.path().app_data_dir().map_err(|error| error.to_string())?.join("backups");
    database_backup::schedule_restore(&root, &backup_id)
}

#[tauri::command]
fn get_database_backup_status(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let root = app.path().app_data_dir().map_err(|error| error.to_string())?.join("backups");
    Ok(database_backup::status(&root))
}

const PERSISTED_SETTING_KEYS: &[&str] = &[
    "pm.machineRefreshMode",
    "pm.paperAlerts",
    "pm.snmpRefreshSeconds",
    "pm.tonerRefreshSeconds",
    "pm.trayRefreshSeconds",
    "pm.errorRefreshSeconds",
    "pm.theme",
];

#[tauri::command]
fn load_app_settings(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let path = app.path().app_config_dir()
        .map_err(|error| format!("Could not locate application settings folder: {error}"))?
        .join("settings.json");
    if !path.exists() {
        return Ok(serde_json::json!({}));
    }
    let contents = std::fs::read(&path)
        .map_err(|error| format!("Could not read application settings: {error}"))?;
    let settings: serde_json::Value = serde_json::from_slice(&contents)
        .map_err(|error| format!("Could not parse application settings: {error}"))?;
    let mut filtered = serde_json::Map::new();
    for key in PERSISTED_SETTING_KEYS {
        if let Some(value) = settings.get(*key).and_then(serde_json::Value::as_str) {
            filtered.insert((*key).to_string(), serde_json::Value::String(value.to_string()));
        }
    }
    Ok(serde_json::Value::Object(filtered))
}

#[tauri::command]
fn save_app_settings(app: tauri::AppHandle, settings: serde_json::Value) -> Result<(), String> {
    let source = settings.as_object()
        .ok_or_else(|| "Application settings must be an object".to_string())?;
    let mut filtered = serde_json::Map::new();
    for key in PERSISTED_SETTING_KEYS {
        if let Some(value) = source.get(*key).and_then(serde_json::Value::as_str) {
            filtered.insert((*key).to_string(), serde_json::Value::String(value.to_string()));
        }
    }
    let directory = app.path().app_config_dir()
        .map_err(|error| format!("Could not locate application settings folder: {error}"))?;
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create application settings folder: {error}"))?;
    let contents = serde_json::to_vec_pretty(&serde_json::Value::Object(filtered))
        .map_err(|error| format!("Could not encode application settings: {error}"))?;
    std::fs::write(directory.join("settings.json"), contents)
        .map_err(|error| format!("Could not save application settings: {error}"))?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(monitoring::MonitoringState::default())
        .manage(snmp_monitoring::SnmpMonitoringState::default())
        .manage(snmp_monitoring::SharedPrinterReadings::default())
        .manage(analytics_recorder::AnalyticsRecorderState::default())
        .setup(|app| {
            let log_dir = app.path().app_log_dir()?;
            std::fs::create_dir_all(&log_dir)?;
            performance_logging::init(&log_dir)?;

            // Keep five daily log files, matching the legacy retention count.
            let file_appender = tracing_appender::rolling::Builder::new()
                .rotation(tracing_appender::rolling::Rotation::DAILY)
                .filename_prefix("printshop_manager")
                .filename_suffix("log")
                .max_log_files(5)
                .build(&log_dir)?;
            let (writer, guard) = tracing_appender::non_blocking(file_appender);
            let filter = EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info"));
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .with_writer(writer)
                .try_init();
            app.manage(LoggingGuard(guard));

            let app_data_dir = app.path().app_data_dir()?;
            let database_paths = store::DatabasePaths::resolve(app_data_dir.clone())
                .map_err(std::io::Error::other)?;
            if let Err(error) = database_backup::apply_pending_restore(&database_paths, &app_data_dir.join("backups")) {
                tracing::error!("Scheduled database restore failed; the application will continue with the available database files: {error}");
                let _ = std::fs::remove_file(app_data_dir.join("backups").join("restore_pending.json"));
            }
            tracing::info!(
                "Primary database: {} (exists: {})",
                database_paths.primary.display(),
                database_paths.primary_exists()
            );
            tracing::info!(
                "Consumables database: {} (exists: {})",
                database_paths.consumables.display(),
                database_paths.consumables_exists()
            );
            app.manage(database_paths.clone());
            database_backup::start_daily_backup(database_paths.clone(), app_data_dir.join("backups"));

            let snmp_state = app.state::<snmp_monitoring::SnmpMonitoringState>();
            let shared_readings = app.state::<snmp_monitoring::SharedPrinterReadings>();
            tauri::async_runtime::block_on(snmp_monitoring::start(database_paths.clone(), snmp_state.inner(), shared_readings.inner().clone(), app.handle().clone()))
                .map_err(std::io::Error::other)?;

            let analytics_state = app.state::<analytics_recorder::AnalyticsRecorderState>();
            let analytics_started_at = analytics_state.initialize_started_at(&app_data_dir, &database_paths.primary)
                .map_err(std::io::Error::other)?;
            tauri::async_runtime::block_on(analytics_recorder::start(database_paths.clone(), analytics_state.inner(), shared_readings.inner().clone()))
                .map_err(std::io::Error::other)?;

            // Match Python's MidnightSnapshotWorker: check once per second and
            // save the latest known counters when midnight is five seconds away.
            let midnight_paths = database_paths.clone();
            tauri::async_runtime::spawn(async move {
                let mut last_snapshot_date = None;
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    let now = chrono::Local::now();
                    let next_midnight = (now + chrono::Duration::days(1))
                        .date_naive()
                        .and_hms_opt(0, 0, 2)
                        .unwrap();
                    let wait_ms = (next_midnight - now.naive_local()).num_milliseconds();

                    if (0..=5_000).contains(&wait_ms)
                        && last_snapshot_date != Some(now.date_naive())
                    {
                        let paths = midnight_paths.clone();
                        match tokio::task::spawn_blocking(move || store::midnight_snapshot(&paths)).await {
                            Ok(Ok(saved)) => tracing::info!(
                                "Midnight snapshot: saved {} printer counters",
                                saved
                            ),
                            Ok(Err(error)) => tracing::error!("Midnight snapshot failed: {error}"),
                            Err(error) => tracing::error!("Midnight snapshot worker failed: {error}"),
                        }
                        last_snapshot_date = Some(now.date_naive());
                    }
                }
            });

            let api_server = tauri::async_runtime::block_on(api::start(database_paths, analytics_started_at))
                .map_err(std::io::Error::other)?;
            app.manage(api_server);

            let show_item = MenuItem::with_id(app, "show", "Show App", true, None::<&str>)?;
            let refresh_item = MenuItem::with_id(app, "refresh", "Refresh Printers", true, None::<&str>)?;
            let open_api_item = MenuItem::with_id(app, "open_api", "Open Web API", true, None::<&str>)?;
            let open_logs_item = MenuItem::with_id(app, "open_logs", "Open Logs Folder", true, None::<&str>)?;
            let restart_analytics_item = MenuItem::with_id(app, "restart_analytics", "Restart Analytics", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let separator_one = tauri::menu::PredefinedMenuItem::separator(app)?;
            let separator_two = tauri::menu::PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(app, &[
                &show_item, &refresh_item, &separator_one, &open_api_item, &open_logs_item,
                &restart_analytics_item, &separator_two, &quit_item
            ])?;

            let tray_image = match app.default_window_icon() {
                Some(icon) => tauri::image::Image::new_owned(
                    icon.rgba().to_vec(),
                    icon.width(),
                    icon.height(),
                ),
                None => fallback_tray_icon(),
            };
            let tray_builder = TrayIconBuilder::new()
                .icon(tray_image)
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                    }
                    "refresh" => {
                        if let Err(error) = app.emit("tray-refresh", ()) {
                            tracing::error!("Could not request printer refresh from tray: {error}");
                        }
                    }
                    "open_api" => {
                        #[cfg(target_os = "windows")]
                        let result = std::process::Command::new("cmd").args(["/C", "start", "", "http://127.0.0.1:5000"]).spawn();
                        #[cfg(target_os = "macos")]
                        let result = std::process::Command::new("open").arg("http://127.0.0.1:5000").spawn();
                        #[cfg(all(unix, not(target_os = "macos")))]
                        let result = std::process::Command::new("xdg-open").arg("http://127.0.0.1:5000").spawn();
                        if let Err(error) = result {
                            tracing::error!("Could not open local Web API: {error}");
                        }
                    }
                    "open_logs" => {
                        match app.path().app_log_dir() {
                            Ok(path) => {
                                #[cfg(target_os = "windows")]
                                let result = std::process::Command::new("explorer").arg(&path).spawn();
                                #[cfg(target_os = "macos")]
                                let result = std::process::Command::new("open").arg(&path).spawn();
                                #[cfg(all(unix, not(target_os = "macos")))]
                                let result = std::process::Command::new("xdg-open").arg(&path).spawn();
                                if let Err(error) = result {
                                    tracing::error!("Could not open logs folder: {error}");
                                }
                            }
                            Err(error) => tracing::error!("Could not locate logs folder: {error}"),
                        }
                    }
                    "restart_analytics" => {
                        let state = app.state::<analytics_recorder::AnalyticsRecorderState>();
                        let paths = app.state::<store::DatabasePaths>().inner().clone();
                        let readings = app.state::<snmp_monitoring::SharedPrinterReadings>().inner().clone();
                        tauri::async_runtime::block_on(async {
                            if let Err(error) = analytics_recorder::stop(state.inner()).await {
                                tracing::error!("Could not stop analytics recorder: {error}");
                                return;
                            }
                            if let Err(error) = analytics_recorder::start(paths, state.inner(), readings).await {
                                tracing::error!("Could not restart analytics recorder: {error}");
                            } else {
                                tracing::info!("Analytics recorder restarted from system tray");
                            }
                        });
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                    }
                });

            let tray = tray_builder.build(app)?;
            app.manage(tray);

            #[cfg(all(target_os = "windows", not(debug_assertions)))]
            {
                let startup_result = (|| -> Result<(), String> {
                    let executable = std::env::current_exe()
                        .map_err(|error| format!("Could not locate application executable: {error}"))?;
                    let command = format!("\"{}\" --startup", executable.display());
                    let output = std::process::Command::new("reg.exe")
                        .args([
                            "add",
                            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
                            "/v",
                            "PrinterManager",
                            "/t",
                            "REG_SZ",
                            "/d",
                        ])
                        .arg(command)
                        .arg("/f")
                        .output()
                        .map_err(|error| format!("Could not register Windows auto-start: {error}"))?;
                    if !output.status.success() {
                        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
                    }
                    Ok(())
                })();
                match startup_result {
                    Ok(()) => tracing::info!("Windows auto-start is registered"),
                    Err(error) => tracing::warn!("Could not register Windows auto-start: {error}"),
                }
            }

            if std::env::args().any(|argument| argument == "--startup") {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                    tracing::info!("Application launched with Windows and started in the system tray");
                }
            }

            tracing::info!("Printer Manager started; logs: {}", log_dir.display());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                tracing::info!("Main window hidden to system tray");
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_engine_status,
            set_monitoring_paused,
            get_dashboard_data,
            get_machine_list,
            get_dashboard_refresh_data,
            add_printer,
            update_printer,
            deactivate_printer,
            get_printer_history,
            save_printer_icon,
            get_reports_data,
            get_analytics_report,
            get_analytics_daily,
            get_analytics_heatmap,
            get_analytics_live,
            get_analytics_live_detail,
            get_analytics_peak,
            get_consumables_data,
            get_consumable_logs,
            seed_machine_consumables,
            update_consumable_note,
            reset_consumable,
            record_consumable_action,
            get_database_paths,
            run_database_write_test,
            create_database_backup,
            get_database_backup_status,
            load_app_settings,
            save_app_settings,
            get_database_backups,
            schedule_database_restore,
            inspect_sqlite_database,
            ping_printer,
            open_printer_web_ui,
            ping_printers,
            snmp_probe_printer,
            snmp_probe_and_store_printer,
            snmp_get_value,
            monitoring::start_monitoring,
            monitoring::stop_monitoring,
            monitoring::get_monitoring_status,
            snmp_monitoring::get_snmp_monitoring_status,
            snmp_monitoring::set_snmp_poll_interval,
            snmp_monitoring::set_snmp_refresh_intervals
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Printer Manager")
        .run(|app_handle, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                let state = app_handle.state::<monitoring::MonitoringState>();
                if let Err(error) = tauri::async_runtime::block_on(
                    monitoring::stop_monitoring_state(&state)
                ) {
                    tracing::error!("Monitoring shutdown failed: {error}");
                }
                let snmp_state = app_handle.state::<snmp_monitoring::SnmpMonitoringState>();
                if let Err(error) = tauri::async_runtime::block_on(snmp_monitoring::stop(snmp_state.inner())) {
                    tracing::error!("SNMP monitoring shutdown failed: {error}");
                }
                let analytics_state = app_handle.state::<analytics_recorder::AnalyticsRecorderState>();
                if let Err(error) = tauri::async_runtime::block_on(analytics_recorder::stop(analytics_state.inner())) {
                    tracing::error!("Analytics recorder shutdown failed: {error}");
                }
                let api_server = app_handle.state::<api::ApiServerHandle>();
                if let Err(error) = tauri::async_runtime::block_on(api::stop(&api_server)) {
                    tracing::error!("API server shutdown failed: {error}");
                }
                tracing::info!("Printer Manager shutdown complete");
            }
        });
}
