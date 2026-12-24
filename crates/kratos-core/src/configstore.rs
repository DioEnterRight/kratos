//! The one way kratos.toml is changed.
//!
//! Every writer (settings panel, `kratos_settings`, connectors, memory mode,
//! alert switches, the CLI) goes through [`update`]: one lock inside this
//! process and one lock file across processes (HUD, `kratos mcp`, CLI), then
//! read, edit, validate, write to a unique temporary file, flush it to disk
//! and swap it in. The previous good text stays next to it as
//! `kratos.toml.bak`.
//!
//! A file that exists but is blank is damage (a crash or power loss while an
//! older version was writing), never "all defaults": the backup is used.

use crate::KratosConfig;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a save waits for another KRATOS process to finish its own.
const LOCK_WAIT: Duration = Duration::from_secs(5);

static SERIAL: Mutex<()> = Mutex::new(());

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "kratos.toml".into());
    name.push(suffix);
    path.with_file_name(name)
}

/// Where the previous good text of `path` is kept.
pub fn backup_path(path: &Path) -> PathBuf {
    beside(path, ".bak")
}

/// Nothing but white space or NUL bytes: what an interrupted write leaves.
pub fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c == '\0' || c == '\u{FEFF}')
}

fn good_backup(path: &Path) -> Option<String> {
    std::fs::read_to_string(backup_path(path)).ok().filter(|t| !is_blank(t) && KratosConfig::from_toml(t).is_ok())
}

/// The current text of `path`. `None` = there is no file (or a blank one
/// without a backup). A file that cannot be read is an error, so a caller can
/// never mistake it for a missing one and write defaults over it.
pub fn read(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) if is_blank(&text) => {
            let backup = good_backup(path);
            if backup.is_some() {
                tracing::warn!("{} is blank; using {}", path.display(), backup_path(path).display());
            }
            Ok(backup)
        }
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Replace `path` with `bytes` so that a crash at any moment leaves either
/// the old or the new content: unique temporary file, flush, rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let tmp = beside(path, &format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let written = File::create(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot write {}: {e}", tmp.display()));
    }
    let mut tries = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            // a virus scanner or an editor can hold the file for a moment
            Err(e) if e.kind() == ErrorKind::PermissionDenied && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("cannot replace {}: {e}", path.display()));
            }
        }
    }
}

/// Holds the cross-process lock until dropped (the system also releases it
/// when the process ends).
fn lock_file(path: &Path) -> Result<File, String> {
    let lock = beside(path, ".lock");
    if let Some(dir) = lock.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock)
        .map_err(|e| format!("cannot open {}: {e}", lock.display()))?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Err(TryLockError::WouldBlock) => {
                return Err(format!("another KRATOS process is saving {}; try again", path.display()));
            }
            Err(TryLockError::Error(e)) => return Err(format!("cannot lock {}: {e}", lock.display())),
        }
    }
}

/// Edit the configuration at `path`: `edit` gets the current text (`None` =
/// no file yet) and returns the new one. Nothing is written when the edit
/// fails, changes nothing, or gives a text that does not validate. Returns
/// the text now in force. `edit` must not call `update` itself.
pub fn update(path: &Path, edit: impl FnOnce(Option<&str>) -> Result<String, String>) -> Result<String, String> {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let _across = lock_file(path)?;
    let existing = read(path)?;
    let text = edit(existing.as_deref())?;
    if text == existing.as_deref().unwrap_or("") {
        return Ok(text);
    }
    KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    if let Some(old) = existing.filter(|t| KratosConfig::from_toml(t).is_ok()) {
        if let Err(e) = write_atomic(&backup_path(path), old.as_bytes()) {
            tracing::warn!("no backup of the previous settings: {e}");
        }
    }
    write_atomic(path, text.as_bytes())?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("nested").join("kratos.toml");
        (d, p)
    }

    #[test]
    fn an_edit_is_validated_swapped_in_and_backed_up() {
        let (_d, path) = dir();
        update(&path, |old| {
            assert!(old.is_none());
            Ok("# mine\n[memory]\nmode = \"off\"\n".into())
        })
        .unwrap();
        update(&path, |old| Ok(old.unwrap().replace("off", "short_term"))).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("short_term"));
        assert!(std::fs::read_to_string(backup_path(&path)).unwrap().contains("\"off\""));
        let before = std::fs::read(&path).unwrap();
        assert!(update(&path, |_| Ok("[memory]\nmode = 5\n".into())).is_err());
        assert!(update(&path, |_| Err("no".into())).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before, "a refused edit writes nothing");
        let left: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn an_unreadable_file_is_never_replaced() {
        let (_d, path) = dir();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let ansi = b"[identity]\n# Jos\xe9\n".to_vec();
        std::fs::write(&path, &ansi).unwrap();
        assert!(update(&path, |_| Ok("[memory]\nmode = \"off\"\n".into())).unwrap_err().contains("cannot read"));
        assert_eq!(std::fs::read(&path).unwrap(), ansi, "byte-identical");
    }

    #[test]
    fn a_blank_file_is_damage_and_the_backup_is_used() {
        let (_d, path) = dir();
        update(&path, |_| Ok("[memory]\nmode = \"off\"\n".into())).unwrap();
        update(&path, |old| Ok(format!("{}# note\n", old.unwrap()))).unwrap();
        for damage in ["", "\0\0\0\0"] {
            std::fs::write(&path, damage).unwrap();
            assert_eq!(KratosConfig::load(Some(&path)).unwrap().0.memory.mode, "off");
        }
        let text = update(&path, |old| Ok(format!("{}# again\n", old.unwrap()))).unwrap();
        assert!(text.contains("\"off\"") && text.contains("# again"));
    }

    #[test]
    fn parallel_writers_lose_nothing() {
        let (_d, path) = dir();
        std::thread::scope(|s| {
            for i in 0..8 {
                let path = &path;
                s.spawn(move || update(path, |old| Ok(format!("{}# writer {i}\n", old.unwrap_or("")))).unwrap());
            }
        });
        let text = std::fs::read_to_string(&path).unwrap();
        for i in 0..8 {
            assert!(text.contains(&format!("# writer {i}\n")), "{text}");
        }
    }
}
