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
    start_process_sampler()?;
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

#[cfg(windows)]
fn start_process_sampler() -> io::Result<()> {
    thread::Builder::new().name("performance-process-sampler".to_string()).spawn(|| {
        let mut previous = process_sample();
        let mut high_cpu_samples = 0u8;
        loop {
            thread::sleep(std::time::Duration::from_secs(10));
            let current = process_sample();
            let elapsed = current.sampled_at.saturating_sub(previous.sampled_at).max(1) as f64;
            let cpu_seconds = current.cpu_100ns.saturating_sub(previous.cpu_100ns) as f64 / 10_000_000.0;
            let logical_cpus = std::thread::available_parallelism().map(|count| count.get()).unwrap_or(1) as f64;
            let cpu_percent = cpu_seconds / elapsed / logical_cpus * 100.0;
            record(format!(
                "process_health cpu_percent={:.2} working_set_mb={} private_mb={} threads={} handles={} logical_cpus={}",
                cpu_percent,
                current.working_set / 1_048_576,
                current.private_bytes / 1_048_576,
                current.threads,
                current.handles,
                logical_cpus as usize
            ));
            if cpu_percent >= 80.0 {
                high_cpu_samples = high_cpu_samples.saturating_add(1);
                if high_cpu_samples == 3 {
                    record(format!(
                        "high_cpu_warning sustained_seconds=30 cpu_percent={:.2} working_set_mb={} private_mb={} threads={} handles={}",
                        cpu_percent,
                        current.working_set / 1_048_576,
                        current.private_bytes / 1_048_576,
                        current.threads,
                        current.handles
                    ));
                }
            } else {
                high_cpu_samples = 0;
            }
            previous = current;
        }
    })?;
    Ok(())
}

#[cfg(not(windows))]
fn start_process_sampler() -> io::Result<()> {
    record("process_health sampler unavailable on this platform");
    Ok(())
}

#[cfg(windows)]
struct ProcessSample {
    sampled_at: u64,
    cpu_100ns: u64,
    working_set: usize,
    private_bytes: usize,
    threads: usize,
    handles: u32,
}

#[cfg(windows)]
#[repr(C)]
struct FileTime { low: u32, high: u32 }

#[cfg(windows)]
#[repr(C)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[cfg(windows)]
#[repr(C)]
struct ThreadEntry32 {
    size: u32,
    usage: u32,
    thread_id: u32,
    owner_process_id: u32,
    base_priority: i32,
    delta_priority: i32,
    flags: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn GetProcessTimes(process: *mut std::ffi::c_void, creation: *mut FileTime, exit: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    fn GetProcessHandleCount(process: *mut std::ffi::c_void, count: *mut u32) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> *mut std::ffi::c_void;
    fn Thread32First(snapshot: *mut std::ffi::c_void, entry: *mut ThreadEntry32) -> i32;
    fn Thread32Next(snapshot: *mut std::ffi::c_void, entry: *mut ThreadEntry32) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
#[link(name = "psapi")]
extern "system" {
    fn GetProcessMemoryInfo(process: *mut std::ffi::c_void, counters: *mut ProcessMemoryCountersEx, size: u32) -> i32;
}

#[cfg(windows)]
fn file_time_value(value: FileTime) -> u64 {
    ((value.high as u64) << 32) | value.low as u64
}

#[cfg(windows)]
fn process_sample() -> ProcessSample {
    use std::time::{SystemTime, UNIX_EPOCH};
    unsafe {
        let process = GetCurrentProcess();
        let mut creation = FileTime { low: 0, high: 0 };
        let mut exit = FileTime { low: 0, high: 0 };
        let mut kernel = FileTime { low: 0, high: 0 };
        let mut user = FileTime { low: 0, high: 0 };
        let cpu_100ns = if GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) != 0 {
            file_time_value(kernel).saturating_add(file_time_value(user))
        } else { 0 };

        let mut memory = ProcessMemoryCountersEx {
            cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
            page_fault_count: 0, peak_working_set_size: 0, working_set_size: 0,
            quota_peak_paged_pool_usage: 0, quota_paged_pool_usage: 0,
            quota_peak_non_paged_pool_usage: 0, quota_non_paged_pool_usage: 0,
            pagefile_usage: 0, peak_pagefile_usage: 0, private_usage: 0,
        };
        let memory_ok = GetProcessMemoryInfo(process, &mut memory, memory.cb) != 0;
        let mut handles = 0;
        let _ = GetProcessHandleCount(process, &mut handles);

        let snapshot = CreateToolhelp32Snapshot(0x00000004, 0);
        let mut threads = 0usize;
        if snapshot as isize != -1 {
            let mut entry = std::mem::zeroed::<ThreadEntry32>();
            entry.size = std::mem::size_of::<ThreadEntry32>() as u32;
            if Thread32First(snapshot, &mut entry) != 0 {
                let process_id = GetCurrentProcessId();
                loop {
                    if entry.owner_process_id == process_id { threads += 1; }
                    if Thread32Next(snapshot, &mut entry) == 0 { break; }
                }
            }
            let _ = CloseHandle(snapshot);
        }

        ProcessSample {
            sampled_at: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
            cpu_100ns,
            working_set: if memory_ok { memory.working_set_size } else { 0 },
            private_bytes: if memory_ok { memory.private_usage } else { 0 },
            threads,
            handles,
        }
    }
}
