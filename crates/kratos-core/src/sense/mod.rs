//! `[sense]`: the small courtesies that make KRATOS pleasant to live with.
//!
//! Every part is local, light at idle and switchable. The logic in this module
//! is pure (the clock and the signals are passed in), so it is tested on every
//! platform; the engine and the app only feed it.

pub mod away;
pub mod cue;
pub mod eta;
pub mod habit;
pub mod pause;
pub mod screen;

use serde::{Deserialize, Serialize};

/// The switches, and the two numbers, of `[sense]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SenseConfig {
    /// Alerts wait for a natural break in your typing or clicking.
    pub natural_pause: bool,
    /// Short synthesised cues (listening, done, needs you, stopped).
    pub sounds: bool,
    /// Cue volume, 0 to 1.
    pub sound_volume: f32,
    /// "About 40 s, usually" for tasks KRATOS has timed before.
    pub etas: bool,
    /// Offer a short phrase after the same request on three occasions.
    pub habit_offers: bool,
    /// One summary of what happened when you come back.
    pub away_card: bool,
    /// Minutes without input (or locked) that count as being away.
    pub away_after_mins: u32,
    /// Warn when a copied wallet, IBAN, UPI or account number changes by itself.
    pub clipboard_guard: bool,
    /// "Throw this to the other screen".
    pub throw_window: bool,
}

impl Default for SenseConfig {
    fn default() -> Self {
        Self {
            natural_pause: true,
            sounds: true,
            sound_volume: 0.35,
            etas: true,
            habit_offers: true,
            away_card: true,
            away_after_mins: 10,
            clipboard_guard: true,
            throw_window: true,
        }
    }
}

/// Something a sense feature wants the HUD (and the sounds) to know about,
/// carried by [`crate::KratosEvent::Sense`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SenseNote {
    /// A phone or other device has just linked.
    Linked { device: String },
    /// A copied payment address was replaced by another (values masked).
    ClipboardSwap { what: String, was: String, now: String },
    /// What happened while the owner was away.
    AwayCard { report: away::AwayReport },
    /// The same request has been made three times: an offer to name it.
    HabitOffer { request: String },
    /// A task that usually takes a while has started: "about 40 s, usually".
    Eta { task: String, text: String, seconds: u32 },
}

/// The keys the settings tool accepts (the `kratos.toml` names).
pub const KEYS: &[&str] =
    &["natural_pause", "sounds", "sound_volume", "etas", "habit_offers", "away_card", "away_after_mins", "clipboard_guard", "throw_window"];

/// A new value for one `[sense]` key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SenseValue {
    On(bool),
    Volume(f32),
    Minutes(u32),
}

impl SenseConfig {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !self.sound_volume.is_finite() || !(0.0..=1.0).contains(&self.sound_volume) {
            return Err("sense.sound_volume must be between 0 and 1".into());
        }
        if !(2..=24 * 60).contains(&self.away_after_mins) {
            return Err("sense.away_after_mins must be between 2 and 1440".into());
        }
        Ok(())
    }

    /// Parse what was asked for one key. Volume takes percent (`40`, `40%`, `1`)
    /// or a fraction written with a decimal point (`0.4`, `1.0`).
    pub fn value_for(key: &str, text: &str) -> std::result::Result<SenseValue, String> {
        let t = text.trim().trim_end_matches('%').trim().to_ascii_lowercase();
        match key {
            "sound_volume" => {
                let n: f32 = t.parse().map_err(|_| "`sound_volume` takes a number from 0 to 100".to_string())?;
                let fraction = n <= 1.0 && t.contains('.') && !text.contains('%');
                let n = if fraction { n } else { n / 100.0 };
                Ok(SenseValue::Volume(n.clamp(0.0, 1.0)))
            }
            "away_after_mins" => {
                let n: u32 = t.parse().map_err(|_| "`away_after_mins` takes a number of minutes".to_string())?;
                Ok(SenseValue::Minutes(n.clamp(2, 24 * 60)))
            }
            k if KEYS.contains(&k) => match t.as_str() {
                "true" | "on" | "yes" | "1" | "enable" | "enabled" => Ok(SenseValue::On(true)),
                "false" | "off" | "no" | "0" | "disable" | "disabled" => Ok(SenseValue::On(false)),
                _ => Err(format!("`{k}` takes on or off")),
            },
            other => Err(format!("`{other}` is not a [sense] setting")),
        }
    }

    /// Apply one parsed value; a mismatched pair changes nothing.
    pub fn set(&mut self, key: &str, value: SenseValue) {
        match (key, value) {
            ("natural_pause", SenseValue::On(on)) => self.natural_pause = on,
            ("sounds", SenseValue::On(on)) => self.sounds = on,
            ("sound_volume", SenseValue::Volume(v)) => self.sound_volume = v,
            ("etas", SenseValue::On(on)) => self.etas = on,
            ("habit_offers", SenseValue::On(on)) => self.habit_offers = on,
            ("away_card", SenseValue::On(on)) => self.away_card = on,
            ("away_after_mins", SenseValue::Minutes(m)) => self.away_after_mins = m,
            ("clipboard_guard", SenseValue::On(on)) => self.clipboard_guard = on,
            ("throw_window", SenseValue::On(on)) => self.throw_window = on,
            _ => {}
        }
    }
}

/// Write one `[sense]` key into a kratos.toml document, keeping everything else.
pub fn set_in_toml(existing: Option<&str>, key: &str, value: SenseValue) -> std::result::Result<String, String> {
    let mut doc: toml_edit::DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => toml_edit::DocumentMut::new(),
    };
    let table = doc.entry("sense").or_insert(toml_edit::table());
    let table = table.as_table_like_mut().ok_or("[sense] in kratos.toml is not a table")?;
    let mut item = match value {
        SenseValue::On(on) => toml_edit::value(on),
        // two decimals: the file should read 0.35, not 0.3499999940395355
        SenseValue::Volume(v) => toml_edit::value((f64::from(v) * 100.0).round() / 100.0),
        SenseValue::Minutes(m) => toml_edit::value(i64::from(m)),
    };
    if let (Some(old), Some(new)) = (table.get(key).and_then(|o| o.as_value()), item.as_value_mut()) {
        *new.decor_mut() = old.decor().clone();
    }
    table.insert(key, item);
    let text = doc.to_string();
    crate::KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_parse_and_apply() {
        let mut cfg = SenseConfig::default();
        cfg.set("sounds", SenseConfig::value_for("sounds", "off").unwrap());
        cfg.set("sound_volume", SenseConfig::value_for("sound_volume", "60%").unwrap());
        cfg.set("away_after_mins", SenseConfig::value_for("away_after_mins", "1").unwrap());
        assert!(!cfg.sounds);
        assert!((cfg.sound_volume - 0.6).abs() < 1e-6);
        assert_eq!(cfg.away_after_mins, 2, "clamped");
        assert!(SenseConfig::value_for("sounds", "loud").is_err());
        assert!(SenseConfig::value_for("nope", "on").is_err());
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn one_percent_is_not_full_volume() {
        for (text, volume) in
            [("1%", 0.01), ("1", 0.01), ("0.5%", 0.005), ("40", 0.4), ("0.4", 0.4), ("1.0", 1.0), ("100", 1.0), ("0", 0.0)]
        {
            assert_eq!(SenseConfig::value_for("sound_volume", text), Ok(SenseValue::Volume(volume)), "{text}");
        }
    }

    #[test]
    fn toml_edit_keeps_comments_and_validates() {
        let old = "# mine\n[sense]\nsounds = true # keep\n";
        let new = set_in_toml(Some(old), "sounds", SenseValue::On(false)).unwrap();
        assert_eq!(new, "# mine\n[sense]\nsounds = false # keep\n");
        let vol = set_in_toml(None, "sound_volume", SenseValue::Volume(0.35)).unwrap();
        assert!(vol.contains("sound_volume = 0.35"), "{vol}");
    }
}
