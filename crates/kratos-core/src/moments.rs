//! Moment effects: small, short-lived screen effects that mark what KRATOS is
//! doing (listening edge glow, thinking shimmer, done burst, error flash, …).
//!
//! [`MomentToggles`] is the switch board behind `[hud] effects` (master) and
//! the per-effect `[hud] effect_*` keys; it travels in
//! [`crate::SettingsSnapshot::effects`] and back in
//! [`crate::SettingsUpdate::effects`]. The HUD draws the effects
//! (`hud/moments.rs` in kratos-app).

use crate::config::HudConfig;
use serde::{Deserialize, Serialize};

/// One moment effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MomentKind {
    /// Thin edge glow on the screen edge nearest the orb, pulsing with the voice.
    Listening,
    /// Shimmer ring around the orb.
    Thinking,
    /// Brief energy line from the orb to where KRATOS clicks or types.
    Executing,
    /// Ring burst from the orb and a small check chip.
    Done,
    /// Red screen-edge flash (~250 ms).
    Error,
    /// Amber pulse ring around the orb and a corner glow until answered.
    Approval,
    /// Ink sweep from the orb toward the first show-then-do mark.
    Drawing,
    /// Red border snap and a dimmed orb while the hard stop holds.
    Halt,
    /// Small corner badge while autopilot runs.
    Autopilot,
    /// Slow breathing dot on the orb while a long task is watched.
    Watching,
}

impl MomentKind {
    pub const COUNT: usize = 10;
    pub const ALL: [MomentKind; Self::COUNT] = [
        Self::Listening,
        Self::Thinking,
        Self::Executing,
        Self::Done,
        Self::Error,
        Self::Approval,
        Self::Drawing,
        Self::Halt,
        Self::Autopilot,
        Self::Watching,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|k| *k == self).unwrap_or(0)
    }

    /// The `[hud]` key of its switch.
    pub fn key(self) -> &'static str {
        match self {
            Self::Listening => "effect_listening",
            Self::Thinking => "effect_thinking",
            Self::Executing => "effect_executing",
            Self::Done => "effect_done",
            Self::Error => "effect_error",
            Self::Approval => "effect_approval",
            Self::Drawing => "effect_drawing",
            Self::Halt => "effect_halt",
            Self::Autopilot => "effect_autopilot",
            Self::Watching => "effect_watching",
        }
    }

    /// Short chip label in the SETTINGS sheet.
    pub fn label(self) -> &'static str {
        match self {
            Self::Listening => "LISTEN",
            Self::Thinking => "THINK",
            Self::Executing => "ACTION",
            Self::Done => "DONE",
            Self::Error => "ERROR",
            Self::Approval => "APPROVAL",
            Self::Drawing => "INK",
            Self::Halt => "HARD STOP",
            Self::Autopilot => "AUTOPILOT",
            Self::Watching => "WATCH",
        }
    }

    fn of(cfg: &HudConfig, kind: MomentKind) -> bool {
        match kind {
            Self::Listening => cfg.effect_listening,
            Self::Thinking => cfg.effect_thinking,
            Self::Executing => cfg.effect_executing,
            Self::Done => cfg.effect_done,
            Self::Error => cfg.effect_error,
            Self::Approval => cfg.effect_approval,
            Self::Drawing => cfg.effect_drawing,
            Self::Halt => cfg.effect_halt,
            Self::Autopilot => cfg.effect_autopilot,
            Self::Watching => cfg.effect_watching,
        }
    }
}

/// The master switch plus one switch per [`MomentKind`] (indexed by [`MomentKind::index`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MomentToggles {
    /// `[hud].effects`: every moment effect at once.
    pub enabled: bool,
    pub on: [bool; MomentKind::COUNT],
}

impl Default for MomentToggles {
    fn default() -> Self {
        Self { enabled: true, on: [true; MomentKind::COUNT] }
    }
}

impl MomentToggles {
    pub fn from_hud(cfg: &HudConfig) -> Self {
        let mut on = [true; MomentKind::COUNT];
        for kind in MomentKind::ALL {
            on[kind.index()] = MomentKind::of(cfg, kind);
        }
        Self { enabled: cfg.effects, on }
    }

    /// The effect's own switch (ignores the master).
    pub fn get(&self, kind: MomentKind) -> bool {
        self.on[kind.index()]
    }

    pub fn set(&mut self, kind: MomentKind, on: bool) {
        self.on[kind.index()] = on;
    }

    /// Whether the effect may play: master and its own switch.
    pub fn allows(&self, kind: MomentKind) -> bool {
        self.enabled && self.get(kind)
    }

    /// `(key, value)` pairs for `[hud]` in kratos.toml.
    pub fn toml_pairs(&self) -> Vec<(&'static str, bool)> {
        let mut pairs = vec![("effects", self.enabled)];
        pairs.extend(MomentKind::ALL.iter().map(|k| (k.key(), self.get(*k))));
        pairs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KratosConfig;

    #[test]
    fn toggles_follow_the_hud_section() {
        let cfg = KratosConfig::default();
        let t = MomentToggles::from_hud(&cfg.hud);
        assert_eq!(t, MomentToggles::default(), "everything is on by default");
        let cfg = KratosConfig::from_toml("[hud]\neffects = false\neffect_error = false\n").unwrap();
        let t = MomentToggles::from_hud(&cfg.hud);
        assert!(!t.enabled);
        assert!(!t.get(MomentKind::Error) && t.get(MomentKind::Done));
        assert!(!t.allows(MomentKind::Done), "the master switch wins");
    }

    #[test]
    fn kinds_have_unique_keys_and_indices() {
        for (i, k) in MomentKind::ALL.iter().enumerate() {
            assert_eq!(k.index(), i);
            assert!(k.key().starts_with("effect_"));
            assert!(!k.label().is_empty());
        }
        let mut keys: Vec<&str> = MomentKind::ALL.iter().map(|k| k.key()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), MomentKind::COUNT);
        let mut t = MomentToggles::default();
        t.set(MomentKind::Watching, false);
        let pairs = t.toml_pairs();
        assert_eq!(pairs[0], ("effects", true));
        assert!(pairs.contains(&("effect_watching", false)));
        assert_eq!(pairs.len(), MomentKind::COUNT + 1);
    }
}
