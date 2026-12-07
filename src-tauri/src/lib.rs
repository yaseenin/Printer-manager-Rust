mod database;
mod monitoring;
mod ping;
mod snmp;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WindowEvent};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;

struct LoggingGuard(WorkerGuard);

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
    tauri::Builder::default()
        .manage(monitoring::MonitoringState::default())
        .setup(|app| {
            let log_dir = app.path().app_log_dir()?;
            std::fs::create_dir_all(&log_dir)?;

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

            let show_item = MenuItem::with_id(app, "show", "Open Printer Manager", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &quit_item])?;

            let tray_builder = TrayIconBuilder::new()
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

            let tray_builder = if let Some(icon) = app.default_window_icon() {
                tray_builder.icon(icon.clone())
            } else {
                tray_builder
            };
            let tray = tray_builder.build(app)?;
            app.manage(tray);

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
            inspect_sqlite_database,
            ping_printer,
            ping_printers,
            snmp_probe_printer,
            snmp_get_value,
            monitoring::start_monitoring,
            monitoring::stop_monitoring,
            monitoring::get_monitoring_status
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
                tracing::info!("Printer Manager shutdown complete");
            }
        });
}
