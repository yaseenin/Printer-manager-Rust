use crate::{ping, snmp, snmp_monitoring::{CachedPrinterReading, SharedPrinterReadings}, store};
use chrono::{Local, NaiveDateTime};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::{fs, path::Path, sync::{Arc, RwLock}, time::Duration};
use tokio::{sync::Mutex, task::JoinHandle, time::{interval, timeout}};

const POLL_SECONDS: u64 = 60;
const LOCK_RETRIES: usize = 5;

pub struct AnalyticsRecorderState {
    task: Mutex<Option<JoinHandle<()>>>,
    started_at: RwLock<NaiveDateTime>,
}

impl Default for AnalyticsRecorderState {
    fn default() -> Self {
        Self {
            task: Mutex::new(None),
            started_at: RwLock::new(Local::now().naive_local()),
        }
    }
}

impl AnalyticsRecorderState {
    pub fn started_at(&self) -> NaiveDateTime {
        *self.started_at.read().unwrap_or_else(|error| error.into_inner())
    }

    pub fn initialize_started_at(
        &self,
        app_data_dir: &Path,
        database_path: &Path,
    ) -> Result<NaiveDateTime, String> {
        let now = Local::now().naive_local();
        fs::create_dir_all(app_data_dir)
            .map_err(|error| format!("Could not create analytics session directory: {error}"))?;
        let marker_path = app_data_dir.join("analytics_session_start.txt");

        if let Ok(saved) = fs::read_to_string(&marker_path) {
            if let Ok(saved_at) = NaiveDateTime::parse_from_str(saved.trim(), "%Y-%m-%d %H:%M:%S") {
                if saved_at.date() == now.date() {
                    *self.started_at.write().unwrap_or_else(|error| error.into_inner()) = saved_at;
                    return Ok(saved_at);
                }
            }
        }

        // If this version is being launched after an earlier same-day run,
        // recover its first recorded polling time before creating the marker.
        let start_at = if database_path.is_file() {
            match Connection::open_with_flags(database_path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
                Ok(conn) => {
                    let start = conn.query_row(
                        "SELECT MIN(timestamp) FROM machine_counters WHERE timestamp >= ?1 AND timestamp < ?2",
                        params![
                            now.date().and_hms_opt(0, 0, 0).unwrap().format("%Y-%m-%d %H:%M:%S").to_string(),
                            (now.date() + chrono::Duration::days(1)).and_hms_opt(0, 0, 0).unwrap().format("%Y-%m-%d %H:%M:%S").to_string()
                        ],
                        |row| row.get::<_, Option<String>>(0),
                    );
                    match start {
                        Ok(Some(value)) => NaiveDateTime::parse_from_str(&value, "%Y-%m-%d %H:%M:%S").unwrap_or(now),
                        Ok(None) => now,
                        Err(error) => {
                            tracing::warn!("Could not recover today's analytics start time from counters: {error}");
                            now
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!("Could not open database to recover analytics start time: {error}");
                    now
                }
            }
        } else {
            now
        };

        fs::write(&marker_path, start_at.format("%Y-%m-%d %H:%M:%S").to_string())
            .map_err(|error| format!("Could not save analytics session start time: {error}"))?;
        *self.started_at.write().unwrap_or_else(|error| error.into_inner()) = start_at;
        Ok(start_at)
    }
}

fn open_database(path: &Path) -> Result<Connection, String> {
    if !path.is_file() {
        return Err(format!("Primary database file not found: {}", path.display()));
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ).map_err(|error| format!("Could not open primary database for analytics recording: {error}"))?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(|error| error.to_string())?;
    conn.execute_batch("PRAGMA synchronous=FULL;")
        .map_err(|error| format!("Could not enable full analytics database write durability: {error}"))?;
    Ok(conn)
}

fn require_table(conn: &Connection, table: &str) -> Result<(), String> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    ).map_err(|error| error.to_string())?;
    if !exists {
        return Err(format!("Required analytics table '{table}' is missing. No database schema changes were made."));
    }
    Ok(())
}

// Match the legacy Python recorder: create its two analytics tables when absent.
fn init_tables(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS analytics_30min (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            machine_id INTEGER NOT NULL,
            ts TEXT NOT NULL,
            clicks INTEGER NOT NULL,
            UNIQUE(machine_id, ts)
        );
        CREATE TABLE IF NOT EXISTS analytics_baseline (
            machine_id INTEGER PRIMARY KEY,
            last_total INTEGER NOT NULL,
            last_ts TEXT NOT NULL
        );"
    ).map_err(|error| format!("Could not initialize analytics tables: {error}"))?;
    Ok(())
}

fn validate_schema(conn: &Connection) -> Result<(), String> {
    for table in ["machines", "machine_counters", "analytics_30min", "analytics_baseline"] {
        require_table(conn, table)?;
    }
    for (table, column) in [
        ("machines", "id"), ("machines", "ip"), ("machines", "active"),
        ("machine_counters", "id"), ("machine_counters", "machine_id"),
        ("machine_counters", "timestamp"), ("machine_counters", "total_impressions"),
        ("analytics_30min", "machine_id"), ("analytics_30min", "ts"), ("analytics_30min", "clicks"),
        ("analytics_baseline", "machine_id"), ("analytics_baseline", "last_total"), ("analytics_baseline", "last_ts"),
    ] {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info(\"{}\")", table))
            .map_err(|error| error.to_string())?;
        let columns = stmt.query_map([], |row| row.get::<_, String>(1))
            .map_err(|error| error.to_string())?;
        let mut found = false;
        for name in columns {
            if name.map_err(|error| error.to_string())? == column { found = true; break; }
        }
        if !found { return Err(format!("Required column '{table}.{column}' is missing. No schema changes were made.")); }
    }
    Ok(())
}

fn rounded_slot(now: NaiveDateTime) -> NaiveDateTime {
    now.with_minute(if now.minute() < 30 { 0 } else { 30 })
        .and_then(|value| value.with_second(0))
        .and_then(|value| value.with_nanosecond(0))
        .unwrap_or(now)
}

use chrono::Timelike;

fn get_baseline(conn: &Connection, machine_id: i64) -> Result<Option<i64>, String> {
    conn.query_row(
        "SELECT last_total FROM analytics_baseline WHERE machine_id=?1",
        [machine_id],
        |row| row.get(0),
    ).optional().map_err(|error| error.to_string())
}

fn set_baseline(conn: &Connection, machine_id: i64, total: i64, slot: NaiveDateTime) -> Result<(), String> {
    let timestamp = slot.format("%Y-%m-%d %H:%M:%S").to_string();
    let sql = "INSERT OR REPLACE INTO analytics_baseline (machine_id,last_total,last_ts) VALUES (?1,?2,?3)";
    for attempt in 0..LOCK_RETRIES {
        match conn.execute(sql, params![machine_id, total, timestamp]) {
            Ok(_) => {
                crate::store::invalidate_latest_counters_cache();
                return Ok(());
            }
            Err(error) if error.to_string().to_lowercase().contains("locked") && attempt + 1 < LOCK_RETRIES => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Could not update analytics baseline after database lock retries".into())
}

fn add_slot(conn: &Connection, machine_id: i64, slot: NaiveDateTime, clicks: i64) -> Result<(), String> {
    if clicks <= 0 { return Ok(()); }
    let timestamp = slot.format("%Y-%m-%d %H:%M:%S").to_string();
    for attempt in 0..LOCK_RETRIES {
        let result = conn.execute(
            "INSERT INTO analytics_30min (machine_id,ts,clicks) VALUES (?1,?2,?3)",
            params![machine_id, timestamp, clicks],
        );
        match result {
            Ok(_) => {
                crate::store::invalidate_latest_counters_cache();
                return Ok(());
            }
            Err(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) => {
                conn.execute(
                    "UPDATE analytics_30min SET clicks=clicks+?1 WHERE machine_id=?2 AND ts=?3",
                    params![clicks, machine_id, timestamp],
                ).map_err(|update_error| update_error.to_string())?;
                return Ok(());
            }
            Err(error) if error.to_string().to_lowercase().contains("locked") && attempt + 1 < LOCK_RETRIES => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Could not update analytics slot after database lock retries".into())
}

fn insert_counter(conn: &Connection, machine_id: i64, total: i64, now: NaiveDateTime) -> Result<(), String> {
    let timestamp = now.format("%Y-%m-%d %H:%M:%S").to_string();
    for attempt in 0..LOCK_RETRIES {
        match conn.execute(
            "INSERT INTO machine_counters (machine_id,total_impressions,timestamp) VALUES (?1,?2,?3)",
            params![machine_id, total, timestamp],
        ) {
            Ok(_) => {
                crate::store::invalidate_latest_counters_cache();
                return Ok(());
            }
            Err(error) if error.to_string().to_lowercase().contains("locked") && attempt + 1 < LOCK_RETRIES => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Could not insert printer counter after database lock retries".into())
}

fn recover_baseline(conn: &Connection, machine_id: i64, now: NaiveDateTime) -> Result<Option<i64>, String> {
    let mut stmt = conn.prepare(
        "SELECT total_impressions,timestamp FROM machine_counters WHERE machine_id=?1 ORDER BY id DESC LIMIT 5"
    ).map_err(|error| error.to_string())?;
    let rows = stmt.query_map([machine_id], |row| {
        Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, String>(1)?))
    }).map_err(|error| error.to_string())?;
    let cutoff = now - chrono::Duration::minutes(2);
    for row in rows {
        let (total, timestamp) = row.map_err(|error| error.to_string())?;
        if let (Some(total), Ok(parsed)) = (total, NaiveDateTime::parse_from_str(&timestamp, "%Y-%m-%d %H:%M:%S")) {
            if parsed < cutoff { return Ok(Some(total)); }
        }
    }
    Ok(None)
}

fn record_machine(conn: &Connection, machine: &store::ActivePrinter, slot: NaiveDateTime, readings: &SharedPrinterReadings) -> Result<(), String> {
    if machine.ip.trim().is_empty() { return Ok(()); }

    let cached = readings.wait_for_fresh_reading(machine.id, Duration::from_secs(90), Duration::from_secs(10));
    let counter = match cached {
        Some(CachedPrinterReading { online: Some(false), .. }) => return Ok(()),
        Some(CachedPrinterReading { online: Some(true), counter: Some(counter), counter_checked: true, .. }) => counter,
        _ => {
            // Preserve the original independent check when no fresh shared result exists.
            match ping::check_printer(&machine.ip) {
                Ok(result) if result.online => {}
                Ok(_) => {
                crate::store::invalidate_latest_counters_cache();
                return Ok(());
            }
                Err(error) => {
                    tracing::debug!("Analytics ping failed for {} ({}): {}", machine.name, machine.ip, error);
                    return Ok(());
                }
            }
            let Some(counter) = snmp::probe_and_read_counter(&machine.ip) else {
                tracing::warn!("Analytics SNMP counter read failed for {} ({})", machine.name, machine.ip);
                return Ok(());
            };
            counter
        }
    };
    let current = i64::try_from(counter).map_err(|_| format!("Counter value exceeds SQLite integer range for machine {}", machine.id))?;
    let now = Local::now().naive_local();

    insert_counter(conn, machine.id, current, now)?;
    let mut last_total = get_baseline(conn, machine.id)?;
    if last_total.is_none() {
        last_total = recover_baseline(conn, machine.id, now)?;
        if last_total.is_none() {
            set_baseline(conn, machine.id, current, slot)?;
            return Ok(());
        }
    }

    let delta = current - last_total.unwrap_or(current);
    if delta < 0 {
        tracing::warn!("Counter reset detected for machine {}; new baseline set to {}", machine.id, current);
        set_baseline(conn, machine.id, current, slot)?;
        return Ok(());
    }
    if delta > 0 { add_slot(conn, machine.id, slot, delta)?; }
    set_baseline(conn, machine.id, current, slot)?;
    Ok(())
}

fn record_cycle(paths: &store::DatabasePaths, readings: &SharedPrinterReadings) -> Result<(), String> {
    let conn = open_database(&paths.primary)?;
    init_tables(&conn)?;
    validate_schema(&conn)?;
    let machines = store::active_printers(paths)?;
    let now = Local::now().naive_local();
    let slot = rounded_slot(now);
    for machine in &machines {
        std::thread::sleep(Duration::from_millis(500));
        if let Err(error) = record_machine(&conn, machine, slot, readings) {
            tracing::error!("Analytics recording failed for machine {} ({}): {}", machine.id, machine.name, error);
        }
    }
    Ok(())
}

pub async fn start(paths: store::DatabasePaths, state: &AnalyticsRecorderState, readings: SharedPrinterReadings) -> Result<(), String> {
    let mut task = state.task.lock().await;
    if task.as_ref().is_some_and(|running| !running.is_finished()) { return Ok(()); }
    let paths = Arc::new(paths);
    *task = Some(tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(POLL_SECONDS));
        loop {
            ticker.tick().await;
            let paths = paths.clone();
            let readings = readings.clone();
            match tokio::task::spawn_blocking(move || record_cycle(&paths, &readings)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::error!("Analytics recorder cycle failed: {error}"),
                Err(error) => tracing::error!("Analytics recorder worker failed: {error}"),
            }
        }
    }));
    Ok(())
}

pub async fn stop(state: &AnalyticsRecorderState) -> Result<(), String> {
    if let Some(task) = state.task.lock().await.take() {
        task.abort();
        timeout(Duration::from_secs(10), async { let _ = task.await; })
            .await.map_err(|_| "Analytics recorder did not stop within 10 seconds".to_string())?;
    }
    Ok(())
}
