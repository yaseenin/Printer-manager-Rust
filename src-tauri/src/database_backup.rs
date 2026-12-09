use chrono::{Local, NaiveDate};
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
    drop(backup);
    let integrity: String = destination_connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|error| format!("Could not verify backup {}: {error}", destination.display()))?;
    if integrity != "ok" {
        return Err(format!("Backup integrity check failed for {}: {integrity}", destination.display()));
    }
    drop(destination_connection);
    drop(source_connection);
    fs::OpenOptions::new().write(true).open(destination)
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("Could not flush completed backup {} to disk: {error}", destination.display()))?;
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
        fs::OpenOptions::new().write(true).open(temp_dir.join("backup_info.json"))
            .and_then(|file| file.sync_all())
            .map_err(|error| format!("Could not flush backup metadata to disk: {error}"))?;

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
                "last_backup_at": latest.as_ref().and_then(|path| {
                    if path.join("backup_info.json").exists() {
                        path.file_name().map(|name| name.to_string_lossy().to_string())
                    } else {
                        None
                    }
                }),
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


fn verify_sqlite_file(path: &Path) -> Result<(), String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| format!("Could not open restore database {}: {error}", path.display()))?;
    let integrity: String = connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|error| format!("Could not verify restore database {}: {error}", path.display()))?;
    if integrity != "ok" {
        return Err(format!("Restore database integrity check failed for {}: {integrity}", path.display()));
    }
    Ok(())
}

pub fn list_backups(root: &Path) -> Value {
    let mut backups = Vec::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !backup_set_complete(&path) { continue; }
            let id = match path.file_name().and_then(|name| name.to_str()) {
                Some(name) if NaiveDate::parse_from_str(name, "%Y-%m-%d").is_ok() => name.to_string(),
                _ => continue,
            };
            let metadata = fs::read(path.join("backup_info.json")).ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .unwrap_or_else(|| json!({}));
            let primary_bytes = fs::metadata(path.join("printshop_v14.db")).map(|meta| meta.len()).unwrap_or(0);
            let consumables_bytes = fs::metadata(path.join("consumables.db")).map(|meta| meta.len()).unwrap_or(0);
            backups.push(json!({
                "id": id,
                "created_at": metadata.get("created_at").and_then(Value::as_str).unwrap_or("Unknown"),
                "primary_bytes": primary_bytes,
                "consumables_bytes": consumables_bytes
            }));
        }
    }
    backups.sort_by(|a,b| b["id"].as_str().cmp(&a["id"].as_str()));
    json!({"backups":backups})
}

pub fn schedule_restore(root: &Path, backup_id: &str) -> Result<Value, String> {
    let date = NaiveDate::parse_from_str(backup_id, "%Y-%m-%d")
        .map_err(|_| "Invalid backup date.".to_string())?;
    let id = date.format("%Y-%m-%d").to_string();
    let source = root.join(&id);
    if !backup_set_complete(&source) {
        return Err("The selected backup is incomplete. Both database files are required.".to_string());
    }
    verify_sqlite_file(&source.join("printshop_v14.db"))?;
    verify_sqlite_file(&source.join("consumables.db"))?;
    let pending = json!({"backup_id":id,"scheduled_at":Local::now().format("%Y-%m-%d %H:%M:%S").to_string()});
    let pending_path = root.join("restore_pending.json");
    fs::write(&pending_path, serde_json::to_vec_pretty(&pending).map_err(|e|e.to_string())?)
        .map_err(|error| format!("Could not schedule database restore: {error}"))?;
    fs::File::open(&pending_path)
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("Could not flush scheduled restore request to disk: {error}"))?;
    Ok(json!({"success":true,"backup_id":id,"restart_required":true}))
}

fn restore_one(source: &Path, target: &Path, suffix: &str) -> Result<(PathBuf, PathBuf), String> {
    let parent = target.parent().ok_or_else(|| format!("Database path has no parent: {}", target.display()))?;
    fs::create_dir_all(parent).map_err(|error| format!("Could not access database directory: {error}"))?;
    let file_name = target.file_name().ok_or_else(|| "Invalid database filename".to_string())?.to_string_lossy();
    let staged = parent.join(format!(".{file_name}.{suffix}.pending"));
    if staged.exists() { fs::remove_file(&staged).map_err(|e| e.to_string())?; }
    fs::copy(source, &staged).map_err(|error| format!("Could not stage {}: {error}", target.display()))?;
    fs::OpenOptions::new().write(true).open(&staged)
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("Could not flush staged restore database {}: {error}", staged.display()))?;
    verify_sqlite_file(&staged)?;
    Ok((staged, target.to_path_buf()))
}

pub fn apply_pending_restore(paths: &DatabasePaths, root: &Path) -> Result<bool, String> {
    let pending_path = root.join("restore_pending.json");
    if !pending_path.is_file() { return Ok(false); }
    let pending: Value = serde_json::from_slice(&fs::read(&pending_path).map_err(|e|e.to_string())?)
        .map_err(|e| format!("Restore request is invalid: {e}"))?;
    let backup_id = pending.get("backup_id").and_then(Value::as_str)
        .ok_or_else(|| "Restore request has no backup date.".to_string())?;
    let date = NaiveDate::parse_from_str(backup_id, "%Y-%m-%d")
        .map_err(|_| "Restore request contains an invalid backup date.".to_string())?;
    let backup_dir = root.join(date.format("%Y-%m-%d").to_string());
    if !backup_set_complete(&backup_dir) { return Err("Scheduled restore backup is incomplete.".to_string()); }

    let stamp = Local::now().format("%Y%m%d%H%M%S").to_string();
    let (staged_primary, target_primary) = restore_one(&backup_dir.join("printshop_v14.db"), &paths.primary, &stamp)?;
    let (staged_consumables, target_consumables) = match restore_one(&backup_dir.join("consumables.db"), &paths.consumables, &stamp) {
        Ok(value) => value,
        Err(error) => { let _ = fs::remove_file(&staged_primary); return Err(error); }
    };
    let rollback_primary = target_primary.with_extension(format!("db.pre-restore-{stamp}"));
    let rollback_consumables = target_consumables.with_extension(format!("db.pre-restore-{stamp}"));
    let had_primary = target_primary.exists();
    let had_consumables = target_consumables.exists();

    let operation = (|| -> Result<(), String> {
        if had_primary { fs::rename(&target_primary, &rollback_primary).map_err(|e| format!("Could not preserve current primary database: {e}"))?; }
        if had_consumables {
            if let Err(error) = fs::rename(&target_consumables, &rollback_consumables) {
                if had_primary { let _ = fs::rename(&rollback_primary, &target_primary); }
                return Err(format!("Could not preserve current consumables database: {error}"));
            }
        }
        if let Err(error) = fs::rename(&staged_primary, &target_primary) {
            if had_primary { let _ = fs::rename(&rollback_primary, &target_primary); }
            if had_consumables { let _ = fs::rename(&rollback_consumables, &target_consumables); }
            return Err(format!("Could not install restored primary database: {error}"));
        }
        if let Err(error) = fs::rename(&staged_consumables, &target_consumables) {
            let _ = fs::remove_file(&target_primary);
            if had_primary { let _ = fs::rename(&rollback_primary, &target_primary); }
            if had_consumables { let _ = fs::rename(&rollback_consumables, &target_consumables); }
            return Err(format!("Could not install restored consumables database: {error}"));
        }
        Ok(())
    })();

    if let Err(error) = operation {
        let _ = fs::remove_file(&staged_primary);
        let _ = fs::remove_file(&staged_consumables);
        return Err(error);
    }

    for target in [&target_primary, &target_consumables] {
        let _ = fs::remove_file(target.with_extension("db-wal"));
        let _ = fs::remove_file(target.with_extension("db-shm"));
    }
    let _ = fs::remove_file(pending_path);
    let _ = fs::write(root.join("restore_last_result.json"), serde_json::to_vec_pretty(&json!({
        "success":true,
        "backup_id":backup_id,
        "restored_at":Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        "rollback_primary":rollback_primary.display().to_string(),
        "rollback_consumables":rollback_consumables.display().to_string()
    })).unwrap_or_default());
    tracing::info!("Database restore from backup {backup_id} completed. Previous databases retained as rollback files.");
    Ok(true)
}
