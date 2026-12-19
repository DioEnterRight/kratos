//! File logging for KRATOS.
//!
//! `tracing` events (and `log` records from wgpu, winit and friends, bridged by
//! `tracing-log`) go to `<data dir>/logs/kratos.log`. The file is rotated by
//! size — 5 MB per generation, three generations kept (`kratos.1.log` is the
//! newest backup) — so a HUD that runs for weeks never fills the disk.
//!
//! Filtering follows the `KRATOS_LOG` environment variable with the usual
//! `tracing` directive syntax (`KRATOS_LOG=debug`,
//! `KRATOS_LOG=info,kratos_actions=trace`). Without it the level is `info`
//! (`debug` with `--verbose`) and the chattiest dependencies are capped at
//! `warn`.
//!
//! Logging never takes the app down: if the log folder cannot be created or
//! the file cannot be opened, events go to stderr only; write errors are
//! swallowed instead of being printed for every event.

use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

/// Name of the live log file inside [`log_dir`].
pub const LOG_FILE_NAME: &str = "kratos.log";
/// Size at which the live log is rotated.
pub const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
/// Rotated generations kept next to the live log.
pub const KEEP_ROTATED: usize = 3;
/// Environment variable holding `tracing` filter directives.
pub const FILTER_ENV: &str = "KRATOS_LOG";

/// Dependencies that log far more than KRATOS itself at `info`.
const QUIET_DEPENDENCIES: &str = "wgpu_core=warn,wgpu_hal=warn,wgpu=warn,naga=warn,winit=warn,calloop=warn,sctk=warn,\
reqwest=warn,hyper=warn,hyper_util=warn,h2=warn,rustls=warn,tungstenite=warn,tokio_tungstenite=warn,cpal=warn,wasmi=warn";

/// Folder holding `kratos.log`, its rotated generations and crash reports:
/// `%APPDATA%\Kratos\logs` on Windows.
pub fn log_dir() -> PathBuf {
    kratos_core::config::user_data_dir().join("logs")
}

/// Path of rotated generation `generation` of `path`:
/// `kratos.log` → `kratos.1.log`, `kratos.2.log`, …
pub fn rotated_path(path: &Path, generation: usize) -> PathBuf {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "kratos".to_string());
    let name = match path.extension() {
        Some(ext) => format!("{stem}.{generation}.{}", ext.to_string_lossy()),
        None => format!("{stem}.{generation}"),
    };
    path.with_file_name(name)
}

/// Rotate `path` when it has reached `max_bytes`: the oldest generation is
/// deleted, every other generation moves up by one and the live file becomes
/// generation 1. A missing file or a file below the limit is left alone.
/// With `keep == 0` the oversized file is simply deleted.
pub fn rotate_if_needed(path: &Path, max_bytes: u64, keep: usize) -> io::Result<()> {
    let len = match std::fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if len < max_bytes.max(1) {
        return Ok(());
    }
    rotate_now(path, keep)
}

/// Shift every generation up by one and turn the live file into generation 1.
fn rotate_now(path: &Path, keep: usize) -> io::Result<()> {
    if keep == 0 {
        return remove_if_exists(path);
    }
    remove_if_exists(&rotated_path(path, keep))?;
    for generation in (1..keep).rev() {
        let from = rotated_path(path, generation);
        if from.exists() {
            std::fs::rename(&from, rotated_path(path, generation + 1))?;
        }
    }
    std::fs::rename(path, rotated_path(path, 1))
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Append-only log file that rotates itself once it grows past its limit.
struct RotatingFile {
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
    file: Option<File>,
    /// Size of the file as this process last knew it.
    written: u64,
}

impl RotatingFile {
    fn open(path: PathBuf, max_bytes: u64, keep: usize) -> io::Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        // A failed rotation (e.g. another process holds a generation) must not
        // stop logging; the live file just keeps growing until the next try.
        let _ = rotate_if_needed(&path, max_bytes, keep);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self { path, max_bytes: max_bytes.max(1), keep, file: Some(file), written })
    }

    fn write_record(&mut self, buf: &[u8]) {
        let incoming = buf.len() as u64;
        if self.written > 0 && self.written + incoming > self.max_bytes {
            self.roll(incoming);
        }
        if let Some(file) = self.file.as_mut() {
            if file.write_all(buf).is_ok() {
                self.written += incoming;
            }
        }
    }

    /// Close, rotate when the next record would push the file on disk past
    /// its limit (another KRATOS process sharing the log may already have
    /// rotated it), and reopen.
    fn roll(&mut self, incoming: u64) {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }
        let on_disk = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if on_disk > 0 && on_disk + incoming > self.max_bytes {
            let _ = rotate_now(&self.path, self.keep);
        }
        self.file = OpenOptions::new().create(true).append(true).open(&self.path).ok();
        self.written = self.file.as_ref().and_then(|f| f.metadata().ok()).map(|m| m.len()).unwrap_or(0);
    }

    fn flush(&mut self) {
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
            let _ = file.sync_data();
        }
    }
}

/// `MakeWriter` handing out handles to the shared rotating file.
#[derive(Clone)]
struct FileWriter(Arc<Mutex<RotatingFile>>);

/// One formatted event is written with a single `write` call, so records of
/// concurrent threads never interleave.
struct FileHandle(Arc<Mutex<RotatingFile>>);

impl Write for FileHandle {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Ok(mut file) = self.0.lock() {
            file.write_record(buf);
        }
        // Report success even when the disk refused the bytes: a failing log
        // must never surface as an error per event.
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Ok(mut file) = self.0.lock() {
            file.flush();
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for FileWriter {
    type Writer = FileHandle;

    fn make_writer(&'a self) -> Self::Writer {
        FileHandle(self.0.clone())
    }
}

/// Keeps the log file alive for the process and flushes it when dropped.
/// Hold it in `main` for the lifetime of the app.
#[must_use = "dropping the guard flushes and stops tracking the log file"]
pub struct LogGuard {
    file: Option<Arc<Mutex<RotatingFile>>>,
}

impl LogGuard {
    /// Flush the file to disk now.
    pub fn flush(&self) {
        if let Some(file) = &self.file {
            if let Ok(mut file) = file.lock() {
                file.flush();
            }
        }
    }

    /// The live log file, when file logging is active.
    #[cfg(test)]
    fn file_path(&self) -> Option<PathBuf> {
        self.file.as_ref().and_then(|f| f.lock().ok().map(|f| f.path.clone()))
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        self.flush();
    }
}

/// Filter directives for a run: `KRATOS_LOG` verbatim when set, otherwise
/// `info`/`debug` with noisy dependencies capped at `warn`.
pub fn filter_directives(verbose: bool, env_value: Option<&str>) -> String {
    match env_value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(custom) => custom.to_string(),
        None => default_directives(verbose),
    }
}

fn default_directives(verbose: bool) -> String {
    format!("{},{QUIET_DEPENDENCIES}", if verbose { "debug" } else { "info" })
}

/// Parse directives, falling back to the defaults when the user's
/// `KRATOS_LOG` value is malformed. The second value is the rejected text.
fn build_filter(verbose: bool, env_value: Option<&str>) -> (EnvFilter, Option<String>) {
    let directives = filter_directives(verbose, env_value);
    match EnvFilter::try_new(&directives) {
        Ok(filter) => (filter, None),
        Err(_) => (EnvFilter::new(default_directives(verbose)), Some(directives)),
    }
}

/// Compose the subscriber: filter, optional file layer, optional stderr layer.
fn subscriber(filter: EnvFilter, file: Option<FileWriter>, mirror_to_stderr: bool) -> impl tracing::Subscriber + Send + Sync + 'static {
    let file_layer =
        file.map(|writer| tracing_subscriber::fmt::layer().with_ansi(false).with_target(true).with_thread_names(true).with_writer(writer));
    let stderr_layer = mirror_to_stderr
        .then(|| tracing_subscriber::fmt::layer().with_ansi(io::stderr().is_terminal()).with_target(false).with_writer(io::stderr));
    tracing_subscriber::registry().with(filter).with(file_layer).with(stderr_layer)
}

/// Install process-wide logging. Never fails: without a writable log folder
/// events go to stderr only, and a second call (or a subscriber installed by
/// someone else) leaves the existing one in place.
pub fn init(verbose: bool, mirror_to_stderr: bool) -> LogGuard {
    init_in(&log_dir(), verbose, mirror_to_stderr)
}

fn init_in(dir: &Path, verbose: bool, mirror_to_stderr: bool) -> LogGuard {
    let path = dir.join(LOG_FILE_NAME);
    let (file, open_error) = match RotatingFile::open(path.clone(), MAX_LOG_BYTES, KEEP_ROTATED) {
        Ok(file) => (Some(Arc::new(Mutex::new(file))), None),
        Err(err) => (None, Some(err)),
    };
    let env_value = std::env::var(FILTER_ENV).ok();
    let (filter, rejected) = build_filter(verbose, env_value.as_deref());
    // Without a file, stderr is the only place events can go.
    let mirror = mirror_to_stderr || file.is_none();
    let installed = subscriber(filter, file.clone().map(FileWriter), mirror).try_init().is_ok();
    if installed {
        tracing::info!(
            version = env!("CARGO_PKG_VERSION"),
            target = crate::platform::target_label(),
            pid = std::process::id(),
            "──── KRATOS session started ────"
        );
        if let Some(bad) = rejected {
            tracing::warn!("{FILTER_ENV}=`{bad}` is not a valid filter; using the default levels");
        }
        if let Some(err) = open_error {
            tracing::warn!("file logging is off: cannot open {}: {err}", path.display());
        }
    }
    LogGuard { file }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_bytes(path: &Path, n: usize) {
        std::fs::write(path, vec![b'x'; n]).unwrap();
    }

    #[test]
    fn rotated_paths_keep_the_extension() {
        let p = Path::new("/tmp/logs/kratos.log");
        assert_eq!(rotated_path(p, 1), Path::new("/tmp/logs/kratos.1.log"));
        assert_eq!(rotated_path(p, 3), Path::new("/tmp/logs/kratos.3.log"));
        assert_eq!(rotated_path(Path::new("/tmp/logs/plain"), 2), Path::new("/tmp/logs/plain.2"));
    }

    #[test]
    fn rotation_only_happens_at_the_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("kratos.log");
        rotate_if_needed(&log, 10, 3).unwrap(); // missing file: nothing to do
        write_bytes(&log, 9);
        rotate_if_needed(&log, 10, 3).unwrap();
        assert!(log.exists());
        assert!(!rotated_path(&log, 1).exists());
        write_bytes(&log, 10);
        rotate_if_needed(&log, 10, 3).unwrap();
        assert!(!log.exists());
        assert_eq!(std::fs::metadata(rotated_path(&log, 1)).unwrap().len(), 10);
    }

    #[test]
    fn generations_shift_and_the_oldest_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("kratos.log");
        // Five rotations of files tagged with their round number.
        for round in 1..=5u8 {
            std::fs::write(&log, vec![round; 16]).unwrap();
            rotate_if_needed(&log, 16, 3).unwrap();
        }
        let tag = |g: usize| std::fs::read(rotated_path(&log, g)).unwrap()[0];
        assert_eq!(tag(1), 5, "generation 1 is the newest backup");
        assert_eq!(tag(2), 4);
        assert_eq!(tag(3), 3);
        assert!(!rotated_path(&log, 4).exists(), "only three generations are kept");
        let count = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(count, 3);
    }

    #[test]
    fn keep_zero_deletes_the_oversized_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("kratos.log");
        write_bytes(&log, 32);
        rotate_if_needed(&log, 16, 0).unwrap();
        assert!(!log.exists());
        assert!(!rotated_path(&log, 1).exists());
    }

    #[test]
    fn rotating_writer_rolls_over_while_writing() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("kratos.log");
        let mut file = RotatingFile::open(log.clone(), 100, 2).unwrap();
        let record = [b'a'; 30];
        for _ in 0..10 {
            file.write_record(&record);
        }
        file.flush();
        // Ten 30-byte records, 100-byte limit, two generations: records 1-3,
        // 4-6 and 7-9 each fill a file (90 bytes, never split, never past the
        // limit); the oldest file was dropped, generations 2 and 1 hold 4-6
        // and 7-9, and record 10 starts the live file.
        let size = |p: &Path| std::fs::metadata(p).unwrap().len();
        assert_eq!(size(&log), 30, "the 10th record starts a fresh file");
        assert_eq!(size(&rotated_path(&log, 1)), 90);
        assert_eq!(size(&rotated_path(&log, 2)), 90);
        assert!(!rotated_path(&log, 3).exists(), "only two generations are kept");
    }

    #[test]
    fn opening_an_oversized_log_rotates_it_first() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("kratos.log");
        write_bytes(&log, 200);
        let file = RotatingFile::open(log.clone(), 100, 3).unwrap();
        assert_eq!(file.written, 0);
        assert_eq!(std::fs::metadata(rotated_path(&log, 1)).unwrap().len(), 200);
    }

    #[test]
    fn filter_prefers_kratos_log_and_falls_back_when_invalid() {
        assert_eq!(filter_directives(false, Some("kratos_actions=trace")), "kratos_actions=trace");
        assert!(filter_directives(false, None).starts_with("info,"));
        assert!(filter_directives(true, Some("   ")).starts_with("debug,"));
        assert!(filter_directives(false, None).contains("wgpu_core=warn"));
        let (_, rejected) = build_filter(false, Some("info,===[nonsense"));
        assert_eq!(rejected.as_deref(), Some("info,===[nonsense"));
        let (_, rejected) = build_filter(false, Some("debug"));
        assert!(rejected.is_none());
    }

    #[test]
    fn events_reach_the_file_through_the_subscriber() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join(LOG_FILE_NAME);
        let shared = Arc::new(Mutex::new(RotatingFile::open(log.clone(), MAX_LOG_BYTES, KEEP_ROTATED).unwrap()));
        let (filter, _) = build_filter(false, Some("info"));
        let sub = subscriber(filter, Some(FileWriter(shared.clone())), false);
        tracing::subscriber::with_default(sub, || {
            tracing::info!(capability = "system_monitor", "reactor online");
            tracing::debug!("filtered out at info");
        });
        let guard = LogGuard { file: Some(shared) };
        guard.flush();
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("reactor online"), "{text}");
        assert!(text.contains("capability=\"system_monitor\""), "{text}");
        assert!(!text.contains("filtered out"), "{text}");
        assert!(!text.contains('\u{1b}'), "file output must not contain ANSI colours: {text:?}");
        assert_eq!(guard.file_path(), Some(log));
    }

    #[test]
    fn init_never_panics_without_a_writable_folder() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-folder");
        std::fs::write(&blocker, b"file in the way").unwrap();
        // The log folder would have to live inside a regular file: file
        // logging is off, stderr takes over, nothing panics.
        let guard = init_in(&blocker.join("logs"), false, false);
        assert!(guard.file_path().is_none());
    }
}
