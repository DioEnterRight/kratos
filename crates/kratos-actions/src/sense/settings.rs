//! `[sense]` keys through `kratos_settings`: applied live and kept in kratos.toml.

use crate::engine::CapabilityEngine;
use kratos_core::sense::{set_in_toml, SenseConfig, SenseValue};
use kratos_core::CapabilityOutcome;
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
    /// Switching a security warning off needs the owner's hold, like lowering
    /// a confirmation: a model, a skill or a remote caller cannot do it.
    /// `Some` is the card (the change is not made yet).
    pub(crate) fn sense_hold(&self, key: &str, value: &Value, confirmed: bool) -> Result<Option<CapabilityOutcome>> {
        let text = value.as_str().map_or_else(|| value.to_string(), str::to_string);
        let off = matches!(SenseConfig::value_for(key, &text), Ok(SenseValue::On(false)));
        if key != "clipboard_guard" || !off {
            return Ok(None);
        }
        if crate::engine::depth() > 0 {
            return Err(KratosError::Denied("the clipboard guard cannot be switched off from inside a skill or macro".into()));
        }
        if confirmed {
            return Ok(None);
        }
        if !kratos_core::autopilot::current().is_local_user() {
            return Err(KratosError::Denied("the clipboard guard is switched off only by you, by voice or in the HUD".into()));
        }
        Ok(Some(self.file_confirmation(
            kratos_core::autopilot::SETTINGS_TOOL,
            &serde_json::json!({ "op": "set", "key": key, "value": false }),
            "Turn the clipboard guard off".into(),
            "KRATOS would no longer warn when a copied payment address is replaced.".into(),
        )))
    }

    /// Change one `[sense]` key; returns the sentence to say.
    pub(crate) fn sense_setting(&self, key: &str, value: &Value) -> Result<String> {
        let text = match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let value = SenseConfig::value_for(key, &text).map_err(KratosError::Denied)?;
        // written first: what runs never differs from what was saved
        self.edit_config(&|existing| set_in_toml(existing, key, value))?;
        let mut config = self.sense.config();
        config.set(key, value);
        self.sense.set_config(config);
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
    fn switching_the_guard_off_waits_for_the_hold() {
        let (_d, e) = engine(Arc::new(SenseHooks::default()), |_| {});
        let _voice = kratos_core::autopilot::enter(kratos_core::autopilot::Origin::Voice);
        let off = json!({"op": "set", "key": "clipboard_guard", "value": false});
        let out = e.invoke("kratos_settings", &off);
        assert!(out.needs_confirmation, "{}", out.summary);
        assert!(e.sense.config().clipboard_guard, "not before the hold");
        let nested =
            e.invoke("desktop_control", &json!({"op": "act", "action": {"type": "capability", "id": "kratos_settings", "args": off}}));
        assert!(!nested.ok && e.sense.config().clipboard_guard, "{}", nested.summary);
        let card = e.ctx.gate.pending_view().unwrap();
        let ticket = e.ctx.gate.confirm_local(&card.id).unwrap();
        assert!(e.execute_ticket_action(ticket.action()).unwrap().ok);
        assert!(!e.sense.config().clipboard_guard);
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
