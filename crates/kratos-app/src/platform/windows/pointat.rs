//! What is under a point ("this", "there"), and the extra facts a desk needs:
//! the folder an Explorer window shows and a browser window's address.
//!
//! Read-only. A password field is reported as such and nothing else about it
//! is read; field contents are never returned.

use super::deskwin;
use super::ocr::{enter_mta, ComWorker};
use kratos_actions::signature::world::{Spot, Win};
use kratos_core::{KratosError, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{CoCreateInstance, IDispatch, CLSCTX_ALL, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern, TreeScope_Descendants, UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_GroupControlTypeId, UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId, UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId,
    UIA_PaneControlTypeId, UIA_TabItemControlTypeId, UIA_TextControlTypeId, UIA_TreeItemControlTypeId, UIA_ValuePatternId,
    UIA_WindowControlTypeId, UIA_CONTROLTYPE_ID,
};
use windows::Win32::UI::Shell::{IShellWindows, IWebBrowser2, ShellWindows};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, GetClassNameW, GetWindowThreadProcessId, WindowFromPoint, GA_ROOT};

static WORKER: ComWorker = ComWorker::new("pointer lookup", enter_mta);
const LOOK_TIMEOUT: Duration = Duration::from_millis(1500);
const DETAIL_TIMEOUT: Duration = Duration::from_millis(4000);
/// How far up the element tree to look for something with a name.
const CLIMB: usize = 6;

fn backend(what: &'static str) -> impl Fn(windows::core::Error) -> KratosError {
    move |e| KratosError::Backend(format!("{what}: {e}"))
}

fn automation() -> Result<IUIAutomation> {
    // SAFETY: COM is initialised on the worker thread.
    unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }.map_err(backend("UI Automation"))
}

/// Folders shown by open Explorer windows: handle → every tab's folder
/// (`None` for a page without one, such as Home or This PC).
fn explorer_folders() -> HashMap<u64, Vec<Option<PathBuf>>> {
    let mut out: HashMap<u64, Vec<Option<PathBuf>>> = HashMap::new();
    // SAFETY: standard shell automation on a thread with COM initialised.
    unsafe {
        let Ok(shell) = CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_ALL) else { return out };
        for i in 0..shell.Count().unwrap_or(0).min(64) {
            let item: windows::core::Result<IDispatch> = shell.Item(&VARIANT::from(i));
            let Ok(browser) = item.and_then(|d| d.cast::<IWebBrowser2>()) else { continue };
            let (Ok(hwnd), Ok(url)) = (browser.HWND(), browser.LocationURL()) else { continue };
            out.entry(hwnd.0 as u64).or_default().push(file_url(&url.to_string()));
        }
    }
    out
}

/// `file:///C:/a%20b` → `C:\a b`, `file://nas/media` → `\\nas\media`
/// (virtual folders have no such address).
fn file_url(url: &str) -> Option<PathBuf> {
    let (mut bytes, rest) = match url.strip_prefix("file:///") {
        Some(rest) => (Vec::with_capacity(rest.len()), rest),
        None => (b"\\\\".to_vec(), url.strip_prefix("file://").filter(|r| !r.is_empty())?),
    };
    let mut it = rest.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = [it.next()?, it.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(if b == b'/' { b'\\' } else { b });
        }
    }
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

/// The folder of the tab in front. With several tabs it is the one the window
/// title names; `None` when that is not certain, because files are moved and
/// deleted by this answer.
fn active_folder(tabs: &[Option<PathBuf>], title: &str) -> Option<PathBuf> {
    if let [only] = tabs {
        return only.clone();
    }
    let title = title.to_lowercase();
    let mut named: Vec<(usize, &PathBuf)> = tabs.iter().flatten().filter_map(|p| Some((title_names(&title, p)?, p))).collect();
    named.sort_by_key(|(len, _)| std::cmp::Reverse(*len));
    named.dedup_by(|a, b| a.1 == b.1);
    match named.as_slice() {
        [(_, one)] => Some((*one).clone()),
        // "Photos 2024" rather than "Photos"; two folders of one name stay a riddle
        [(a, best), (b, _), ..] if a > b => Some((*best).clone()),
        _ => None,
    }
}

/// How many bytes of a lower-case Explorer title name `folder`: "photos",
/// "photos - file explorer", "photos and 2 more tabs - file explorer", or the
/// same with the full path. A drive is named "windows (c:)".
fn title_names(title: &str, folder: &Path) -> Option<usize> {
    let whole = folder.to_string_lossy().to_lowercase();
    let mut labels = vec![whole.clone()];
    match folder.file_name() {
        Some(name) => labels.push(name.to_string_lossy().to_lowercase()),
        None => {
            let drive = format!("({})", whole.trim_end_matches('\\'));
            if let Some(at) = title.find(&drive) {
                labels.push(title[..at + drive.len()].to_string());
            }
        }
    }
    labels
        .into_iter()
        .filter(|label| !label.is_empty())
        .filter(|label| {
            title.strip_prefix(label.as_str()).is_some_and(|rest| {
                // " and 2 more tabs": a word, then a number
                let counts_tabs = || {
                    let mut words = rest.split_whitespace();
                    words.next().is_some_and(|w| w.chars().all(char::is_alphabetic))
                        && words.take(2).any(|w| w.chars().all(|c| c.is_ascii_digit()))
                };
                rest.trim().is_empty()
                    || [" - ", " – ", " — "].iter().any(|sep| rest.starts_with(sep))
                    || (rest.starts_with(' ') && counts_tabs())
            })
        })
        .map(|label| label.len())
        .max()
}

fn value_of(el: &IUIAutomationElement) -> Option<String> {
    // SAFETY: pattern query on a live element; errors are ordinary.
    unsafe {
        let pattern: IUIAutomationValuePattern = el.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        pattern.CurrentValue().ok().map(|v| v.to_string())
    }
}

fn is_browser(stem: &str) -> bool {
    matches!(stem, "chrome" | "msedge" | "brave" | "vivaldi" | "opera" | "firefox" | "chromium")
}

/// The address bar of a browser window, only when it clearly holds an address.
fn browser_address(auto: &IUIAutomation, hwnd: u64) -> Option<String> {
    // SAFETY: element search inside one window handle that was just listed.
    unsafe {
        let root = auto.ElementFromHandle(HWND(hwnd as usize as *mut _)).ok()?;
        let edits = auto.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_EditControlTypeId.0)).ok()?;
        let found = root.FindAll(TreeScope_Descendants, &edits).ok()?;
        for i in 0..found.Length().ok()?.min(40) {
            let el = found.GetElement(i).ok()?;
            let name = el.CurrentName().unwrap_or_default().to_string().to_lowercase();
            let id = el.CurrentAutomationId().unwrap_or_default().to_string();
            // Chromium's own name for the address bar, the same in every language
            let class = el.CurrentClassName().unwrap_or_default().to_string();
            let bar = class.starts_with("Omnibox")
                || id == "urlbar-input"
                || name.starts_with("address and search bar")
                || name.starts_with("search with ");
            if !bar || el.CurrentIsPassword().is_ok_and(|p| p.as_bool()) {
                continue;
            }
            return address(&value_of(&el)?);
        }
        None
    }
}

/// Browsers hide the scheme; text with spaces or no dot is a search, not an
/// address. A bare IP address or `localhost` with a port is a device or a
/// server at home, which rarely has a certificate.
fn address(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    if t.starts_with("http://") || t.starts_with("https://") {
        return Some(t.to_string());
    }
    let host = t.split(['/', '?', '#']).next()?;
    let (name, port) = match host.split_once(':') {
        Some((name, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => (name, Some(port)),
        Some(_) => return None,
        None => (host, None),
    };
    let local = port.is_some() && (name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::Ipv4Addr>().is_ok());
    let scheme = if local { "http" } else { "https" };
    (local || name.contains('.')).then(|| format!("{scheme}://{t}"))
}

/// Fill `folder` and `url` for the windows that have them.
pub(super) fn add_details(all: &mut [Win]) {
    let wanted: Vec<(u64, String, String)> = all.iter().map(|w| (w.id, w.stem(), w.title.clone())).collect();
    let found = WORKER.run(DETAIL_TIMEOUT, move || {
        let folders = explorer_folders();
        let auto = automation()?;
        Ok(wanted
            .into_iter()
            .filter_map(|(id, stem, title)| {
                if stem == "explorer" {
                    let folder = active_folder(folders.get(&id)?, &title)?;
                    Some((id, folder.to_string_lossy().to_string(), String::new()))
                } else if is_browser(&stem) {
                    Some((id, String::new(), browser_address(&auto, id)?))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>())
    });
    match found {
        Ok(found) => {
            for (id, folder, url) in found {
                if let Some(w) = all.iter_mut().find(|w| w.id == id) {
                    w.folder = folder;
                    w.url = url;
                }
            }
        }
        Err(err) => tracing::debug!("window details unavailable: {err}"),
    }
}

fn kind_word(t: UIA_CONTROLTYPE_ID) -> &'static str {
    match t {
        t if t == UIA_ButtonControlTypeId => "button",
        t if t == UIA_HyperlinkControlTypeId => "link",
        t if t == UIA_ImageControlTypeId => "image",
        t if t == UIA_ListItemControlTypeId || t == UIA_TreeItemControlTypeId => "item",
        t if t == UIA_EditControlTypeId => "text field",
        t if t == UIA_DocumentControlTypeId => "document",
        t if t == UIA_TextControlTypeId => "text",
        t if t == UIA_TabItemControlTypeId => "tab",
        t if t == UIA_MenuItemControlTypeId => "menu item",
        t if t == UIA_CheckBoxControlTypeId => "checkbox",
        t if t == UIA_ComboBoxControlTypeId => "drop-down",
        _ => "area",
    }
}

fn container(t: UIA_CONTROLTYPE_ID) -> bool {
    t == UIA_PaneControlTypeId || t == UIA_GroupControlTypeId || t == UIA_WindowControlTypeId
}

/// The file a shell list item stands for (extensions may be hidden).
fn file_in(folder: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains(['\\', '/']) {
        return None;
    }
    let exact = folder.join(name);
    let mut hits = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .take(5000)
        .map(|e| e.path())
        .filter(|p| p.file_stem().is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(name)));
    let first = hits.next();
    let second = hits.next();
    // "report" next to "report.pdf" with extensions hidden: do not guess
    match (exact.exists(), first, second) {
        (true, None, _) => Some(exact),
        (true, Some(only), None) if only == exact => Some(exact),
        (false, Some(only), None) => Some(only),
        _ => None,
    }
}

/// The desktop shows the user's own items and those of all users together:
/// the one item called `name`, never a guess between two.
fn desktop_item(folders: &[PathBuf], name: &str) -> Option<PathBuf> {
    let mut hits = folders.iter().filter_map(|f| file_in(f, name));
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}

/// The Desktop folder all users share.
fn public_desktop() -> Option<PathBuf> {
    std::env::var_os("PUBLIC").map(|p| PathBuf::from(p).join("Desktop"))
}

fn describe(x: i32, y: i32) -> Result<Spot> {
    let mut spot = Spot { x, y, ..Spot::default() };
    let at = windows_sys::Win32::Foundation::POINT { x, y };
    // SAFETY: plain queries about a point and the window found there.
    let (root, pid, me, class) = unsafe {
        let root = GetAncestor(WindowFromPoint(at), GA_ROOT);
        let mut pid = 0u32;
        GetWindowThreadProcessId(root, &mut pid);
        let mut buf = [0u16; 128];
        let n = GetClassNameW(root, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        (root, pid, GetCurrentProcessId(), String::from_utf16_lossy(&buf[..n]))
    };
    if pid == me {
        spot.own = true;
        return Ok(spot);
    }
    spot.window = deskwin::windows().into_iter().find(|w| w.id == root as usize as u64);
    let desktop = matches!(class.as_str(), "Progman" | "WorkerW");

    let auto = automation()?;
    // SAFETY: element lookup and a bounded walk up its parents.
    unsafe {
        let element = auto.ElementFromPoint(POINT { x, y }).map_err(backend("element at point"))?;
        if element.CurrentIsPassword().is_ok_and(|p| p.as_bool()) {
            spot.password = true;
            spot.kind = "password field".into();
            return Ok(spot);
        }
        let walker = auto.ControlViewWalker().map_err(backend("element tree"))?;
        let mut chain = vec![element];
        while chain.len() < CLIMB {
            let Some(parent) = chain.last().and_then(|e| walker.GetParentElement(e).ok()) else { break };
            chain.push(parent);
        }
        let seen: Vec<(UIA_CONTROLTYPE_ID, String)> = chain
            .iter()
            .map(|e| (e.CurrentControlType().unwrap_or_default(), e.CurrentName().unwrap_or_else(|_| BSTR::new()).to_string()))
            .collect();
        let pick = seen
            .iter()
            .position(|(t, _)| *t == UIA_HyperlinkControlTypeId)
            .or_else(|| seen.iter().position(|(t, _)| *t == UIA_ListItemControlTypeId || *t == UIA_TreeItemControlTypeId))
            .or_else(|| seen.iter().position(|(t, n)| !n.trim().is_empty() && !container(*t)))
            .unwrap_or(0);
        let (kind, name) = &seen[pick];
        spot.kind = kind_word(*kind).into();
        spot.name = kratos_actions::truncate(name.trim(), 120);
        if *kind == UIA_HyperlinkControlTypeId {
            spot.url = value_of(&chain[pick]).filter(|v| v.starts_with("http://") || v.starts_with("https://")).unwrap_or_default();
        }
        let stem = spot.window.as_ref().map(|w| w.stem()).unwrap_or_default();
        let folder = if desktop {
            Some(kratos_actions::host::desktop_dir())
        } else if stem == "explorer" {
            let title = spot.window.as_ref().map(|w| w.title.clone()).unwrap_or_default();
            explorer_folders().get(&(root as usize as u64)).and_then(|tabs| active_folder(tabs, &title))
        } else {
            None
        };
        if let Some(folder) = folder {
            if *kind == UIA_ListItemControlTypeId {
                let mut folders = vec![folder.clone()];
                folders.extend(public_desktop().filter(|_| desktop));
                if let Some(path) = desktop_item(&folders, name.trim()) {
                    spot.kind = if path.is_dir() { "folder".into() } else { "file".into() };
                    spot.path = path.to_string_lossy().to_string();
                }
            }
            spot.folder = folder.to_string_lossy().to_string();
        }
    }
    Ok(spot)
}

pub(super) fn element_at(x: i32, y: i32) -> Result<Value> {
    let spot = WORKER.run(LOOK_TIMEOUT, move || describe(x, y))?;
    Ok(serde_json::to_value(spot)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_folder_urls() {
        assert_eq!(address("github.com/a/b").as_deref(), Some("https://github.com/a/b"));
        assert_eq!(address("http://example.org").as_deref(), Some("http://example.org"));
        assert_eq!(address("how to cook rice"), None);
        assert_eq!(address("localhost"), None);
        assert_eq!(file_url("file:///C:/My%20Stuff/a"), Some(PathBuf::from("C:\\My Stuff\\a")));
        assert_eq!(file_url("::{virtual}"), None);
        assert_eq!(file_url("file://server/share/a%20b"), Some(PathBuf::from("\\\\server\\share\\a b")));
        assert_eq!(file_url("file://"), None);
        assert_eq!(address("192.168.1.1:8080").as_deref(), Some("http://192.168.1.1:8080"));
        assert_eq!(address("localhost:3000/x").as_deref(), Some("http://localhost:3000/x"));
        assert_eq!(address("example.com:8443/x").as_deref(), Some("https://example.com:8443/x"));
        assert_eq!(address("me:secret@example.com"), None);
        assert_eq!(address("example.com:"), None);
    }

    #[test]
    fn the_tab_in_front_is_named_by_the_title_or_not_at_all() {
        let tab = |p: &str| Some(PathBuf::from(p));
        let (photos, year) = (tab(r"C:\me\Photos"), tab(r"C:\me\Photos 2024"));
        let two = [photos.clone(), year.clone()];
        assert_eq!(active_folder(&two, "Photos 2024 and 1 more tab - File Explorer"), year);
        assert_eq!(active_folder(&two, "Photos 2024"), year);
        assert_eq!(active_folder(&two, "Photos und 1 weitere Registerkarte – Datei-Explorer"), photos);
        assert_eq!(active_folder(&two, r"C:\me\Photos - File Explorer"), photos, "the title may show the full path");
        // the tab in front shows no folder, or one of two with the same name
        assert_eq!(active_folder(&[photos.clone(), None], "Home and 1 more tab - File Explorer"), None);
        assert_eq!(active_folder(&[photos.clone(), None], "Photos (D:) and 1 more tab - File Explorer"), None);
        assert_eq!(active_folder(&[photos.clone(), tab(r"D:\old\Photos")], "Photos and 1 more tab - File Explorer"), None);
        assert_eq!(active_folder(&[photos.clone(), tab(r"D:\")], "Data (D:) and 1 more tab - File Explorer"), tab(r"D:\"));
        assert_eq!(active_folder(&[photos.clone()], "anything"), photos);
        assert_eq!(active_folder(&[None], "Home"), None);
    }

    #[test]
    fn desktop_items_of_all_users_are_found_but_never_guessed() {
        let (own, shared) = (tempfile::tempdir().expect("tempdir"), tempfile::tempdir().expect("tempdir"));
        let folders = [own.path().to_path_buf(), shared.path().to_path_buf()];
        std::fs::write(shared.path().join("Chrome.lnk"), b"x").expect("write");
        assert_eq!(desktop_item(&folders, "Chrome"), Some(shared.path().join("Chrome.lnk")));
        std::fs::write(own.path().join("Chrome.lnk"), b"x").expect("write");
        assert_eq!(desktop_item(&folders, "Chrome"), None);
    }

    #[test]
    fn hidden_extensions_still_name_one_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("report.pdf"), b"x").expect("write");
        assert_eq!(file_in(dir.path(), "report"), Some(dir.path().join("report.pdf")));
        std::fs::write(dir.path().join("report.txt"), b"x").expect("write");
        assert_eq!(file_in(dir.path(), "report"), None, "two candidates: do not guess");
        assert_eq!(file_in(dir.path(), "..\\report"), None);
        assert_eq!(file_in(dir.path(), "report.pdf"), Some(dir.path().join("report.pdf")), "the whole name is exact");
        std::fs::write(dir.path().join("notes"), b"x").expect("write");
        assert_eq!(file_in(dir.path(), "notes"), Some(dir.path().join("notes")));
        std::fs::write(dir.path().join("notes.md"), b"x").expect("write");
        assert_eq!(file_in(dir.path(), "notes"), None, "either could be the one shown");
    }
}
