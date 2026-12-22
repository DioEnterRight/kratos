//! `[sense]` keys through `kratos_settings`: applied live and kept in kratos.toml.

use crate::engine::CapabilityEngine;
use kratos_core::sense::{set_in_toml, SenseConfig, SenseValue};
use kratos_core::{KratosError, Result};
use serde_json::Value;

fn label(key: &str) -> &'static str {
    match key {
        "natural_pause" => "Waiting for a pause before alerts",
        "sounds" => "Sounds",
        "etas" => "Time estimates",
        "habit_offers" => "Phrase suggestions",
        "away_card" => "The while-you-were-away summary",
        "clipboard_guard" => "Clipboard guard",
        "throw_window" => "Throwing windows",
        _ => "Setting",
    }
}

impl CapabilityEngine {
    /// Change one `[sense]` key; returns the sentence to say.
    pub(crate) fn sense_setting(&self, key: &str, value: &Value) -> Result<String> {
        let text = match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let value = SenseConfig::value_for(key, &text).map_err(KratosError::Denied)?;
        // Silencing a security warning is for the person at the machine only.
        if key == "clipboard_guard" && value == SenseValue::On(false) && !kratos_core::autopilot::current().is_local_user() {
            return Err(KratosError::Denied("the clipboard guard is switched off only by you, by voice or in the HUD".into()));
        }
        let mut config = self.sense.config();
        config.set(key, value);
        self.sense.set_config(config);
        self.edit_config(&|existing| set_in_toml(existing, key, value))?;
        Ok(match value {
            SenseValue::On(on) => format!("{} {}.", label(key), if on { "on" } else { "off" }),
            SenseValue::Volume(v) => format!("Sound volume {}%.", (v * 100.0).round()),
            SenseValue::Minutes(m) => format!("I count you as away after {m} minutes."),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::sense::test_hooks::{engine, SenseHooks};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn switches_apply_live_and_persist() {
        let (_d, e) = engine(Arc::new(SenseHooks::default()), |_| {});
        let _voice = kratos_core::autopilot::enter(kratos_core::autopilot::Origin::Voice);
        let out = e.invoke("kratos_settings", &json!({"op": "set", "key": "sounds", "value": "off"}));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.summary, "Sounds off.");
        assert!(!e.sense.config().sounds);
        let file = std::fs::read_to_string(&e.ctx.config_path).unwrap();
        assert!(file.contains("sounds = false"), "{file}");
    }

    #[test]
    fn a_remote_caller_cannot_silence_the_clipboard_guard() {
        let (_d, e) = engine(Arc::new(SenseHooks::default()), |_| {});
        let _mcp = kratos_core::autopilot::enter(kratos_core::autopilot::Origin::Mcp);
        let out = e.invoke("kratos_settings", &json!({"op": "set", "key": "clipboard_guard", "value": "off"}));
        assert!(!out.ok, "{}", out.summary);
        assert!(e.sense.config().clipboard_guard);
    }
}
