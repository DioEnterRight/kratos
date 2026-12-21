//! From a view graph to app-pack style actions ("open settings", "search", "new note"),
//! flows (how to reach each view) and the finished [`UiConnector`].

use super::explore::Explored;
use super::model::*;
use crate::apppack::norm_phrase;
use crate::uia::{destructive_label, normalize, UiWindow};
use std::collections::{BTreeMap, BTreeSet};

const MAX_TOGGLES: usize = 40;

fn unique(taken: &mut BTreeSet<String>, base: &str) -> String {
    let base: String = if base.is_empty() { "item".into() } else { base.chars().take(44).collect() };
    let mut id = base.clone();
    let mut n = 2;
    while !taken.insert(id.clone()) {
        id = format!("{base}_{n}");
        n += 1;
    }
    id
}

/// Views by distance from the start view (unreachable ones are left out).
fn depths(views: &[View], edges: &[Edge], start: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> =
        views.iter().enumerate().filter_map(|(i, v)| shortest_path(edges, start, &v.id).map(|p| (p.len(), i))).collect();
    out.sort();
    out
}

fn phrases(label: &str, verbs: &[&str]) -> Vec<String> {
    let name = norm_phrase(&normalize(label));
    let mut out = vec![name.clone()];
    out.extend(verbs.iter().map(|v| format!("{v} {name}")));
    out.dedup();
    out
}

fn control_ref(c: &Control) -> ControlRef {
    ControlRef { label: c.label.clone(), role: c.role.clone(), locator: c.locator.clone() }
}

/// The actions a graph supports. Controls that were skipped as destructive never become one.
pub fn generate(views: &[View], edges: &[Edge], start: &str) -> Vec<LearnedAction> {
    let mut taken = BTreeSet::new();
    let mut out = Vec::new();
    let order = depths(views, edges, start);
    // open <view>
    for (depth, i) in &order {
        if *depth == 0 {
            continue;
        }
        let v = &views[*i];
        let name = normalize(&v.name);
        if name.is_empty() || destructive_label(&v.name).is_some() {
            continue;
        }
        let id = unique(&mut taken, &format!("open_{}", slug(&v.name)));
        out.push(LearnedAction {
            id,
            label: format!("Open {}", v.name.trim()),
            say: phrases(&v.name, &["open", "go to", "show", "show me"]),
            params: Vec::new(),
            kind: ActionKind::Open,
            view: v.id.clone(),
            control: None,
            confirm: None,
            group: Some("navigation".into()),
            note: None,
        });
    }
    // search fields, new/add buttons, toggles
    let mut searches = 0;
    let mut toggles = 0;
    for (_, i) in &order {
        let v = &views[*i];
        for c in &v.controls {
            let norm = normalize(&c.label);
            if destructive_label(&c.label).is_some() {
                continue;
            }
            match c.kind {
                ControlKind::Field if c.role == "edit" && norm.split(' ').any(|w| matches!(w, "search" | "find")) => {
                    let id =
                        if searches == 0 { unique(&mut taken, "search") } else { unique(&mut taken, &format!("search_{}", slug(&v.name))) };
                    let first = searches == 0;
                    searches += 1;
                    out.push(LearnedAction {
                        id,
                        label: if first { "Search".into() } else { format!("Search in {}", v.name.trim()) },
                        say: if first {
                            vec!["search".into(), "search for".into(), "find".into()]
                        } else {
                            phrases(&v.name, &["search in", "find in"])
                        },
                        params: vec!["q".into()],
                        kind: ActionKind::Search,
                        view: v.id.clone(),
                        control: Some(control_ref(c)),
                        confirm: None,
                        group: Some("search".into()),
                        note: Some("types the query into the app's search box and presses Enter".into()),
                    });
                }
                ControlKind::Button | ControlKind::Menu | ControlKind::Link
                    if c.skipped.as_deref().is_some_and(|s| s.ends_with("creates something")) =>
                {
                    let id = unique(&mut taken, &slug(&c.label));
                    out.push(LearnedAction {
                        id,
                        label: c.label.trim().to_string(),
                        say: phrases(&c.label, &["create", "make"]),
                        params: Vec::new(),
                        kind: ActionKind::New,
                        view: v.id.clone(),
                        control: Some(control_ref(c)),
                        confirm: None,
                        group: Some("create".into()),
                        note: None,
                    });
                }
                ControlKind::Toggle if !norm.is_empty() && toggles < MAX_TOGGLES => {
                    toggles += 1;
                    let id = unique(&mut taken, &format!("toggle_{}", slug(&c.label)));
                    out.push(LearnedAction {
                        id,
                        label: format!("Toggle {}", c.label.trim()),
                        say: phrases(&c.label, &["toggle", "switch"]),
                        params: Vec::new(),
                        kind: ActionKind::Toggle,
                        view: v.id.clone(),
                        control: Some(control_ref(c)),
                        confirm: None,
                        group: Some("settings".into()),
                        note: None,
                    });
                }
                _ => {}
            }
        }
    }
    out.truncate(MAX_ACTIONS);
    out
}

/// "Settings › Privacy" style paths to every view.
pub fn flows(views: &[View], edges: &[Edge], start: &str) -> Vec<Flow> {
    let by_id: BTreeMap<&str, &View> = views.iter().map(|v| (v.id.as_str(), v)).collect();
    depths(views, edges, start)
        .into_iter()
        .filter(|(d, _)| *d > 0)
        .filter_map(|(_, i)| {
            let v = &views[i];
            let path = shortest_path(edges, start, &v.id)?;
            let labels: Vec<String> = path.iter().map(|e| e.label.clone()).collect();
            by_id.get(v.id.as_str())?;
            Some(Flow { name: v.name.clone(), view: v.id.clone(), labels })
        })
        .collect()
}

/// Assemble the saved connector from an exploration of `window`'s app.
pub fn assemble(app: &str, window: &UiWindow, explored: Explored, now: i64) -> UiConnector {
    let id = slug(app);
    let key = crate::uia::MapKey::for_window(window);
    let actions = generate(&explored.views, &explored.edges, &explored.start);
    let flows = flows(&explored.views, &explored.edges, &explored.start);
    let mut aliases = vec![norm_phrase(app)];
    let by_process = stem(&window.process);
    if !by_process.is_empty() && !aliases.contains(&by_process) {
        aliases.push(by_process);
    }
    UiConnector {
        version: SCHEMA_VERSION,
        id,
        app: app.trim().to_string(),
        process: window.process.clone(),
        class: window.class.clone(),
        title_pattern: key.title_pattern,
        aliases,
        enabled: true,
        learned_at: now,
        start_view: explored.start,
        views: explored.views,
        edges: explored.edges,
        flows,
        actions,
        stats: explored.stats,
    }
}
