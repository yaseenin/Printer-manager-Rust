use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, Timelike};
use rusqlite::{backup::Backup, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, time::Duration as StdDuration};

#[derive(Clone, Debug)]
pub struct DatabasePaths {
    pub primary: PathBuf,
    pub consumables: PathBuf,
}

impl DatabasePaths {
    pub fn resolve(app_data_dir: PathBuf) -> Result<Self, String> {
        let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let executable_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| current_dir.clone());

        std::fs::create_dir_all(&app_data_dir)
            .map_err(|error| format!("Could not create application database directory: {error}"))?;

        let primary = app_data_dir.join("printshop.db");
        let consumables = app_data_dir.join("consumables.db");

        if !primary.is_file() {
            if let Some(source) = find_legacy_database(&current_dir, &executable_dir, &app_data_dir, &["printshop.db", "printshop_v14.db"]) {
                tracing::info!("Migrating existing primary database from {}", source.display());
                backup_database(&source, &primary)?;
                copy_printer_icons(&source, &app_data_dir)?;
            } else {
                tracing::info!("No existing primary database found; initializing a new Print Shop database");
                initialize_database_file(&primary, PRIMARY_SCHEMA)?;
            }
        }

        if !consumables.is_file() {
            if let Some(source) = find_legacy_database(&current_dir, &executable_dir, &app_data_dir, &["consumables.db"]) {
                tracing::info!("Migrating existing consumables database from {}", source.display());
                backup_database(&source, &consumables)?;
            } else {
                tracing::info!("No existing consumables database found; initializing a new consumables database");
                initialize_database_file(&consumables, CONSUMABLES_SCHEMA)?;
            }
        }

        Ok(Self { primary, consumables })
    }

    pub fn primary_exists(&self) -> bool { self.primary.is_file() }
    pub fn consumables_exists(&self) -> bool { self.consumables.is_file() }
}

const PRIMARY_SCHEMA: &str = "
CREATE TABLE machines (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    ip TEXT NOT NULL,
    brand TEXT,
    model TEXT,
    is_color INTEGER DEFAULT 1,
    active INTEGER DEFAULT 1
);
CREATE TABLE machine_counters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    machine_id INTEGER NOT NULL,
    timestamp DATETIME DEFAULT (datetime('now','localtime')),
    total_impressions INTEGER
);
CREATE TABLE maintenance_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    machine_id INTEGER,
    timestamp DATETIME DEFAULT (datetime('now','localtime')),
    type TEXT,
    note TEXT,
    counter INTEGER
);
CREATE INDEX idx_m_active ON machines(active);
CREATE INDEX idx_c_mid ON machine_counters(machine_id);
CREATE INDEX idx_mlog_mid_time ON maintenance_logs(machine_id, timestamp);
CREATE INDEX idx_c_timestamp ON machine_counters(timestamp);
CREATE TABLE analytics_30min (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    machine_id INTEGER NOT NULL,
    ts TEXT NOT NULL,
    clicks INTEGER NOT NULL,
    UNIQUE(machine_id, ts)
);
CREATE TABLE analytics_baseline (
    machine_id INTEGER PRIMARY KEY,
    last_total INTEGER NOT NULL,
    last_ts TEXT NOT NULL
);
";

const CONSUMABLES_SCHEMA: &str = "
CREATE TABLE consumables (
    machine_id INTEGER,
    code TEXT,
    name TEXT,
    category TEXT,
    last_counter INTEGER DEFAULT 0,
    note TEXT,
    PRIMARY KEY (machine_id, code)
);
CREATE TABLE consumable_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    machine_id INTEGER,
    code TEXT,
    name TEXT,
    old_counter INTEGER,
    new_counter INTEGER,
    yield_used INTEGER,
    note TEXT,
    ts TEXT
);
";

fn find_legacy_database(
    current_dir: &Path,
    executable_dir: &Path,
    app_data_dir: &Path,
    filenames: &[&str],
) -> Option<PathBuf> {
    let mut bases = Vec::new();
    for start in [current_dir, executable_dir] {
        for ancestor in start.ancestors() {
            if !bases.iter().any(|existing| existing == ancestor) {
                bases.push(ancestor.to_path_buf());
            }
        }
    }

    for filename in filenames {
        for base in &bases {
            for directory in [base.join("src-tauri").join("data"), base.join("data"), base.clone()] {
                let candidate = directory.join(filename);
                if candidate != app_data_dir.join(filename) && candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn copy_printer_icons(source_database: &Path, app_data_dir: &Path) -> Result<(), String> {
    let source = source_database.parent()
        .ok_or_else(|| "Could not resolve the source printer icon directory".to_string())?
        .join("printer-icons");
    let destination = app_data_dir.join("printer-icons");
    if !source.is_dir() || destination.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&destination)
        .map_err(|error| format!("Could not create printer icon directory: {error}"))?;
    for entry in std::fs::read_dir(&source)
        .map_err(|error| format!("Could not read existing printer icons: {error}"))?
    {
        let entry = entry.map_err(|error| format!("Could not read printer icon entry: {error}"))?;
        if entry.file_type().map_err(|error| error.to_string())?.is_file() {
            let target = destination.join(entry.file_name());
            std::fs::copy(entry.path(), &target)
                .map_err(|error| format!("Could not migrate printer icon {}: {error}", target.display()))?;
        }
    }
    Ok(())
}

fn backup_database(source: &Path, destination: &Path) -> Result<(), String> {
    if destination.is_file() {
        return Ok(());
    }
    let temporary = destination.with_extension("db.migrating");
    if temporary.exists() {
        std::fs::remove_file(&temporary)
            .map_err(|error| format!("Could not clear incomplete database migration file: {error}"))?;
    }

    let result = (|| -> Result<(), String> {
        {
            let source_connection = Connection::open_with_flags(
                source,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ).map_err(|error| format!("Could not open source database {}: {error}", source.display()))?;
            let mut destination_connection = Connection::open(&temporary)
                .map_err(|error| format!("Could not create migration database {}: {error}", temporary.display()))?;
            let backup = Backup::new(&source_connection, &mut destination_connection)
                .map_err(|error| format!("Could not prepare database migration: {error}"))?;
            backup.run_to_completion(128, StdDuration::from_millis(50), None)
                .map_err(|error| format!("Could not copy database contents: {error}"))?;
            drop(backup);
            let integrity: String = destination_connection.pragma_query_value(None, "integrity_check", |row| row.get(0))
                .map_err(|error| format!("Could not verify migrated database: {error}"))?;
            if integrity != "ok" {
                return Err(format!("Migrated database failed SQLite integrity check: {integrity}"));
            }
        }
        if destination.exists() {
            std::fs::remove_file(&temporary)
                .map_err(|error| format!("Could not remove duplicate migration file: {error}"))?;
        } else {
            std::fs::rename(&temporary, destination)
                .map_err(|error| format!("Could not finalize database migration: {error}"))?;
        }
        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn initialize_database_file(path: &Path, schema: &str) -> Result<(), String> {
    if path.is_file() {
        return Ok(());
    }
    let temporary = path.with_extension("db.initializing");
    if temporary.exists() {
        std::fs::remove_file(&temporary)
            .map_err(|error| format!("Could not clear incomplete database initialization file: {error}"))?;
    }
    let result = (|| -> Result<(), String> {
        {
            let connection = Connection::open(&temporary)
                .map_err(|error| format!("Could not create database {}: {error}", temporary.display()))?;
            connection.execute_batch(schema)
                .map_err(|error| format!("Could not initialize database schema: {error}"))?;
            connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")
                .map_err(|error| format!("Could not configure database durability: {error}"))?;
            let integrity: String = connection.pragma_query_value(None, "integrity_check", |row| row.get(0))
                .map_err(|error| format!("Could not verify initialized database: {error}"))?;
            if integrity != "ok" {
                return Err(format!("Initialized database failed SQLite integrity check: {integrity}"));
            }
        }
        if path.exists() {
            std::fs::remove_file(&temporary)
                .map_err(|error| format!("Could not remove duplicate initialization file: {error}"))?;
        } else {
            std::fs::rename(&temporary, path)
                .map_err(|error| format!("Could not finalize initialized database: {error}"))?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn open_read_only(path: &Path) -> Result<Connection, String> {
    if !path.is_file() {
        return Err(format!("Database file not found: {}", path.display()));
    }
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|error| format!("Could not open {} read-only: {error}", path.display()))
}

fn open_existing_database(path: &Path) -> Result<Connection, String> {
    if !path.is_file() {
        return Err(format!("Database file not found: {}", path.display()));
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|error| format!("Could not configure database busy timeout: {error}"))?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")
        .map_err(|error| format!("Could not enable WAL mode and full SQLite write durability: {error}"))?;
    Ok(conn)
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, String> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info(\"{}\")", table.replace('"', "\"\"")))
        .map_err(|error| error.to_string())?;
    let columns = stmt.query_map([], |row| row.get::<_, String>(1))
        .map_err(|error| error.to_string())?;
    for name in columns {
        if name.map_err(|error| error.to_string())? == column { return Ok(true); }
    }
    Ok(false)
}

fn machines(conn: &Connection) -> Result<Vec<Value>, String> {
    let serial = has_column(conn, "machines", "serial")?;
    let last_online = has_column(conn, "machines", "last_online")?;
    let mut sql = "SELECT id,name,ip,brand,model,is_color,active".to_string();
    if serial { sql.push_str(",serial"); }
    if last_online { sql.push_str(",last_online"); }
    sql.push_str(" FROM machines ORDER BY id");

    let mut stmt = conn.prepare(&sql).map_err(|error| error.to_string())?;
    let rows = stmt.query_map([], |row| {
        let mut item = json!({
            "id": row.get::<_, i64>(0)?,
            "name": row.get::<_, String>(1)?,
            "ip": row.get::<_, String>(2)?,
            "brand": row.get::<_, Option<String>>(3)?,
            "model": row.get::<_, Option<String>>(4)?,
            "is_color": row.get::<_, Option<i64>>(5)?.unwrap_or(1),
            "active": row.get::<_, Option<i64>>(6)?.unwrap_or(1),
        });
        let mut index = 7;
        if serial {
            item["serial"] = row.get::<_, Option<String>>(index)?.map(Value::from).unwrap_or(Value::Null);
            index += 1;
        }
        if last_online {
            item["last_online"] = row.get::<_, Option<String>>(index)?.map(Value::from).unwrap_or(Value::Null);
        }
        Ok(item)
    }).map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
}

fn daily_rows(conn: &Connection, machine_id: i64, days: i64) -> Result<Vec<(String, i64)>, String> {
    let today = Local::now().date_naive();
    let start = today - Duration::days(days.saturating_sub(1));
    let tomorrow = today + Duration::days(1);
    let start_timestamp = start.and_hms_opt(0, 0, 0).unwrap().format("%Y-%m-%d %H:%M:%S").to_string();
    let end_timestamp = tomorrow.and_hms_opt(0, 0, 0).unwrap().format("%Y-%m-%d %H:%M:%S").to_string();

    let mut stmt = conn.prepare(
        "SELECT substr(timestamp,1,10), MAX(total_impressions)
         FROM machine_counters
         WHERE machine_id=?1 AND timestamp>=?2 AND timestamp<?3
         GROUP BY substr(timestamp,1,10) ORDER BY substr(timestamp,1,10)"
    ).map_err(|error| error.to_string())?;
    let rows = stmt.query_map(rusqlite::params![machine_id, start_timestamp, end_timestamp], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?.unwrap_or(0)))
    }).map_err(|error| error.to_string())?;
    let mut maxima = std::collections::HashMap::new();
    for row in rows { let (day, max) = row.map_err(|error| error.to_string())?; maxima.insert(day, max); }

    let baseline: Option<i64> = conn.query_row(
        "SELECT MAX(total_impressions) FROM machine_counters WHERE machine_id=?1 AND timestamp < ?2",
        rusqlite::params![machine_id, start_timestamp],
        |row| row.get(0)
    ).optional().map_err(|error| error.to_string())?.flatten();
    let mut last_max = baseline.unwrap_or(0);
    let mut output = Vec::new();
    let mut day = start;
    while day <= today {
        let key = day.format("%Y-%m-%d").to_string();
        if let Some(current_max) = maxima.get(&key) {
            let clicks = if last_max > 0 { (current_max - last_max).max(0) } else { 0 };
            output.push((key, clicks));
            last_max = *current_max;
        } else {
            output.push((key, 0));
        }
        day += Duration::days(1);
    }
    Ok(output)
}

fn latest_counter(conn: &Connection, machine_id: i64) -> Result<Value, String> {
    let row: Option<(String, Option<i64>)> = conn.query_row(
        "SELECT timestamp,total_impressions FROM machine_counters WHERE machine_id=?1 ORDER BY id DESC LIMIT 1",
        [machine_id],
        |row| Ok((row.get(0)?, row.get(1)?))
    ).optional().map_err(|error| error.to_string())?;
    Ok(match row {
        Some((timestamp, total)) => json!({"timestamp":timestamp,"total_impressions":total}),
        None => Value::Null,
    })
}

// Optional one-time comparison on the user's live database.
// Enable with PRINTER_MANAGER_BENCHMARK_SQL=1; this is read-only and does not
// change which production query is used.
fn benchmark_daily_baseline_queries(
    conn: &Connection,
    machine_ids: &[i64],
    start_timestamp: &str,
) {
    static BENCHMARKED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if std::env::var_os("PRINTER_MANAGER_BENCHMARK_SQL").is_none() {
        return;
    }
    BENCHMARKED.get_or_init(|| {
        let global_started = std::time::Instant::now();
        let global_result = (|| -> rusqlite::Result<usize> {
            let mut stmt = conn.prepare(
                "SELECT machine_id, MAX(total_impressions) FROM machine_counters
                 WHERE timestamp < ?1 GROUP BY machine_id"
            )?;
            let rows = stmt.query_map([start_timestamp], |row| row.get::<_, i64>(0))?;
            let mut count = 0;
            for row in rows { let _ = row?; count += 1; }
            Ok(count)
        })();
        let global_ms = global_started.elapsed().as_millis();

        let indexed_started = std::time::Instant::now();
        let indexed_result = (|| -> rusqlite::Result<usize> {
            let mut stmt = conn.prepare(
                "SELECT MAX(total_impressions) FROM machine_counters
                 WHERE machine_id=?1 AND timestamp < ?2"
            )?;
            let mut count = 0;
            for machine_id in machine_ids {
                let _: Option<i64> = stmt.query_row(
                    rusqlite::params![machine_id, start_timestamp],
                    |row| row.get(0),
                )?;
                count += 1;
            }
            Ok(count)
        })();
        let indexed_ms = indexed_started.elapsed().as_millis();

        let global_plan = conn.prepare(
            "EXPLAIN QUERY PLAN SELECT machine_id, MAX(total_impressions)
             FROM machine_counters WHERE timestamp < ?1 GROUP BY machine_id"
        ).and_then(|mut stmt| {
            let rows = stmt.query_map([start_timestamp], |row| row.get::<_, String>(3))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        });
        let indexed_plan = conn.prepare(
            "EXPLAIN QUERY PLAN SELECT MAX(total_impressions) FROM machine_counters
             WHERE machine_id=?1 AND timestamp < ?2"
        ).and_then(|mut stmt| {
            let rows = stmt.query_map(rusqlite::params![machine_ids.first().copied().unwrap_or_default(), start_timestamp], |row| row.get::<_, String>(3))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        });

        crate::performance_logging::record(format!(
            "sql_baseline_benchmark printers={} global_scan_ms={} global_rows={:?} indexed_per_printer_ms={} indexed_queries={:?} global_plan={:?} indexed_plan={:?}",
            machine_ids.len(), global_ms, global_result, indexed_ms, indexed_result, global_plan, indexed_plan
        ));
    });
}

static BASELINE_CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::collections::HashMap<i64, i64>>>> = std::sync::OnceLock::new();

fn cached_baselines(
    conn: &Connection,
    start_timestamp: &str,
    days: i64,
) -> Result<std::collections::HashMap<i64, i64>, String> {
    let cache = BASELINE_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(start_timestamp) {
            return Ok(hit.clone());
        }
    }

    let mut baselines = std::collections::HashMap::<i64, i64>::new();
    let baseline_query_started = std::time::Instant::now();
    let baseline_prepare_started = std::time::Instant::now();
    let mut stmt = conn.prepare(
        "SELECT machine_id, MAX(total_impressions) FROM machine_counters
         WHERE timestamp < ?1 GROUP BY machine_id"
    ).map_err(|error| error.to_string())?;
    let baseline_prepare_ms = baseline_prepare_started.elapsed().as_millis();
    let baseline_iterate_started = std::time::Instant::now();
    let rows = stmt.query_map([start_timestamp], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?.unwrap_or(0)))
    }).map_err(|error| error.to_string())?;
    for row in rows {
        let (machine_id, baseline) = row.map_err(|error| error.to_string())?;
        baselines.insert(machine_id, baseline);
    }
    crate::performance_logging::record(format!(
        "dashboard_stage name=daily_rows_baseline_scan days={} duration_ms={} prepare_ms={} iterate_ms={} machines={}",
        days,
        baseline_query_started.elapsed().as_millis(),
        baseline_prepare_ms,
        baseline_iterate_started.elapsed().as_millis(),
        baselines.len()
    ));

    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 8 {
            guard.clear();
        }
        guard.insert(start_timestamp.to_string(), baselines.clone());
    }
    Ok(baselines)
}

// Batch the same daily-counter calculation for all active printers. This keeps
// the legacy result semantics while avoiding two full counter-history queries
// per printer. Read-only: no database objects or records are changed.
fn daily_rows_for_machines(
    conn: &Connection,
    machine_ids: &[i64],
    days: i64,
) -> Result<std::collections::HashMap<i64, Vec<(String, i64)>>, String> {
    let today = Local::now().date_naive();
    let start = today - Duration::days(days.saturating_sub(1));
    let tomorrow = today + Duration::days(1);
    let start_timestamp = start.and_hms_opt(0, 0, 0).unwrap().format("%Y-%m-%d %H:%M:%S").to_string();
    let end_timestamp = tomorrow.and_hms_opt(0, 0, 0).unwrap().format("%Y-%m-%d %H:%M:%S").to_string();
    benchmark_daily_baseline_queries(conn, machine_ids, &start_timestamp);
    let mut maxima = std::collections::HashMap::<i64, std::collections::HashMap<String, i64>>::new();
    let range_query_started = std::time::Instant::now();
    {
        let mut stmt = conn.prepare(
            "SELECT machine_id, substr(timestamp,1,10), MAX(total_impressions)
             FROM machine_counters WHERE timestamp>=?1 AND timestamp<?2
             GROUP BY machine_id, substr(timestamp,1,10)"
        ).map_err(|error| error.to_string())?;
        let rows = stmt.query_map(rusqlite::params![start_timestamp, end_timestamp], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<i64>>(2)?.unwrap_or(0)))
        }).map_err(|error| error.to_string())?;
        for row in rows {
            let (machine_id, day, maximum) = row.map_err(|error| error.to_string())?;
            maxima.entry(machine_id).or_default().insert(day, maximum);
        }
    }
    crate::performance_logging::record(format!(
        "dashboard_stage name=daily_rows_range_scan days={} duration_ms={}",
        days, range_query_started.elapsed().as_millis()
    ));
    let baselines = cached_baselines(conn, &start_timestamp, days)?;
    let mut result = std::collections::HashMap::with_capacity(machine_ids.len());
    for machine_id in machine_ids {
        let machine_maxima = maxima.remove(machine_id).unwrap_or_default();
        let mut last_max = baselines.get(machine_id).copied().unwrap_or(0);
        let mut output = Vec::with_capacity(days.max(0) as usize);
        let mut day = start;
        while day <= today {
            let key = day.format("%Y-%m-%d").to_string();
            if let Some(current_max) = machine_maxima.get(&key) {
                let clicks = if last_max > 0 { (current_max - last_max).max(0) } else { 0 };
                output.push((key, clicks));
                last_max = *current_max;
            } else {
                output.push((key, 0));
            }
            day += Duration::days(1);
        }
        result.insert(*machine_id, output);
    }
    Ok(result)
}

fn ping_machines_concurrently(machines: &[Value]) -> std::collections::HashMap<i64, bool> {
    std::thread::scope(|scope| {
        let workers = machines.iter().map(|machine| {
            let id = machine["id"].as_i64().unwrap_or_default();
            let ip = machine["ip"].as_str().unwrap_or("").to_string();
            scope.spawn(move || (id, crate::ping::check_printer(&ip).map(|result| result.online).unwrap_or(false)))
        }).collect::<Vec<_>>();
        workers.into_iter().filter_map(|worker| worker.join().ok()).collect()
    })
}

static LATEST_COUNTERS_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<std::collections::HashMap<i64, Value>>>> = std::sync::OnceLock::new();

pub fn invalidate_latest_counters_cache() {
    if let Some(cache) = LATEST_COUNTERS_CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            *guard = None;
        }
    }
}

fn latest_counters(conn: &Connection) -> Result<std::collections::HashMap<i64, Value>, String> {
    let cache = LATEST_COUNTERS_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.as_ref() {
            return Ok(hit.clone());
        }
    }

    let mut result = std::collections::HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT counters.machine_id, counters.timestamp, counters.total_impressions
         FROM machine_counters AS counters
         INNER JOIN (SELECT machine_id, MAX(id) AS latest_id FROM machine_counters GROUP BY machine_id) AS latest
         ON counters.id = latest.latest_id"
    ).map_err(|error| error.to_string())?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<i64>>(2)?))
    }).map_err(|error| error.to_string())?;
    for row in rows {
        let (machine_id, timestamp, total) = row.map_err(|error| error.to_string())?;
        result.insert(machine_id, json!({"timestamp":timestamp,"total_impressions":total}));
    }
    if let Ok(mut guard) = cache.lock() {
        *guard = Some(result.clone());
    }
    Ok(result)
}

pub fn dashboard(paths: &DatabasePaths) -> Result<Value, String> {
    let conn = open_existing_database(&paths.primary)?;
    let list = machines(&conn)?.into_iter()
        .filter(|machine| machine["active"].as_i64().unwrap_or(1) != 0)
        .collect::<Vec<_>>();
    let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
    let machine_ids = list.iter().map(|machine| machine["id"].as_i64().unwrap_or_default()).collect::<Vec<_>>();
    let daily = daily_rows_for_machines(&conn, &machine_ids, 30)?;
    let online = ping_machines_concurrently(&list).values().filter(|online| **online).count() as i64;
    let offline = list.len() as i64 - online;
    let today_total = daily.values().map(|rows| rows.iter().find(|(day, _)| day == &today).map(|(_, clicks)| *clicks).unwrap_or(0)).sum::<i64>();
    Ok(json!({
        "total_machines": list.len(),
        "online": online,
        "offline": offline,
        "today_prints": today_total,
        "last_sync": Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
    }))
}

pub fn machine_list(paths: &DatabasePaths) -> Result<Value, String> {
    machine_list_with_online_cache(paths, &std::collections::HashMap::new())
}

pub fn machine_list_with_online_cache(
    paths: &DatabasePaths,
    cached_online: &std::collections::HashMap<i64, bool>,
) -> Result<Value, String> {
    let (printers, _) = machine_list_and_daily(paths, cached_online, 30)?;
    Ok(printers)
}

pub fn machine_list_and_analytics_daily(
    paths: &DatabasePaths,
    cached_online: &std::collections::HashMap<i64, bool>,
    days: i64,
) -> Result<Value, String> {
    if !(1..=365).contains(&days) {
        return Err("Analytics range must be between 1 and 365 days".into());
    }
    let (printers, daily) = machine_list_and_daily(paths, cached_online, days)?;
    Ok(json!({"printers":printers,"daily":daily}))
}

fn machine_list_and_daily(
    paths: &DatabasePaths,
    cached_online: &std::collections::HashMap<i64, bool>,
    days: i64,
) -> Result<(Value, Value), String> {
    let database_open_started = std::time::Instant::now();
    let conn = open_read_only(&paths.primary)?;
    crate::performance_logging::record(format!(
        "dashboard_stage name=machine_list_database_open duration_ms={}",
        database_open_started.elapsed().as_millis()
    ));
    let mut output = Vec::new();
    let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
    let machine_load_started = std::time::Instant::now();
    let active = machines(&conn)?.into_iter().filter(|machine| machine["active"].as_i64().unwrap_or(1) != 0).collect::<Vec<_>>();
    crate::performance_logging::record(format!(
        "dashboard_stage name=machine_list_load_machines duration_ms={}",
        machine_load_started.elapsed().as_millis()
    ));
    let machine_ids = active.iter().map(|machine| machine["id"].as_i64().unwrap_or_default()).collect::<Vec<_>>();
    let daily = daily_rows_for_machines(&conn, &machine_ids, days.max(2))?;
    let daily_analytics = daily_analytics_from_rows(&daily, days);
    let stale_machines = active.iter().filter(|machine| !cached_online.contains_key(&machine["id"].as_i64().unwrap_or_default())).cloned().collect::<Vec<_>>();
    let mut online_status = cached_online.clone();
    let ping_started = std::time::Instant::now();
    online_status.extend(ping_machines_concurrently(&stale_machines));
    crate::performance_logging::record(format!(
        "dashboard_stage name=machine_list_ping_fallback printers={} duration_ms={}",
        stale_machines.len(), ping_started.elapsed().as_millis()
    ));
    let latest_counters_started = std::time::Instant::now();
    let counters = latest_counters(&conn)?;
    crate::performance_logging::record(format!(
        "dashboard_stage name=machine_list_latest_counters duration_ms={}",
        latest_counters_started.elapsed().as_millis()
    ));
    let build_output_started = std::time::Instant::now();
    for machine in active {
        let id = machine["id"].as_i64().unwrap_or_default();
        let rows = daily.get(&id).map(Vec::as_slice).unwrap_or(&[]);
        let today_prints = rows.iter().find(|(day, _)| day == &today).map(|(_, value)| *value).unwrap_or(0);
        let yesterday_prints = rows.iter().rev().find(|(day, _)| day < &today).map(|(_, value)| *value).unwrap_or(0);
        let ip = machine["ip"].as_str().unwrap_or("");
        let online = online_status.get(&id).copied().unwrap_or(false);
        let counter = counters.get(&id).cloned().unwrap_or(Value::Null);
        output.push(json!({
            "id": id,
            "name": machine["name"],
            "brand": machine["brand"],
            "model": machine["model"],
            "ip": ip,
            "online": online,
            "today": today_prints,
            "yesterday": yesterday_prints,
            "current_counter": counter,
            "serial": machine["serial"],
            "last_online": machine["last_online"],
            "is_color": machine["is_color"],
            "icon": printer_icon_data_url(paths, id)
        }));
    }
    crate::performance_logging::record(format!(
        "dashboard_stage name=machine_list_build_output duration_ms={}",
        build_output_started.elapsed().as_millis()
    ));
    Ok((Value::Array(output), daily_analytics))
}

pub fn reports(paths: &DatabasePaths) -> Result<Value, String> {
    let conn = open_read_only(&paths.primary)?;
    let mut output = Vec::new();
    for machine in machines(&conn)?.into_iter().filter(|machine| machine["active"].as_i64().unwrap_or(1) != 0) {
        let id = machine["id"].as_i64().unwrap_or_default();
        for (day, prints) in daily_rows(&conn, id, 365)? {
            output.push(json!({
                "machine_id": id,
                "machine_name": machine["name"],
                "date": day,
                "prints": prints
            }));
        }
    }
    Ok(Value::Array(output))
}

pub fn analytics_daily(paths: &DatabasePaths, days: i64) -> Result<Value, String> {
    let conn = open_read_only(&paths.primary)?;
    let machine_ids = machines(&conn)?.into_iter()
        .filter(|machine| machine["active"].as_i64().unwrap_or(1) != 0)
        .map(|machine| machine["id"].as_i64().unwrap_or_default())
        .collect::<Vec<_>>();
    let daily = daily_rows_for_machines(&conn, &machine_ids, days)?;
    Ok(daily_analytics_from_rows(&daily, days))
}

fn daily_analytics_from_rows(
    daily: &std::collections::HashMap<i64, Vec<(String, i64)>>,
    days: i64,
) -> Value {
    let start = (Local::now().date_naive() - Duration::days(days.saturating_sub(1)))
        .format("%Y-%m-%d").to_string();
    let mut totals = std::collections::BTreeMap::<String, i64>::new();
    for rows in daily.values() {
        for (day, clicks) in rows {
            if day >= &start { *totals.entry(day.clone()).or_default() += *clicks; }
        }
    }
    let data = totals.into_iter().map(|(date, clicks)| json!({"date":date,"clicks":clicks})).collect::<Vec<_>>();
    json!({"range_days":days,"data":data})
}

pub fn analytics_heatmap(paths: &DatabasePaths, days: i64) -> Result<Value, String> {
    let conn = open_read_only(&paths.primary)?;
    let start = (Local::now().naive_local() - Duration::days(days)).format("%Y-%m-%d").to_string();
    let mut matrix = vec![vec![0_i64; 48]; 7];
    let mut stmt = conn.prepare("SELECT ts,clicks FROM analytics_30min WHERE ts>=?1")
        .map_err(|error| error.to_string())?;
    let rows = stmt.query_map([start], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))
        .map_err(|error| error.to_string())?;
    for row in rows {
        let (ts, clicks) = row.map_err(|error| error.to_string())?;
        if let Ok(dt) = NaiveDateTime::parse_from_str(&ts, "%Y-%m-%d %H:%M:%S") {
            let slot = (dt.hour() * 2 + u32::from(dt.minute() >= 30)) as usize;
            matrix[dt.weekday().num_days_from_monday() as usize][slot] += clicks;
        }
    }
    Ok(json!({"days":["Mon","Tue","Wed","Thu","Fri","Sat","Sun"],"slots":matrix}))
}

/// Return the complete analytics dataset for an inclusive calendar-date range.
/// Reads analytics_30min only; it does not alter counters, baselines or recorder data.
pub fn analytics_report(
    paths: &DatabasePaths,
    start_date: &str,
    end_date: &str,
    machine_id: Option<i64>,
) -> Result<Value, String> {
    let start = NaiveDate::parse_from_str(start_date, "%Y-%m-%d")
        .map_err(|_| "Start date must use YYYY-MM-DD format".to_string())?;
    let end = NaiveDate::parse_from_str(end_date, "%Y-%m-%d")
        .map_err(|_| "End date must use YYYY-MM-DD format".to_string())?;
    if end < start {
        return Err("End date must be the same as or later than start date".into());
    }
    let days = (end - start).num_days() + 1;
    if !(1..=3650).contains(&days) {
        return Err("Analytics date range must be between 1 and 3650 days".into());
    }

    let start_ts = start.and_hms_opt(0, 0, 0).unwrap().format("%Y-%m-%d %H:%M:%S").to_string();
    let end_exclusive = (end + Duration::days(1)).and_hms_opt(0, 0, 0).unwrap()
        .format("%Y-%m-%d %H:%M:%S").to_string();
    let previous_start = (start - Duration::days(days)).and_hms_opt(0, 0, 0).unwrap()
        .format("%Y-%m-%d %H:%M:%S").to_string();

    let conn = open_read_only(&paths.primary)?;
    let all_machines = machines(&conn)?;
    let machine_names = all_machines.iter().map(|machine| (
        machine["id"].as_i64().unwrap_or_default(),
        machine["name"].as_str().unwrap_or("Unnamed printer").to_string()
    )).collect::<std::collections::HashMap<_, _>>();

    let read_rows = |from: &str, to: &str| -> Result<Vec<(i64, String, i64)>, String> {
        let mut stmt = conn.prepare(
            "SELECT machine_id,ts,clicks FROM analytics_30min
             WHERE ts>=?1 AND ts<?2 ORDER BY ts,machine_id"
        ).map_err(|error| error.to_string())?;
        let rows = stmt.query_map(rusqlite::params![from, to], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
        }).map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
    };

    let all_rows = read_rows(&start_ts, &end_exclusive)?;
    let selected_rows = all_rows.iter()
        .filter(|(id, _, _)| machine_id.map(|selected| selected == *id).unwrap_or(true))
        .cloned().collect::<Vec<_>>();
    let previous_rows = read_rows(&previous_start, &start_ts)?;
    let previous_total = previous_rows.iter()
        .filter(|(id, _, _)| machine_id.map(|selected| selected == *id).unwrap_or(true))
        .map(|(_, _, clicks)| *clicks).sum::<i64>();

    let mut daily = std::collections::BTreeMap::<String, i64>::new();
    let mut daily_slots = std::collections::BTreeMap::<String, Vec<i64>>::new();
    let mut weekday_slots = vec![vec![0_i64; 48]; 7];
    let mut weekday_totals = vec![0_i64; 7];
    let mut machine_totals = std::collections::HashMap::<i64, i64>::new();
    let mut machine_slots = std::collections::HashMap::<i64, Vec<i64>>::new();
    let mut intervals = Vec::new();

    let mut day = start;
    while day <= end {
        let key = day.format("%Y-%m-%d").to_string();
        daily.insert(key.clone(), 0);
        daily_slots.insert(key, vec![0_i64; 48]);
        day += Duration::days(1);
    }

    for (id, ts, clicks) in &all_rows {
        let Some(name) = machine_names.get(id) else { continue };
        let Ok(dt) = NaiveDateTime::parse_from_str(ts, "%Y-%m-%d %H:%M:%S") else { continue };
        let slot = (dt.hour() * 2 + u32::from(dt.minute() >= 30)) as usize;
        let machine_slot = machine_slots.entry(*id).or_insert_with(|| vec![0_i64; 48]);
        machine_slot[slot] += *clicks;
        *machine_totals.entry(*id).or_default() += *clicks;
        if machine_id.map(|selected| selected != *id).unwrap_or(false) { continue; }
        *daily.entry(dt.date().format("%Y-%m-%d").to_string()).or_default() += *clicks;
        if let Some(slots) = daily_slots.get_mut(&dt.date().format("%Y-%m-%d").to_string()) {
            slots[slot] += *clicks;
        }
        let weekday = dt.weekday().num_days_from_monday() as usize;
        weekday_slots[weekday][slot] += *clicks;
        weekday_totals[weekday] += *clicks;
        intervals.push(json!({
            "machine_id": id,
            "machine_name": name,
            "timestamp": ts,
            "date": dt.date().format("%Y-%m-%d").to_string(),
            "slot": dt.format("%H:%M").to_string(),
            "clicks": clicks
        }));
    }

    let machine_breakdown = all_machines.iter().map(|machine| {
        let id = machine["id"].as_i64().unwrap_or_default();
        let slots = machine_slots.remove(&id).unwrap_or_else(|| vec![0_i64; 48]);
        let total = machine_totals.get(&id).copied().unwrap_or(0);
        let mut top_slots = slots.iter().enumerate().map(|(index, value)| (index, *value)).collect::<Vec<_>>();
        top_slots.sort_by(|a, b| b.1.cmp(&a.1));
        json!({
            "machine_id": id,
            "machine_name": machine["name"],
            "ip": machine["ip"],
            "active": machine["active"],
            "total": total,
            "daily_average": total as f64 / days as f64,
            "slots": slots,
            "top_slots": top_slots.into_iter().take(3).map(|(index, value)| json!({
                "time": format!("{:02}:{:02}", index / 2, if index % 2 == 0 { 0 } else { 30 }),
                "clicks": value
            })).collect::<Vec<_>>()
        })
    }).collect::<Vec<_>>();

    let daily_data = daily.iter().map(|(date, clicks)| json!({"date":date,"clicks":clicks})).collect::<Vec<_>>();
    let daily_details = daily_slots.iter().map(|(date, slots)| json!({
        "date": date,
        "total": slots.iter().sum::<i64>(),
        "slots": slots
    })).collect::<Vec<_>>();
    let total = selected_rows.iter().map(|(_, _, clicks)| *clicks).sum::<i64>();
    let mut hour_totals = vec![0_i64; 24];
    for (index, value) in weekday_slots.iter().flatten().enumerate() {
        hour_totals[index % 48 / 2] += *value;
    }
    let busiest_hour = hour_totals.iter().enumerate().max_by_key(|(_, value)| *value);
    let quietest_hour = hour_totals.iter().enumerate().filter(|(_, value)| **value > 0).min_by_key(|(_, value)| *value);
    let busiest_day = weekday_totals.iter().enumerate().max_by_key(|(_, value)| *value);
    let days_of_week = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let occupied_business_slots = weekday_slots.iter()
        .map(|slots| slots[14..38].iter().filter(|clicks| **clicks > 0).count())
        .sum::<usize>();
    let business_hours_utilization = occupied_business_slots as f64 / (7 * 24) as f64 * 100.0;
    let average_weekday = weekday_totals.iter().sum::<i64>() as f64 / 7.0;
    let busiest_day_value = busiest_day.map(|(_, clicks)| *clicks).unwrap_or(0);
    let change_pct = if previous_total > 0 {
        (total - previous_total) as f64 / previous_total as f64 * 100.0
    } else { 0.0 };
    let peak_hour_value = busiest_hour.map(|(hour, _)| hour).unwrap_or(0);
    let mut insights = Vec::<String>::new();
    if average_weekday > 0.0 && busiest_day_value as f64 > average_weekday * 1.3 {
        if let Some((index, _)) = busiest_day {
            insights.push(format!("{}s are {:.0}% busier than the weekday average",
                days_of_week[index], (busiest_day_value as f64 / average_weekday - 1.0) * 100.0));
        }
    }
    if business_hours_utilization < 30.0 {
        insights.push(format!("Low business-hours usage ({:.0}% utilization) — consider machine consolidation", business_hours_utilization));
    } else if business_hours_utilization > 80.0 {
        insights.push(format!("High business-hours utilization ({:.0}%) — additional capacity may be needed", business_hours_utilization));
    }
    if change_pct.abs() > 20.0 {
        insights.push(format!("Print volume {} by {:.0}% compared with the previous period",
            if change_pct > 0.0 { "increased" } else { "decreased" }, change_pct.abs()));
    }
    if (9..=11).contains(&peak_hour_value) {
        insights.push(format!("Peak usage is in mid-morning ({:02}:00)", peak_hour_value));
    } else if (14..=16).contains(&peak_hour_value) {
        insights.push(format!("Peak usage is in mid-afternoon ({:02}:00)", peak_hour_value));
    } else if peak_hour_value < 7 || peak_hour_value > 19 {
        insights.push(format!("Unusual peak time detected ({:02}:00), outside normal business hours", peak_hour_value));
    }
    if insights.is_empty() { insights.push("No significant patterns detected in the selected period".into()); }

    Ok(json!({
        "start_date": start_date,
        "end_date": end_date,
        "machine_id": machine_id,
        "total": total,
        "previous_total": previous_total,
        "daily": daily_data,
        "daily_details": daily_details,
        "intervals": intervals,
        "machine_breakdown": machine_breakdown,
        "weekday_totals": days_of_week.iter().enumerate().map(|(index, day)| json!({"day":day,"clicks":weekday_totals[index]})).collect::<Vec<_>>(),
        "heatmap": {"days":days_of_week,"slots":weekday_slots},
        "peak_hour": busiest_hour.map(|(hour, clicks)| json!({"hour":hour,"clicks":clicks})).unwrap_or(json!({"hour":null,"clicks":0})),
        "quietest_hour": quietest_hour.map(|(hour, clicks)| json!({"hour":hour,"clicks":clicks})).unwrap_or(json!({"hour":null,"clicks":0})),
        "busiest_day": busiest_day.map(|(index, clicks)| json!({"day":days_of_week[index],"clicks":clicks})).unwrap_or(json!({"day":null,"clicks":0})),
        "business_hours_utilization": business_hours_utilization,
        "insights": insights
    }))
}

pub fn analytics_live(paths: &DatabasePaths, app_started_at: NaiveDateTime) -> Result<Value, String> {
    let conn = open_read_only(&paths.primary)?;
    let now = Local::now();
    let today = now.date_naive().format("%Y-%m-%d").to_string();
    let mut stmt = conn.prepare(
        "SELECT ts,SUM(clicks) FROM analytics_30min WHERE ts LIKE ?1 GROUP BY ts ORDER BY ts"
    ).map_err(|error| error.to_string())?;
    let rows = stmt.query_map([format!("{today}%")], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))
        .map_err(|error| error.to_string())?;
    let mut recorded = serde_json::Map::new();
    for row in rows {
        let (ts, clicks) = row.map_err(|error| error.to_string())?;
        if ts.len() >= 16 { recorded.insert(ts[11..16].to_string(), json!(clicks)); }
    }

    // Start at the app launch interval for today, or midnight if this is a later day.
    let start_slot = if app_started_at.date() == now.date_naive() {
        (app_started_at.hour() * 2 + u32::from(app_started_at.minute() >= 30)) as usize
    } else {
        0
    };
    // Include every elapsed 30-minute slot, even when no printer recorded activity.
    let current_slot = (now.hour() * 2 + u32::from(now.minute() >= 30)) as usize;
    let mut output = serde_json::Map::new();
    for slot in start_slot..=current_slot {
        let time = format!("{:02}:{:02}", slot / 2, if slot % 2 == 0 { 0 } else { 30 });
        output.insert(time.clone(), recorded.get(&time).cloned().unwrap_or(json!(0)));
    }
    Ok(Value::Object(output))
}

/// Return today's zero-filled 30-minute activity per printer, starting at the
/// persisted application opening interval. This is read-only.
pub fn analytics_live_detail(paths: &DatabasePaths, app_started_at: NaiveDateTime) -> Result<Value, String> {
    let conn = open_read_only(&paths.primary)?;
    let now = Local::now();
    let today = now.date_naive();
    let start_slot = if app_started_at.date() == today {
        (app_started_at.hour() * 2 + u32::from(app_started_at.minute() >= 30)) as usize
    } else {
        0
    };
    let current_slot = (now.hour() * 2 + u32::from(now.minute() >= 30)) as usize;
    let mut totals = vec![0_i64; 48];
    let mut per_machine = std::collections::HashMap::<i64, Vec<i64>>::new();
    let today_prefix = today.format("%Y-%m-%d").to_string();
    let mut stmt = conn.prepare(
        "SELECT machine_id,ts,clicks FROM analytics_30min
         WHERE ts>=?1 AND ts<?2 ORDER BY ts,machine_id"
    ).map_err(|error| error.to_string())?;
    let start_ts = today.and_hms_opt(0, 0, 0).unwrap().format("%Y-%m-%d %H:%M:%S").to_string();
    let end_ts = (today + Duration::days(1)).and_hms_opt(0, 0, 0).unwrap()
        .format("%Y-%m-%d %H:%M:%S").to_string();
    let rows = stmt.query_map(rusqlite::params![start_ts, end_ts], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
    }).map_err(|error| error.to_string())?;
    for row in rows {
        let (machine_id, timestamp, clicks) = row.map_err(|error| error.to_string())?;
        if !timestamp.starts_with(&today_prefix) { continue; }
        let Ok(dt) = NaiveDateTime::parse_from_str(&timestamp, "%Y-%m-%d %H:%M:%S") else { continue };
        let slot = (dt.hour() * 2 + u32::from(dt.minute() >= 30)) as usize;
        if slot >= start_slot && slot <= current_slot {
            totals[slot] += clicks;
            per_machine.entry(machine_id).or_insert_with(|| vec![0_i64; 48])[slot] += clicks;
        }
    }

    let slot_rows = |values: &[i64]| -> Vec<Value> {
        (start_slot..=current_slot).map(|slot| json!({
            "time": format!("{:02}:{:02}", slot / 2, if slot % 2 == 0 { 0 } else { 30 }),
            "clicks": values[slot]
        })).collect()
    };
    let machines = machines(&conn)?;
    let machine_rows = machines.iter().map(|machine| {
        let id = machine["id"].as_i64().unwrap_or_default();
        let values = per_machine.remove(&id).unwrap_or_else(|| vec![0_i64; 48]);
        json!({
            "machine_id": id,
            "machine_name": machine["name"],
            "ip": machine["ip"],
            "active": machine["active"],
            "total": values.iter().sum::<i64>(),
            "slots": slot_rows(&values)
        })
    }).collect::<Vec<_>>();

    Ok(json!({
        "date": today_prefix,
        "start_slot": start_slot,
        "end_slot": current_slot,
        "total": totals.iter().sum::<i64>(),
        "slots": slot_rows(&totals),
        "machines": machine_rows
    }))
}

pub fn analytics_peak(paths: &DatabasePaths) -> Result<Value, String> {
    let conn = open_read_only(&paths.primary)?;
    let row: Option<(String, i64)> = conn.query_row(
        "SELECT strftime('%H',ts),SUM(clicks) AS total FROM analytics_30min GROUP BY strftime('%H',ts) ORDER BY total DESC LIMIT 1",
        [], |row| Ok((row.get(0)?, row.get(1)?))
    ).optional().map_err(|error| error.to_string())?;
    Ok(match row {
        Some((hour, clicks)) => json!({"hour":hour.parse::<i64>().unwrap_or(0),"clicks":clicks}),
        None => json!({"hour":null,"clicks":0}),
    })
}


/// Perform a committed write/read-back test in a dedicated diagnostics table,
/// then report real row counts and the latest timestamps from the printer recorder.
pub fn database_write_diagnostics(paths: &DatabasePaths) -> Result<Value, String> {
    let conn = open_existing_database(&paths.primary)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|error| format!("Could not configure database timeout: {error}"))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_write_diagnostics (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            checked_at TEXT NOT NULL
        )"
    ).map_err(|error| format!("Could not prepare diagnostics table: {error}"))?;
    let checked_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    conn.execute(
        "INSERT INTO app_write_diagnostics (checked_at) VALUES (?1)", [&checked_at],
    ).map_err(|error| format!("Database write test FAILED: {error}"))?;
    let test_id = conn.last_insert_rowid();
    let saved_at: String = conn.query_row(
        "SELECT checked_at FROM app_write_diagnostics WHERE id=?1",
        [test_id], |row| row.get(0),
    ).map_err(|error| format!("Database read-back test FAILED: {error}"))?;
    let counter_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM machine_counters", [], |row| row.get(0)
    ).map_err(|error| format!("Could not read machine_counters: {error}"))?;
    let latest_counter: Option<String> = conn.query_row(
        "SELECT MAX(timestamp) FROM machine_counters", [], |row| row.get(0)
    ).map_err(|error| format!("Could not read latest counter timestamp: {error}"))?;
    let analytics_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM analytics_30min", [], |row| row.get(0)
    ).unwrap_or(0);
    let latest_analytics: Option<String> = conn.query_row(
        "SELECT MAX(ts) FROM analytics_30min", [], |row| row.get(0)
    ).unwrap_or(None);
    let baseline_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM analytics_baseline", [], |row| row.get(0)
    ).unwrap_or(0);
    Ok(json!({
        "write_ok": true, "readback_ok": true, "test_id": test_id,
        "checked_at": saved_at, "database_path": paths.primary.display().to_string(),
        "database_bytes": std::fs::metadata(&paths.primary).map(|m| m.len()).unwrap_or(0),
        "counter_rows": counter_count, "latest_counter_at": latest_counter,
        "analytics_rows": analytics_count, "latest_analytics_at": latest_analytics,
        "baseline_rows": baseline_count
    }))
}

pub fn database_status(paths: &DatabasePaths) -> Value {
    json!({
        "primary_exists": paths.primary_exists(),
        "primary_path": paths.primary.display().to_string(),
        "consumables_exists": paths.consumables_exists(),
        "consumables_path": paths.consumables.display().to_string()
    })
}


/// Save a printer's detected serial number only when the legacy schema has that column.
/// The machine ID and IP are checked together so an SNMP result cannot be written
/// to a different printer record. No schema changes are performed.
pub fn save_detected_serial(
    paths: &DatabasePaths,
    machine_id: i64,
    expected_ip: &str,
    serial: &str,
) -> Result<bool, String> {
    let conn = open_existing_database(&paths.primary)?;
    let stored_ip: Option<String> = conn.query_row(
        "SELECT ip FROM machines WHERE id=?1",
        [machine_id],
        |row| row.get(0),
    ).optional().map_err(|error| error.to_string())?;

    let Some(stored_ip) = stored_ip else {
        return Err(format!("Machine ID {machine_id} was not found"));
    };
    if stored_ip != expected_ip {
        return Err(format!(
            "IP address mismatch for machine {machine_id}; serial was not saved"
        ));
    }

    if !has_column(&conn, "machines", "serial")? {
        return Ok(false);
    }

    conn.execute(
        "UPDATE machines SET serial=?1 WHERE id=?2",
        rusqlite::params![serial, machine_id],
    ).map_err(|error| format!("Could not save printer serial number: {error}"))?;

    Ok(true)
}


/// Load a printer's saved icon from the project data folder without changing the legacy database schema.
fn printer_icon_data_url(paths: &DatabasePaths, machine_id: i64) -> Option<String> {
    let directory = paths.primary.parent()?.join("printer-icons");
    for (extension, mime) in [("png", "image/png"), ("jpg", "image/jpeg"), ("jpeg", "image/jpeg"), ("webp", "image/webp")] {
        let path = directory.join(format!("{machine_id}.{extension}"));
        if let Ok(bytes) = std::fs::read(path) {
            use base64::Engine as _;
            return Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)));
        }
    }
    None
}

/// Copy a selected printer image into data/printer-icons, beside the active project database.
pub fn save_printer_icon(paths: &DatabasePaths, machine_id: i64, data_url: &str) -> Result<(), String> {
    use base64::Engine as _;
    let (mime, encoded) = data_url.split_once(",")
        .ok_or_else(|| "Invalid printer icon data".to_string())?;
    let extension = match mime {
        "data:image/png;base64" => "png",
        "data:image/jpeg;base64" => "jpg",
        "data:image/webp;base64" => "webp",
        _ => return Err("Choose a PNG, JPG or WebP image".into()),
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)
        .map_err(|error| format!("Could not decode printer icon: {error}"))?;
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return Err("Printer icon must be between 1 byte and 2 MB".into());
    }
    let conn = open_existing_database(&paths.primary)?;
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM machines WHERE id=?1)", [machine_id], |row| row.get(0)
    ).map_err(|error| error.to_string())?;
    if !exists { return Err(format!("Printer ID {machine_id} was not found")); }

    let directory = paths.primary.parent()
        .ok_or_else(|| "Could not resolve the project data directory".to_string())?
        .join("printer-icons");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create printer icon folder: {error}"))?;
    let destination = directory.join(format!("{machine_id}.{extension}"));
    let temporary = directory.join(format!("{machine_id}.{extension}.tmp"));
    std::fs::write(&temporary, &bytes)
        .map_err(|error| format!("Could not save printer icon: {error}"))?;
    if destination.exists() {
        std::fs::remove_file(&destination)
            .map_err(|error| format!("Could not replace previous printer icon: {error}"))?;
    }
    std::fs::rename(&temporary, &destination)
        .map_err(|error| format!("Could not finalize printer icon: {error}"))?;
    for other in ["png", "jpg", "jpeg", "webp"] {
        if other != extension {
            let _ = std::fs::remove_file(directory.join(format!("{machine_id}.{other}")));
        }
    }
    Ok(())
}


/// Insert a live SNMP counter using the same legacy table and local timestamp format as Python.
/// Save the latest known counter for each active printer at the daily boundary,
/// matching the legacy Python MidnightSnapshotWorker without changing the schema.
pub fn midnight_snapshot(paths: &DatabasePaths) -> Result<usize, String> {
    let conn = open_existing_database(&paths.primary)?;
    let timestamp = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let active_machines = machines(&conn)?
        .into_iter()
        .filter(|machine| machine["active"].as_i64().unwrap_or(1) != 0)
        .collect::<Vec<_>>();
    let mut saved = 0;

    for machine in active_machines {
        let machine_id = machine["id"].as_i64().unwrap_or_default();
        let latest = latest_counter(&conn, machine_id)?;
        if let Some(total) = latest["total_impressions"].as_i64() {
            conn.execute(
                "INSERT INTO machine_counters (machine_id,total_impressions,timestamp) VALUES (?1,?2,?3)",
                rusqlite::params![machine_id, total, timestamp],
            ).map_err(|error| format!("Could not save midnight counter for printer {machine_id}: {error}"))?;
            saved += 1;
        }
    }

    if saved > 0 {
        invalidate_latest_counters_cache();
    }
    Ok(saved)
}

pub fn insert_counter(paths: &DatabasePaths, machine_id: i64, total: u64) -> Result<(), String> {
    let total = i64::try_from(total)
        .map_err(|_| format!("Counter value {total} exceeds SQLite INTEGER range"))?;
    let conn = open_existing_database(&paths.primary)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|error| format!("Could not configure counter database timeout: {error}"))?;
    let timestamp = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    conn.execute(
        "INSERT INTO machine_counters (machine_id,total_impressions,timestamp) VALUES (?1,?2,?3)",
        rusqlite::params![machine_id, total, timestamp],
    ).map_err(|error| format!("Could not insert printer counter: {error}"))?;
    invalidate_latest_counters_cache();
    Ok(())
}

/// Insert a printer using the legacy machines table columns.
/// Optional serial storage is handled without changing the existing schema.
pub fn update_machine(
    paths: &DatabasePaths,
    machine_id: i64,
    name: &str,
    ip: &str,
    brand: &str,
    model: &str,
) -> Result<(), String> {
    let name = name.trim();
    let ip = ip.trim();
    if name.is_empty() { return Err("Printer name is required".into()); }
    if ip.is_empty() { return Err("Printer IP address is required".into()); }
    ip.parse::<std::net::IpAddr>().map_err(|_| "Enter a valid printer IP address".to_string())?;

    let conn = open_existing_database(&paths.primary)?;
    let changed = conn.execute(
        "UPDATE machines SET name=?1, ip=?2, brand=?3, model=?4 WHERE id=?5",
        rusqlite::params![name, ip, brand.trim(), model.trim(), machine_id],
    ).map_err(|error| format!("Could not update printer: {error}"))?;
    if changed == 0 { return Err(format!("Printer ID {machine_id} was not found")); }
    Ok(())
}

pub fn deactivate_machine(paths: &DatabasePaths, machine_id: i64) -> Result<(), String> {
    let conn = open_existing_database(&paths.primary)?;
    if !has_column(&conn, "machines", "active")? {
        return Err("The existing machines table has no active column; printer was not changed.".into());
    }
    let changed = conn.execute(
        "UPDATE machines SET active=0 WHERE id=?1",
        [machine_id],
    ).map_err(|error| format!("Could not deactivate printer: {error}"))?;
    if changed == 0 { return Err(format!("Printer ID {machine_id} was not found")); }
    Ok(())
}

pub fn machine_history(paths: &DatabasePaths, machine_id: i64, days: i64) -> Result<Value, String> {
    if !(1..=365).contains(&days) { return Err("Printer history range must be between 1 and 365 days".into()); }
    let conn = open_read_only(&paths.primary)?;
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM machines WHERE id=?1)",
        [machine_id],
        |row| row.get(0),
    ).map_err(|error| error.to_string())?;
    if !exists { return Err(format!("Printer ID {machine_id} was not found")); }
    let rows = daily_rows(&conn, machine_id, days)?;
    Ok(json!({"machine_id":machine_id,"range_days":days,"data":rows.into_iter().map(|(date,clicks)| json!({"date":date,"clicks":clicks})).collect::<Vec<_>>()}))
}

pub fn insert_machine(
    paths: &DatabasePaths,
    name: &str,
    ip: &str,
    brand: &str,
    model: &str,
    is_color: i64,
) -> Result<i64, String> {
    let name = name.trim();
    let ip = ip.trim();
    if name.is_empty() {
        return Err("Printer name is required".into());
    }
    if ip.is_empty() {
        return Err("Printer IP address is required".into());
    }

    let conn = open_existing_database(&paths.primary)?;
    let has_serial = has_column(&conn, "machines", "serial")?;
    if has_serial {
        conn.execute(
            "INSERT INTO machines (name,ip,brand,model,is_color,serial) VALUES (?1,?2,?3,?4,?5,NULL)",
            rusqlite::params![name, ip, brand.trim(), model.trim(), is_color],
        ).map_err(|error| format!("Could not add printer: {error}"))?;
    } else {
        conn.execute(
            "INSERT INTO machines (name,ip,brand,model,is_color) VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![name, ip, brand.trim(), model.trim(), is_color],
        ).map_err(|error| format!("Could not add printer: {error}"))?;
    }

    Ok(conn.last_insert_rowid())
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ActivePrinter {
    pub id: i64,
    pub name: String,
    pub ip: String,
}

/// Load configured printers without assuming optional legacy columns exist.
pub fn active_printers(paths: &DatabasePaths) -> Result<Vec<ActivePrinter>, String> {
    let conn = open_read_only(&paths.primary)?;
    let sql = if has_column(&conn, "machines", "active")? {
        "SELECT id, name, ip FROM machines WHERE COALESCE(active, 1) != 0 ORDER BY id"
    } else {
        "SELECT id, name, ip FROM machines ORDER BY id"
    };
    let mut stmt = conn.prepare(sql).map_err(|error| error.to_string())?;
    let rows = stmt.query_map([], |row| Ok(ActivePrinter {
        id: row.get(0)?, name: row.get(1)?, ip: row.get(2)?,
    })).map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_analytics_sums_printers_and_excludes_rows_before_range() {
        let today = Local::now().date_naive();
        let today_key = today.format("%Y-%m-%d").to_string();
        let yesterday_key = (today - Duration::days(1)).format("%Y-%m-%d").to_string();
        let outside_key = (today - Duration::days(2)).format("%Y-%m-%d").to_string();
        let daily = std::collections::HashMap::from([
            (1, vec![
                (today_key.clone(), 12),
                (yesterday_key.clone(), 7),
                (outside_key.clone(), 100),
            ]),
            (2, vec![
                (today_key.clone(), 3),
                (yesterday_key.clone(), 4),
                (outside_key, 200),
            ]),
        ]);

        assert_eq!(
            daily_analytics_from_rows(&daily, 2),
            json!({
                "range_days": 2,
                "data": [
                    {"date": yesterday_key, "clicks": 11},
                    {"date": today_key, "clicks": 15},
                ]
            })
        );
    }
}
