use chrono::Local;
use rusqlite::{backup::Backup, Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use crate::store::DatabasePaths;

fn copy_sqlite_database(source: &Path, destination: &Path) -> Result<(), String> {
    if !source.is_file() {
        return Err(format!("Database file not found: {}", source.display()));
    }
    let source_connection = Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ).map_err(|error| format!("Could not open {}: {error}", source.display()))?;
    let mut destination_connection = Connection::open(destination)
        .map_err(|error| format!("Could not create {}: {error}", destination.display()))?;
    destination_connection.busy_timeout(Duration::from_secs(10))
        .map_err(|error| error.to_string())?;
    let mut backup = Backup::new(&source_connection, &mut destination_connection)
        .map_err(|error| format!("Could not initialize SQLite backup for {}: {error}", source.display()))?;
    backup.run_to_completion(128, Duration::from_millis(20), None)
        .map_err(|error| format!("SQLite backup failed for {}: {error}", source.display()))?;
    let integrity: String = destination_connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|error| format!("Could not verify backup {}: {error}", destination.display()))?;
    if integrity != "ok" {
        return Err(format!("Backup integrity check failed for {}: {integrity}", destination.display()));
    }
    drop(destination_connection);
    drop(source_connection);
    Ok(())
}

fn backup_set_complete(path: &Path) -> bool {
    path.join("printshop_v14.db").is_file() && path.join("consumables.db").is_file()
}

fn prune_old_backups(root: &Path) -> Result<usize, String> {
    let mut sets: Vec<PathBuf> = fs::read_dir(root)
        .map_err(|error| format!("Could not list backup directory: {error}"))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && backup_set_complete(path))
        .collect();
    sets.sort_by_key(|path| path.file_name().map(|name| name.to_os_string()));
    sets.reverse();
    for old in sets.iter().skip(7) {
        fs::remove_dir_all(old)
            .map_err(|error| format!("Could not remove old backup {}: {error}", old.display()))?;
    }
    Ok(sets.len().min(7))
}

fn create_backup(paths: &DatabasePaths, root: &Path) -> Result<Value, String> {
    fs::create_dir_all(root)
        .map_err(|error| format!("Could not create backup directory {}: {error}", root.display()))?;
    let date = Local::now().format("%Y-%m-%d").to_string();
    let final_dir = root.join(&date);
    let temp_dir = root.join(format!(".{date}.tmp"));
    let previous_dir = root.join(format!(".{date}.previous"));
    if temp_dir.exists() { fs::remove_dir_all(&temp_dir).map_err(|e| e.to_string())?; }
    if previous_dir.exists() { fs::remove_dir_all(&previous_dir).map_err(|e| e.to_string())?; }
    fs::create_dir_all(&temp_dir).map_err(|error| format!("Could not create temporary backup: {error}"))?;

    let result = (|| {
        copy_sqlite_database(&paths.primary, &temp_dir.join("printshop_v14.db"))?;
        copy_sqlite_database(&paths.consumables, &temp_dir.join("consumables.db"))?;
        let primary_bytes = fs::metadata(temp_dir.join("printshop_v14.db")).map_err(|e| e.to_string())?.len();
        let consumables_bytes = fs::metadata(temp_dir.join("consumables.db")).map_err(|e| e.to_string())?.len();
        let created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        fs::write(temp_dir.join("backup_info.json"), serde_json::to_vec_pretty(&json!({
            "created_at": created_at,
            "primary_database": paths.primary.display().to_string(),
            "consumables_database": paths.consumables.display().to_string(),
            "primary_bytes": primary_bytes,
            "consumables_bytes": consumables_bytes
        })).map_err(|e| e.to_string())?).map_err(|e| format!("Could not write backup metadata: {e}"))?;

        if final_dir.exists() {
            fs::rename(&final_dir, &previous_dir)
                .map_err(|error| format!("Could not stage the previous daily backup: {error}"))?;
        }
        if let Err(error) = fs::rename(&temp_dir, &final_dir) {
            if previous_dir.exists() { let _ = fs::rename(&previous_dir, &final_dir); }
            return Err(format!("Could not finalize the new backup: {error}"));
        }
        if previous_dir.exists() { fs::remove_dir_all(&previous_dir).map_err(|e| e.to_string())?; }
        let retained_backups = prune_old_backups(root)?;
        Ok(json!({
            "success": true,
            "last_backup_at": created_at,
            "backup_directory": final_dir.display().to_string(),
            "primary_bytes": primary_bytes,
            "consumables_bytes": consumables_bytes,
            "retained_backups": retained_backups
        }))
    })();

    if temp_dir.exists() { let _ = fs::remove_dir_all(&temp_dir); }
    let status_path = root.join("backup_status.json");
    match &result {
        Ok(status) => fs::write(&status_path, serde_json::to_vec_pretty(status).unwrap_or_default())
            .map_err(|error| format!("Backup completed, but status could not be saved: {error}"))?,
        Err(error) => {
            let status = json!({"success":false,"last_error":error,"checked_at":Local::now().format("%Y-%m-%d %H:%M:%S").to_string()});
            let _ = fs::write(&status_path, serde_json::to_vec_pretty(&status).unwrap_or_default());
        }
    }
    result
}

pub fn backup_if_due(paths: &DatabasePaths, root: &Path) -> Result<(), String> {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let today_dir = root.join(today);
    if backup_set_complete(&today_dir) { return Ok(()); }
    create_backup(paths, root).map(|_| ())
}

pub fn backup_now(paths: &DatabasePaths, root: &Path) -> Result<Value, String> {
    create_backup(paths, root)
}

pub fn status(root: &Path) -> Value {
    let status_path = root.join("backup_status.json");
    match fs::read(&status_path).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) {
        Some(value) => value,
        None => {
            let today = Local::now().format("%Y-%m-%d").to_string();
            let latest = fs::read_dir(root).ok().into_iter().flatten()
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_dir() && backup_set_complete(path))
                .max();
            json!({
                "success": latest.is_some(),
                "last_backup_at": latest.as_ref().and_then(|path| path.join("backup_info.json").exists().then(|| path.file_name()?.to_string_lossy().to_string())),
                "backup_directory": latest.map(|path| path.display().to_string()),
                "today": today
            })
        }
    }
}

pub fn start_daily_backup(paths: DatabasePaths, root: PathBuf) {
    tauri::async_runtime::spawn(async move {
        let mut check = tokio::time::interval(Duration::from_secs(3600));
        loop {
            check.tick().await;
            let paths = paths.clone();
            let root = root.clone();
            match tauri::async_runtime::spawn_blocking(move || backup_if_due(&paths, &root)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::error!("Automatic database backup failed: {error}"),
                Err(error) => tracing::error!("Automatic database backup worker failed: {error}"),
            }
        }
    });
}
