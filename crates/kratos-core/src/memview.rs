//! The HUD ↔ runtime contract for the MEMORY sheet (Settings › Memory):
//! the mode selector, counts and the memory viewer. The runtime sends
//! [`MemoryView`] as [`crate::KratosEvent::Memory`]; the HUD answers with
//! [`MemoryRequest`]s. Also the kratos.toml writer for `[memory] mode`.

use serde::{Deserialize, Serialize};

/// `[memory] mode` values, in selector order.
pub const MEMORY_MODES: [&str; 3] = ["long_term", "short_term", "off"];

/// Canonical mode for a config/HUD value (`None` = unknown).
pub fn normalize_memory_mode(text: &str) -> Option<&'static str> {
    let t = text.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    match t.as_str() {
        "long_term" | "longterm" | "long" | "ltm" => Some("long_term"),
        "short_term" | "shortterm" | "short" | "stm" | "session" => Some("short_term"),
        "off" | "none" | "no_memory" | "disabled" => Some("off"),
        _ => None,
    }
}

/// Selector labels and one-line explanations, matching [`MEMORY_MODES`].
pub const MEMORY_MODE_LABELS: [&str; 3] = ["LONG-TERM", "SHORT-TERM", "NO MEMORY"];
pub const MEMORY_MODE_HINTS: [&str; 3] = [
    "Learns facts, preferences and projects and keeps them on this PC across restarts.",
    "Remembers this session only, in RAM. Nothing is written to disk; gone when KRATOS exits.",
    "Stores and recalls nothing. Each conversation starts fresh.",
];
/// Shown under the selector in every mode.
pub const OPERATIONAL_NOTE: &str = "Reminders, macros, clipboard history and timers always stay on disk.";

/// One memory in the viewer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryItem {
    pub id: i64,
    pub content: String,
    pub kind: String,
    pub pinned: bool,
    pub importance: f32,
    pub created_at: i64,
}

/// What the memory sheet shows.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MemoryView {
    /// One of [`MEMORY_MODES`].
    pub mode: String,
    pub memories: u64,
    pub pinned: u64,
    pub turns: u64,
    /// Memories kept in cerebro.db (untouched while short-term or off).
    pub disk_memories: u64,
    pub reminders_open: u64,
    /// The search the list answers ("" = newest, pinned first).
    pub query: String,
    pub items: Vec<MemoryItem>,
    /// Result of the last action ("Forgot 12 memories.").
    pub message: String,
    pub ok: bool,
    /// Ask the HUD to show the sheet.
    pub open: bool,
}

impl MemoryView {
    /// Index of the mode in [`MEMORY_MODES`] (long-term when unknown).
    pub fn mode_index(&self) -> usize {
        normalize_memory_mode(&self.mode).and_then(|m| MEMORY_MODES.iter().position(|x| *x == m)).unwrap_or(0)
    }
}

/// Requests from the memory sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MemoryRequest {
    /// Send a fresh view and show the sheet.
    Open,
    /// Re-list for this search ("" = everything).
    Search(String),
    /// Switch mode now (kratos.toml is updated, no restart).
    SetMode(String),
    Pin {
        id: i64,
        pinned: bool,
    },
    Delete(i64),
    /// Completed hold-to-confirm on the local HUD: wipe every memory and the
    /// conversation log of the current mode.
    ForgetEverything,
}

/// Set `[memory] mode` in kratos.toml text, keeping comments and layout.
pub fn set_memory_mode_in_toml(existing: Option<&str>, mode: &str) -> Result<String, String> {
    use toml_edit::{value, DocumentMut};
    let mode = normalize_memory_mode(mode).ok_or_else(|| format!("unknown memory mode `{mode}`"))?;
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => DocumentMut::new(),
    };
    let table = doc.entry("memory").or_insert(toml_edit::table());
    let table = table.as_table_like_mut().ok_or_else(|| "[memory] in kratos.toml is not a table".to_string())?;
    table.insert("mode", value(mode));
    let text = doc.to_string();
    crate::KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_normalize() {
        assert_eq!(normalize_memory_mode("Long-Term"), Some("long_term"));
        assert_eq!(normalize_memory_mode("short term"), Some("short_term"));
        assert_eq!(normalize_memory_mode("OFF"), Some("off"));
        assert_eq!(normalize_memory_mode("forever"), None);
        let v = MemoryView { mode: "off".into(), ..MemoryView::default() };
        assert_eq!(v.mode_index(), 2);
        assert_eq!(MemoryView::default().mode_index(), 0);
    }

    #[test]
    fn toml_writer_keeps_comments_and_validates() {
        let text = "# mine\n[memory]\n# keep me\nmax_entries = 100\n";
        let out = set_memory_mode_in_toml(Some(text), "short-term").unwrap();
        assert!(out.contains("# keep me") && out.contains("mode = \"short_term\""));
        let cfg = crate::KratosConfig::from_toml(&out).unwrap();
        assert_eq!((cfg.memory.mode.as_str(), cfg.memory.max_entries), ("short_term", 100));
        assert!(set_memory_mode_in_toml(Some(text), "sometimes").is_err());
        assert!(set_memory_mode_in_toml(None, "off").unwrap().contains("[memory]"));
        let mut bad = crate::KratosConfig::default();
        bad.memory.mode = "forever".into();
        assert!(bad.validate().is_err());
    }
}
