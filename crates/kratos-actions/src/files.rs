use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use kratos_core::{KratosError, Result, SafetyMode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Folders a search does not enter (build output, caches, application data).
pub const SKIP_DIRS: &[&str] = &["node_modules", ".git", "target", "dist", "build", ".next", ".venv", "__pycache__", "AppData"];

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

// ---------------------------------------------------------------------------
// Where a path really is
// ---------------------------------------------------------------------------

/// Whether `path` is written as a network location (`\\server\share`, WebDAV
/// included). Purely textual: it never touches the server, because merely
/// looking at a UNC path makes Windows sign in to it.
pub fn is_network(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    text.starts_with("\\\\") && !text.starts_with("\\\\?\\") && !text.starts_with("\\\\.\\")
}

#[cfg(windows)]
fn check_share(server: &str, share: &str, shown: &str) -> Result<()> {
    let host = server.split('@').next().unwrap_or(server).trim_matches(['[', ']']).to_ascii_lowercase();
    let this_pc = std::env::var("COMPUTERNAME").unwrap_or_default().to_ascii_lowercase();
    let own_name = !this_pc.is_empty() && (host == this_pc || host.starts_with(&format!("{this_pc}.")));
    if own_name || host == "localhost" || host.starts_with("127.") || matches!(host.as_str(), "::1" | "0.0.0.0" | "0--1.ipv6-literal.net") {
        return Err(KratosError::Denied(format!("{shown} is this PC seen through the network; name the folder on its drive instead")));
    }
    if share.ends_with('$') {
        return Err(KratosError::Denied(format!("{shown} is an administrative share; I don't work through those")));
    }
    Ok(())
}

/// The path Windows would open for this text, without touching the disk:
/// `/` and `..` resolved, trailing dots and spaces dropped (Windows ignores
/// them). Spellings that reach something else than a file or folder by its
/// plain name (device paths, streams, drive-relative paths) are refused.
#[cfg(windows)]
fn plain_path(path: &Path) -> Result<PathBuf> {
    let shown = path.display().to_string();
    let deny = |why: &str| KratosError::Denied(format!("{shown} {why}"));
    let text = path.to_str().ok_or_else(|| deny("is not readable text"))?.replace('/', "\\");
    if text.starts_with("\\\\?") || text.starts_with("\\\\.") || text.starts_with("\\??") {
        return Err(deny("is a device path; write it as C:\\folder\\file"));
    }
    let (root, rest) = if let Some(unc) = text.strip_prefix("\\\\") {
        let mut parts = unc.splitn(3, '\\');
        let (server, share) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        if server.is_empty() || share.is_empty() {
            return Err(deny("does not name a shared folder"));
        }
        check_share(server, share, &shown)?;
        (format!("\\\\{server}\\{share}\\"), parts.next().unwrap_or("").to_string())
    } else {
        let b = text.as_bytes();
        if !(b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
            return Err(deny("is not a full path"));
        }
        if b.len() > 2 && b[2] != b'\\' {
            return Err(deny("depends on the current folder of that drive; write the full path"));
        }
        (format!("{}:\\", text[..1].to_ascii_uppercase()), text[2..].to_string())
    };
    let mut names: Vec<&str> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => continue,
            ".." => {
                names.pop();
                continue;
            }
            _ => {}
        }
        let name = part.trim_end_matches(['.', ' ']);
        if name.is_empty() || name.chars().any(|c| c < ' ' || matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
            return Err(deny("is not a valid Windows path"));
        }
        if name.contains(':') {
            return Err(deny("points at a hidden stream inside a file"));
        }
        let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| c.is_numeric()));
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT") {
            return Err(deny("is a reserved device name"));
        }
        names.push(name);
    }
    Ok(PathBuf::from(format!("{root}{}", names.join("\\"))))
}

#[cfg(not(windows))]
fn plain_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(KratosError::Denied(format!("{} is not a full path", path.display())));
    }
    Ok(lexical_normalize(path))
}

/// `\\?\C:\x` → `C:\x`, `\\?\UNC\server\share` → `\\server\share`.
fn without_verbatim(path: PathBuf) -> PathBuf {
    let Some(rest) = path.to_str().and_then(|t| t.strip_prefix("\\\\?\\")) else { return path };
    if let Some(unc) = rest.strip_prefix("UNC\\") {
        PathBuf::from(format!("\\\\{unc}"))
    } else if rest.as_bytes().get(1) == Some(&b':') {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// Where `path` really is: links, junctions, short 8.3 names, mapped and
/// substituted drives resolved by Windows itself (the final path of the opened
/// folder), with the true upper and lower case. Parts that do not exist yet
/// are appended to the nearest folder that does. Every guard and every
/// operation must use this path, never the text a caller sent.
pub fn real_path(path: &Path) -> Result<PathBuf> {
    let plain = plain_path(path)?;
    let mut at = plain.clone();
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(&at) {
            Ok(real) => {
                let mut real = without_verbatim(real);
                #[cfg(windows)]
                {
                    let text = real.to_string_lossy().to_string();
                    if let Some(unc) = text.strip_prefix("\\\\").filter(|_| is_network(&real)) {
                        let mut parts = unc.split('\\');
                        check_share(parts.next().unwrap_or(""), parts.next().unwrap_or(""), &text)?;
                    }
                }
                real.extend(missing.iter().rev());
                return Ok(real);
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                if fs::symlink_metadata(&at).is_ok() {
                    return Err(KratosError::Denied(format!("{} is a link to something that is not there", at.display())));
                }
                match at.file_name().map(|n| n.to_os_string()) {
                    Some(name) => missing.push(name),
                    None => return Err(KratosError::Denied(format!("{} is not available", at.display()))),
                }
                at.pop();
            }
            // Some virtual drives cannot tell final paths (ERROR_INVALID_FUNCTION); they hold no links either.
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(1) => return Ok(plain),
            Err(e) => return Err(KratosError::Denied(format!("cannot tell where {} really is: {e}", plain.display()))),
        }
    }
}

/// The cleaned-up text of a path, checked but not looked up on disk or
/// network: for showing a network path before the owner agreed to go there.
pub fn spelled_out(path: &Path) -> Result<PathBuf> {
    plain_path(path)
}

/// Whether following `asked` ended on another computer although it does not
/// say so: a link to a share. A drive letter the owner mapped is their own.
pub fn leaves_this_pc(asked: &Path, real: &Path) -> bool {
    if !is_network(real) || is_network(asked) {
        return is_network(real);
    }
    let drive = asked.ancestors().last().unwrap_or(asked);
    !real_path(drive).is_ok_and(|d| is_network(&d))
}

/// [`real_path`] of the entry itself: a link stays the link, so moving or
/// trashing one never touches what it points to.
pub fn real_entry(path: &Path) -> Result<PathBuf> {
    let plain = plain_path(path)?;
    let link = fs::symlink_metadata(&plain).is_ok_and(|m| m.file_type().is_symlink());
    match (link, plain.parent(), plain.file_name()) {
        (true, Some(parent), Some(name)) => Ok(real_path(parent)?.join(name)),
        _ => real_path(&plain),
    }
}

/// Whether `path` is `root` or lies below it. Both must be resolved paths.
pub fn is_inside(path: &Path, root: &Path) -> bool {
    fn key(c: Component) -> String {
        let text = c.as_os_str().to_string_lossy();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text.into_owned()
        }
    }
    let mut parts = path.components().map(key);
    root.components().next().is_some() && root.components().map(key).all(|r| parts.next().as_ref() == Some(&r))
}

/// The folders no automated request may change, as real paths.
struct ProtectedRoots {
    home: Option<PathBuf>,
    temp: Option<PathBuf>,
    system: Vec<PathBuf>,
}

impl ProtectedRoots {
    fn of_this_pc() -> Self {
        let home = crate::host::home_dir();
        let mut system: Vec<PathBuf> =
            ["SystemRoot", "windir", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData", "APPDATA", "LOCALAPPDATA"]
                .iter()
                .filter_map(std::env::var_os)
                .map(PathBuf::from)
                .collect();
        system.push(home.join("AppData"));
        if cfg!(unix) {
            system.extend(
                ["/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/proc", "/sbin", "/sys", "/usr", "/var", "/opt", "/snap"]
                    .iter()
                    .map(PathBuf::from),
            );
        }
        Self {
            home: real_path(&home).ok(),
            temp: real_path(&std::env::temp_dir()).ok(),
            system: system.iter().filter_map(|p| real_path(p).ok()).collect(),
        }
    }

    fn reason(&self, real: &Path) -> Option<String> {
        let shown = real.display();
        if real.parent().is_none() {
            return Some(format!("{shown} is a drive or filesystem root"));
        }
        if let Some(home) = &self.home {
            if is_inside(real, home) && is_inside(home, real) {
                return Some(format!("{shown} is your home folder itself; name a folder inside it"));
            }
        }
        if self.home.iter().chain(&self.system).any(|root| is_inside(root, real)) {
            return Some(format!("{shown} holds Windows, your programs or your whole profile"));
        }
        // The temp folder is scratch space: files inside it are always fair game.
        let scratch = |t: &PathBuf| is_inside(real, t) && !is_inside(t, real) && !self.system.iter().any(|root| is_inside(root, t));
        if self.temp.as_ref().is_some_and(scratch) {
            return None;
        }
        self.system.iter().any(|root| is_inside(real, root)).then(|| format!("{shown} is inside a protected system or program location"))
    }
}

/// Why `path` must never be organised, trashed, moved or overwritten by an
/// automated request: operating-system folders, program folders, drive roots
/// and the home folder itself. User folders below home are fair game. The path
/// is resolved first; one that cannot be resolved is refused too.
pub fn protected_path_reason(path: &Path) -> Option<String> {
    match real_path(path) {
        Ok(real) => protected_reason(&real),
        Err(KratosError::Denied(why)) => Some(why),
        Err(e) => Some(e.to_string()),
    }
}

/// [`protected_path_reason`] for a path that is already resolved.
pub fn protected_reason(real: &Path) -> Option<String> {
    ProtectedRoots::of_this_pc().reason(real)
}

/// Resolve `.` and `..` without touching the filesystem.
pub fn lexical_normalize(path: &Path) -> PathBuf {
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

// ---------------------------------------------------------------------------
// Listing and searching
// ---------------------------------------------------------------------------

/// A folder, or a link or junction to one (told without following it).
fn is_folder(kind: &fs::FileType) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        kind.is_dir() || kind.is_symlink_dir()
    }
    #[cfg(not(windows))]
    kind.is_dir()
}

/// Every entry is counted; only the first `limit` are returned as rows.
pub fn list_dir(path: &Path, limit: usize) -> Result<serde_json::Value> {
    let meta = fs::metadata(path).map_err(|e| KratosError::Denied(format!("cannot open {}: {e}", path.display())))?;
    if !meta.is_dir() {
        return Err(KratosError::Denied(format!("{} is not a directory", path.display())));
    }
    let (mut entries, mut files, mut folders, mut unreadable) = (Vec::new(), 0usize, 0usize, 0usize);
    for entry in fs::read_dir(path).map_err(|e| KratosError::Denied(format!("cannot read {}: {e}", path.display())))? {
        let Ok(entry) = entry else {
            unreadable += 1;
            continue;
        };
        let directory = entry.file_type().is_ok_and(|t| is_folder(&t));
        if directory {
            folders += 1;
        } else {
            files += 1;
        }
        if entries.len() >= limit {
            continue;
        }
        let m = entry.metadata().ok();
        entries.push(serde_json::json!({
            "name": entry.file_name().to_string_lossy(),
            "path": entry.path().to_string_lossy(),
            "directory": directory,
            "size": m.as_ref().map(|m| m.len()).unwrap_or(0),
            "modified": m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()),
        }));
    }
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "truncated": files + folders > entries.len(),
        "entries": entries,
        "files": files,
        "folders": folders,
        "unreadable": unreadable,
    }))
}

/// What a search found, and how far it looked.
#[derive(Debug, Default)]
pub struct SearchReport {
    pub hits: Vec<String>,
    pub visited: usize,
    /// It stopped early or left folders out: "not found" is not proven.
    pub partial: bool,
    /// Folders it did not enter (build output, caches, hidden ones): the first few names.
    pub left_out: Vec<String>,
}

/// Names kept in [`SearchReport::left_out`].
const LEFT_OUT_SHOWN: usize = 5;

const SEARCH_DEPTH: usize = 7;
const SEARCH_ENTRIES: usize = 60_000;

/// Files and folders below `root` whose name contains `query`.
pub fn find_files(root: &Path, query: &str, limit: usize) -> Result<SearchReport> {
    search_tree(root, query, limit, SEARCH_ENTRIES, &stopped_here)
}

/// The owner stopped work that only reads.
fn stopped_reading() -> KratosError {
    KratosError::Denied("stopped by you; nothing was changed".into())
}

fn search_tree(root: &Path, query: &str, limit: usize, max_entries: usize, stop: StopCheck) -> Result<SearchReport> {
    if !root.is_dir() {
        return Err(KratosError::Denied(format!("search root does not exist: {}", root.display())));
    }
    let needle = query.trim().to_lowercase();
    let mut queue = VecDeque::from([(root.to_path_buf(), 0usize)]);
    let mut out = SearchReport::default();
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(read) = fs::read_dir(&dir) else {
            out.partial = true;
            continue;
        };
        for entry in read {
            if stop() {
                return Err(stopped_reading());
            }
            let Ok(entry) = entry else {
                out.partial = true;
                continue;
            };
            if out.visited >= max_entries || out.hits.len() >= limit {
                out.partial = true;
                return Ok(out);
            }
            out.visited += 1;
            let name = entry.file_name().to_string_lossy().to_string();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if (!is_dir && needle.is_empty()) || (!needle.is_empty() && name.to_lowercase().contains(&needle)) {
                out.hits.push(entry.path().to_string_lossy().to_string());
            }
            if !is_dir {
                continue;
            }
            if SKIP_DIRS.contains(&name.as_str()) || name.starts_with('.') {
                out.partial = true;
                if out.left_out.len() < LEFT_OUT_SHOWN && !out.left_out.contains(&name) {
                    out.left_out.push(name);
                }
            } else if depth < SEARCH_DEPTH {
                queue.push_back((entry.path(), depth + 1));
            } else {
                out.partial = true;
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Copy and move
// ---------------------------------------------------------------------------

/// Asked between files and inside large ones; `true` ends the work.
pub type StopCheck<'a> = &'a dyn Fn() -> bool;

#[derive(Debug, Clone, Copy)]
pub struct CopyLimits {
    pub files: usize,
    pub bytes: u64,
}

pub const COPY_LIMITS: CopyLimits = CopyLimits { files: 20_000, bytes: 20 * 1024 * 1024 * 1024 };
const MOVE_LIMITS: CopyLimits = CopyLimits { files: 50_000, bytes: 64 * 1024 * 1024 * 1024 };

/// Whether a Stop arrived for the work this thread is armed for. Taking the
/// mouse back pauses clicking and typing; it does not abandon a file copy.
pub fn stopped_here() -> bool {
    kratos_core::fence::armed_epoch().is_some_and(|(gate, epoch)| match gate.mode() {
        SafetyMode::Stopped => true,
        SafetyMode::PausedPhysical | SafetyMode::AwaitingConfirmation => false,
        _ => gate.epoch() != epoch,
    })
}

#[derive(Debug, PartialEq, Eq)]
struct TreeFile {
    rel: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

/// Everything below a file or folder, listed before anything is written.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tree {
    dirs: Vec<PathBuf>,
    files: Vec<TreeFile>,
    links: Vec<PathBuf>,
}

impl Tree {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.len).sum()
    }

    /// Relative paths of the files and folders inside.
    pub fn entries(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|f| f.rel.as_path()).chain(self.dirs.iter().map(PathBuf::as_path))
    }
}

/// `base` itself for an empty `rel` (joining it would add a separator).
fn at(base: &Path, rel: &Path) -> PathBuf {
    if rel.as_os_str().is_empty() {
        base.to_path_buf()
    } else {
        base.join(rel)
    }
}

fn stopped_error(from: &Path) -> KratosError {
    KratosError::Denied(format!("stopped by you; {} is untouched and the unfinished copy was removed", from.display()))
}

/// List `from` completely. One unreadable entry is an error: a copy that
/// silently leaves something out is not a copy.
pub fn scan_tree(from: &Path, limits: CopyLimits, stop: StopCheck) -> Result<Tree> {
    let unreadable = |p: &Path, e: io::Error| KratosError::Denied(format!("cannot read {}: {e}; nothing was changed", p.display()));
    let meta = fs::symlink_metadata(from).map_err(|e| unreadable(from, e))?;
    let mut tree = Tree::default();
    if meta.is_file() {
        tree.files.push(TreeFile { rel: PathBuf::new(), len: meta.len(), modified: meta.modified().ok() });
    } else if !meta.is_dir() {
        return Err(KratosError::Denied(format!("{} is not a regular file or folder", from.display())));
    }
    let mut bytes = if meta.is_file() { meta.len() } else { 0 };
    let mut todo: Vec<PathBuf> = if meta.is_dir() { vec![PathBuf::new()] } else { Vec::new() };
    while let Some(rel) = todo.pop() {
        let dir = at(from, &rel);
        for entry in fs::read_dir(&dir).map_err(|e| unreadable(&dir, e))? {
            if stop() {
                return Err(KratosError::Denied(format!("stopped by you; {} is untouched", from.display())));
            }
            let entry = entry.map_err(|e| unreadable(&dir, e))?;
            let meta = entry.metadata().map_err(|e| unreadable(&entry.path(), e))?;
            let rel = rel.join(entry.file_name());
            if meta.is_dir() {
                tree.dirs.push(rel.clone());
                todo.push(rel);
            } else if meta.is_file() {
                bytes += meta.len();
                tree.files.push(TreeFile { rel, len: meta.len(), modified: meta.modified().ok() });
            } else {
                tree.links.push(rel);
            }
            if tree.files.len() > limits.files || tree.dirs.len() > limits.files || bytes > limits.bytes {
                return Err(KratosError::Denied(format!(
                    "{} holds more than {} files or {} GB; nothing was changed",
                    from.display(),
                    limits.files,
                    limits.bytes >> 30
                )));
            }
        }
    }
    tree.dirs.sort();
    tree.links.sort();
    tree.files.sort_by(|a, b| a.rel.cmp(&b.rel));
    if bytes > limits.bytes {
        return Err(KratosError::Denied(format!("{} is larger than {} GB; nothing was changed", from.display(), limits.bytes >> 30)));
    }
    Ok(tree)
}

#[cfg(windows)]
mod native {
    use super::StopCheck;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{ERROR_REQUEST_ABORTED, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{CopyFileExW, MoveFileExW, COPY_FILE_FAIL_IF_EXISTS, PROGRESS_CANCEL, PROGRESS_CONTINUE};

    /// A resolved path as a verbatim, NUL-terminated wide string: no length
    /// limit, and Windows takes every name literally.
    fn wide(path: &Path) -> Vec<u16> {
        let text = path.as_os_str().encode_wide().collect::<Vec<u16>>();
        let sep = u16::from(b'\\');
        let prefix = if text.starts_with(&[sep, sep, u16::from(b'?')]) {
            ""
        } else if text.starts_with(&[sep, sep]) {
            "\\\\?\\UNC"
        } else {
            "\\\\?\\"
        };
        let body = if prefix.ends_with("UNC") { &text[1..] } else { &text[..] };
        prefix.encode_utf16().chain(body.iter().map(|&c| if c == u16::from(b'/') { sep } else { c })).chain([0]).collect()
    }

    #[allow(clippy::too_many_arguments)]
    unsafe extern "system" fn progress(
        _total: i64,
        _done: i64,
        _stream_total: i64,
        _stream_done: i64,
        _stream: u32,
        _reason: u32,
        _source: HANDLE,
        _destination: HANDLE,
        data: *const c_void,
    ) -> u32 {
        // SAFETY: `data` is the `&StopCheck` that `copy` keeps alive for the
        // whole call; Windows calls back on the same thread.
        let stop = unsafe { &*data.cast::<StopCheck>() };
        if stop() {
            PROGRESS_CANCEL
        } else {
            PROGRESS_CONTINUE
        }
    }

    /// Copy one file with its attributes, times and streams. `Ok(false)` when
    /// `stop` ended it (Windows removes the partial file).
    pub fn copy(from: &Path, to: &Path, stop: StopCheck) -> io::Result<bool> {
        let (src, dst) = (wide(from), wide(to));
        let data = (&raw const stop).cast::<c_void>();
        // SAFETY: both strings are NUL-terminated and outlive the call, as does `stop`.
        let ok = unsafe { CopyFileExW(src.as_ptr(), dst.as_ptr(), Some(progress), data, std::ptr::null_mut(), COPY_FILE_FAIL_IF_EXISTS) };
        if ok != 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_REQUEST_ABORTED as i32) {
            Ok(false)
        } else {
            Err(err)
        }
    }

    /// Rename on one volume; fails instead of replacing an existing `to`.
    pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
        let (src, dst) = (wide(from), wide(to));
        // SAFETY: both strings are NUL-terminated and outlive the call.
        if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(not(windows))]
mod native {
    use super::StopCheck;
    use std::io;
    use std::path::Path;

    pub fn copy(from: &Path, to: &Path, stop: StopCheck) -> io::Result<bool> {
        if stop() {
            return Ok(false);
        }
        std::fs::copy(from, to).map(|_| !stop())
    }

    pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
        if std::fs::symlink_metadata(to).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        std::fs::rename(from, to)
    }
}

/// Delete a file, link or folder tree KRATOS itself created or set aside.
/// Links are removed, never followed.
fn remove_tree(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return fs::remove_file(path).or_else(|_| fs::remove_dir(path));
    }
    #[cfg(windows)]
    {
        let mut p = meta.permissions();
        if p.readonly() {
            // Windows only: this clears the read-only attribute, it grants nobody anything.
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            fs::set_permissions(path, p)?;
        }
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            remove_tree(&entry?.path())?;
        }
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

/// A hidden, unused name next to `path` for unfinished work.
fn sibling(path: &Path, tag: &str) -> PathBuf {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    path.with_file_name(format!(".kratos-{tag}-{}-{stamp}", std::process::id()))
}

/// Windows error 5, 32 or 33: another program holds the file open.
fn in_use(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Rename, waiting out virus scanners and indexers that hold fresh files for a moment.
fn rename_patiently(from: &Path, to: &Path) -> io::Result<()> {
    for _ in 0..20 {
        match native::rename(from, to) {
            Err(e) if in_use(&e) => std::thread::sleep(Duration::from_millis(100)),
            other => return other,
        }
    }
    native::rename(from, to)
}

/// A finished copy under a temporary name. Dropped before [`Staged::publish`],
/// it disappears: a failed or stopped copy leaves nothing behind.
struct Staged {
    path: PathBuf,
    published: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.published {
            if let Err(e) = remove_tree(&self.path) {
                if e.kind() != io::ErrorKind::NotFound {
                    tracing::warn!("unfinished copy {} could not be removed: {e}", self.path.display());
                }
            }
        }
    }
}

impl Staged {
    fn copy(from: &Path, tree: &Tree, to: &Path, stop: StopCheck) -> Result<Self> {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        let staged = Self { path: sibling(to, "copy"), published: false };
        let failed = |p: &Path, e: io::Error| {
            KratosError::Backend(format!(
                "copying {} failed: {e}; the unfinished copy was removed and the original is untouched",
                p.display()
            ))
        };
        if !tree.files.iter().any(|f| f.rel.as_os_str().is_empty()) {
            fs::create_dir(&staged.path).map_err(|e| failed(to, e))?;
        }
        for dir in &tree.dirs {
            fs::create_dir(staged.path.join(dir)).map_err(|e| failed(dir, e))?;
        }
        for file in &tree.files {
            let (src, dst) = (at(from, &file.rel), at(&staged.path, &file.rel));
            if stop() || !native::copy(&src, &dst, stop).map_err(|e| failed(&src, e))? {
                return Err(stopped_error(from));
            }
            let written = fs::metadata(&dst).map_err(|e| failed(&src, e))?.len();
            if written != file.len {
                return Err(failed(&src, io::Error::other("the file changed while it was being copied")));
            }
        }
        Ok(staged)
    }

    fn publish(mut self, to: &Path) -> io::Result<()> {
        rename_patiently(&self.path, to)?;
        self.published = true;
        Ok(())
    }
}

fn refuse_existing(to: &Path) -> Result<()> {
    match fs::symlink_metadata(to) {
        Ok(_) => Err(KratosError::Denied(format!("{} already exists; I never overwrite", to.display()))),
        Err(_) => Ok(()),
    }
}

/// What a copy did.
#[derive(Debug, Serialize)]
pub struct CopyReport {
    pub files: usize,
    pub bytes: u64,
    /// Links inside the folder; they are not followed and not copied.
    pub links_skipped: Vec<String>,
}

/// Copy a file or a whole folder tree without overwriting anything. The source
/// is listed completely first; the copy appears under its real name only when
/// every file has arrived. `stop` ends it at any point and leaves nothing.
pub fn copy_tree(from: &Path, to: &Path, limits: CopyLimits, stop: StopCheck) -> Result<CopyReport> {
    let (from, to) = (real_path(from)?, real_path(to)?);
    refuse_existing(&to)?;
    if is_inside(&to, &from) {
        return Err(KratosError::Denied("cannot copy a folder into itself".into()));
    }
    let tree = scan_tree(&from, limits, stop)?;
    let staged = Staged::copy(&from, &tree, &to, stop)?;
    staged.publish(&to).map_err(|e| KratosError::Backend(format!("cannot create {}: {e}; nothing was changed", to.display())))?;
    let links_skipped = tree.links.iter().map(|l| l.display().to_string()).collect();
    Ok(CopyReport { files: tree.files.len(), bytes: tree.bytes(), links_skipped })
}

/// [`move_path_with`], stopped by the fence this thread is armed with.
pub fn move_path(from: &Path, to: &Path) -> Result<()> {
    move_path_with(from, to, &stopped_here)
}

/// The new path when `asked` is `from` itself, spelled with other capitals.
/// `to` is where `asked` really is: Windows finds the old spelling there.
fn case_change(from: &Path, asked: &Path, to: &Path) -> Option<PathBuf> {
    if from != to {
        return None;
    }
    let (old, new) = (from.file_name()?.to_str()?, asked.file_name()?.to_str()?);
    (old != new && old.to_lowercase() == new.to_lowercase()).then(|| from.with_file_name(new))
}

/// Rename, or copy-verify-delete when source and destination are on different
/// volumes. Never overwrites `to`; when it fails, the source is where it was.
pub fn move_path_with(from: &Path, to: &Path, stop: StopCheck) -> Result<()> {
    let asked = to;
    let (from, to) = (real_entry(from)?, real_path(to)?);
    if let Some(renamed) = case_change(&from, asked, &to) {
        return native::rename(&from, &renamed)
            .map_err(|e| KratosError::Backend(format!("cannot rename {}: {e}; nothing was changed", from.display())));
    }
    refuse_existing(&to)?;
    if is_inside(&to, &from) {
        return Err(KratosError::Denied("cannot move a folder into itself".into()));
    }
    match native::rename(&from, &to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => move_across(&from, &to, stop),
        Err(e) if in_use(&e) => Err(KratosError::Backend(format!(
            "{} cannot be moved: it, or a file in it, is open in another program or protected ({e}); nothing was changed",
            from.display()
        ))),
        Err(e) => Err(KratosError::Backend(format!("cannot move {}: {e}; nothing was changed", from.display()))),
    }
}

/// Move between volumes. The original is deleted only after a complete copy
/// stands at `to` and a second look proved that the original had not changed.
fn move_across(from: &Path, to: &Path, stop: StopCheck) -> Result<()> {
    let tree = scan_tree(from, MOVE_LIMITS, stop)?;
    if let Some(link) = tree.links.first() {
        return Err(KratosError::Denied(format!(
            "{} holds {} link(s) that cannot move to another drive (first: {}); nothing was changed",
            from.display(),
            tree.links.len(),
            link.display()
        )));
    }
    let staged = Staged::copy(from, &tree, to, stop)?;
    // Renaming fails while any program has a file in it open, so nothing is ever half deleted.
    let aside = sibling(from, "moved");
    rename_patiently(from, &aside)
        .map_err(|e| KratosError::Backend(format!("{} is in use by another program ({e}); nothing was moved", from.display())))?;
    let put_back = |why: String| match rename_patiently(&aside, from) {
        Ok(()) => KratosError::Backend(format!("{why}; nothing was moved")),
        Err(e) => KratosError::Backend(format!("{why}; the original is now at {} ({e})", aside.display())),
    };
    match scan_tree(&aside, MOVE_LIMITS, &|| false) {
        Ok(now) if now == tree => {}
        Ok(_) => return Err(put_back(format!("{} changed while I was copying it", from.display()))),
        Err(e) => return Err(put_back(e.to_string())),
    }
    if let Err(e) = staged.publish(to) {
        return Err(put_back(format!("cannot create {}: {e}", to.display())));
    }
    remove_tree(&aside).map_err(|e| {
        KratosError::Backend(format!("everything is at {}, but part of the original is left at {}: {e}", to.display(), aside.display()))
    })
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

/// Read the undo journal, if there is one.
fn read_journal(journal: &Path) -> Result<Option<UndoJournal>> {
    if !journal.is_file() {
        return Ok(None);
    }
    serde_json::from_slice(&fs::read(journal)?).map(Some).map_err(|e| KratosError::Other(format!("bad organize journal: {e}")))
}

fn write_journal(journal: &Path, moves: &[JournalMove]) -> Result<()> {
    if let Some(parent) = journal.parent() {
        fs::create_dir_all(parent)?;
    }
    let record = UndoJournal { moves: moves.to_vec(), created_at: now_secs() };
    let fresh = journal.with_extension("json.new");
    fs::write(&fresh, serde_json::to_vec_pretty(&record)?)?;
    Ok(fs::rename(&fresh, journal)?)
}

/// Move loose files in `dir` into category folders. Nothing is overwritten and
/// the whole plan is written to `journal` before the first move, so
/// `undo_organize` can reverse a run that was stopped or interrupted.
/// `dry_run` only reports what would move.
pub fn organize(dir: &Path, journal: &Path, dry_run: bool, max_files: usize, stop: StopCheck) -> Result<serde_json::Value> {
    if !dir.is_dir() {
        return Err(KratosError::Denied(format!("organize target is not a directory: {}", dir.display())));
    }
    let mut planned = Vec::<JournalMove>::new();
    let mut taken = HashSet::new();
    let mut loose = 0usize;
    for entry in fs::read_dir(dir).map_err(|e| KratosError::Denied(format!("cannot read {}: {e}", dir.display())))?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_file() || organizer_skips(&name, &entry.path()) {
            continue;
        }
        loose += 1;
        if planned.len() >= max_files {
            continue;
        }
        let ext = entry.path().extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let folder = category(&ext);
        let mut dest = dir.join(folder).join(&name);
        let mut n = 2;
        while dest.exists() || taken.contains(&dest.to_string_lossy().to_lowercase()) {
            let stem = Path::new(&name).file_stem().and_then(|s| s.to_str()).unwrap_or(&name);
            let suffix = Path::new(&name).extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
            dest = dir.join(folder).join(format!("{stem} ({n}){suffix}"));
            n += 1;
            if n > 999 {
                break;
            }
        }
        taken.insert(dest.to_string_lossy().to_lowercase());
        planned.push(JournalMove { from: entry.path().to_string_lossy().to_string(), to: dest.to_string_lossy().to_string() });
    }

    if dry_run {
        return Ok(serde_json::json!({"dry_run": true, "moves": planned, "count": planned.len(), "loose": loose}));
    }

    let previous = read_journal(journal).ok().flatten();
    write_journal(journal, &planned)?;
    let (mut moved, mut failed, mut stopped) = (Vec::new(), Vec::new(), false);
    for m in planned {
        if stop() {
            stopped = true;
            break;
        }
        let (from, to) = (PathBuf::from(&m.from), PathBuf::from(&m.to));
        let made = to.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| native::rename(&from, &to));
        match made {
            Ok(()) => moved.push(m),
            Err(e) => failed.push(serde_json::json!({
                "path": m.from,
                "why": if in_use(&e) { "open in another program or protected".to_string() } else { e.to_string() },
            })),
        }
    }
    match previous {
        // Nothing moved: the last real run stays undoable.
        Some(old) if moved.is_empty() => write_journal(journal, &old.moves)?,
        _ => write_journal(journal, &moved)?,
    }
    Ok(serde_json::json!({
        "dry_run": false,
        "count": moved.len(),
        "left": loose - moved.len(),
        "moves": moved,
        "failed": failed,
        "stopped": stopped,
        "journal": journal.to_string_lossy(),
    }))
}

/// The moves the organise file records (`(from, to)`); empty without one.
pub(crate) fn organize_moves(journal: &Path) -> Vec<(PathBuf, PathBuf)> {
    let record: Option<UndoJournal> = fs::read(journal).ok().and_then(|b| serde_json::from_slice(&b).ok());
    record.map(|r| r.moves.iter().map(|m| (PathBuf::from(&m.from), PathBuf::from(&m.to))).collect()).unwrap_or_default()
}

pub fn undo_organize(journal: &Path) -> Result<serde_json::Value> {
    let Some(record) = read_journal(journal)? else {
        return Ok(serde_json::json!({"restored": 0, "message": "No organize journal to undo."}));
    };
    let (mut restored, mut kept) = (0usize, Vec::new());
    for m in record.moves.into_iter().rev() {
        let (from, to) = (PathBuf::from(&m.from), PathBuf::from(&m.to));
        if from.exists() && !to.exists() {
            // Planned, but the run ended before this file moved.
            continue;
        }
        if native::rename(&to, &from).is_ok() {
            restored += 1;
        } else {
            kept.push(m);
        }
    }
    kept.reverse();
    if kept.is_empty() {
        let _ = fs::remove_file(journal);
    } else {
        write_journal(journal, &kept)?;
    }
    let skipped: Vec<&String> = kept.iter().map(|m| &m.to).collect();
    Ok(serde_json::json!({"restored": restored, "skipped": skipped}))
}

// ---------------------------------------------------------------------------
// The Kratos trash
// ---------------------------------------------------------------------------

/// Windows allows this many UTF-16 units in one name.
const MAX_NAME: usize = 255;

/// `<stamp>-<name>`, shortened in front of the extension when it would be
/// too long for a file name. The manifest keeps the full name.
fn trash_name(stamp: u128, name: &str) -> String {
    let units = |s: &str| s.encode_utf16().count();
    let prefix = format!("{stamp}-");
    let room = MAX_NAME - units(&prefix);
    if units(name) <= room {
        return prefix + name;
    }
    let ext = Path::new(name).extension().map(|e| format!(".{}", e.to_string_lossy())).filter(|e| units(e) <= 32).unwrap_or_default();
    let mut left = room - units(&ext);
    let head: String = name
        .chars()
        .take_while(|c| {
            let fits = c.len_utf16() <= left;
            left = left.saturating_sub(c.len_utf16());
            fits
        })
        .collect();
    format!("{prefix}{}{ext}", head.trim_end())
}

/// One at a time, across threads and KRATOS processes: whoever holds this may
/// change the trash and its manifest. Released when dropped.
fn trash_turn(trash_root: &Path) -> Result<File> {
    fs::create_dir_all(trash_root)?;
    let turn = fs::OpenOptions::new().create(true).truncate(false).write(true).open(trash_root.join(".lock"))?;
    turn.lock()?;
    Ok(turn)
}

/// Recoverable delete: moves a file or empty directory into Kratos's own trash
/// folder and appends a manifest line. Permanent deletion is never done here.
pub fn move_to_trash(path: &Path, trash_root: &Path) -> Result<String> {
    let path = &real_entry(path)?;
    let meta = fs::symlink_metadata(path).map_err(|e| KratosError::Denied(format!("cannot inspect {}: {e}", path.display())))?;
    if meta.is_dir() && fs::read_dir(path).map_or(true, |mut d| d.next().is_some()) {
        return Err(KratosError::Denied("refusing to trash a non-empty directory; list its contents explicitly".into()));
    }
    let _turn = trash_turn(trash_root)?;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "item".into());
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let dest = trash_root.join(trash_name(stamp, &name));
    // First the manifest line, then the move: an item without a line could not be restored.
    let mut f = fs::OpenOptions::new().create(true).append(true).open(trash_root.join("manifest.jsonl"))?;
    writeln!(f, "{}", serde_json::json!({"from": path.to_string_lossy(), "to": dest.to_string_lossy(), "at": now_secs()}))?;
    drop(f);
    move_path(path, &dest)?;
    Ok(format!("Moved {} to Kratos trash ({})", path.display(), dest.display()))
}

/// Trash entries that still exist, newest first.
fn trash_entries(trash_root: &Path) -> Result<Vec<serde_json::Value>> {
    let manifest = trash_root.join("manifest.jsonl");
    let text = match fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(KratosError::Denied(format!("trash manifest unavailable: {e}"))),
    };
    Ok(text
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["to"].as_str().is_some_and(|p| fs::symlink_metadata(p).is_ok()))
        .collect())
}

/// Put an item back. `name` is its trash name or simply the name it had; of
/// several with the same name the newest comes back.
pub fn restore_from_trash(name: &str, trash_root: &Path) -> Result<String> {
    let entries = trash_entries(trash_root)?;
    let named = |key: &str| {
        entries.iter().find(|v| {
            let file = v[key].as_str().and_then(|p| Path::new(p).file_name()).map(|n| n.to_string_lossy().to_lowercase());
            file.as_deref() == Some(name.to_lowercase().as_str())
        })
    };
    let Some(entry) = named("to").or_else(|| named("from")) else {
        return Err(KratosError::Denied(format!("nothing called {name} is in the Kratos trash")));
    };
    let (Some(from), Some(to)) = (entry["from"].as_str(), entry["to"].as_str()) else {
        return Err(KratosError::Denied("that trash entry is damaged".into()));
    };
    if fs::symlink_metadata(from).is_ok() {
        return Err(KratosError::Denied(format!("original path already exists: {from}")));
    }
    if let Some(parent) = Path::new(from).parent() {
        fs::create_dir_all(parent)?;
    }
    move_path(Path::new(to), Path::new(from))?;
    Ok(format!("Restored {from}"))
}

pub fn trash_list(trash_root: &Path, limit: usize) -> Vec<serde_json::Value> {
    let mut entries = trash_entries(trash_root).unwrap_or_default();
    entries.truncate(limit);
    entries
}

/// Items and bytes in the Kratos trash.
pub fn trash_size(trash_root: &Path) -> (usize, u64) {
    let entries = trash_entries(trash_root).unwrap_or_default();
    let bytes = entries.iter().filter_map(|v| fs::symlink_metadata(v["to"].as_str()?).ok()).map(|m| m.len()).sum();
    (entries.len(), bytes)
}

/// Delete what is in the Kratos trash for good. Only entries of the manifest
/// inside `trash_root` are touched. Returns how many went and how many stayed.
pub fn empty_trash(trash_root: &Path) -> Result<(usize, usize)> {
    let (mut gone, mut kept) = (0usize, 0usize);
    for entry in trash_entries(trash_root)? {
        let path = PathBuf::from(entry["to"].as_str().unwrap_or(""));
        if path.parent() == Some(trash_root) && remove_tree(&path).is_ok() {
            gone += 1;
        } else {
            kept += 1;
        }
    }
    // Read again under the lock: something may have been trashed meanwhile, and its line must stay.
    let _turn = trash_turn(trash_root)?;
    let mut lines: Vec<String> = trash_entries(trash_root)?.iter().map(|entry| format!("{entry}\n")).collect();
    lines.reverse();
    let fresh = trash_root.join("manifest.jsonl.new");
    fs::write(&fresh, lines.concat())?;
    fs::rename(&fresh, trash_root.join("manifest.jsonl"))?;
    Ok((gone, kept))
}

/// The SHA-256 of a file; a Stop ends it.
pub fn sha256_file(path: &Path) -> Result<String> {
    hash_file(path, &stopped_here)
}

fn hash_file(path: &Path, stop: StopCheck) -> Result<String> {
    let mut f = File::open(path).map_err(|e| KratosError::Denied(format!("cannot read {}: {e}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        if stop() {
            return Err(stopped_reading());
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Bytes 0x80 to 0x9F in Windows-1252; `\0` where the code page has nothing.
const WINDOWS_1252: [char; 32] = [
    '€', '\0', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\0', 'Ž', '\0', '\0', '‘', '’', '“', '”', '•', '–', '—', '˜', '™',
    'š', '›', 'œ', '\0', 'ž', 'Ÿ',
];

/// File content as text: UTF-8, UTF-16 with a byte order mark (PowerShell,
/// `.reg` files) or the old Windows code page. `None` for binary data. `cut`:
/// the file goes on, so a character may be incomplete at the end.
fn decode_text(buf: &[u8], cut: bool) -> Option<String> {
    let little = buf.starts_with(&[0xFF, 0xFE]);
    if little || buf.starts_with(&[0xFE, 0xFF]) {
        let pair = |p: &[u8]| if little { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) };
        let mut units: Vec<u16> = buf[2..].chunks_exact(2).map(pair).collect();
        if cut && units.last().is_some_and(|u| (0xD800..0xDC00).contains(u)) {
            units.pop();
        }
        return Some(String::from_utf16_lossy(&units));
    }
    if buf[..buf.len().min(4096)].contains(&0) {
        return None;
    }
    match std::str::from_utf8(buf) {
        Ok(text) => return Some(text.trim_start_matches('\u{FEFF}').to_string()),
        Err(e) if cut && e.error_len().is_none() => return Some(String::from_utf8_lossy(&buf[..e.valid_up_to()]).into_owned()),
        Err(_) => {}
    }
    buf.iter()
        .map(|&b| match b {
            b'\t' | b'\n' | b'\r' | 0x0C | 0x1B => Some(char::from(b)),
            0..=0x1F | 0x7F => None,
            0x80..=0x9F => Some(WINDOWS_1252[usize::from(b - 0x80)]).filter(|c| *c != '\0'),
            _ => Some(char::from(b)),
        })
        .collect()
}

pub fn text_preview(path: &Path, max_bytes: usize) -> Result<serde_json::Value> {
    let meta = fs::metadata(path).map_err(|e| KratosError::Denied(format!("cannot inspect {}: {e}", path.display())))?;
    if meta.is_dir() {
        return Err(KratosError::Denied("path is a directory".into()));
    }
    let f = File::open(path)?;
    let mut buf = Vec::new();
    f.take(max_bytes as u64).read_to_end(&mut buf)?;
    let cut = meta.len() > buf.len() as u64;
    // the mark tells whoever reads it that this is not the end of the file
    let text = decode_text(&buf, cut).map(|t| if cut { t + "… [truncated]" } else { t });
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "size_bytes": meta.len(),
        "binary": text.is_none(),
        "truncated": cut,
        "text": text,
    }))
}

/// OneDrive and other cloud folders show files whose content is not on this
/// PC: reading one downloads it.
#[cfg(windows)]
fn online_only(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    meta.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(windows))]
fn online_only(_: &fs::Metadata) -> bool {
    false
}

/// Groups a duplicate scan returns; the rest is only counted.
const DUPLICATE_GROUPS: usize = 200;

/// Files with the same content below `root`. `group_count` and
/// `wasted_bytes` cover everything found, `groups` the biggest ones.
/// Files that are only online are left out and counted.
pub fn find_duplicates(root: &Path, min_bytes: u64, max_files: usize) -> Result<serde_json::Value> {
    duplicates(root, min_bytes, max_files, DUPLICATE_GROUPS, &stopped_here)
}

fn duplicates(root: &Path, min_bytes: u64, max_files: usize, max_groups: usize, stop: StopCheck) -> Result<serde_json::Value> {
    if !root.is_dir() {
        return Err(KratosError::Denied(format!("duplicate scan root does not exist: {}", root.display())));
    }
    let mut by_size = BTreeMap::<u64, Vec<PathBuf>>::new();
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0usize;
    let mut truncated = false;
    let (mut unreadable, mut online) = (0usize, 0usize);
    'walk: while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            unreadable += 1;
            continue;
        };
        for entry in read.flatten() {
            if stop() {
                return Err(stopped_reading());
            }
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
                    if meta.len() < min_bytes.max(1) {
                        continue;
                    }
                    if online_only(&meta) {
                        online += 1;
                    } else {
                        by_size.entry(meta.len()).or_default().push(path);
                    }
                }
            }
        }
    }
    let mut groups = Vec::new();
    let mut wasted_bytes = 0u64;
    for (size, files) in by_size.into_iter().filter(|(_, v)| v.len() > 1) {
        // Cheap prefilter (first and last 64 KB) before hashing whole files.
        let mut by_quick: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for path in files {
            if stop() {
                return Err(stopped_reading());
            }
            if let Ok(q) = quick_hash(&path, size) {
                by_quick.entry(q).or_default().push(path);
            }
        }
        for candidates in by_quick.into_values().filter(|v| v.len() > 1) {
            let mut by_hash: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for path in candidates {
                match hash_file(&path, stop) {
                    Ok(h) => by_hash.entry(h).or_default().push(path.to_string_lossy().to_string()),
                    Err(e) if stop() => return Err(e),
                    Err(_) => {}
                }
            }
            for (hash, paths) in by_hash.into_iter().filter(|(_, v)| v.len() > 1) {
                let wasted = size * (paths.len() as u64 - 1);
                wasted_bytes += wasted;
                groups.push(serde_json::json!({"size_bytes": size, "wasted_bytes": wasted, "sha256": hash, "paths": paths}));
            }
        }
    }
    groups.sort_by(|a, b| b["wasted_bytes"].as_u64().cmp(&a["wasted_bytes"].as_u64()));
    let group_count = groups.len();
    groups.truncate(max_groups);
    Ok(serde_json::json!({
        "group_count": group_count,
        "wasted_bytes": wasted_bytes,
        "files_scanned": seen.min(max_files),
        "truncated": truncated || group_count > groups.len(),
        "unreadable_folders": unreadable,
        "online_only_skipped": online,
        "groups": groups,
    }))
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

/// Decoded pictures may take this much memory.
const MAX_IMAGE_BYTES: u64 = 512 * 1024 * 1024;

/// A picture the way viewers show it: turned as its EXIF data says.
fn upright_image(path: &Path) -> Result<DynamicImage> {
    let unsupported = |e: image::ImageError| KratosError::Denied(format!("unsupported image: {e}"));
    let reader = ImageReader::open(path).map_err(|e| KratosError::Denied(format!("cannot read {}: {e}", path.display())))?;
    let mut decoder = reader.into_decoder().map_err(unsupported)?;
    if decoder.total_bytes() > MAX_IMAGE_BYTES {
        return Err(KratosError::Denied("the image is too large to open".into()));
    }
    let turn = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(unsupported)?;
    img.apply_orientation(turn);
    Ok(img)
}

pub fn image_info(path: &Path) -> Result<serde_json::Value> {
    let meta = fs::symlink_metadata(path).map_err(|e| KratosError::Denied(format!("cannot inspect {}: {e}", path.display())))?;
    if meta.len() > 64 * 1024 * 1024 {
        return Err(KratosError::Denied("image exceeds 64 MB safety limit".into()));
    }
    let img = upright_image(path)?;
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "width": img.width(),
        "height": img.height(),
        "color": format!("{:?}", img.color()),
        "size_bytes": meta.len(),
        "sha256": sha256_file(path)?,
    }))
}

/// Write a copy of a picture whose longer edge is at most `max_edge`. A
/// smaller picture keeps its size.
pub fn resize_image(path: &Path, out: &Path, max_edge: u32) -> Result<serde_json::Value> {
    if !(16..=8192).contains(&max_edge) {
        return Err(KratosError::Denied("max_edge must be 16..=8192".into()));
    }
    // asked before anything is written: an unknown format would leave an empty file behind
    let format = match ImageFormat::from_path(out) {
        Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg)) => format,
        _ => return Err(KratosError::Denied("I can save pictures as .png or .jpg only".into())),
    };
    let img = upright_image(path)?;
    let smaller = img.width().max(img.height()) > max_edge;
    let resized = if smaller { img.thumbnail(max_edge, max_edge) } else { img };
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }
    let existed = out.exists();
    resized.save_with_format(out, format).map_err(|e| {
        if !existed {
            let _ = fs::remove_file(out);
        }
        KratosError::Other(format!("could not save resized image: {e}"))
    })?;
    Ok(serde_json::json!({
        "output": out.to_string_lossy(),
        "width": resized.width(),
        "height": resized.height(),
        "resized": smaller,
    }))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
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
        let dry = organize(&desk, &journal, true, 100, GO).unwrap();
        assert_eq!(dry["count"], 2);
        assert!(!journal.exists());
        let done = organize(&desk, &journal, false, 100, GO).unwrap();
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
        assert_eq!((&out["wasted_bytes"], &out["online_only_skipped"]), (&serde_json::json!(10), &serde_json::json!(0)));
    }

    #[test]
    fn duplicate_totals_cover_the_groups_that_are_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        for (i, text) in ["first text", "second text!", "third text!!!"].iter().enumerate() {
            fs::write(dir.path().join(format!("{i}a")), text).unwrap();
            fs::write(dir.path().join(format!("{i}b")), text).unwrap();
        }
        let out = duplicates(dir.path(), 4, 1000, 2, GO).unwrap();
        assert_eq!(out["groups"].as_array().unwrap().len(), 2);
        assert_eq!((out["group_count"].as_u64(), out["wasted_bytes"].as_u64()), (Some(3), Some(10 + 12 + 13)));
        assert_eq!(out["truncated"], true);
    }

    #[test]
    fn a_stop_ends_hashing_and_searching() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            fs::write(dir.path().join(name), "the same words").unwrap();
        }
        let stop: StopCheck = &|| true;
        for err in [
            hash_file(&dir.path().join("a"), stop).unwrap_err(),
            duplicates(dir.path(), 1, 10, 10, stop).unwrap_err(),
            search_tree(dir.path(), "a", 10, 10, stop).unwrap_err(),
        ] {
            assert!(err.to_string().contains("stopped by you"), "{err}");
        }
    }

    #[test]
    fn a_preview_reads_every_text_encoding_and_says_when_it_was_cut() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.txt");
        let read = |bytes: &[u8], max: usize| {
            fs::write(&file, bytes).unwrap();
            text_preview(&file, max).unwrap()
        };
        let utf16 = |le: bool| -> Vec<u8> {
            let units = "\u{FEFF}Grüße, Pepper".encode_utf16();
            units.flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() }).collect()
        };
        assert_eq!(read(&utf16(true), 1000)["text"], "Grüße, Pepper");
        assert_eq!(read(&utf16(false), 1000)["text"], "Grüße, Pepper");
        assert_eq!(read(b"Gr\xFC\xDFe \x80 5", 1000)["text"], "Grüße € 5", "the old Windows code page");
        assert_eq!(read(b"caf\xE9", 1000)["text"], "café");
        let whole = read("plain".as_bytes(), 1000);
        assert_eq!((&whole["text"], &whole["truncated"]), (&serde_json::json!("plain"), &serde_json::json!(false)));
        let cut = read("aü".repeat(10).as_bytes(), 8);
        assert_eq!(cut["text"], "aüaüa… [truncated]", "never half a character");
        assert_eq!(cut["truncated"], true);
        for binary in [&b"\x89PNG\r\n\x1a\n\0\0"[..], &b"\x01\xFF\x02"[..]] {
            let v = read(binary, 1000);
            assert!(v["binary"] == true && v["text"].is_null(), "{v}");
        }
    }

    /// A JPEG that says "turn me 90 degrees" in its EXIF data.
    fn sideways_jpeg(path: &Path, width: u32, height: u32) {
        let mut jpeg = Vec::new();
        DynamicImage::new_rgb8(width, height).write_to(&mut io::Cursor::new(&mut jpeg), ImageFormat::Jpeg).unwrap();
        let mut exif = vec![0xFF, 0xE1, 0, 34];
        exif.extend(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
        jpeg.splice(2..2, exif);
        fs::write(path, jpeg).unwrap();
    }

    #[test]
    fn a_resized_picture_stands_upright_is_never_enlarged_and_leaves_no_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        sideways_jpeg(&photo, 80, 40);
        let info = image_info(&photo).unwrap();
        assert_eq!((info["width"].as_u64(), info["height"].as_u64()), (Some(40), Some(80)));
        let small = resize_image(&photo, &dir.path().join("small.png"), 20).unwrap();
        assert_eq!((small["width"].as_u64(), small["height"].as_u64()), (Some(10), Some(20)));
        let same = resize_image(&photo, &dir.path().join("same.jpg"), 1280).unwrap();
        assert_eq!((same["width"].as_u64(), same["resized"].as_bool()), (Some(40), Some(false)));
        let webp = dir.path().join("small.webp");
        assert!(resize_image(&photo, &webp, 20).is_err() && !webp.exists());
    }

    #[test]
    fn search_skips_heavy_directories() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::create_dir_all(dir.path().join("node_modules")).unwrap();
        fs::write(dir.path().join("src/engine.rs"), "").unwrap();
        fs::write(dir.path().join("node_modules/engine.rs"), "").unwrap();
        let hits = find_files(dir.path(), "engine", 20).unwrap();
        assert_eq!(hits.hits.len(), 1);
        assert!(hits.hits[0].contains("src"));
        assert!(hits.partial, "a folder it did not enter may hold the file");
        assert_eq!(hits.left_out, ["node_modules"]);
    }

    const GO: StopCheck = &|| false;

    /// A second spelling of `dir` through a junction (Windows, no rights
    /// needed) or a symbolic link.
    fn link_to(dir: &Path, link: &Path) {
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/D", "/C", "mklink", "/J"]).arg(link).arg(dir).output().unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir, link).unwrap();
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with(".kratos-"))
            .collect()
    }

    #[test]
    fn links_resolve_to_the_real_place_and_dangling_ones_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir_all(real.join("sub")).unwrap();
        let link = dir.path().join("link");
        link_to(&real, &link);
        let want = real_path(&real).unwrap();
        assert_eq!(real_path(&link.join("sub").join("new.txt")).unwrap(), want.join("sub").join("new.txt"));
        assert_eq!(real_path(&link).unwrap(), want);
        assert_eq!(real_entry(&link).unwrap(), real_path(dir.path()).unwrap().join("link"), "the link itself");
        assert_eq!(real_path(&real.join("sub").join("..").join("x")).unwrap(), want.join("x"));
        fs::remove_dir_all(&real).unwrap();
        assert!(real_path(&link).is_err(), "a link to nothing would be written through");
        assert!(real_path(Path::new("notes.txt")).is_err(), "relative paths depend on the process folder");
    }

    #[test]
    fn protection_sees_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let base = real_path(dir.path()).unwrap();
        fs::create_dir_all(base.join("home").join("work")).unwrap();
        fs::create_dir_all(base.join("system").join("deep")).unwrap();
        link_to(&base.join("system"), &base.join("home").join("work").join("innocent"));
        let roots = ProtectedRoots { home: Some(base.join("home")), temp: None, system: vec![base.join("system")] };
        let reason = |p: PathBuf| roots.reason(&real_path(&p).unwrap());
        assert!(reason(base.join("home").join("work")).is_none());
        assert!(reason(base.join("home").join("work").join("innocent").join("deep").join("x.dll")).is_some());
        assert!(reason(base.join("home")).unwrap().contains("home folder itself"));
        assert!(reason(base.clone()).is_some(), "a parent of a protected folder is protected too");
    }

    #[cfg(windows)]
    #[test]
    fn windows_spellings_of_one_place_are_one_path() {
        let p = |t: &str| plain_path(Path::new(t));
        assert_eq!(p("c:/Users/me/AppData./Roaming /x.vbs.").unwrap(), PathBuf::from("C:\\Users\\me\\AppData\\Roaming\\x.vbs"));
        assert_eq!(p("C:\\a\\..\\..\\b\\.\\c").unwrap(), PathBuf::from("C:\\b\\c"));
        assert_eq!(p("//nas/share/a/../b").unwrap(), PathBuf::from("\\\\nas\\share\\b"));
        for refused in [
            "\\\\?\\C:\\Windows\\x",
            "\\\\.\\C:\\Windows\\x",
            "\\\\localhost\\C$\\Windows",
            "\\\\127.0.0.1\\Users\\me",
            "\\\\nas\\C$\\x",
            "\\\\nas",
            "C:notes.txt",
            "notes.txt",
            "C:\\a.txt:hidden.exe",
            "C:\\a\\...\\b",
            "C:\\a\\NUL",
            "C:\\a\\com1.txt",
            "C:\\a\\b?.txt",
        ] {
            assert!(p(refused).is_err(), "{refused}");
        }
        assert!(is_network(Path::new("//nas/share")) && is_network(Path::new("\\\\nas@SSL\\DavWWWRoot")));
        assert!(!is_network(Path::new("C:\\x")));
        let windows = std::env::var("SystemRoot").unwrap();
        for spelled in [format!("{windows}.\\Temp2"), format!("{}/x", windows.to_uppercase()), format!("{windows}\\System32\\..\\x")] {
            assert!(protected_path_reason(Path::new(&spelled)).is_some(), "{spelled}");
        }
        assert!(protected_path_reason(&crate::host::home_dir().join("AppData.").join("Roaming").join("x")).is_some());
        assert!(protected_path_reason(Path::new("C:\\")).is_some());
    }

    #[test]
    fn a_folder_is_never_copied_into_itself_however_it_is_spelled() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("Work");
        fs::create_dir_all(work.join("sub")).unwrap();
        fs::write(work.join("a.txt"), "a").unwrap();
        let alias = dir.path().join("alias");
        link_to(&work, &alias);
        let mut targets = vec![work.join("backup"), alias.join("backup")];
        if cfg!(windows) {
            targets.push(PathBuf::from(work.join("backup").to_string_lossy().to_lowercase()));
        }
        for to in targets {
            let err = copy_tree(&work, &to, COPY_LIMITS, GO).unwrap_err().to_string();
            assert!(err.contains("into itself"), "{err}");
            assert!(move_path(&work, &to).is_err());
            assert!(!work.join("backup").exists());
        }
    }

    #[test]
    fn a_copy_is_complete_or_absent() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(src.join("empty")).unwrap();
        fs::create_dir_all(src.join("sub")).unwrap();
        for i in 0..5 {
            fs::write(src.join("sub").join(format!("{i}.txt")), vec![b'x'; 1000]).unwrap();
        }
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        link_to(&elsewhere, &src.join("shortcut"));

        let polls = std::cell::Cell::new(0);
        let stop = || {
            polls.set(polls.get() + 1);
            polls.get() > 12
        };
        let to = dir.path().join("dst");
        let err = copy_tree(&src, &to, COPY_LIMITS, &stop).unwrap_err().to_string();
        assert!(err.contains("stopped by you"), "{err}");
        assert!(!to.exists() && leftovers(dir.path()).is_empty(), "nothing half done stays behind");

        let small = CopyLimits { files: 3, bytes: u64::MAX };
        assert!(copy_tree(&src, &to, small, GO).is_err());
        assert!(!to.exists() && leftovers(dir.path()).is_empty());

        let done = copy_tree(&src, &to, COPY_LIMITS, GO).unwrap();
        assert_eq!((done.files, done.bytes), (5, 5000));
        assert_eq!(done.links_skipped, vec!["shortcut".to_string()], "left out, and said so");
        assert!(to.join("empty").is_dir() && to.join("sub").join("4.txt").is_file());
        assert!(leftovers(dir.path()).is_empty());
        assert!(copy_tree(&src, &to, COPY_LIMITS, GO).unwrap_err().to_string().contains("never overwrite"));
    }

    #[test]
    fn a_move_between_drives_keeps_the_original_until_the_copy_stands() {
        let dir = tempfile::tempdir().unwrap();
        let base = real_path(dir.path()).unwrap();
        let (src, to) = (base.join("src"), base.join("dst"));
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub").join("a.txt"), "a").unwrap();
        let mut p = fs::metadata(src.join("sub").join("a.txt")).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(src.join("sub").join("a.txt"), p).unwrap();

        assert!(move_across(&src, &to, &|| true).is_err());
        assert!(src.join("sub").join("a.txt").exists() && !to.exists(), "a stop changes nothing");

        link_to(&base, &src.join("link"));
        let err = move_across(&src, &to, GO).unwrap_err().to_string();
        assert!(err.contains("link"), "{err}");
        assert!(src.join("link").exists() && !to.exists());
        fs::remove_dir(src.join("link")).or_else(|_| fs::remove_file(src.join("link"))).unwrap();

        move_across(&src, &to, GO).unwrap();
        assert!(!src.exists() && leftovers(&base).is_empty());
        assert_eq!(fs::read_to_string(to.join("sub").join("a.txt")).unwrap(), "a");
        // one file
        let (one, two) = (base.join("one.txt"), base.join("two.txt"));
        fs::write(&one, "1").unwrap();
        move_across(&one, &two, GO).unwrap();
        assert!(!one.exists() && fs::read_to_string(&two).unwrap() == "1");
    }

    #[cfg(windows)]
    #[test]
    fn a_move_with_an_open_file_changes_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let base = real_path(dir.path()).unwrap();
        let (src, to) = (base.join("src"), base.join("dst"));
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "a").unwrap();
        fs::write(src.join("open.docx"), "b").unwrap();
        // FILE_SHARE_READ only: how Office holds a document
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(src.join("open.docx")).unwrap();
        for result in [move_path(&src, &to), move_across(&src, &to, GO)] {
            let err = result.unwrap_err().to_string();
            assert!(err.contains("another program"), "{err}");
            assert!(src.join("a.txt").exists() && src.join("open.docx").exists() && !to.exists());
            assert!(leftovers(&base).is_empty());
        }
        drop(held);
        move_path(&src, &to).unwrap();
        assert!(to.join("open.docx").exists());
    }

    #[test]
    fn a_stop_reaches_a_thread_that_is_armed_and_a_mouse_move_does_not() {
        use kratos_core::{fence, SafetyGate};
        let gate = std::sync::Arc::new(SafetyGate::default());
        assert!(!stopped_here());
        let epoch = gate.begin_run().unwrap();
        let _fence = fence::arm(&gate, epoch);
        assert!(!stopped_here());
        gate.on_physical_activity();
        assert!(!stopped_here(), "the owner may use the mouse while files copy");
        gate.cancel_run();
        assert!(stopped_here());
    }

    #[test]
    fn an_interrupted_organize_can_be_undone_and_failures_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let desk = dir.path().join("Desktop");
        fs::create_dir_all(&desk).unwrap();
        for n in ["a.png", "b.png", "c.png"] {
            fs::write(desk.join(n), n).unwrap();
        }
        let journal = dir.path().join("journal.json");
        let polls = std::cell::Cell::new(0);
        let stop_after_one = || {
            polls.set(polls.get() + 1);
            // the plan is on disk before the first file moves
            assert_eq!(read_journal(&journal).unwrap().unwrap().moves.len(), 3);
            polls.get() > 1
        };
        let cut = organize(&desk, &journal, false, 100, &stop_after_one).unwrap();
        assert_eq!((cut["count"].as_u64(), cut["left"].as_u64()), (Some(1), Some(2)), "{cut}");
        assert_eq!(cut["stopped"], true);
        assert_eq!(undo_organize(&journal).unwrap()["restored"], 1);

        // killed after the plan was written: undo restores what moved and ignores the rest
        let plan: Vec<JournalMove> = ["a.png", "b.png"]
            .iter()
            .map(|n| JournalMove {
                from: desk.join(n).to_string_lossy().to_string(),
                to: desk.join("Images").join(n).to_string_lossy().to_string(),
            })
            .collect();
        write_journal(&journal, &plan).unwrap();
        fs::rename(desk.join("a.png"), desk.join("Images").join("a.png")).unwrap();
        let undo = undo_organize(&journal).unwrap();
        assert_eq!(undo["restored"], 1);
        assert_eq!(undo["skipped"].as_array().unwrap().len(), 0, "{undo}");
        assert!(desk.join("a.png").exists() && !journal.exists());

        // a file where the category folder should be: named, not swallowed
        fs::remove_dir_all(desk.join("Images")).unwrap();
        fs::write(desk.join("Images"), "a file in the way").unwrap();
        let blocked = organize(&desk, &journal, false, 100, GO).unwrap();
        assert_eq!(blocked["failed"].as_array().unwrap().len(), 3, "{blocked}");
        assert!(desk.join("a.png").exists());
    }

    #[test]
    fn a_listing_counts_everything_it_does_not_show() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..7 {
            fs::write(dir.path().join(format!("{i}.txt")), "").unwrap();
        }
        fs::create_dir(dir.path().join("folder")).unwrap();
        let v = list_dir(dir.path(), 3).unwrap();
        assert_eq!((v["files"].as_u64(), v["folders"].as_u64()), (Some(7), Some(1)));
        assert_eq!(v["entries"].as_array().unwrap().len(), 3);
        assert_eq!(v["truncated"], true);
        assert_eq!(list_dir(dir.path(), 8).unwrap()["truncated"], false);
    }

    #[test]
    fn a_search_finds_folders_and_admits_when_it_stopped_early() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Tax 2025")).unwrap();
        for i in 0..20 {
            fs::write(dir.path().join(format!("{i}.txt")), "").unwrap();
        }
        let found = find_files(dir.path(), "tax", 10).unwrap();
        assert_eq!(found.hits.len(), 1);
        assert!(!found.partial);
        let cut = search_tree(dir.path(), "nothing like it", 10, 5, GO).unwrap();
        assert!(cut.partial && cut.hits.is_empty() && cut.visited == 5);
    }

    #[test]
    fn trash_restores_by_the_name_it_had_and_can_be_emptied() {
        let dir = tempfile::tempdir().unwrap();
        let base = real_path(dir.path()).unwrap();
        let trash = base.join("trash");
        let file = base.join("Passport.pdf");
        for text in ["old", "new"] {
            fs::write(&file, text).unwrap();
            move_to_trash(&file, &trash).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        restore_from_trash("passport.pdf", &trash).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new", "the newest one comes back");
        assert_eq!(trash_size(&trash), (1, 3));
        assert_eq!(empty_trash(&trash).unwrap(), (1, 0));
        assert!(trash_list(&trash, 10).is_empty());
        assert!(restore_from_trash("passport.pdf", &trash).is_err());
        assert!(file.exists());
    }

    #[test]
    fn a_long_name_still_fits_into_the_trash() {
        assert_eq!(trash_name(1_700_000_000_000, "a.txt"), "1700000000000-a.txt");
        for name in [format!("{}.html", "x".repeat(250)), "य".repeat(254), format!("{}.txt", "😀".repeat(125))] {
            let kept = trash_name(1_700_000_000_000, &name);
            let units = kept.encode_utf16().count();
            assert!((250..=MAX_NAME).contains(&units), "{units}");
            assert_eq!(Path::new(&kept).extension(), Path::new(&name).extension());
        }
    }

    #[test]
    fn what_is_trashed_while_the_trash_is_emptied_keeps_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let base = real_path(dir.path()).unwrap();
        let trash = base.join("trash");
        let busy = std::thread::spawn({
            let (base, trash) = (base.clone(), trash.clone());
            move || {
                for i in 0..40 {
                    let file = base.join(format!("{i}.txt"));
                    fs::write(&file, "x").unwrap();
                    move_to_trash(&file, &trash).unwrap();
                }
            }
        });
        let mut gone = 0;
        while !busy.is_finished() {
            gone += empty_trash(&trash).unwrap().0;
        }
        busy.join().unwrap();
        assert_eq!(gone + trash_size(&trash).0, 40, "every item is either gone or listed");
        let loose = fs::read_dir(&trash).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".txt")).count();
        assert_eq!(loose, trash_size(&trash).0);
    }

    #[cfg(windows)]
    #[test]
    fn a_name_can_change_only_its_capitals() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("readme.md"), "x").unwrap();
        move_path(&dir.path().join("readme.md"), &dir.path().join("README.md")).unwrap();
        let names: Vec<String> = fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(names, ["README.md"]);
        assert!(move_path(&dir.path().join("README.md"), &dir.path().join("README.md")).is_err(), "onto itself is no rename");
    }

    #[test]
    fn trashing_a_link_leaves_its_target_alone() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("keep.txt"), "x").unwrap();
        let link = dir.path().join("link");
        link_to(&real, &link);
        move_to_trash(&link, &dir.path().join("trash")).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(real.join("keep.txt").exists());
    }
}
