//! "Throw this to the other screen": move the front app window to the next
//! monitor, keeping its relative place and size.

use crate::engine::{outcome, Args, CapabilityEngine};
use kratos_core::sense::screen::{destination, transfer, Frame};
use kratos_core::{CapabilityOutcome, KratosError, MonitorInfo, Rect, Result};
use serde_json::{json, Value};

fn frame(r: &Rect) -> Frame {
    Frame { x: r.x, y: r.y, w: i32::try_from(r.width).unwrap_or(i32::MAX), h: i32::try_from(r.height).unwrap_or(i32::MAX) }
}

fn parse_frame(v: Option<&Value>) -> Option<Frame> {
    let v = v?;
    let n = |k: &str| v.get(k).and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok());
    Some(Frame { x: n("x")?, y: n("y")?, w: n("w")?, h: n("h")? })
}

/// The screen holding most of the window (the nearest one when it is off all).
fn screen_of(window: Frame, screens: &[MonitorInfo]) -> usize {
    let overlap = |m: &MonitorInfo| {
        let s = frame(&m.bounds);
        let w = i64::from((window.x + window.w).min(s.x + s.w) - window.x.max(s.x)).max(0);
        let h = i64::from((window.y + window.h).min(s.y + s.h) - window.y.max(s.y)).max(0);
        w * h
    };
    (0..screens.len()).max_by_key(|&i| (overlap(&screens[i]), usize::MAX - i)).unwrap_or(0)
}

impl CapabilityEngine {
    pub(crate) fn throw_window(&self, a: &Args) -> Result<CapabilityOutcome> {
        if !self.sense.config().throw_window {
            return Err(KratosError::Denied("throwing windows is switched off in settings".into()));
        }
        let mut screens = self.ctx.hooks.monitors()?;
        screens.sort_by_key(|m| m.index);
        if screens.len() < 2 {
            return Ok(CapabilityOutcome::error("There is only one screen, so there is nowhere to throw it."));
        }
        let probe = self.ctx.hooks.system_control("active_app_window", &Value::Null)?;
        let id = probe.get("id").and_then(Value::as_u64).ok_or_else(|| KratosError::Denied("there is no app window to move".into()))?;
        let window = parse_frame(probe.get("rect")).ok_or_else(|| KratosError::Backend("the window has no position".into()))?;
        let title = crate::host::truncate(probe.get("title").and_then(Value::as_str).unwrap_or("the window"), 40);
        let maximized = probe.get("maximized").and_then(Value::as_bool) == Some(true);

        let current = screen_of(window, &screens);
        let wanted = a.u64("screen").or_else(|| a.u64("monitor")).map(|n| n as usize);
        let Some(dest) = destination(current, screens.len(), wanted) else {
            let why = match wanted {
                Some(n) if n == current + 1 => format!("It is already on screen {n}."),
                _ => format!("There are only {} screens.", screens.len()),
            };
            return Ok(CapabilityOutcome::error(why));
        };
        let (from, to) = (&screens[current], &screens[dest]);
        // borderless full screen covers the whole display: keep it that way
        let target = if !maximized && window == frame(&from.bounds) {
            frame(&to.bounds)
        } else {
            // a maximised window keeps the size it returns to when restored
            let shape = if maximized { parse_frame(probe.get("normal")).unwrap_or(window) } else { window };
            transfer(shape, frame(&from.work), frame(&to.work))
        };
        self.ctx.hooks.system_control(
            "place_window",
            &json!({ "id": id, "x": target.x, "y": target.y, "w": target.w, "h": target.h, "maximize": maximized }),
        )?;
        outcome(format!("Moved {title} to screen {}.", dest + 1), json!({ "screen": dest + 1, "title": title }))
    }
}

#[cfg(test)]
mod tests {
    use crate::sense::test_hooks::{engine, SenseHooks};
    use serde_json::{json, Value};
    use std::sync::Arc;

    fn screens(n: usize) -> Value {
        let one = |i: usize, x: i32, w: u32, h: u32| {
            json!({ "index": i, "bounds": {"x": x, "y": 0, "width": w, "height": h},
                    "work": {"x": x, "y": 0, "width": w, "height": h - 40}, "primary": i == 0, "scale": 1.0 })
        };
        Value::Array([one(0, 0, 1920, 1080), one(1, 1920, 2560, 1440)].into_iter().take(n).collect())
    }

    fn window(x: i32, w: i32, h: i32, maximized: bool) -> Value {
        json!({ "id": 7, "title": "Notepad", "rect": {"x": x, "y": 0, "w": w, "h": h}, "maximized": maximized,
                "normal": {"x": 100, "y": 100, "w": 800, "h": 600} })
    }

    fn rig(n: usize, win: Value) -> (tempfile::TempDir, crate::engine::CapabilityEngine, Arc<SenseHooks>) {
        let hooks = Arc::new(SenseHooks::default());
        hooks.answer("monitors", screens(n));
        hooks.answer("active_app_window", win);
        hooks.answer("place_window", json!({ "summary": "placed" }));
        let (d, e) = engine(hooks.clone(), |_| {});
        (d, e, hooks)
    }

    #[test]
    fn half_width_stays_half_width_on_the_other_screen() {
        let (_d, e, hooks) = rig(2, window(960, 960, 1040, false));
        let out = e.invoke("desktop_control", &json!({"op": "throw"}));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.summary, "Moved Notepad to screen 2.");
        let placed = &hooks.calls_of("place_window")[0];
        assert_eq!((placed["x"].as_i64(), placed["w"].as_i64(), placed["h"].as_i64()), (Some(3200), Some(1280), Some(1400)));
    }

    #[test]
    fn maximised_and_full_screen_windows_stay_so() {
        let (_d, e, hooks) = rig(2, window(-8, 1936, 1056, true));
        assert!(e.invoke("desktop_control", &json!({"op": "throw_window"})).ok);
        let placed = &hooks.calls_of("place_window")[0];
        assert_eq!(placed["maximize"], true);
        assert!(placed["x"].as_i64().unwrap() >= 1920, "{placed}");
        let (_d, e, hooks) = rig(2, window(0, 1920, 1080, false));
        assert!(e.invoke("desktop_control", &json!({"op": "next_screen"})).ok);
        let placed = &hooks.calls_of("place_window")[0];
        assert_eq!((placed["w"].as_i64(), placed["h"].as_i64()), (Some(2560), Some(1440)));
    }

    #[test]
    fn honest_about_one_screen_wrong_numbers_and_the_switch() {
        let (_d, e, hooks) = rig(1, window(0, 800, 600, false));
        let out = e.invoke("desktop_control", &json!({"op": "throw"}));
        assert!(!out.ok && out.summary.contains("only one screen"), "{}", out.summary);
        assert!(hooks.calls_of("place_window").is_empty());
        let (_d, e, _h) = rig(2, window(0, 800, 600, false));
        assert!(e.invoke("desktop_control", &json!({"op": "throw", "screen": 1})).summary.contains("already on screen 1"));
        assert!(e.invoke("desktop_control", &json!({"op": "throw", "screen": 5})).summary.contains("only 2 screens"));
        e.sense.set_config(kratos_core::sense::SenseConfig { throw_window: false, ..Default::default() });
        assert!(e.invoke("desktop_control", &json!({"op": "throw"})).summary.contains("switched off"));
    }
}
