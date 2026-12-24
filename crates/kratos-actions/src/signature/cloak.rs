//! Cloak and uncloak: put the desktop away (windows down, sound muted, media
//! paused, KRATOS alerts held) and bring back exactly what was changed.
//!
//! A convenience, not a security measure. The record lives in the memory
//! database whatever the memory mode, so it survives a restart.

use super::world::{self, Win, WinState};
use crate::engine::{outcome, CapabilityEngine};
use kratos_core::{CapabilityOutcome, KratosError, MediaAction, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const KEY: &str = "signature:cloak";

/// Only what cloak itself changed.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Hidden {
    /// Windows it minimised, front to back, as they were before.
    windows: Vec<Win>,
    muted: bool,
    paused: bool,
    held_alerts: bool,
}

fn load(e: &CapabilityEngine) -> Option<Hidden> {
    serde_json::from_value(e.ctx.memory.kv_get(KEY).ok()??).ok()
}

fn store(e: &CapabilityEngine, hidden: &Hidden) -> Result<()> {
    e.ctx.memory.kv_set(KEY, &serde_json::to_value(hidden)?).map_err(|x| KratosError::Other(x.to_string()))
}

pub fn is_cloaked(e: &CapabilityEngine) -> bool {
    load(e).is_some()
}

fn muted(e: &CapabilityEngine) -> Option<bool> {
    e.ctx.hooks.volume().ok()?.get("muted")?.as_bool()
}

fn playing(e: &CapabilityEngine) -> Option<bool> {
    e.ctx.hooks.system_control("now_playing", &Value::Null).ok()?.get("playing")?.as_bool()
}

pub(crate) fn cloak(e: &CapabilityEngine) -> Result<CapabilityOutcome> {
    if is_cloaked(e) {
        return outcome("Already cloaked. Say \"uncloak\" to bring everything back.", json!({ "cloaked": false }));
    }
    let hooks = e.ctx.hooks.as_ref();
    let visible: Vec<Win> = world::windows(hooks, false)?.into_iter().filter(|w| w.state != WinState::Minimized).collect();
    // written before anything is touched, so an interruption can still be undone
    let mut hidden = Hidden { windows: visible.iter().map(Win::bare).collect(), ..Hidden::default() };
    store(e, &hidden)?;

    let since = e.guard.stop_generation();
    let mut done = Vec::new();
    for w in &visible {
        if super::stopped(e, since) {
            break;
        }
        if world::place(hooks, w.id, None, Some(WinState::Minimized)).is_ok() {
            done.push(w.bare());
        }
    }
    hidden.windows = done;
    if super::stopped(e, since) {
        store(e, &hidden)?;
        return Err(KratosError::Denied("stopped partly cloaked; say \"uncloak\" to bring it back".into()));
    }
    if muted(e) == Some(false) {
        hidden.muted = hooks.set_mute(Some(true)).is_ok();
    }
    if playing(e) == Some(true) {
        hidden.paused = hooks.media(MediaAction::PlayPause).is_ok();
    }
    if !e.proactive.dnd() {
        e.proactive.set_dnd(true);
        let _ = e.ctx.memory.kv_set("proactive:dnd", &json!(true));
        hidden.held_alerts = true;
    }
    store(e, &hidden)?;

    let mut parts = vec![format!("{} away", super::plural(hidden.windows.len(), "window"))];
    if hidden.muted {
        parts.push("sound muted".into());
    }
    if hidden.paused {
        parts.push("media paused".into());
    }
    if hidden.held_alerts {
        parts.push("alerts held".into());
    }
    outcome(format!("Cloaked: {}.", parts.join(", ")), json!({ "cloaked": true, "windows": hidden.windows.len() }))
}

pub(crate) fn uncloak(e: &CapabilityEngine) -> Result<CapabilityOutcome> {
    let Some(hidden) = load(e) else {
        return outcome("Nothing is cloaked.", json!({ "restored": 0 }));
    };
    let hooks = e.ctx.hooks.as_ref();
    let now = world::windows(hooks, false)?;
    let mut restored = 0;
    let mut failed = 0;
    // back to front, so the stacking order comes out as it was
    let since = e.guard.stop_generation();
    for old in hidden.windows.iter().rev() {
        if super::stopped(e, since) {
            return Err(KratosError::Denied("stopped; say \"uncloak\" again to finish".into()));
        }
        // closed meanwhile, or brought back by you: leave it
        let Some(w) = now.iter().find(|w| w.is(old)).filter(|w| w.state == WinState::Minimized) else { continue };
        match world::place(hooks, w.id, None, Some(old.state)) {
            Ok(()) => restored += 1,
            Err(_) => failed += 1,
        }
    }
    if let Some(front) = hidden.windows.iter().find(|w| w.focused && now.iter().any(|n| n.is(w))) {
        let _ = world::focus(hooks, front.id);
    }
    if hidden.muted && muted(e) == Some(true) {
        let _ = hooks.set_mute(Some(false));
    }
    if hidden.paused && playing(e) == Some(false) {
        let _ = hooks.media(MediaAction::PlayPause);
    }
    if hidden.held_alerts && e.proactive.dnd() {
        e.proactive.set_dnd(false);
        let _ = e.ctx.memory.kv_set("proactive:dnd", &json!(false));
    }
    if failed > 0 {
        return Err(KratosError::Denied(format!("{} would not come back; say \"uncloak\" again", super::plural(failed, "window"))));
    }
    e.ctx.memory.kv_delete(KEY).map_err(|x| KratosError::Other(x.to_string()))?;
    outcome(format!("Uncloaked: {} back.", super::plural(restored, "window")), json!({ "restored": restored }))
}

#[cfg(test)]
mod tests;
