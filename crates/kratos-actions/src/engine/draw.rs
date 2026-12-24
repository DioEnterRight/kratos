//! Screen drawing: `desktop_control draw | clear_drawing` and KRATOS's own
//! marks before it clicks. Everything here only emits
//! [`KratosEvent::Draw`]; the HUD's click-through overlay draws it by hand.

use super::{outcome, Args, CapabilityEngine};
use kratos_core::ink::{clamp_hold, color_ok, DRAW_HOLD_SECS, MAX_INK, MAX_STROKE_POINTS, MAX_TEXT_CHARS};
use kratos_core::types::MonitorInfo;
use kratos_core::{Action, CapabilityOutcome, KratosError, KratosEvent, OverlayShape, Rect, Result};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A click this soon after an element was marked, inside that mark, is not marked again.
const AUTO_DEDUP: Duration = Duration::from_secs(2);
/// Margin (px) around a marked element that still counts as "inside".
const AUTO_SLACK: i32 = 12;

/// `[hud] auto_draw` (switchable live from SETTINGS) and the last automatic mark.
#[derive(Debug)]
pub(crate) struct DrawState {
    auto: AtomicBool,
    auto_secs: f32,
    last_auto: Mutex<Option<(Instant, [i32; 4])>>,
}

impl DrawState {
    pub(crate) fn new(hud: &kratos_core::config::HudConfig) -> Self {
        let secs =
            if hud.auto_draw_secs.is_finite() && hud.auto_draw_secs > 0.0 { hud.auto_draw_secs } else { kratos_core::ink::AUTO_HOLD_SECS };
        Self { auto: AtomicBool::new(hud.auto_draw), auto_secs: secs, last_auto: Mutex::new(None) }
    }
}

/// The shape names callers use → the canonical tag.
fn canonical_kind(raw: &str) -> Option<&'static str> {
    Some(match raw.trim().to_ascii_lowercase().replace([' ', '-'], "_").as_str() {
        "circle" | "ring" | "ellipse" | "oval" | "loop" => "circle",
        "box" | "rect" | "rectangle" | "frame" | "square" => "box",
        "arrow" | "point" | "pointer" | "point_at" => "arrow",
        "stroke" | "line" | "freehand" | "pen" | "path" | "scribble" | "draw" => "stroke",
        "text" | "write" | "note" | "handwriting" | "label" => "text",
        "highlight" | "marker" | "highlighter" => "highlight",
        "underline" | "under_line" => "underline",
        "clear" | "erase" | "wipe" => "clear",
        _ => return None,
    })
}

/// The element a spec targets by name (`target`, `element` or `name`).
fn target_name(spec: &Value) -> Option<String> {
    ["target", "element", "name"]
        .iter()
        .find_map(|k| spec.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn has_coords(kind: &str, spec: &Value) -> bool {
    let has = |k: &str| spec.get(k).is_some_and(|v| !v.is_null());
    match kind {
        "arrow" => has("to_x") && has("to_y"),
        "stroke" => has("points"),
        _ => has("x") && has("y"),
    }
}

/// `text` for a mark or a spoken line: at most `max` characters, then "…".
fn short(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{}…", head.trim_end())
}

/// How far to the side of an element its arrow starts.
const ARROW_REACH: i32 = 150;

/// Whether an arrow to `rect` has to come from the right: there is no room
/// for it on the left of the element's monitor, but there is on the right.
fn from_the_right(rect: [i32; 4], monitors: &[MonitorInfo]) -> bool {
    let (cx, cy) = (rect[0] + rect[2] / 2, rect[1] + rect[3] / 2);
    let inside = |b: &Rect| cx >= b.x && cy >= b.y && cx < b.x + b.width as i32 && cy < b.y + b.height as i32;
    monitors
        .iter()
        .map(|m| &m.bounds)
        .find(|b| inside(b))
        .is_some_and(|b| cx - ARROW_REACH < b.x && cx + ARROW_REACH < b.x + b.width as i32)
}

/// Shapes for `kind` around the element rectangle `[x, y, w, h]`.
fn shape_around(kind: &str, rect: [i32; 4], spec: &Value, color: Option<String>) -> Result<OverlayShape> {
    shape_beside(kind, rect, spec, color, false)
}

/// [`shape_around`]; `right` lets an arrow come from the right side.
fn shape_beside(kind: &str, rect: [i32; 4], spec: &Value, color: Option<String>, right: bool) -> Result<OverlayShape> {
    let [x, y, w, h] = rect;
    let (cx, cy) = (x + w / 2, y + h / 2);
    let label = spec.get("label").and_then(Value::as_str).map(str::to_string).filter(|l| !l.trim().is_empty());
    Ok(match kind {
        // a person circles a button with a loose oval, a little bigger than it
        "circle" => OverlayShape::Circle { x: cx, y: cy, radius: w / 2 + 12, ry: Some(h / 2 + 9), label, color },
        "box" => OverlayShape::Box { x: x - 4, y: y - 4, width: w + 8, height: h + 8, label, color },
        "underline" => OverlayShape::Underline { x, y: y + h + 4, width: w.max(12), label, color },
        "highlight" => OverlayShape::Highlight { x: x - 3, y: y - 2, width: w + 6, height: h + 4, label, color },
        "arrow" => {
            // from up-left (or below when the element hugs the top), stopping just short of it
            let side = if right { cx + ARROW_REACH } else { cx - ARROW_REACH };
            let from = if y < 150 { [side, y + h + 110] } else { [side, y - 110] };
            let d = [(from[0] - cx) as f32, (from[1] - cy) as f32];
            let reach_x = (w as f32 * 0.5 + 8.0) / d[0].abs().max(1e-3);
            let reach_y = (h as f32 * 0.5 + 8.0) / d[1].abs().max(1e-3);
            let t = reach_x.min(reach_y);
            let tip = [cx + (d[0] * t).round() as i32, cy + (d[1] * t).round() as i32];
            OverlayShape::Arrow { from_x: from[0], from_y: from[1], to_x: tip[0], to_y: tip[1], label, color }
        }
        "text" => {
            let text = spec.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
            let text = text.ok_or_else(|| KratosError::Denied("`text` is required to write next to an element".into()))?;
            let size = spec.get("size").and_then(Value::as_f64).map(|s| s as f32);
            let px = size.unwrap_or(26.0).clamp(10.0, 120.0);
            let top = if y as f32 > px + 12.0 { y - px as i32 - 10 } else { y + h + 8 };
            OverlayShape::Text { x, y: top, text: clip_text(text), size, color }
        }
        "stroke" => return Err(KratosError::Denied("a freehand stroke needs `points` ([[x, y], ...])".into())),
        other => return Err(KratosError::Denied(format!("cannot draw `{other}` around an element"))),
    })
}

fn clip_text(text: &str) -> String {
    text.chars().take(MAX_TEXT_CHARS).collect()
}

/// Check what serde accepted: sane sizes, bounded strokes and text.
fn checked(shape: OverlayShape) -> Result<OverlayShape> {
    match shape {
        OverlayShape::Stroke { points, width, color } => {
            if points.len() < 2 {
                return Err(KratosError::Denied("a stroke needs at least two points".into()));
            }
            if points.len() > MAX_STROKE_POINTS {
                return Err(KratosError::Denied(format!("a stroke takes at most {MAX_STROKE_POINTS} points")));
            }
            Ok(OverlayShape::Stroke { points, width: width.map(|w| w.clamp(1.0, 40.0)), color })
        }
        OverlayShape::Text { x, y, text, size, color } => {
            let text = text.trim();
            if text.is_empty() {
                return Err(KratosError::Denied("`text` is empty".into()));
            }
            Ok(OverlayShape::Text { x, y, text: clip_text(text), size: size.map(|s| s.clamp(10.0, 120.0)), color })
        }
        OverlayShape::Box { width, height, .. } | OverlayShape::Highlight { width, height, .. } if width <= 0 || height <= 0 => {
            Err(KratosError::Denied("`width` and `height` must be positive".into()))
        }
        OverlayShape::Underline { width, .. } if width <= 0 => Err(KratosError::Denied("`width` must be positive".into())),
        OverlayShape::Circle { radius, .. } if radius <= 0 => Err(KratosError::Denied("`radius` must be positive".into())),
        other => Ok(other),
    }
}

/// One shape spec → shapes (a named target is found on screen first).
/// Returns the shape and the element it was drawn around.
fn spec_shape(e: &CapabilityEngine, spec: &Value, fallback_color: Option<&str>) -> Result<(OverlayShape, Option<String>)> {
    let raw = spec.get("shape").or_else(|| spec.get("kind")).or_else(|| spec.get("type")).and_then(Value::as_str).unwrap_or("circle");
    let kind = canonical_kind(raw).ok_or_else(|| {
        KratosError::Denied(format!("unknown shape `{raw}` (circle, box, arrow, underline, highlight, text, stroke, clear)"))
    })?;
    if kind == "clear" {
        return Ok((OverlayShape::Clear, None));
    }
    let color = spec.get("color").or_else(|| spec.get("colour")).and_then(Value::as_str).or(fallback_color).map(str::trim);
    if let Some(c) = color {
        if !color_ok(c) {
            return Err(KratosError::Denied(format!("unknown colour `{c}` (a name like red or blue, or #RRGGBB)")));
        }
    }
    let color = color.filter(|c| kratos_core::ink::parse_color(c).is_some()).map(str::to_string);
    if !has_coords(kind, spec) {
        if let Some(name) = target_name(spec) {
            let (found, rect) = super::uia::locate(e, &name)?;
            let right = kind == "arrow" && from_the_right(rect, &e.ctx.hooks.monitors().unwrap_or_default());
            return Ok((checked(shape_beside(kind, rect, spec, color, right)?)?, Some(found)));
        }
    }
    let mut obj = spec.as_object().cloned().unwrap_or_default();
    obj.insert("shape".into(), json!(kind));
    obj.remove("color");
    obj.remove("colour");
    if let Some(c) = &color {
        obj.insert("color".into(), json!(c));
    }
    let shape: OverlayShape = serde_json::from_value(Value::Object(obj)).map_err(|err| {
        KratosError::Denied(format!(
            "{kind}: {err}. Give coordinates in screen pixels (circle {{x, y, radius}}, box/highlight {{x, y, width, height}}, \
             arrow {{from_x, from_y, to_x, to_y}}, underline {{x, y, width}}, text {{x, y, text}}, stroke {{points}}) or a `target` element name"
        ))
    })?;
    Ok((checked(shape)?, None))
}

/// The shape as it is spoken, article included.
fn kind_word(shape: &OverlayShape) -> &'static str {
    match shape {
        OverlayShape::Box { .. } => "a box",
        OverlayShape::Circle { .. } => "a circle",
        OverlayShape::Arrow { .. } => "an arrow",
        OverlayShape::Stroke { .. } => "a stroke",
        OverlayShape::Text { .. } => "a note",
        OverlayShape::Highlight { .. } => "a highlight",
        OverlayShape::Underline { .. } => "an underline",
        OverlayShape::Clear => "nothing",
    }
}

/// `desktop_control draw {shape|shapes, target?|coordinates, color?, label?, text?, hold?, clear?}`.
pub(crate) fn draw(e: &CapabilityEngine, a: &Args) -> Result<CapabilityOutcome> {
    let fallback_color = a.any_str(&["color", "colour"]);
    let specs: Vec<Value> = match a.0.get("shapes") {
        Some(Value::Array(list)) => list.clone(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Array(list)) => list,
            _ => return Err(KratosError::Denied("`shapes` must be a list of shape objects".into())),
        },
        Some(Value::Object(one)) => vec![Value::Object(one.clone())],
        // `{clear: true}` alone wipes; anything else is one shape given inline
        _ if a.bool("clear") == Some(true)
            && ["shape", "kind", "type", "target", "element", "name"].iter().all(|k| a.0.get(*k).is_none()) =>
        {
            Vec::new()
        }
        _ => vec![a.0.clone()],
    };
    if specs.len() > MAX_INK {
        return Err(KratosError::Denied(format!("at most {MAX_INK} shapes at once")));
    }
    let mut shapes = Vec::with_capacity(specs.len() + 1);
    if a.bool("clear") == Some(true) {
        shapes.push(OverlayShape::Clear);
    }
    let mut around = Vec::new();
    for spec in &specs {
        let (shape, element) = spec_shape(e, spec, fallback_color.as_deref())?;
        if let Some(name) = element {
            around.push(name);
        }
        shapes.push(shape);
    }
    let hold = clamp_hold(a.f64("hold").or_else(|| a.f64("hold_secs")), DRAW_HOLD_SECS);
    let drawn: Vec<&OverlayShape> = shapes.iter().filter(|s| !matches!(s, OverlayShape::Clear)).collect();
    let summary = match (drawn.as_slice(), around.as_slice()) {
        ([], _) => "Cleared the drawing.".to_string(),
        ([one], [name]) => format!("Drew {} on \"{}\".", kind_word(one), short(name, 40)),
        ([one], _) => format!("Drew {}.", kind_word(one)),
        (many, _) => format!("Drew {} marks.", many.len()),
    };
    let count = drawn.len();
    e.ctx.bus.emit(KratosEvent::Draw { shapes: shapes.clone(), auto: false, hold_secs: hold });
    outcome(summary, json!({ "shapes": shapes, "drawn": count, "elements": around, "hold_secs": hold }))
}

/// `desktop_control clear_drawing`: wipe every drawn mark (with a short fade).
pub(crate) fn clear(e: &CapabilityEngine) -> Result<CapabilityOutcome> {
    e.ctx.bus.emit(KratosEvent::Draw { shapes: vec![OverlayShape::Clear], auto: false, hold_secs: DRAW_HOLD_SECS });
    if let Ok(mut last) = e.draw.last_auto.lock() {
        *last = None;
    }
    outcome("Cleared the drawing.", json!({ "cleared": true }))
}

impl CapabilityEngine {
    /// `[hud] auto_draw`, switched live by the SETTINGS panel.
    pub fn set_auto_draw(&self, on: bool) {
        self.draw.auto.store(on, Ordering::Relaxed);
    }

    pub fn auto_draw(&self) -> bool {
        self.draw.auto.load(Ordering::Relaxed)
    }

    fn emit_auto(&self, shape: OverlayShape, rect: [i32; 4]) {
        if let Ok(mut last) = self.draw.last_auto.lock() {
            *last = Some((Instant::now(), rect));
        }
        self.ctx.bus.emit(KratosEvent::Draw { shapes: vec![shape], auto: true, hold_secs: self.draw.auto_secs });
    }

    /// KRATOS's own mark on the element `[x, y, w, h]` it is about to act on
    /// (a loose hand-drawn oval and a short note). No-op with auto-draw off.
    pub(crate) fn auto_mark_rect(&self, rect: [i32; 4], label: &str) {
        if !self.auto_draw() || rect[2] <= 0 || rect[3] <= 0 {
            return;
        }
        let label = Some(short(label, 28)).filter(|l| !l.is_empty());
        let spec = json!({ "label": label });
        if let Ok(shape) = shape_around("circle", rect, &spec, None) {
            self.emit_auto(shape, rect);
        }
    }

    /// The mark before a pointer click: a small ring and the step. Skipped
    /// when the element under it was marked a moment ago.
    pub(crate) fn auto_mark_action(&self, action: &Action, target: Option<&str>) {
        if !self.auto_draw() {
            return;
        }
        let (x, y, verb) = match action {
            Action::Click { x, y, button } if *button == kratos_core::Button::Right => (*x, *y, "right-click"),
            Action::Click { x, y, .. } => (*x, *y, "click"),
            Action::DoubleClick { x, y, .. } => (*x, *y, "double-click"),
            _ => return,
        };
        let recent = self.draw.last_auto.lock().ok().and_then(|l| *l).is_some_and(|(at, r)| {
            at.elapsed() < AUTO_DEDUP
                && x >= r[0] - AUTO_SLACK
                && x <= r[0] + r[2] + AUTO_SLACK
                && y >= r[1] - AUTO_SLACK
                && y <= r[1] + r[3] + AUTO_SLACK
        });
        if recent {
            return;
        }
        let label = match target.map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => format!("{verb} {}", short(t, 24)),
            None => verb.to_string(),
        };
        let shape = OverlayShape::Circle { x, y, radius: 22, ry: None, label: Some(label), color: None };
        self.emit_auto(shape, [x - 22, y - 22, 44, 44]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::mock_engine_with;
    use kratos_core::EventBus;

    fn draws(rx: &std::sync::mpsc::Receiver<KratosEvent>) -> Vec<(Vec<OverlayShape>, bool, f32)> {
        rx.try_iter()
            .filter_map(|ev| match ev {
                KratosEvent::Draw { shapes, auto, hold_secs } => Some((shapes, auto, hold_secs)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn draw_takes_one_shape_a_list_colours_and_a_hold() {
        let (_d, mut e, _m) = mock_engine_with(|_| {});
        let (bus, rx) = EventBus::channel();
        e.ctx.bus = bus;
        let out = e.invoke("desktop_control", &json!({"op": "draw", "shape": "ring", "x": 100, "y": 80, "radius": 30, "color": "red"}));
        assert!(out.ok, "{}", out.summary);
        let got = draws(&rx);
        assert_eq!(got.len(), 1);
        let (shapes, auto, hold) = &got[0];
        assert!(!auto && (*hold - DRAW_HOLD_SECS).abs() < 1e-6);
        assert_eq!(shapes[0], OverlayShape::Circle { x: 100, y: 80, radius: 30, label: None, ry: None, color: Some("red".into()) });

        let out = e.invoke(
            "desktop_control",
            &json!({"op": "draw", "clear": true, "hold": 12, "color": "#00ff00", "shapes": [
                {"shape": "pen", "points": [[0, 0], [10, 5], [20, 0]]},
                {"shape": "write", "x": 5, "y": 5, "text": "  here  "},
                {"shape": "underline", "x": 1, "y": 2, "width": 40, "color": "blue"}
            ]}),
        );
        assert!(out.ok, "{}", out.summary);
        let (shapes, _, hold) = &draws(&rx)[0];
        assert_eq!(*hold, 12.0);
        assert_eq!(shapes[0], OverlayShape::Clear, "clear first, then the new ink");
        assert_eq!(shapes[1].color(), Some("#00ff00"), "the call's colour is the default");
        assert!(matches!(&shapes[2], OverlayShape::Text { text, .. } if text == "here"));
        assert_eq!(shapes[3].color(), Some("blue"), "a shape's own colour wins");
    }

    #[test]
    fn bad_specs_are_refused_with_a_reason() {
        let (_d, e, _m) = mock_engine_with(|_| {});
        for (args, needle) in [
            (json!({"op": "draw", "shape": "blob", "x": 1, "y": 1}), "unknown shape"),
            (json!({"op": "draw", "shape": "circle", "x": 1, "y": 1, "radius": 5, "color": "plaid"}), "unknown colour"),
            (json!({"op": "draw", "shape": "stroke", "points": [[1, 1]]}), "two points"),
            (json!({"op": "draw", "shape": "text", "x": 1, "y": 1, "text": "   "}), "empty"),
            (json!({"op": "draw", "shape": "box", "x": 1, "y": 1, "width": 0, "height": 4}), "positive"),
            (json!({"op": "draw", "shape": "circle", "x": 1}), "coordinates"),
        ] {
            let out = e.invoke("desktop_control", &args);
            assert!(!out.ok && out.summary.to_lowercase().contains(needle), "{args}: {}", out.summary);
        }
    }

    #[test]
    fn clear_drawing_wipes_everything() {
        let (_d, mut e, _m) = mock_engine_with(|_| {});
        let (bus, rx) = EventBus::channel();
        e.ctx.bus = bus;
        assert!(e.invoke("desktop_control", &json!({"op": "clear_drawing"})).ok);
        let got = draws(&rx);
        assert_eq!(got[0].0, vec![OverlayShape::Clear]);
        let out = e.invoke("desktop_control", &json!({"op": "draw", "clear": true}));
        assert!(out.ok && out.summary.starts_with("Cleared"), "{}", out.summary);
        assert_eq!(draws(&rx)[0].0, vec![OverlayShape::Clear]);
    }

    #[test]
    fn shapes_around_an_element_frame_it_like_a_person_would() {
        let rect = [400, 300, 80, 24];
        let spec = json!({});
        match shape_around("circle", rect, &spec, None).unwrap() {
            OverlayShape::Circle { x, y, radius, ry: Some(ry), .. } => {
                assert_eq!((x, y), (440, 312));
                assert!(radius > 40 && ry > 12 && radius > ry, "a loose oval wider than tall");
            }
            other => panic!("{other:?}"),
        }
        match shape_around("arrow", rect, &spec, None).unwrap() {
            OverlayShape::Arrow { from_x, from_y, to_x, to_y, .. } => {
                assert!(from_x < 400 && from_y < 300, "from up-left");
                assert!(to_x < 400 || to_y < 300, "the tip stops outside the element");
                assert!((to_x - 440).abs() <= 60 && (to_y - 312).abs() <= 30, "but right next to it: {to_x},{to_y}");
            }
            other => panic!("{other:?}"),
        }
        let top = [10, 20, 50, 20];
        assert!(matches!(shape_around("arrow", top, &spec, None).unwrap(), OverlayShape::Arrow { from_y, .. } if from_y > 40));
        assert!(matches!(shape_around("underline", rect, &spec, None).unwrap(), OverlayShape::Underline { y: 328, width: 80, .. }));
        assert!(shape_around("text", rect, &spec, None).is_err(), "writing needs text");
        assert!(shape_around("stroke", rect, &spec, None).is_err());
    }

    #[test]
    fn an_arrow_near_the_left_edge_comes_from_the_right() {
        let screen = |x, width| MonitorInfo {
            index: 0,
            bounds: Rect { x, y: 0, width, height: 1080 },
            work: Rect { x, y: 0, width, height: 1040 },
            primary: x == 0,
            scale: 1.0,
        };
        let menu = [0, 30, 45, 30];
        assert!(from_the_right(menu, &[screen(0, 1920)]));
        assert!(!from_the_right([400, 300, 80, 24], &[screen(0, 1920)]), "room on the left");
        assert!(from_the_right([-1900, 300, 40, 20], &[screen(0, 1920), screen(-1920, 1920)]), "its own monitor counts");
        assert!(!from_the_right(menu, &[]), "unknown screens change nothing");
        match shape_beside("arrow", menu, &json!({}), None, true).unwrap() {
            OverlayShape::Arrow { from_x, from_y, to_x, to_y, .. } => {
                assert!(from_x > to_x && to_x >= 45 && from_y > to_y && to_y > 0, "{from_x},{from_y} to {to_x},{to_y}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn labels_and_spoken_lines_read_like_words() {
        assert_eq!(short(" Save all open documents now ", 24), "Save all open documents…");
        assert_eq!(short("Save", 24), "Save");
        assert_eq!(kind_word(&OverlayShape::Underline { x: 0, y: 0, width: 9, label: None, color: None }), "an underline");
        let big = checked(shape_around("text", [400, 300, 80, 24], &json!({"text": "here", "size": 2000}), None).unwrap()).unwrap();
        assert!(matches!(big, OverlayShape::Text { size: Some(s), .. } if s == 120.0), "{big:?}");
    }

    #[test]
    fn auto_marks_follow_the_switch_and_skip_a_just_marked_element() {
        let (_d, mut e, _m) = mock_engine_with(|_| {});
        let (bus, rx) = EventBus::channel();
        e.ctx.bus = bus;
        assert!(e.auto_draw(), "on by default");
        let click = Action::Click { x: 50, y: 60, button: kratos_core::Button::Left };
        e.auto_mark_action(&click, Some("Send"));
        let got = draws(&rx);
        assert_eq!(got.len(), 1);
        let (shapes, auto, hold) = &got[0];
        assert!(*auto && (*hold - kratos_core::ink::AUTO_HOLD_SECS).abs() < 1e-6);
        assert!(matches!(&shapes[0], OverlayShape::Circle { x: 50, y: 60, label: Some(l), .. } if l == "click Send"));
        // the element was just ringed: the click inside it adds nothing
        e.auto_mark_rect([500, 500, 80, 30], "click Save");
        e.auto_mark_action(&Action::Click { x: 540, y: 515, button: kratos_core::Button::Left }, Some("Save"));
        assert_eq!(draws(&rx).len(), 1, "one mark for the element");
        // keyboard input is never marked
        e.auto_mark_action(&Action::Key { key: "enter".into() }, None);
        assert!(draws(&rx).is_empty());
        e.set_auto_draw(false);
        e.auto_mark_action(&click, None);
        e.auto_mark_rect([1, 1, 10, 10], "x");
        assert!(draws(&rx).is_empty(), "off: no automatic marks");
        // explicit drawing still works
        assert!(e.invoke("desktop_control", &json!({"op": "draw", "shape": "circle", "x": 1, "y": 1, "radius": 3})).ok);
        assert_eq!(draws(&rx).len(), 1);
    }

    #[test]
    fn the_config_switch_and_hold_seed_the_state() {
        let (_d, e, _m) = mock_engine_with(|c| {
            c.hud.auto_draw = false;
            c.hud.auto_draw_secs = 9.0;
        });
        assert!(!e.auto_draw());
        assert_eq!(e.draw.auto_secs, 9.0);
    }
}
