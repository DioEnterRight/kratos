use crate::host::{truncate, PlatformHooks};
use kratos_core::{KratosError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const SKIP_DIRS: &[&str] = &["node_modules", ".git", "target", "dist", "build", ".next", ".venv", "__pycache__", "AppData"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalMove {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UndoJournal {
    pub moves: Vec<JournalMove>,
    pub created_at: u64,
}

pub fn list_dir(path: &Path, limit: usize) -> Result<serde_json::Value> {
    let meta = fs::metadata(path).map_err(|e| KratosError::Denied(format!("cannot open {}: {e}", path.display())))?;
    if !meta.is_dir() {
        return Err(KratosError::Denied(format!("{} is not a directory", path.display())));
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(path).map_err(|e| KratosError::Denied(format!("cannot read {}: {e}", path.display())))?.flatten().take(limit)
    {
        let m = entry.metadata().ok();
        entries.push(serde_json::json!({
            "name": entry.file_name().to_string_lossy(),
            "path": entry.path().to_string_lossy(),
            "directory": m.as_ref().is_some_and(|m| m.is_dir()),
            "size": m.as_ref().map(|m| m.len()).unwrap_or(0),
            "modified": m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()),
        }));
    }
    Ok(serde_json::json!({"path": path.to_string_lossy(), "entries": entries, "truncated": entries.len() >= limit}))
}

pub fn find_files(root: &Path, query: &str, limit: usize) -> Result<Vec<String>> {
    if !root.is_dir() {
        return Err(KratosError::Denied(format!("search root does not exist: {}", root.display())));
    }
    let needle = query.trim().to_lowercase();
    let max_depth = 7usize;
    let mut queue = VecDeque::from([(root.to_path_buf(), 0usize)]);
    let mut out = Vec::new();
    let mut visited = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(read) = fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            visited += 1;
            if visited > 60_000 || out.len() >= limit {
                return Ok(out);
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir {
                if depth < max_depth && !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                    queue.push_back((path, depth + 1));
                }
            } else if needle.is_empty() || name.to_lowercase().contains(&needle) {
                out.push(path.to_string_lossy().to_string());
            }
        }
    }
    Ok(out)
}

/// Why `path` must never be organised, trashed, moved or overwritten by an
/// automated request: operating-system folders, program folders, drive roots
/// and the home folder itself. User folders below home are fair game.
pub fn protected_path_reason(path: &Path) -> Option<String> {
    let resolved = lexical_normalize(path);
    let path = resolved.as_path();
    let shown = path.display().to_string();
    let normalized = shown.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
    if normalized.is_empty() || path.parent().is_none() || (normalized.len() == 2 && normalized.ends_with(':')) {
        return Some(format!("{shown} is a drive or filesystem root"));
    }
    let home = crate::host::home_dir();
    let home_norm = home.display().to_string().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
    if !home_norm.is_empty() && normalized == home_norm {
        return Some(format!("{shown} is your home folder itself; name a folder inside it"));
    }
    // The temp folder is scratch space: files inside it are always fair game.
    let temp = std::env::temp_dir().display().to_string().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
    if !temp.is_empty() && normalized.starts_with(&format!("{temp}\\")) {
        return None;
    }
    let mut roots: Vec<String> = Vec::new();
    for var in ["SystemRoot", "windir", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData"] {
        if let Some(v) = std::env::var_os(var) {
            roots.push(v.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase());
        }
    }
    if !home_norm.is_empty() {
        roots.push(format!("{home_norm}\\appdata"));
    }
    if cfg!(unix) {
        for sys in ["/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/proc", "/sbin", "/sys", "/usr", "/var", "/opt", "/snap"] {
            roots.push(sys.replace('/', "\\"));
        }
    }
    for root in roots.iter().filter(|r| !r.is_empty()) {
        if normalized == *root || normalized.starts_with(&format!("{root}\\")) {
            return Some(format!("{shown} is inside a protected system or program location"));
        }
    }
    None
}

/// Resolve `.` and `..` without touching the filesystem, so
/// `Temp\..\..\Roaming` cannot pass a prefix check meant for `Temp`.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Rename, falling back to copy-and-delete when source and destination are on
/// different volumes. Never overwrites `to`.
pub fn move_path(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        return Err(KratosError::Denied(format!("{} already exists; I never overwrite", to.display())));
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            let meta = fs::symlink_metadata(from).map_err(|e| KratosError::Denied(format!("cannot read {}: {e}", from.display())))?;
            if meta.is_dir() {
                copy_recursive(from, to, 50_000, 64 * 1024 * 1024 * 1024)?;
                fs::remove_dir_all(from)
                    .map_err(|e| KratosError::Backend(format!("copied to {} but could not remove the original: {e}", to.display())))?;
                Ok(())
            } else if meta.is_file() {
                fs::copy(from, to)
                    .map_err(|e| KratosError::Backend(format!("cannot move {} ({rename_err}; copy failed: {e})", from.display())))?;
                fs::remove_file(from)
                    .map_err(|e| KratosError::Backend(format!("copied to {} but could not remove the original: {e}", to.display())))?;
                Ok(())
            } else {
                Err(KratosError::Backend(format!("cannot move {}: {rename_err}", from.display())))
            }
        }
    }
}

/// Copy a file or a whole folder tree without overwriting anything. Symbolic
/// links are skipped, and the copy stops at `max_files` / `max_bytes`.
pub fn copy_recursive(from: &Path, to: &Path, max_files: usize, max_bytes: u64) -> Result<u64> {
    if to.exists() {
        return Err(KratosError::Denied(format!("{} already exists; I never overwrite", to.display())));
    }
    let meta = fs::symlink_metadata(from).map_err(|e| KratosError::Denied(format!("cannot read {}: {e}", from.display())))?;
    if meta.is_file() {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        return Ok(fs::copy(from, to)?);
    }
    if !meta.is_dir() {
        return Err(KratosError::Denied(format!("{} is not a regular file or folder", from.display())));
    }
    if to.starts_with(from) {
        return Err(KratosError::Denied("cannot copy a folder into itself".into()));
    }
    let (mut files, mut bytes) = (0usize, 0u64);
    let mut stack = vec![(from.to_path_buf(), to.to_path_buf())];
    while let Some((src, dst)) = stack.pop() {
        fs::create_dir_all(&dst)?;
        for entry in fs::read_dir(&src)?.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            let target = dst.join(entry.file_name());
            if ft.is_dir() {
                stack.push((entry.path(), target));
            } else if ft.is_file() {
                files += 1;
                bytes += fs::copy(entry.path(), &target)?;
                if files > max_files || bytes > max_bytes {
                    return Err(KratosError::Denied(format!(
                        "copy stopped after {files} files ({} MB): the folder is larger than the safety limit",
                        bytes / 1_048_576
                    )));
                }
            }
        }
    }
    Ok(bytes)
}

/// Files the organiser leaves alone: shell metadata and launch shortcuts.
fn organizer_skips(name: &str, path: &Path) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with('.') || matches!(lower.as_str(), "desktop.ini" | "thumbs.db" | "ehthumbs.db") || lower.starts_with("~$") {
        return true;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "lnk" | "url" | "appref-ms" | "tmp" | "crdownload" | "part" | "partial") {
        return true;
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM
        if fs::metadata(path).map(|m| m.file_attributes() & 0x6 != 0).unwrap_or(false) {
            return true;
        }
    }
    false
}

fn category(ext: &str) -> &'static str {
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" | "tif" | "tiff" | "heic" => "Images",
        "pdf" | "doc" | "docx" | "txt" | "md" | "rtf" | "odt" | "xls" | "xlsx" | "csv" | "ppt" | "pptx" => "Documents",
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "iso" => "Archives",
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" => "Audio",
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "m4v" => "Video",
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "cpp" | "h" | "cs" | "java" | "go" | "html" | "css" | "json" | "toml"
        | "yaml" | "yml" | "sh" | "ps1" | "sql" => "Code",
        "exe" | "msi" | "appx" | "msix" | "dmg" | "deb" | "rpm" => "Installers",
        _ => "Other",
    }
}

/// Move loose files in `dir` into category folders. Nothing is overwritten and
/// every move is written to `journal` first so `undo_organize` can reverse it.
/// `dry_run` only reports what would move.
pub fn organize(dir: &Path, journal: &Path, dry_run: bool, max_files: usize) -> Result<serde_json::Value> {
    if !dir.is_dir() {
        return Err(KratosError::Denied(format!("organize target is not a directory: {}", dir.display())));
    }
    let mut planned = Vec::<JournalMove>::new();
    for entry in fs::read_dir(dir).map_err(|e| KratosError::Denied(format!("cannot read {}: {e}", dir.display())))?.flatten() {
        if planned.len() >= max_files {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_file() || organizer_skips(&name, &entry.path()) {
            continue;
        }
        let ext = entry.path().extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let folder = category(&ext);
        let mut dest = dir.join(folder).join(&name);
        let mut n = 2;
        while dest.exists() {
            let stem = Path::new(&name).file_stem().and_then(|s| s.to_str()).unwrap_or(&name);
            let suffix = Path::new(&name).extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
            dest = dir.join(folder).join(format!("{stem} ({n}){suffix}"));
            n += 1;
            if n > 999 {
                break;
            }
        }
        planned.push(JournalMove { from: entry.path().to_string_lossy().to_string(), to: dest.to_string_lossy().to_string() });
    }

    if dry_run {
        return Ok(serde_json::json!({"dry_run": true, "moves": planned, "count": planned.len()}));
    }

    if let Some(parent) = journal.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut moved = Vec::new();
    for m in planned {
        let from = PathBuf::from(&m.from);
        let to = PathBuf::from(&m.to);
        if to.exists() {
            continue;
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::rename(&from, &to).is_ok() {
            moved.push(m);
        }
    }
    let record = UndoJournal { moves: moved.clone(), created_at: now_secs() };
    fs::write(journal, serde_json::to_vec_pretty(&record)?)?;
    Ok(serde_json::json!({"dry_run": false, "moves": moved, "count": moved.len(), "journal": journal.to_string_lossy()}))
}

/// The moves the organise file records (`(from, to)`); empty without one.
pub(crate) fn organize_moves(journal: &Path) -> Vec<(PathBuf, PathBuf)> {
    let record: Option<UndoJournal> = fs::read(journal).ok().and_then(|b| serde_json::from_slice(&b).ok());
    record.map(|r| r.moves.iter().map(|m| (PathBuf::from(&m.from), PathBuf::from(&m.to))).collect()).unwrap_or_default()
}

pub fn undo_organize(journal: &Path) -> Result<serde_json::Value> {
    if !journal.is_file() {
        return Ok(serde_json::json!({"restored": 0, "message": "No organize journal to undo."}));
    }
    let record: UndoJournal =
        serde_json::from_slice(&fs::read(journal)?).map_err(|e| KratosError::Other(format!("bad organize journal: {e}")))?;
    let mut restored = 0usize;
    let mut skipped = Vec::new();
    for m in record.moves.iter().rev() {
        let from = PathBuf::from(&m.from);
        let to = PathBuf::from(&m.to);
        if to.exists() && !from.exists() && fs::rename(&to, &from).is_ok() {
            restored += 1;
        } else {
            skipped.push(m.to.clone());
        }
    }
    if skipped.is_empty() {
        let _ = fs::remove_file(journal);
    } else {
        let remaining =
            UndoJournal { moves: record.moves.into_iter().filter(|m| skipped.contains(&m.to)).collect(), created_at: now_secs() };
        fs::write(journal, serde_json::to_vec_pretty(&remaining)?)?;
    }
    Ok(serde_json::json!({"restored": restored, "skipped": skipped}))
}

/// Recoverable delete: moves a file or empty directory into Kratos's own trash
/// folder and appends a manifest line. Permanent deletion is never done here.
pub fn move_to_trash(path: &Path, trash_root: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path).map_err(|e| KratosError::Denied(format!("cannot inspect {}: {e}", path.display())))?;
    if meta.is_dir() && fs::read_dir(path).map(|mut d| d.next().is_some()).unwrap_or(false) {
        return Err(KratosError::Denied("refusing to trash a non-empty directory; list its contents explicitly".into()));
    }
    fs::create_dir_all(trash_root)?;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "item".into());
    let stamp = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let dest = trash_root.join(format!("{stamp}-{name}"));
    move_path(path, &dest)?;
    let manifest = trash_root.join("manifest.jsonl");
    let mut f = fs::OpenOptions::new().create(true).append(true).open(&manifest)?;
    writeln!(f, "{}", serde_json::json!({"from": path.to_string_lossy(), "to": dest.to_string_lossy(), "at": now_secs()}))?;
    Ok(format!("Moved {} to Kratos trash ({})", path.display(), dest.display()))
}

pub fn restore_from_trash(dest_name: &str, trash_root: &Path) -> Result<String> {
    let manifest = trash_root.join("manifest.jsonl");
    let text = fs::read_to_string(&manifest).map_err(|e| KratosError::Denied(format!("trash manifest unavailable: {e}")))?;
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let to = v["to"].as_str().unwrap_or("");
        if Path::new(to).file_name().and_then(|n| n.to_str()) == Some(dest_name) {
            let from = v["from"].as_str().unwrap_or("");
            if from.is_empty() || !Path::new(to).exists() {
                continue;
            }
            if Path::new(from).exists() {
                return Err(KratosError::Denied(format!("original path already exists: {from}")));
            }
            if let Some(parent) = Path::new(from).parent() {
                fs::create_dir_all(parent)?;
            }
            move_path(Path::new(to), Path::new(from))?;
            return Ok(format!("Restored {from}"));
        }
    }
    Err(KratosError::Denied("matching trash entry not found".into()))
}

pub fn trash_list(trash_root: &Path, limit: usize) -> Vec<serde_json::Value> {
    let Ok(text) = fs::read_to_string(trash_root.join("manifest.jsonl")) else { return Vec::new() };
    text.lines()
        .rev()
        .take(limit)
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["to"].as_str().is_some_and(|p| Path::new(p).exists()))
        .collect()
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = File::open(path).map_err(|e| KratosError::Denied(format!("cannot read {}: {e}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn text_preview(path: &Path, max_bytes: usize) -> Result<serde_json::Value> {
    let meta = fs::metadata(path).map_err(|e| KratosError::Denied(format!("cannot inspect {}: {e}", path.display())))?;
    if meta.is_dir() {
        return Err(KratosError::Denied("path is a directory".into()));
    }
    let f = File::open(path)?;
    let mut buf = Vec::new();
    f.take(max_bytes as u64).read_to_end(&mut buf)?;
    let sample = &buf[..buf.len().min(4096)];
    // A cut in the middle of a multi-byte character is still text.
    let utf8 = match std::str::from_utf8(&buf) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    };
    let texty = !sample.contains(&0) && utf8;
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "size_bytes": meta.len(),
        "text": texty.then(|| truncate(&String::from_utf8_lossy(&buf), max_bytes)),
        "binary": !texty,
    }))
}

pub fn find_duplicates(root: &Path, min_bytes: u64, max_files: usize) -> Result<serde_json::Value> {
    if !root.is_dir() {
        return Err(KratosError::Denied(format!("duplicate scan root does not exist: {}", root.display())));
    }
    let mut by_size = BTreeMap::<u64, Vec<PathBuf>>::new();
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0usize;
    let mut truncated = false;
    'walk: while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            seen += 1;
            if seen > max_files {
                truncated = true;
                break 'walk;
            }
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push(path);
                }
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    if meta.len() >= min_bytes.max(1) {
                        by_size.entry(meta.len()).or_default().push(path);
                    }
                }
            }
        }
    }
    let mut groups = Vec::new();
    for (size, files) in by_size.into_iter().filter(|(_, v)| v.len() > 1) {
        // Cheap prefilter (first and last 64 KB) before hashing whole files.
        let mut by_quick: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for path in files {
            if let Ok(q) = quick_hash(&path, size) {
                by_quick.entry(q).or_default().push(path);
            }
        }
        for candidates in by_quick.into_values().filter(|v| v.len() > 1) {
            let mut by_hash: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for path in candidates {
                if let Ok(h) = sha256_file(&path) {
                    by_hash.entry(h).or_default().push(path.to_string_lossy().to_string());
                }
            }
            for (hash, paths) in by_hash.into_iter().filter(|(_, v)| v.len() > 1) {
                let wasted = size * (paths.len() as u64 - 1);
                groups.push(serde_json::json!({"size_bytes": size, "wasted_bytes": wasted, "sha256": hash, "paths": paths}));
            }
        }
    }
    groups.sort_by(|a, b| b["wasted_bytes"].as_u64().cmp(&a["wasted_bytes"].as_u64()));
    groups.truncate(200);
    Ok(serde_json::json!({"groups": groups, "group_count": groups.len(), "files_scanned": seen.min(max_files), "truncated": truncated}))
}

fn quick_hash(path: &Path, size: u64) -> Result<String> {
    use std::io::{Seek, SeekFrom};
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let n = f.read(&mut buf)?;
    hasher.update(&buf[..n]);
    if size > 128 * 1024 {
        f.seek(SeekFrom::End(-(64 * 1024)))?;
        let n = f.read(&mut buf)?;
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn image_info(path: &Path) -> Result<serde_json::Value> {
    let meta = fs::symlink_metadata(path).map_err(|e| KratosError::Denied(format!("cannot inspect {}: {e}", path.display())))?;
    if meta.len() > 64 * 1024 * 1024 {
        return Err(KratosError::Denied("image exceeds 64 MB safety limit".into()));
    }
    let img = image::open(path).map_err(|e| KratosError::Denied(format!("unsupported image: {e}")))?;
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "width": img.width(),
        "height": img.height(),
        "color": format!("{:?}", img.color()),
        "size_bytes": meta.len(),
        "sha256": sha256_file(path)?,
    }))
}

pub fn resize_image(path: &Path, out: &Path, max_edge: u32) -> Result<serde_json::Value> {
    if !(16..=8192).contains(&max_edge) {
        return Err(KratosError::Denied("max_edge must be 16..=8192".into()));
    }
    let img = image::open(path).map_err(|e| KratosError::Denied(format!("unsupported image: {e}")))?;
    let resized = img.thumbnail(max_edge, max_edge);
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }
    resized.save(out).map_err(|e| KratosError::Other(format!("could not save resized image: {e}")))?;
    Ok(serde_json::json!({"output": out.to_string_lossy(), "width": resized.width(), "height": resized.height()}))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn desktop_path(hooks: &dyn PlatformHooks) -> PathBuf {
    hooks
        .system_control("desktop_dir", &serde_json::Value::Null)
        .ok()
        .and_then(|v| v.as_str().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn organize_is_reversible_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let desk = dir.path().join("Desktop");
        fs::create_dir_all(&desk).unwrap();
        fs::write(desk.join("photo.png"), b"img").unwrap();
        fs::write(desk.join("notes.md"), b"doc").unwrap();
        fs::create_dir_all(desk.join("Images")).unwrap();
        fs::write(desk.join("Images/photo.png"), b"existing").unwrap();
        let journal = dir.path().join("journal.json");
        let dry = organize(&desk, &journal, true, 100).unwrap();
        assert_eq!(dry["count"], 2);
        assert!(!journal.exists());
        let done = organize(&desk, &journal, false, 100).unwrap();
        assert_eq!(done["count"], 2);
        assert!(desk.join("Images/photo (2).png").exists());
        assert!(desk.join("Documents/notes.md").exists());
        assert_eq!(&fs::read(desk.join("Images/photo.png")).unwrap(), b"existing");
        let undo = undo_organize(&journal).unwrap();
        assert_eq!(undo["restored"], 2);
        assert!(desk.join("photo.png").exists());
        assert!(desk.join("notes.md").exists());
        assert!(!journal.exists());
    }

    #[test]
    fn trash_moves_and_restores() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("old.txt");
        fs::write(&file, "keep me").unwrap();
        let trash = dir.path().join(".trash");
        let msg = move_to_trash(&file, &trash).unwrap();
        assert!(!file.exists());
        assert!(msg.contains("trash"));
        assert_eq!(trash_list(&trash, 5).len(), 1);
        let name = Path::new(trash_list(&trash, 1)[0]["to"].as_str().unwrap()).file_name().unwrap().to_str().unwrap().to_string();
        restore_from_trash(&name, &trash).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "keep me");
    }

    #[test]
    fn duplicate_finder_groups_identical_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.bin"), b"same-bytes").unwrap();
        fs::write(dir.path().join("b.bin"), b"same-bytes").unwrap();
        fs::write(dir.path().join("c.bin"), b"other-bytes").unwrap();
        let out = find_duplicates(dir.path(), 4, 1000).unwrap();
        assert_eq!(out["group_count"], 1);
        assert_eq!(out["groups"][0]["paths"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn search_skips_heavy_directories() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::create_dir_all(dir.path().join("node_modules")).unwrap();
        fs::write(dir.path().join("src/engine.rs"), "").unwrap();
        fs::write(dir.path().join("node_modules/engine.rs"), "").unwrap();
        let hits = find_files(dir.path(), "engine", 20).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("src"));
    }
}
