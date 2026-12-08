use crate::{snmp, store};
use chrono::Local;
use serde::Serialize;
use std::{sync::{Arc, atomic::{AtomicU64, Ordering}}, time::Duration};
use tokio::sync::{Mutex, RwLock, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

const POLL_INTERVAL_SECONDS: u64 = 60;
const MAX_CONCURRENT_SNMP: usize = 5;

#[derive(Debug, Clone, Serialize)]
pub struct PrinterSnmpSnapshot {
    pub machine_id: i64,
    pub name: String,
    pub info: Option<snmp::PrinterSnmpInfo>,
    pub error: Option<String>,
    pub last_checked_at: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SnmpMonitoringSnapshot {
    pub running: bool,
    pub interval_seconds: u64,
    pub printer_count: usize,
    pub last_cycle_at: Option<String>,
    pub updated_at: Option<String>,
    pub last_error: Option<String>,
    pub printers: Vec<PrinterSnmpSnapshot>,
}

pub struct SnmpMonitoringState {
    task: Mutex<Option<JoinHandle<()>>>,
    pub snapshot: Arc<RwLock<SnmpMonitoringSnapshot>>,
    interval_seconds: Arc<AtomicU64>,
}

impl Default for SnmpMonitoringState {
    fn default() -> Self {
        Self { task: Mutex::new(None), snapshot: Arc::new(RwLock::new(SnmpMonitoringSnapshot::default())), interval_seconds: Arc::new(AtomicU64::new(POLL_INTERVAL_SECONDS)) }
    }
}

async fn publish_printer(
    snapshot: &Arc<RwLock<SnmpMonitoringSnapshot>>,
    printer: PrinterSnmpSnapshot,
) {
    let mut current = snapshot.write().await;
    if let Some(existing) = current.printers.iter_mut().find(|item| item.machine_id == printer.machine_id) {
        *existing = printer;
    } else {
        current.printers.push(printer);
    }
    current.updated_at = Some(Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string());
}

async fn publish_counter(
    snapshot: &Arc<RwLock<SnmpMonitoringSnapshot>>,
    target: &store::ActivePrinter,
    counter: u64,
) {
    let mut current = snapshot.write().await;
    let mut info = current.printers.iter()
        .find(|item| item.machine_id == target.id)
        .and_then(|item| item.info.clone())
        .unwrap_or_else(|| snmp::PrinterSnmpInfo {
            ip: target.ip.clone(),
            snmp_reachable: true,
            total_impressions: None,
            serial_number: None,
            toner: std::collections::BTreeMap::new(),
            trays: std::collections::BTreeMap::new(),
            alerts: Vec::new(),
            errors: Vec::new(),
        });
    info.ip = target.ip.clone();
    info.snmp_reachable = true;
    info.total_impressions = Some(counter);
    let printer = PrinterSnmpSnapshot {
        machine_id: target.id,
        name: target.name.clone(),
        info: Some(info),
        error: None,
        last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    };
    if let Some(existing) = current.printers.iter_mut().find(|item| item.machine_id == target.id) {
        *existing = printer;
    } else {
        current.printers.push(printer);
    }
    current.updated_at = Some(Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string());
}

async fn poll_cycle(
    paths: store::DatabasePaths,
    snapshot: Arc<RwLock<SnmpMonitoringSnapshot>>,
) -> (Vec<PrinterSnmpSnapshot>, Vec<String>) {
    let targets = match tauri::async_runtime::spawn_blocking({
        let paths = paths.clone();
        move || store::active_printers(&paths)
    }).await {
        Ok(Ok(targets)) => targets,
        Ok(Err(error)) => return (Vec::new(), vec![error]),
        Err(error) => return (Vec::new(), vec![format!("Printer database task failed: {error}")]),
    };

    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_SNMP));
    let mut workers = JoinSet::new();
    for target in targets {
        let semaphore = semaphore.clone();
        let snapshot = snapshot.clone();
        workers.spawn(async move {
            let permit = semaphore.acquire_owned().await.map_err(|error| error.to_string())?;
            let _permit = permit;
            let ip = target.ip.clone();
            let counter_result = tauri::async_runtime::spawn_blocking({
                let ip = ip.clone();
                move || match crate::ping::check_printer(&ip) {
                    Ok(status) if status.online => Ok(snmp::probe_and_read_counter(&ip)),
                    Ok(_) => Err("SNMP skipped: printer is offline according to ping".to_string()),
                    Err(error) => Err(format!("SNMP skipped: ping check failed: {error}")),
                }
            }).await.map_err(|error| error.to_string())?;

            let info = match counter_result {
                Ok(counter) => {
                    if let Some(value) = counter {
                        publish_counter(&snapshot, &target, value).await;
                    }
                    tauri::async_runtime::spawn_blocking({
                        let ip = ip.clone();
                        move || snmp::probe_printer_with_counter(&ip, counter)
                    }).await.map_err(|error| error.to_string())
                }
                Err(error) => Err(error),
            };
            Ok::<_, String>((target, info))
        });
    }

    let mut printers = Vec::new();
    let mut errors = Vec::new();
    while let Some(result) = workers.join_next().await {
        match result {
            Ok(Ok((target, Ok(info)))) => {
                if let Some(serial) = info.serial_number.as_deref() {
                    let paths = paths.clone();
                    let ip = target.ip.clone();
                    let machine_id = target.id;
                    let serial = serial.to_string();
                    if let Err(error) = tauri::async_runtime::spawn_blocking(move || {
                        store::save_detected_serial(&paths, machine_id, &ip, &serial)
                    }).await.map_err(|error| error.to_string()).and_then(|result| result) {
                        errors.push(format!("{}: {}", target.name, error));
                    }
                }
                let printer = PrinterSnmpSnapshot {
                    machine_id: target.id, name: target.name, info: Some(info), error: None,
                    last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                };
                publish_printer(&snapshot, printer.clone()).await;
                printers.push(printer);
            }
            Ok(Ok((target, Err(error)))) => {
                let printer = PrinterSnmpSnapshot {
                    machine_id: target.id, name: target.name, info: None, error: Some(error),
                    last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                };
                publish_printer(&snapshot, printer.clone()).await;
                printers.push(printer);
            }
            Ok(Err(error)) => errors.push(format!("SNMP worker failed: {}", error)),
            Err(error) => errors.push(format!("SNMP task failed: {}", error)),
        }
    }
    (printers, errors)
}

pub async fn start(paths: store::DatabasePaths, state: &SnmpMonitoringState) -> Result<(), String> {
    let mut task_slot = state.task.lock().await;
    if task_slot.as_ref().is_some_and(|task| !task.is_finished()) { return Ok(()); }
    let snapshot = state.snapshot.clone();
    let interval_seconds = state.interval_seconds.clone();
    {
        let mut current = snapshot.write().await;
        current.running = true;
        current.interval_seconds = interval_seconds.load(Ordering::Relaxed);
        current.last_error = None;
    }
    *task_slot = Some(tokio::spawn(async move {
        loop {
            let (printers, errors) = poll_cycle(paths.clone(), snapshot.clone()).await;
            let mut current = snapshot.write().await;
            current.printer_count = printers.len();
            current.printers = printers;
            current.last_cycle_at = Some(Local::now().format("%Y-%m-%d %H:%M:%S").to_string());
            current.updated_at = Some(Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string());
            current.last_error = if errors.is_empty() { None } else { Some(errors.join("; ")) };
            drop(current);
            tokio::time::sleep(Duration::from_secs(interval_seconds.load(Ordering::Relaxed))).await;
        }
    }));
    Ok(())
}

pub async fn stop(state: &SnmpMonitoringState) -> Result<(), String> {
    if let Some(task) = state.task.lock().await.take() {
        task.abort();
        timeout(Duration::from_secs(10), async { let _ = task.await; })
            .await.map_err(|_| "SNMP monitoring did not stop within 10 seconds".to_string())?;
    }
    state.snapshot.write().await.running = false;
    Ok(())
}

#[tauri::command]
pub async fn set_snmp_poll_interval(seconds: u64, state: tauri::State<'_, SnmpMonitoringState>) -> Result<(), String> {
    if ![5, 15, 30, 60].contains(&seconds) {
        return Err("SNMP refresh interval must be 5, 15, 30 or 60 seconds".to_string());
    }
    state.interval_seconds.store(seconds, Ordering::Relaxed);
    state.snapshot.write().await.interval_seconds = seconds;
    Ok(())
}

#[tauri::command]
pub async fn get_snmp_monitoring_status(state: tauri::State<'_, SnmpMonitoringState>) -> Result<SnmpMonitoringSnapshot, String> {
    Ok(state.snapshot.read().await.clone())
}
