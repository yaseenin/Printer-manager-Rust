use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{mpsc::{self, SyncSender, TrySendError}, OnceLock},
    thread,
};

const MAX_BYTES: u64 = 10 * 1024 * 1024;
const BACKUP_COUNT: usize = 5;
static SENDER: OnceLock<SyncSender<String>> = OnceLock::new();

pub fn init(directory: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let path = directory.join("performance.log");
    let (sender, receiver) = mpsc::sync_channel::<String>(2048);
    SENDER.set(sender).map_err(|_| io::Error::new(io::ErrorKind::AlreadyExists, "performance logger already initialized"))?;
    thread::Builder::new().name("performance-log-writer".to_string()).spawn(move || {
        let mut file = match open_log(&path) { Ok(file) => file, Err(_) => return };
        while let Ok(line) = receiver.recv() {
            if file.metadata().map(|meta| meta.len() >= MAX_BYTES).unwrap_or(false) {
                drop(file);
                let _ = rotate_logs(&path);
                file = match open_log(&path) { Ok(file) => file, Err(_) => break };
            }
            if writeln!(file, "{line}").is_err() { break; }
            let _ = file.flush();
        }
    })?;
    record("performance logger started; rotation=10MB; retained_files=6");
    Ok(())
}

fn open_log(path: &Path) -> io::Result<fs::File> {
    OpenOptions::new().create(true).append(true).open(path)
}

fn rotate_logs(path: &Path) -> io::Result<()> {
    for index in (1..BACKUP_COUNT).rev() {
        let source = numbered_path(path, index);
        let destination = numbered_path(path, index + 1);
        if source.exists() {
            let _ = fs::remove_file(&destination);
            fs::rename(source, destination)?;
        }
    }
    let first = numbered_path(path, 1);
    if first.exists() { let _ = fs::remove_file(&first); }
    if path.exists() { fs::rename(path, first)?; }
    Ok(())
}

fn numbered_path(path: &Path, index: usize) -> PathBuf {
    PathBuf::from(format!("{}.{}", path.to_string_lossy(), index))
}

pub fn record(message: impl Into<String>) {
    let Some(sender) = SENDER.get() else { return; };
    let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let line = format!("[{timestamp}] {}", message.into());
    match sender.try_send(line) {
        Ok(()) | Err(TrySendError::Disconnected(_)) | Err(TrySendError::Full(_)) => {}
    }
}
