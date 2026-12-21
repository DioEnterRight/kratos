//! `kratos ui dump` and the `kratos bench` UI Automation row.
//!
//! `ui dump` waits a few seconds (switch to the window you want to read),
//! walks the foreground window through the native UI Automation backend and
//! prints the same numbered element list the brain and Gemini Live receive
//! from `ui_snapshot`. The bench row times a real walk of the foreground
//! window on Windows plus the pure compaction and fuzzy-resolution steps on
//! a synthetic 2000-element tree (every OS).

use crate::cli::UiCommand;
use crate::commands::emit;
use crate::platform::NativeHooks;
use anyhow::Result;
use kratos_actions::uia::{compact, pat, render, resolve, RawElement, RawTree, SnapshotRequest, UiAction, UiWindow, DEFAULT_MAX_ITEMS};
use kratos_actions::PlatformHooks;
use serde::Serialize;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// `kratos ui …`.
pub fn run(action: &UiCommand) -> Result<ExitCode> {
    match action {
        UiCommand::Dump { delay, max, json } => dump(*delay, *max as usize, *json),
    }
}

fn dump(delay: u64, max: usize, json: bool) -> Result<ExitCode> {
    if delay > 0 && !json {
        emit(&format!("Reading the foreground window in {delay} s: switch to it now…\n"));
    }
    std::thread::sleep(Duration::from_secs(delay));
    let hooks = NativeHooks::new();
    let started = Instant::now();
    let tree = match hooks.ui_snapshot(&SnapshotRequest::default()) {
        Ok(t) => t,
        Err(e) => {
            emit(&format!("UI Automation snapshot failed: {e}\n"));
            return Ok(ExitCode::from(1));
        }
    };
    let snap = compact(&tree, max);
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    if json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&snap)?));
    } else {
        emit(&render(&snap));
        emit(&format!(
            "\nwalk {:.1} ms · total {:.1} ms · {} raw elements{}\n",
            tree.walk_ms,
            ms,
            tree.elements.len(),
            if tree.truncated { " (truncated)" } else { "" }
        ));
    }
    Ok(ExitCode::SUCCESS)
}

/// The UI Automation row of `kratos bench`.
#[derive(Debug, Clone, Serialize)]
pub struct UiaBench {
    /// Real walk of the foreground window (Windows only).
    pub snapshot_p50_ms: Option<f64>,
    pub snapshot_elements: usize,
    pub snapshot_window: String,
    /// Why no real walk was measured.
    pub unavailable: Option<String>,
    /// Pure ranking/compaction of the synthetic walk.
    pub compact_us: f64,
    /// Fuzzy name → element over the compacted snapshot.
    pub resolve_us: f64,
    pub synthetic_elements: usize,
}

/// A synthetic walk shaped like a busy app: toolbars, a list, form fields.
fn synthetic_tree(n: usize) -> RawTree {
    let roles = ["button", "text", "listitem", "edit", "group", "menuitem", "checkbox", "link", "pane", "tabitem"];
    let elements = (0..n)
        .map(|i| {
            let role = roles[i % roles.len()];
            let patterns = match role {
                "button" | "menuitem" | "link" => pat::INVOKE,
                "edit" => pat::VALUE,
                "checkbox" => pat::TOGGLE,
                "listitem" | "tabitem" => pat::SELECTION_ITEM,
                _ => 0,
            };
            RawElement {
                index: i as u32,
                parent: i.checked_sub(1).map(|p| (p / 8) as u32),
                depth: (i % 12) as u16,
                role: role.to_string(),
                name: format!("{} {}", ["Save", "Open", "Search", "Send", "Inbox", "Settings", "Row", "Filter"][i % 8], i),
                rect: [(i % 40) as i32 * 30, (i / 40) as i32 * 20, 28, 18],
                enabled: i % 17 != 0,
                focused: i == 3,
                patterns,
                ..RawElement::default()
            }
        })
        .collect();
    RawTree {
        seq: 1,
        window: UiWindow {
            hwnd: 1,
            pid: 1,
            process: "bench.exe".into(),
            class: "Bench".into(),
            title: "Bench".into(),
            rect: [0, 0, 1920, 1080],
        },
        elements,
        structure_gen: 0,
        walk_ms: 0.0,
        truncated: false,
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

pub fn bench() -> UiaBench {
    let tree = synthetic_tree(2000);
    let mut compact_samples = Vec::with_capacity(20);
    let mut snap = compact(&tree, DEFAULT_MAX_ITEMS);
    for _ in 0..20 {
        let t = Instant::now();
        snap = compact(&tree, DEFAULT_MAX_ITEMS);
        compact_samples.push(t.elapsed().as_secs_f64() * 1e6);
    }
    let mut resolve_samples = Vec::with_capacity(50);
    for i in 0..50 {
        let query = ["save", "search box", "send", "settings", "inbox"][i % 5];
        let t = Instant::now();
        let hit = resolve(&snap, query, UiAction::Click, None);
        resolve_samples.push(t.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(hit);
    }
    let hooks = NativeHooks::new();
    let mut walk_samples = Vec::new();
    let mut elements = 0;
    let mut window = String::new();
    let mut unavailable = None;
    for _ in 0..3 {
        let t = Instant::now();
        match hooks.ui_snapshot(&SnapshotRequest::default()) {
            Ok(tree) => {
                walk_samples.push(t.elapsed().as_secs_f64() * 1000.0);
                elements = tree.elements.len();
                window = tree.window.title;
            }
            Err(e) => {
                unavailable = Some(e.to_string());
                break;
            }
        }
    }
    UiaBench {
        snapshot_p50_ms: (!walk_samples.is_empty()).then(|| median(walk_samples)),
        snapshot_elements: elements,
        snapshot_window: window,
        unavailable,
        compact_us: median(compact_samples),
        resolve_us: median(resolve_samples),
        synthetic_elements: tree.elements.len(),
    }
}

/// The bench text row value.
pub fn bench_row(b: &UiaBench) -> String {
    let real = match (b.snapshot_p50_ms, &b.unavailable) {
        (Some(ms), _) => format!("walk p50 {ms:.1} ms ({} elements)", b.snapshot_elements),
        (None, Some(why)) => format!("walk n/a ({})", kratos_actions::truncate(why, 60)),
        (None, None) => "walk n/a".to_string(),
    };
    format!("{real} · compact {:.0} us · resolve {:.0} us  ({} synthetic)", b.compact_us, b.resolve_us, b.synthetic_elements)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bench_measures_the_pure_pipeline_everywhere() {
        let b = bench();
        assert_eq!(b.synthetic_elements, 2000);
        assert!(b.compact_us > 0.0 && b.resolve_us > 0.0);
        if cfg!(not(windows)) {
            assert!(b.snapshot_p50_ms.is_none() && b.unavailable.is_some(), "no fake walk off Windows");
        }
        let row = bench_row(&b);
        assert!(row.contains("compact") && row.contains("2000 synthetic"), "{row}");
    }

    #[test]
    fn synthetic_snapshot_is_capped_and_numbered() {
        let snap = compact(&synthetic_tree(2000), DEFAULT_MAX_ITEMS);
        assert_eq!(snap.items.len(), DEFAULT_MAX_ITEMS);
        assert_eq!(snap.items.last().map(|i| i.id), Some(DEFAULT_MAX_ITEMS as u32));
        assert!(resolve(&snap, "save", UiAction::Click, None).is_some());
    }
}
