use crate::ping::{self, PingResult};
use serde::Serialize;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tauri::State;
use tokio::sync::{watch, Mutex, RwLock, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{interval, timeout};

const MAX_CONCURRENT_PROBES: usize = 10;
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize)]
pub struct MonitoringSnapshot {
    pub running: bool,
    pub interval_seconds: u64,
    pub printer_count: usize,
    pub online_count: usize,
    pub offline_count: usize,
    pub last_cycle_at: Option<String>,
    pub last_error: Option<String>,
    pub printers: Vec<PingResult>,
}

impl Default for MonitoringSnapshot {
    fn default() -> Self {
        Self {
            running: false,
            interval_seconds: 0,
            printer_count: 0,
            online_count: 0,
            offline_count: 0,
            last_cycle_at: None,
            last_error: None,
            printers: Vec::new(),
        }
    }
}

struct Control {
    stop: Option<watch::Sender<bool>>,
    task: Option<JoinHandle<()>>,
}

pub struct MonitoringState {
    control: Mutex<Control>,
    pub(crate) snapshot: Arc<RwLock<MonitoringSnapshot>>,
}

impl Default for MonitoringState {
    fn default() -> Self {
        Self {
            control: Mutex::new(Control { stop: None, task: None }),
            snapshot: Arc::new(RwLock::new(MonitoringSnapshot::default())),
        }
    }
}

#[derive(Serialize)]
struct CycleResult {
    results: Vec<PingResult>,
    errors: Vec<String>,
}

async fn run_cycle(ips: Vec<String>) -> CycleResult {
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_PROBES));
    let mut workers = JoinSet::new();

    for (index, ip) in ips.into_iter().enumerate() {
        let semaphore = semaphore.clone();
        workers.spawn(async move {
            let permit = semaphore.acquire_owned().await
                .map_err(|error| format!("Probe worker unavailable: {error}"))?;
            let result = tauri::async_runtime::spawn_blocking(move || {
                let _permit = permit;
                ping::check_printer(&ip)
            }).await.map_err(|error| format!("Probe task failed: {error}"))?;
            Ok::<_, String>((index, result))
        });
    }

    let mut ordered: Vec<Option<PingResult>> = Vec::new();
    let mut errors = Vec::new();

    while let Some(joined) = workers.join_next().await {
        match joined {
            Ok(Ok((index, result))) => {
                if ordered.len() <= index {
                    ordered.resize_with(index + 1, || None);
                }
                match result {
                    Ok(info) => ordered[index] = Some(info),
                    Err(error) => errors.push(error),
                }
            }
            Ok(Err(error)) => errors.push(error),
            Err(error) => errors.push(format!("Monitoring task failed: {error}")),
        }
    }

    CycleResult {
        results: ordered.into_iter().flatten().collect(),
        errors,
    }
}

#[tauri::command]
pub async fn start_monitoring(
    ips: Vec<String>,
    interval_seconds: u64,
    state: State<'_, MonitoringState>,
) -> Result<MonitoringSnapshot, String> {
    if ips.is_empty() {
        return Err("At least one printer IP address is required".to_string());
    }
    if !(2..=3600).contains(&interval_seconds) {
        return Err("Monitoring interval must be between 2 and 3600 seconds".to_string());
    }
    for ip in &ips {
        ip.parse::<IpAddr>()
            .map_err(|_| format!("Invalid printer IP address: {ip}"))?;
    }

    let mut control = state.control.lock().await;
    if let Some(task) = control.task.as_ref() {
        if !task.is_finished() {
            return Err("Printer monitoring is already running".to_string());
        }
    }
    control.task.take();
    control.stop.take();

    let (stop_tx, mut stop_rx) = watch::channel(false);
    let snapshot = state.snapshot.clone();
    {
        let mut current = snapshot.write().await;
        *current = MonitoringSnapshot {
            running: true,
            interval_seconds,
            printer_count: ips.len(),
            ..MonitoringSnapshot::default()
        };
    }

    let task = tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(interval_seconds));
        loop {
            tokio::select! {
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let cycle = run_cycle(ips.clone()).await;
                    let online_count = cycle.results.iter().filter(|item| item.online).count();
                    let offline_count = cycle.results.len().saturating_sub(online_count);
                    let last_error = if cycle.errors.is_empty() {
                        None
                    } else {
                        Some(cycle.errors.join("; "))
                    };
                    let mut current = snapshot.write().await;
                    current.online_count = online_count;
                    current.offline_count = offline_count;
                    current.printers = cycle.results;
                    current.last_cycle_at = Some(
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|value| value.as_secs().to_string())
                            .unwrap_or_default()
                    );
                    current.last_error = last_error;
                }
            }
        }
        let mut current = snapshot.write().await;
        current.running = false;
    });

    control.stop = Some(stop_tx);
    control.task = Some(task);
    drop(control);

    Ok(state.snapshot.read().await.clone())
}

pub async fn stop_monitoring_state(
    state: &MonitoringState,
) -> Result<MonitoringSnapshot, String> {
    let (stop, task) = {
        let mut control = state.control.lock().await;
        (control.stop.take(), control.task.take())
    };

    if let Some(stop) = stop {
        let _ = stop.send(true);
    }
    if let Some(task) = task {
        timeout(SHUTDOWN_TIMEOUT, task)
            .await
            .map_err(|_| "Monitoring did not stop within 10 seconds".to_string())?
            .map_err(|error| format!("Monitoring shutdown failed: {error}"))?;
    }

    let mut snapshot = state.snapshot.write().await;
    snapshot.running = false;
    Ok(snapshot.clone())
}

#[tauri::command]
pub async fn stop_monitoring(
    state: State<'_, MonitoringState>,
) -> Result<MonitoringSnapshot, String> {
    stop_monitoring_state(&state).await
}

#[tauri::command]
pub async fn get_monitoring_status(
    state: State<'_, MonitoringState>,
) -> Result<MonitoringSnapshot, String> {
    Ok(state.snapshot.read().await.clone())
}
