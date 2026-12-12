use crate::{snmp, store};
use chrono::Local;
use serde::Serialize;
use tauri::Emitter;
use std::{collections::HashMap, sync::{Arc, RwLock as StdRwLock, atomic::{AtomicU64, Ordering}}, time::{Duration, Instant}};
use tokio::sync::{watch, Mutex, RwLock, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

const POLL_INTERVAL_SECONDS: u64 = 60;
const MAX_CONCURRENT_SNMP: usize = 5;
const SERIAL_RETRY_INTERVAL: Duration = Duration::from_secs(15 * 60);
const OFFLINE_RETRY_INTERVAL: Duration = Duration::from_secs(15);

/// In-memory readings shared by SNMP monitoring and analytics.
/// This cache does not write to or change the database.
#[derive(Debug, Clone, Copy)]
pub struct CachedPrinterReading {
    pub online: Option<bool>,
    pub counter: Option<u64>,
    pub counter_checked: bool,
    checked_at: Instant,
    ping_checked_at: Instant,
    pub snmp_reachable: Option<bool>,
    pub snmp_failures: u32,
    pub snmp_checked_at: Option<Instant>,
}

#[derive(Clone, Default)]
pub struct SharedPrinterReadings {
    entries: Arc<StdRwLock<HashMap<i64, CachedPrinterReading>>>,
    serial_attempts: Arc<StdRwLock<HashMap<i64, Instant>>>,
}

impl SharedPrinterReadings {
    pub fn clear(&self) {
        self.entries.write().unwrap_or_else(|error| error.into_inner()).clear();
        self.serial_attempts.write().unwrap_or_else(|error| error.into_inner()).clear();
    }

    fn should_probe_serial(&self, machine_id: i64) -> bool {
        self.serial_attempts.read().unwrap_or_else(|error| error.into_inner())
            .get(&machine_id)
            .map(|last_attempt| last_attempt.elapsed() >= SERIAL_RETRY_INTERVAL)
            .unwrap_or(true)
    }

    fn mark_serial_attempt(&self, machine_id: i64) {
        self.serial_attempts.write().unwrap_or_else(|error| error.into_inner())
            .insert(machine_id, Instant::now());
    }

    fn should_ping_printer(&self, machine_id: i64) -> bool {
        self.entries.read().unwrap_or_else(|error| error.into_inner())
            .get(&machine_id)
            .map(|reading| {
                reading.online != Some(false)
                    || reading.ping_checked_at.elapsed() >= OFFLINE_RETRY_INTERVAL
            })
            .unwrap_or(true)
    }

    fn publish_ping(&self, machine_id: i64, online: Option<bool>) {
        let mut entries = self.entries.write().unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        let reading = entries.entry(machine_id).or_insert(CachedPrinterReading {
            online: None, counter: None, counter_checked: false,
            checked_at: now, ping_checked_at: now,
            snmp_reachable: None, snmp_failures: 0, snmp_checked_at: None,
        });
        reading.online = online;
        reading.counter = None;
        reading.counter_checked = online != Some(true);
        reading.checked_at = now;
        reading.ping_checked_at = now;
    }

    fn should_poll_snmp(&self, machine_id: i64) -> bool {
        self.entries.read().unwrap_or_else(|error| error.into_inner())
            .get(&machine_id)
            .map(|reading| {
                if reading.snmp_failures == 0 {
                    return true;
                }
                let cooldown_seconds = match reading.snmp_failures {
                    1 => 60,
                    2 => 120,
                    3 => 240,
                    4 => 480,
                    _ => 900,
                };
                reading.snmp_checked_at
                    .map(|checked_at| checked_at.elapsed() >= Duration::from_secs(cooldown_seconds))
                    .unwrap_or(true)
            })
            .unwrap_or(true)
    }

    fn publish_snmp_result(&self, machine_id: i64, reachable: bool) {
        let mut entries = self.entries.write().unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        let reading = entries.entry(machine_id).or_insert(CachedPrinterReading {
            online: Some(true), counter: None, counter_checked: false,
            checked_at: now, ping_checked_at: now,
            snmp_reachable: None, snmp_failures: 0, snmp_checked_at: None,
        });
        reading.snmp_reachable = Some(reachable);
        reading.snmp_failures = if reachable { 0 } else { reading.snmp_failures.saturating_add(1) };
        reading.snmp_checked_at = Some(now);
    }

    fn publish_counter(&self, machine_id: i64, counter: Option<u64>) {
        let mut entries = self.entries.write().unwrap_or_else(|error| error.into_inner());
        let reading = entries.entry(machine_id).or_insert(CachedPrinterReading {
            online: Some(true), counter: None, counter_checked: false, checked_at: Instant::now(), ping_checked_at: Instant::now(),
            snmp_reachable: None, snmp_failures: 0, snmp_checked_at: None,
        });
        reading.online = Some(true);
        reading.counter = counter;
        reading.counter_checked = true;
        reading.checked_at = Instant::now();
    }

    /// Return only reachability results that are still fresh enough for dashboard display.
    pub fn cached_online_statuses(&self, max_age: Duration) -> HashMap<i64, bool> {
        self.entries.read().unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter_map(|(machine_id, reading)| {
                if reading.ping_checked_at.elapsed() <= max_age {
                    reading.online.map(|online| (*machine_id, online))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Wait briefly for the current SNMP cycle to finish this printer's counter read.
    pub fn wait_for_fresh_reading(&self, machine_id: i64, max_age: Duration, wait_limit: Duration) -> Option<CachedPrinterReading> {
        let deadline = Instant::now() + wait_limit;
        loop {
            let reading = self.entries.read().unwrap_or_else(|error| error.into_inner())
                .get(&machine_id).copied()
                .filter(|reading| reading.checked_at.elapsed() <= max_age);
            if let Some(reading) = reading {
                if reading.counter_checked || reading.online != Some(true) || Instant::now() >= deadline {
                    return Some(reading);
                }
            } else if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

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
    pub counter_updated: bool,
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
    toner_interval_seconds: Arc<AtomicU64>,
    tray_interval_seconds: Arc<AtomicU64>,
    error_interval_seconds: Arc<AtomicU64>,
    interval_changed: watch::Sender<()>,
}

impl Default for SnmpMonitoringState {
    fn default() -> Self {
        let (interval_changed, _) = watch::channel(());
        Self { task: Mutex::new(None), snapshot: Arc::new(RwLock::new(SnmpMonitoringSnapshot::default())), interval_seconds: Arc::new(AtomicU64::new(POLL_INTERVAL_SECONDS)), toner_interval_seconds: Arc::new(AtomicU64::new(POLL_INTERVAL_SECONDS)), tray_interval_seconds: Arc::new(AtomicU64::new(POLL_INTERVAL_SECONDS)), error_interval_seconds: Arc::new(AtomicU64::new(POLL_INTERVAL_SECONDS)), interval_changed }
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

async fn poll_cycle_inner(
    paths: store::DatabasePaths,
    snapshot: Arc<RwLock<SnmpMonitoringSnapshot>>,
    readings: SharedPrinterReadings,
    read_counter: bool,
    read_toner: bool,
    read_trays: bool,
    read_errors: bool,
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
    let mut errors = Vec::new();
    let mut printers = Vec::new();

    // PHASE 1 - Ping before every SNMP polling cycle; skip all SNMP work when ping fails.
    let mut online_targets = Vec::new();
    if read_counter || read_toner || read_trays || read_errors {
        let mut ping_workers = JoinSet::new();
        for target in targets {
            if !readings.should_ping_printer(target.id) {
                let previous = snapshot.read().await.printers.iter()
                    .find(|item| item.machine_id == target.id)
                    .cloned()
                    .unwrap_or_else(|| PrinterSnmpSnapshot {
                        machine_id: target.id,
                        name: target.name.clone(),
                        info: None,
                        error: Some("SNMP skipped: printer is offline; waiting for retry".to_string()),
                        last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    });
                printers.push(previous);
                continue;
            }
            let semaphore = semaphore.clone();
            ping_workers.spawn(async move {
                let permit = semaphore.acquire_owned().await.map_err(|error| error.to_string())?;
                let _permit = permit;
                let ip = target.ip.clone();
                let started = Instant::now();
                let result = tauri::async_runtime::spawn_blocking(move || {
                    crate::ping::check_printer(&ip).map(|status| status.online)
                }).await.map_err(|error| error.to_string())?;
                crate::performance_logging::record(format!(
                    "ping machine_id={} duration_ms={} result={}",
                    target.id, started.elapsed().as_millis(),
                    result.as_ref().map(|online| if *online { "online" } else { "offline" }).unwrap_or("error")
                ));
                Ok::<_, String>((target, result))
            });
        }

        while let Some(result) = ping_workers.join_next().await {
            match result {
                Ok(Ok((target, Ok(true)))) => {
                    readings.publish_ping(target.id, Some(true));
                    online_targets.push(target);
                }
                Ok(Ok((target, Ok(false)))) => {
                    readings.publish_ping(target.id, Some(false));
                    let printer = PrinterSnmpSnapshot {
                        machine_id: target.id, name: target.name, info: None,
                        error: Some("SNMP skipped: printer is offline according to ping".to_string()),
                        last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    };
                    publish_printer(&snapshot, printer.clone()).await;
                    printers.push(printer);
                }
                Ok(Ok((target, Err(error)))) => {
                    readings.publish_ping(target.id, None);
                    let printer = PrinterSnmpSnapshot {
                        machine_id: target.id, name: target.name, info: None,
                        error: Some(format!("SNMP skipped: ping check failed: {error}")),
                        last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    };
                    publish_printer(&snapshot, printer.clone()).await;
                    printers.push(printer);
                }
                Ok(Err(error)) => errors.push(format!("Ping worker failed: {error}")),
                Err(error) => errors.push(format!("Ping task failed: {error}")),
            }
        }
    } else {
        let current = snapshot.read().await;
        for target in targets {
            let previous = current.printers.iter().find(|item| item.machine_id == target.id).cloned();
            if previous.as_ref().and_then(|item| item.info.as_ref()).is_some_and(|info| info.snmp_reachable) {
                online_targets.push(target);
            } else if let Some(previous) = previous {
                printers.push(previous);
            } else {
                printers.push(PrinterSnmpSnapshot {
                    machine_id: target.id, name: target.name, info: None, error: None,
                    last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                });
            }
        }
    }

    // Keep ping checks independent, but back off SNMP work after repeated agent failures.
    let mut snmp_targets = Vec::new();
    for target in online_targets {
        if readings.should_poll_snmp(target.id) {
            snmp_targets.push(target);
        } else {
            let previous = snapshot.read().await.printers.iter()
                .find(|item| item.machine_id == target.id)
                .cloned()
                .unwrap_or_else(|| PrinterSnmpSnapshot {
                    machine_id: target.id,
                    name: target.name.clone(),
                    info: None,
                    error: Some("SNMP polling paused during failure cooldown; ping remains active".to_string()),
                    last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                });
            printers.push(previous);
        }
    }
    let online_targets = snmp_targets;

    // PHASE 2 - Read and publish each online printer's counter immediately.
    let mut counters = std::collections::HashMap::<i64, Option<u64>>::new();
    if read_counter {
    
        let mut counter_workers = JoinSet::new();
        for target in online_targets.iter().cloned() {
            let semaphore = semaphore.clone();
            counter_workers.spawn(async move {
                let permit = semaphore.acquire_owned().await.map_err(|error| error.to_string())?;
                let _permit = permit;
                let ip = target.ip.clone();
                let started = Instant::now();
                let counter = tauri::async_runtime::spawn_blocking(move || {
                    snmp::probe_and_read_counter(&ip)
                }).await.map_err(|error| error.to_string())?;
                crate::performance_logging::record(format!(
                    "snmp_counter machine_id={} duration_ms={} found={}",
                    target.id, started.elapsed().as_millis(), counter.is_some()
                ));
                Ok::<_, String>((target, counter))
            });
        }
    
        while let Some(result) = counter_workers.join_next().await {
            match result {
                Ok(Ok((target, counter))) => {
                    readings.publish_counter(target.id, counter);
                    counters.insert(target.id, counter);
                    if let Some(value) = counter {
                        publish_counter(&snapshot, &target, value).await;
                        let paths = paths.clone();
                        let machine_id = target.id;
                        if let Err(error) = tauri::async_runtime::spawn_blocking(move || {
                            store::insert_counter(&paths, machine_id, value)
                        }).await.map_err(|error| error.to_string()).and_then(|result| result) {
                            errors.push(format!("{}: counter database write failed: {}", target.name, error));
                        }
                    }
                }
                Ok(Err(error)) => errors.push(format!("Counter worker failed: {error}")),
                Err(error) => errors.push(format!("Counter task failed: {error}")),
            }
        }
    }

    // PHASE 3 - Read serial numbers once, then retry missing values at a controlled interval.
    let mut serials = std::collections::HashMap::<i64, Option<String>>::new();
    if read_counter {
        let mut serial_workers = JoinSet::new();
        for target in online_targets.iter().cloned() {
            let existing_serial = snapshot.read().await.printers.iter()
                .find(|item| item.machine_id == target.id)
                .and_then(|item| item.info.as_ref())
                .and_then(|info| info.serial_number.clone());
            if let Some(serial) = existing_serial {
                serials.insert(target.id, Some(serial));
                continue;
            }
            if !readings.should_probe_serial(target.id) {
                serials.insert(target.id, None);
                continue;
            }
            readings.mark_serial_attempt(target.id);
            let semaphore = semaphore.clone();
            serial_workers.spawn(async move {
                let permit = semaphore.acquire_owned().await.map_err(|error| error.to_string())?;
                let _permit = permit;
                let ip = target.ip.clone();
                let started = Instant::now();
                let serial = tauri::async_runtime::spawn_blocking(move || {
                    snmp::probe_serial_number(&ip)
                }).await.map_err(|error| error.to_string())?;
                crate::performance_logging::record(format!(
                    "snmp_serial machine_id={} duration_ms={} found={}",
                    target.id, started.elapsed().as_millis(),
                    serial.as_ref().map(|value| value.is_some()).unwrap_or(false)
                ));
                Ok::<_, String>((target, serial))
            });
        }

        while let Some(result) = serial_workers.join_next().await {
            match result {
                Ok(Ok((target, Ok(serial)))) => {
                    if let Some(value) = serial.as_deref() {
                        let paths = paths.clone();
                        let ip = target.ip.clone();
                        let machine_id = target.id;
                        let value = value.to_string();
                        if let Err(error) = tauri::async_runtime::spawn_blocking(move || {
                            store::save_detected_serial(&paths, machine_id, &ip, &value)
                        }).await.map_err(|error| error.to_string()).and_then(|result| result) {
                            errors.push(format!("{}: {}", target.name, error));
                        }
                    }
                    serials.insert(target.id, serial);
                }
                Ok(Ok((target, Err(error)))) => {
                    errors.push(format!("{}: serial read failed: {}", target.name, error));
                    serials.insert(target.id, None);
                }
                Ok(Err(error)) => errors.push(format!("Serial worker failed: {error}")),
                Err(error) => errors.push(format!("Serial task failed: {error}")),
            }
        }
    } else {
        for target in &online_targets {
            let serial = snapshot.read().await.printers.iter()
                .find(|item| item.machine_id == target.id)
                .and_then(|item| item.info.as_ref())
                .and_then(|info| info.serial_number.clone());
            serials.insert(target.id, serial);
        }
    }

    // PHASE 3.5 - Refresh each detail category only when its own interval is due.
    let mut detail_workers = JoinSet::new();
    for target in online_targets {
        let semaphore = semaphore.clone();
        let counter = counters.get(&target.id).copied().flatten();
        let serial = serials.get(&target.id).cloned().flatten();
        let previous_info = snapshot.read().await.printers.iter()
            .find(|item| item.machine_id == target.id)
            .and_then(|item| item.info.clone());
        detail_workers.spawn(async move {
            let permit = semaphore.acquire_owned().await.map_err(|error| error.to_string())?;
            let _permit = permit;
            let ip = target.ip.clone();
            let detail_started = Instant::now();
            let info = tauri::async_runtime::spawn_blocking(move || {
                let mut info = previous_info.unwrap_or_else(|| snmp::PrinterSnmpInfo {
                    ip: ip.clone(), snmp_reachable: true, total_impressions: None,
                    serial_number: None, toner: std::collections::BTreeMap::new(),
                    trays: std::collections::BTreeMap::new(), alerts: Vec::new(), errors: Vec::new(),
                });
                info.ip = ip.clone();
                let counter_found = counter.is_some();
                let serial_found = serial.is_some();
                if let Some(value) = counter { info.total_impressions = Some(value); }
                if let Some(value) = serial { info.serial_number = Some(value); }
                let mut snmp_data_found = counter_found || serial_found;
                if read_toner {
                    info.toner = snmp::probe_toner(&ip)?;
                    snmp_data_found |= !info.toner.is_empty();
                }
                if read_trays {
                    info.trays = snmp::probe_trays(&ip)?;
                    snmp_data_found |= !info.trays.is_empty();
                }
                if read_errors {
                    let (alerts, errors) = snmp::probe_errors(&ip)?;
                    snmp_data_found |= !alerts.is_empty() || !errors.is_empty();
                    info.alerts = alerts;
                    info.errors = errors;
                }
                if read_counter || read_toner || read_trays || read_errors {
                    info.snmp_reachable = snmp_data_found || snmp::probe_snmp_reachable(&ip)?;
                }
                Ok::<_, String>(info)
            }).await.map_err(|error| error.to_string())?;
            crate::performance_logging::record(format!(
                "snmp_details machine_id={} duration_ms={} toner={} trays={} errors={}",
                target.id, detail_started.elapsed().as_millis(), read_toner, read_trays, read_errors
            ));
            Ok::<_, String>((target, info))
        });
    }

    while let Some(result) = detail_workers.join_next().await {
        match result {
            Ok(Ok((target, Ok(info)))) => {
                readings.publish_snmp_result(target.id, info.snmp_reachable);
                let printer = PrinterSnmpSnapshot {
                    machine_id: target.id, name: target.name, info: Some(info),
                    error: None, last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                };
                publish_printer(&snapshot, printer.clone()).await;
                printers.push(printer);
            }
            Ok(Ok((target, Err(error)))) => {
                readings.publish_snmp_result(target.id, false);
                let previous_info = snapshot.read().await.printers.iter()
                    .find(|item| item.machine_id == target.id)
                    .and_then(|item| item.info.clone());
                let printer = PrinterSnmpSnapshot {
                    machine_id: target.id, name: target.name, info: previous_info,
                    error: Some(error), last_checked_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                };
                publish_printer(&snapshot, printer.clone()).await;
                printers.push(printer);
            }
            Ok(Err(error)) => errors.push(format!("Detail worker failed: {error}")),
            Err(error) => errors.push(format!("Detail task failed: {error}")),
        }
    }

    (printers, errors)
}
async fn poll_cycle(
    paths: store::DatabasePaths,
    snapshot: Arc<RwLock<SnmpMonitoringSnapshot>>,
    readings: SharedPrinterReadings,
    read_counter: bool,
    read_toner: bool,
    read_trays: bool,
    read_errors: bool,
) -> (Vec<PrinterSnmpSnapshot>, Vec<String>) {
    let started = Instant::now();
    let result = poll_cycle_inner(
        paths, snapshot, readings, read_counter, read_toner, read_trays, read_errors,
    ).await;
    let elapsed_ms = started.elapsed().as_millis();
    let online = result.0.iter()
        .filter(|printer| printer.info.as_ref().is_some_and(|info| info.snmp_reachable))
        .count();
    crate::performance_logging::record(format!(
        "snmp_cycle duration_ms={} printers={} online={} errors={} counter={} toner={} trays={} error_details={}",
        elapsed_ms, result.0.len(), online, result.1.len(),
        read_counter, read_toner, read_trays, read_errors
    ));
    if !result.1.is_empty() {
        crate::performance_logging::record(format!(
            "snmp_cycle_errors count={}",
            result.1.len()
        ));
    }
    (result.0, result.1)
}

pub async fn start(paths: store::DatabasePaths, state: &SnmpMonitoringState, readings: SharedPrinterReadings, app: tauri::AppHandle) -> Result<(), String> {
    let mut task_slot = state.task.lock().await;
    if task_slot.as_ref().is_some_and(|task| !task.is_finished()) { return Ok(()); }
    readings.clear();
    let snapshot = state.snapshot.clone();
    let interval_seconds = state.interval_seconds.clone();
    let toner_interval_seconds = state.toner_interval_seconds.clone();
    let tray_interval_seconds = state.tray_interval_seconds.clone();
    let error_interval_seconds = state.error_interval_seconds.clone();
    let mut interval_changes = state.interval_changed.subscribe();
    {
        let mut current = snapshot.write().await;
        current.running = true;
        current.interval_seconds = interval_seconds.load(Ordering::Relaxed);
        current.last_error = None;
    }
    *task_slot = Some(tokio::spawn(async move {
        let mut last_counter = Instant::now() - Duration::from_secs(interval_seconds.load(Ordering::Relaxed));
        let mut last_toner = Instant::now() - Duration::from_secs(toner_interval_seconds.load(Ordering::Relaxed));
        let mut last_trays = Instant::now() - Duration::from_secs(tray_interval_seconds.load(Ordering::Relaxed));
        let mut last_errors = Instant::now() - Duration::from_secs(error_interval_seconds.load(Ordering::Relaxed));
        loop {
            let now = Instant::now();
            let counter_due = now.duration_since(last_counter) >= Duration::from_secs(interval_seconds.load(Ordering::Relaxed));
            let toner_due = now.duration_since(last_toner) >= Duration::from_secs(toner_interval_seconds.load(Ordering::Relaxed));
            let trays_due = now.duration_since(last_trays) >= Duration::from_secs(tray_interval_seconds.load(Ordering::Relaxed));
            let errors_due = now.duration_since(last_errors) >= Duration::from_secs(error_interval_seconds.load(Ordering::Relaxed));
            if counter_due || toner_due || trays_due || errors_due {
                let (printers, errors) = poll_cycle(
                    paths.clone(), snapshot.clone(), readings.clone(),
                    counter_due, toner_due, trays_due, errors_due,
                ).await;
                let completed_at = Instant::now();
                if counter_due { last_counter = completed_at; }
                if toner_due { last_toner = completed_at; }
                if trays_due { last_trays = completed_at; }
                if errors_due { last_errors = completed_at; }
                let mut current = snapshot.write().await;
                current.printer_count = printers.len();
                current.counter_updated = counter_due;
                current.printers = printers;
                current.last_cycle_at = Some(Local::now().format("%Y-%m-%d %H:%M:%S").to_string());
                current.updated_at = Some(Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string());
                current.last_error = if errors.is_empty() { None } else { Some(errors.join("; ")) };
                let completed_snapshot = current.clone();
                drop(current);
                if let Err(error) = app.emit("snmp-cycle-complete", completed_snapshot) {
                    tracing::warn!("Could not publish completed SNMP cycle to the frontend: {error}");
                }
            } else {
                let next_counter = (last_counter + Duration::from_secs(interval_seconds.load(Ordering::Relaxed))).saturating_duration_since(now);
                let next_toner = (last_toner + Duration::from_secs(toner_interval_seconds.load(Ordering::Relaxed))).saturating_duration_since(now);
                let next_trays = (last_trays + Duration::from_secs(tray_interval_seconds.load(Ordering::Relaxed))).saturating_duration_since(now);
                let next_errors = (last_errors + Duration::from_secs(error_interval_seconds.load(Ordering::Relaxed))).saturating_duration_since(now);
                let wait = next_counter.min(next_toner).min(next_trays).min(next_errors);
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {},
                    changed = interval_changes.changed() => {
                        if changed.is_err() { break; }
                    }
                }
            }
        }
    }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snmp_failure_cooldown_skips_snmp_without_affecting_ping() {
        let readings = SharedPrinterReadings::default();
        readings.publish_ping(7, Some(true));
        assert!(readings.should_poll_snmp(7));

        readings.publish_snmp_result(7, false);
        assert!(!readings.should_poll_snmp(7));

        let cached = readings.entries.read().unwrap().get(&7).copied().unwrap();
        assert_eq!(cached.online, Some(true));
        assert_eq!(cached.snmp_failures, 1);

        readings.publish_snmp_result(7, true);
        assert!(readings.should_poll_snmp(7));
        assert_eq!(readings.entries.read().unwrap().get(&7).unwrap().snmp_failures, 0);
    }

    #[test]
    fn snmp_failures_are_tracked_without_changing_ping_reachability() {
        let readings = SharedPrinterReadings::default();
        readings.publish_ping(1, Some(true));

        readings.publish_snmp_result(1, false);
        let first = readings.entries.read().unwrap().get(&1).copied().unwrap();
        assert_eq!(first.online, Some(true));
        assert_eq!(first.snmp_reachable, Some(false));
        assert_eq!(first.snmp_failures, 1);

        readings.publish_snmp_result(1, false);
        let second = readings.entries.read().unwrap().get(&1).copied().unwrap();
        assert_eq!(second.online, Some(true));
        assert_eq!(second.snmp_failures, 2);

        readings.publish_snmp_result(1, true);
        let recovered = readings.entries.read().unwrap().get(&1).copied().unwrap();
        assert_eq!(recovered.online, Some(true));
        assert_eq!(recovered.snmp_reachable, Some(true));
        assert_eq!(recovered.snmp_failures, 0);
        assert!(recovered.snmp_checked_at.is_some());
    }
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
    state.interval_changed.send_replace(());
    state.snapshot.write().await.interval_seconds = seconds;
    Ok(())
}

#[tauri::command]
pub async fn set_snmp_refresh_intervals(
    counter_seconds: u64,
    toner_seconds: u64,
    tray_seconds: u64,
    error_seconds: u64,
    state: tauri::State<'_, SnmpMonitoringState>,
) -> Result<(), String> {
    let allowed = [5, 15, 30, 60, 120, 300, 600, 900];
    for seconds in [counter_seconds, toner_seconds, tray_seconds, error_seconds] {
        if !allowed.contains(&seconds) {
            return Err("Refresh intervals must be 5, 15, 30, 60, 120, 300, 600 or 900 seconds".to_string());
        }
    }
    state.interval_seconds.store(counter_seconds, Ordering::Relaxed);
    state.toner_interval_seconds.store(toner_seconds, Ordering::Relaxed);
    state.tray_interval_seconds.store(tray_seconds, Ordering::Relaxed);
    state.error_interval_seconds.store(error_seconds, Ordering::Relaxed);
    state.interval_changed.send_replace(());
    state.snapshot.write().await.interval_seconds = counter_seconds;
    Ok(())
}

#[tauri::command]
pub async fn get_snmp_monitoring_status(state: tauri::State<'_, SnmpMonitoringState>) -> Result<SnmpMonitoringSnapshot, String> {
    Ok(state.snapshot.read().await.clone())
}
