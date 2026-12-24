//! File primitives shared by everything that writes to the data folder.
//!
//! The Node servers (src/storage.mjs) use the same lock files and the same replace-by-rename rule,
//! so the desktop app, the HTTP server and any number of stdio servers can write at any time.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

pub const LOCK_TIMEOUT: Duration = Duration::from_secs(8);

/// Antivirus scanners and concurrent replaces can block a file for a moment on Windows.
fn is_transient(err: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
    cfg!(windows) && matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

pub fn retry_transient<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut pause = 5;
    loop {
        match op() {
            Err(err) if is_transient(&err) && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(pause));
                pause = (pause * 2).min(80);
            }
            result => return result,
        }
    }
}

/// Exclusive access to the data folder across processes, released when dropped.
pub struct FileLock {
    _file: File,
    #[cfg(not(windows))]
    path: std::path::PathBuf,
}

impl FileLock {
    pub fn acquire(path: &Path, timeout: Duration) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Không thể tạo thư mục data: {}", e))?;
        }
        let deadline = Instant::now() + timeout;
        let mut pause = 3;
        loop {
            match Self::try_acquire(path) {
                Ok(Some(lock)) => return Ok(lock),
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(pause));
                    pause = (pause * 2).min(40);
                }
                Ok(None) => {
                    return Err(
                        "Dữ liệu đang được một tiến trình khác sử dụng. Chưa có gì thay đổi, hãy thử lại."
                            .to_string(),
                    )
                }
                Err(e) => return Err(format!("Không thể khóa dữ liệu ({}): {}", path.display(), e)),
            }
        }
    }

    /// Share mode 0: no other handle can be opened on the file until this one closes. Windows
    /// closes it when the process ends for any reason, so the lock can never be left behind.
    #[cfg(windows)]
    fn try_acquire(path: &Path) -> io::Result<Option<Self>> {
        use std::os::windows::fs::OpenOptionsExt;
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(path)
        {
            Ok(file) => Ok(Some(Self { _file: file })),
            Err(err) if is_transient(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Elsewhere: a file that exists only while the lock is held and names its owner.
    #[cfg(not(windows))]
    fn try_acquire(path: &Path) -> io::Result<Option<Self>> {
        match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut file) => {
                writeln!(file, "{}", std::process::id())?;
                Ok(Some(Self { _file: file, path: path.to_path_buf() }))
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                remove_abandoned_lock(path);
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }
}

#[cfg(not(windows))]
impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Remove a lock whose owner no longer exists. Only one process at a time may do this.
#[cfg(not(windows))]
fn remove_abandoned_lock(path: &Path) {
    let guard = path.with_extension("lock.steal");
    let age = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    if OpenOptions::new().write(true).create_new(true).open(&guard).is_err() {
        if age(&guard).is_some_and(|a| a > Duration::from_secs(10)) {
            let _ = fs::remove_file(&guard);
        }
        return;
    }
    if let Ok(owner) = fs::read_to_string(path) {
        let abandoned = match owner.trim().parse::<u32>() {
            Ok(pid) => !std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(true),
            Err(_) => age(path).is_some_and(|a| a > Duration::from_secs(5)),
        };
        if abandoned {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::remove_file(&guard);
}

/// Text content of a file, or `None` when it does not exist. Any other failure is reported.
pub fn read_text(path: &Path) -> io::Result<Option<String>> {
    match retry_transient(|| fs::read_to_string(path)) {
        Ok(text) => Ok(Some(text.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(text))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Replace a file in one step. The new content is on disk before the old file is replaced, and the
/// old file is never deleted first, so a failure at any point leaves the previous version in place.
pub fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    let describe = |e: io::Error| format!("Không thể ghi {}: {}", path.display(), e);
    if let Some(parent) = path.parent() {
        // A folder that was just removed is refused as long as another program still has it open.
        retry_transient(|| fs::create_dir_all(parent)).map_err(describe)?;
    }
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file");
    let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let tmp = path.with_file_name(format!("{}.{}.{:x}.tmp", name, std::process::id(), stamp));

    let written = File::create(&tmp)
        .and_then(|mut file| {
            file.write_all(content.as_bytes())?;
            file.sync_all()
        })
        .and_then(|_| retry_transient(|| fs::rename(&tmp, path)));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written.map_err(describe)
}

/// Last `limit` non-empty lines of a file, newest first, reading backwards from the end.
pub fn read_last_lines(path: &Path, limit: usize) -> Vec<String> {
    const CHUNK: u64 = 64 * 1024;
    const MAX_BYTES: usize = 4 * 1024 * 1024;

    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let mut position = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut tail: Vec<u8> = Vec::new();
    let mut newlines = 0;
    while position > 0 && newlines <= limit && tail.len() < MAX_BYTES {
        let size = CHUNK.min(position);
        position -= size;
        let mut chunk = vec![0u8; size as usize];
        if file.seek(SeekFrom::Start(position)).and_then(|_| file.read_exact(&mut chunk)).is_err() {
            break;
        }
        newlines += chunk.iter().filter(|b| **b == b'\n').count();
        chunk.extend_from_slice(&tail);
        tail = chunk;
    }
    let text = String::from_utf8_lossy(&tail);
    // Unless the start of the file was reached, the first piece is a partial line.
    text.lines()
        .skip(usize::from(position > 0))
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .take(limit)
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::path::PathBuf;

    /// Temporary folder removed at the end of a test.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(label: &str) -> Self {
            let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
            let dir = std::env::temp_dir().join(format!("ahm_{}_{}_{:x}", label, std::process::id(), stamp));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }

        pub fn join(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::TempDir;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn lock_admits_one_holder_at_a_time() {
        let dir = TempDir::new("lock");
        let path = dir.join("hub.lock");
        let inside = Arc::new(AtomicUsize::new(0));
        let workers: Vec<_> = (0..6)
            .map(|_| {
                let (path, inside) = (path.clone(), Arc::clone(&inside));
                thread::spawn(move || {
                    for _ in 0..15 {
                        let _lock = FileLock::acquire(&path, LOCK_TIMEOUT).expect("lock");
                        assert_eq!(inside.fetch_add(1, Ordering::SeqCst), 0, "two holders at once");
                        thread::yield_now();
                        inside.fetch_sub(1, Ordering::SeqCst);
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
    }

    #[test]
    fn busy_lock_reports_instead_of_waiting_forever() {
        let dir = TempDir::new("lock_busy");
        let path = dir.join("hub.lock");
        let held = FileLock::acquire(&path, LOCK_TIMEOUT).unwrap();
        assert!(FileLock::acquire(&path, Duration::from_millis(80)).is_err());
        drop(held);
        assert!(FileLock::acquire(&path, Duration::from_millis(80)).is_ok());
    }

    #[test]
    fn failed_replace_keeps_the_previous_file_and_leaves_no_temp_files() {
        let dir = TempDir::new("atomic");
        let target = dir.join("hub.json");
        atomic_write(&target, "one").unwrap();
        atomic_write(&target, "two").unwrap();
        assert_eq!(read_text(&target).unwrap().as_deref(), Some("two"));

        // A folder in the way makes the final rename fail.
        let blocked = dir.join("blocked");
        fs::create_dir_all(blocked.join("child")).unwrap();
        assert!(atomic_write(&blocked, "x").is_err());
        assert!(blocked.join("child").is_dir());
        let leftovers = fs::read_dir(dir.path()).unwrap().flatten();
        assert!(leftovers.into_iter().all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));
    }

    #[test]
    fn last_lines_come_back_newest_first_without_reading_a_partial_line() {
        let dir = TempDir::new("tail");
        let log = dir.join("audit.jsonl");
        let lines: Vec<String> = (0..5000).map(|i| format!("{{\"n\":{},\"text\":\"tiếng Việt {}\"}}", i, "x".repeat(40))).collect();
        fs::write(&log, lines.join("\n") + "\n").unwrap();
        let last = read_last_lines(&log, 3);
        assert_eq!(last, vec![lines[4999].clone(), lines[4998].clone(), lines[4997].clone()]);
        assert_eq!(read_last_lines(&log, 10_000).len(), 5000);
        assert!(read_last_lines(&dir.join("missing"), 5).is_empty());
    }
}
