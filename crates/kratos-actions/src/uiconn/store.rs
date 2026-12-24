//! Saved UI connectors in Cerebro's operational key/value table (`uiconn.<id>`).
//!
//! Like the UIA maps they are operational data, not memories: they stay on disk
//! in every memory mode. A connector written by a newer schema is left alone
//! (not loaded, not overwritten).

use super::model::*;
use kratos_core::{KratosError, Result};
use kratos_memory::Cerebro;

fn key(id: &str) -> String {
    format!("{KV_PREFIX}{id}")
}

fn mem_err(e: impl std::fmt::Display) -> KratosError {
    KratosError::Other(format!("UI connector store: {e}"))
}

/// Save (create or replace) a connector.
pub fn save(mem: &Cerebro, c: &UiConnector) -> Result<()> {
    if c.id.is_empty() {
        return Err(KratosError::Denied("a UI connector needs a name".into()));
    }
    let there = mem.kv_get(&key(&c.id)).map_err(mem_err)?;
    let version = there.as_ref().and_then(|v| v.get("version")).and_then(serde_json::Value::as_u64).unwrap_or(0);
    if version > u64::from(SCHEMA_VERSION) {
        return Err(KratosError::Denied(format!("a newer KRATOS learned {}; update KRATOS to learn it again", c.app)));
    }
    let value = serde_json::to_value(c).map_err(mem_err)?;
    mem.kv_set(&key(&c.id), &value).map_err(mem_err)
}

/// One connector by id; `None` when missing, unreadable or from a newer schema.
pub fn load(mem: &Cerebro, id: &str) -> Option<UiConnector> {
    let value = mem.kv_get(&key(id)).ok().flatten()?;
    let c: UiConnector = serde_json::from_value(value).ok()?;
    (c.version <= SCHEMA_VERSION).then_some(c)
}

/// Every readable connector, sorted by id.
pub fn list(mem: &Cerebro) -> Vec<UiConnector> {
    mem.kv_keys(KV_PREFIX).unwrap_or_default().iter().filter_map(|k| k.strip_prefix(KV_PREFIX)).filter_map(|id| load(mem, id)).collect()
}

/// The connector a spoken app name refers to (enabled or not).
pub fn find(mem: &Cerebro, name: &str) -> Option<UiConnector> {
    let id = slug(name.trim().trim_start_matches("the ").trim_end_matches(" app"));
    if let Some(c) = load(mem, &id) {
        return Some(c);
    }
    list(mem).into_iter().find(|c| c.matches_app(name))
}

/// Turn a connector on or off. Returns it, or `None` when there is none.
pub fn set_enabled(mem: &Cerebro, id: &str, enabled: bool) -> Result<Option<UiConnector>> {
    let Some(mut c) = load(mem, id) else { return Ok(None) };
    c.enabled = enabled;
    save(mem, &c)?;
    Ok(Some(c))
}

/// Forget a connector. `true` when one was removed.
pub fn remove(mem: &Cerebro, id: &str) -> Result<bool> {
    mem.kv_delete(&key(id)).map_err(mem_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uia::Locator;

    fn sample(app: &str) -> UiConnector {
        let loc = Locator { automation_id: "settings".into(), name: "Settings".into(), role: "button".into(), ordinal: 0 };
        UiConnector {
            version: SCHEMA_VERSION,
            id: slug(app),
            app: app.into(),
            process: "notes.exe".into(),
            class: "NotesWnd".into(),
            title_pattern: "notes".into(),
            aliases: vec![app.to_lowercase(), "notes".into()],
            enabled: true,
            learned_at: 1_700_000_000,
            start_view: "v1".into(),
            views: vec![View {
                id: "v1".into(),
                name: "home".into(),
                title: "notes#NotesWnd".into(),
                keys: vec!["button:settings".into()],
                texts: vec![],
                controls: vec![Control {
                    label: "Settings".into(),
                    role: "button".into(),
                    kind: ControlKind::Button,
                    locator: loc.clone(),
                    skipped: None,
                    leads_to: Some("v2".into()),
                }],
                ocr: None,
            }],
            edges: vec![Edge { from: "v1".into(), to: "v2".into(), label: "Settings".into(), role: "button".into(), locator: loc }],
            flows: vec![],
            actions: vec![],
            stats: BuildStats { views: 1, stopped: "complete".into(), ..Default::default() },
        }
    }

    #[test]
    fn save_load_round_trip_list_toggle_and_remove() {
        let mem = Cerebro::open_in_memory().unwrap();
        let c = sample("Sticky Notes");
        save(&mem, &c).unwrap();
        assert_eq!(load(&mem, "sticky_notes").unwrap(), c, "round trip is lossless");
        assert_eq!(mem.kv_keys(KV_PREFIX).unwrap(), vec!["uiconn.sticky_notes".to_string()]);
        assert_eq!(list(&mem).len(), 1);
        assert_eq!(find(&mem, "the sticky notes app").unwrap().id, "sticky_notes");
        assert_eq!(find(&mem, "notes").unwrap().id, "sticky_notes", "alias match");
        assert!(find(&mem, "paint").is_none());

        let off = set_enabled(&mem, "sticky_notes", false).unwrap().unwrap();
        assert!(!off.enabled && !load(&mem, "sticky_notes").unwrap().enabled);
        assert!(set_enabled(&mem, "sticky_notes", true).unwrap().unwrap().enabled);
        assert!(set_enabled(&mem, "missing", true).unwrap().is_none());

        assert!(remove(&mem, "sticky_notes").unwrap());
        assert!(!remove(&mem, "sticky_notes").unwrap());
        assert!(list(&mem).is_empty());
    }

    #[test]
    fn a_newer_schema_or_garbage_is_not_loaded() {
        let mem = Cerebro::open_in_memory().unwrap();
        let mut c = sample("Future");
        c.version = SCHEMA_VERSION + 1;
        save(&mem, &c).unwrap();
        assert!(load(&mem, "future").is_none());
        assert!(save(&mem, &sample("Future")).is_err(), "an older KRATOS does not replace it");
        assert_eq!(mem.kv_get("uiconn.future").unwrap().unwrap()["version"], SCHEMA_VERSION + 1);
        mem.kv_set("uiconn.broken", &serde_json::json!({"nope": 1})).unwrap();
        assert!(load(&mem, "broken").is_none());
        assert!(list(&mem).is_empty());
        assert!(save(&mem, &UiConnector { id: String::new(), ..sample("x") }).is_err());
    }
}
