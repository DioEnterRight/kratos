//! `[history]`: the switches for the features that remember what happened,
//! and the receipt the HUD draws for a finished task.

use serde::{Deserialize, Serialize};

/// Switches for the features that keep a history. All on by default; each can
/// be turned off by voice, and "clear history" wipes what was kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryConfig {
    /// Journal changes so they can be undone.
    pub rewind: bool,
    /// Keep a receipt of each finished task.
    pub receipts: bool,
    /// Keep a three second pointer trail while you speak or type, so "this"
    /// and "there" resolve to what you pointed at.
    pub pointer: bool,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self { rewind: true, receipts: true, pointer: true }
    }
}

/// Write one `[history]` switch into the config text, keeping everything else.
pub fn set_history_in_toml(existing: Option<&str>, key: &str, on: bool) -> Result<String, String> {
    use toml_edit::{value, DocumentMut};
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => DocumentMut::new(),
    };
    let table = doc.entry("history").or_insert(toml_edit::table());
    let table = table.as_table_like_mut().ok_or_else(|| "[history] in kratos.toml is not a table".to_string())?;
    table.insert(key, value(on));
    let text = doc.to_string();
    crate::config::KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(text)
}

/// One step of a finished task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptStep {
    /// What happened, in one plain line (secrets removed).
    pub what: String,
    pub ok: bool,
    /// How the result was checked; empty when nothing checked it.
    pub checked: String,
    /// Whether "undo that" can take it back.
    pub undoable: bool,
}

/// The record of one finished task: asked, done, checked, unsure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Receipt {
    pub id: u64,
    pub at_unix_ms: u64,
    pub asked: String,
    pub steps: Vec<ReceiptStep>,
}

impl Receipt {
    pub fn failed(&self) -> usize {
        self.steps.iter().filter(|s| !s.ok).count()
    }

    pub fn unverified(&self) -> usize {
        self.steps.iter().filter(|s| s.ok && s.checked.is_empty()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_default_on_and_save_without_touching_the_rest() {
        assert!(HistoryConfig::default().rewind && HistoryConfig::default().pointer);
        let text = set_history_in_toml(Some("[general]\nhonorific = \"sir\"\n"), "rewind", false).expect("saves");
        assert!(text.contains("honorific") && text.contains("rewind = false"), "{text}");
        let cfg = crate::config::KratosConfig::from_toml(&text).expect("parses");
        assert!(!cfg.history.rewind && cfg.history.receipts);
    }
}
