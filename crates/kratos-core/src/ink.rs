//! Screen drawing ("ink"): colours and timings shared by the engine, which
//! decides what to draw, and the HUD overlay, which draws it by hand.

/// Seconds KRATOS's own marks (before a click, while explaining) stay up.
pub const AUTO_HOLD_SECS: f32 = 6.0;
/// Seconds an explicit drawing stays up unless a hold is given.
pub const DRAW_HOLD_SECS: f32 = 30.0;
/// Shortest and longest hold a caller may ask for.
pub const HOLD_MIN_SECS: f32 = 1.0;
pub const HOLD_MAX_SECS: f32 = 600.0;
/// Most hand-drawn marks on screen at once (the oldest go first).
pub const MAX_INK: usize = 48;
/// Most points in one freehand stroke.
pub const MAX_STROKE_POINTS: usize = 2_000;
/// Longest handwritten text.
pub const MAX_TEXT_CHARS: usize = 120;

/// Colour names a person says (and the model writes), as sRGB bytes.
pub const NAMED: &[(&str, [u8; 3])] = &[
    ("red", [0xF0, 0x3E, 0x3E]),
    ("green", [0x2E, 0xCC, 0x5A]),
    ("blue", [0x3A, 0x7B, 0xF5]),
    ("yellow", [0xFF, 0xD8, 0x2E]),
    ("orange", [0xFF, 0x8C, 0x1A]),
    ("purple", [0x9B, 0x5C, 0xF0]),
    ("violet", [0x9B, 0x5C, 0xF0]),
    ("pink", [0xFF, 0x5C, 0xB4]),
    ("magenta", [0xF0, 0x3E, 0xD8]),
    ("cyan", [0x2E, 0xD8, 0xF0]),
    ("teal", [0x1A, 0xB0, 0xA0]),
    ("white", [0xFF, 0xFF, 0xFF]),
    ("black", [0x14, 0x14, 0x18]),
    ("gray", [0x9A, 0x9A, 0xA4]),
    ("grey", [0x9A, 0x9A, 0xA4]),
    ("gold", [0xF5, 0xC0, 0x30]),
    ("lime", [0x9C, 0xF0, 0x2E]),
    ("brown", [0x8B, 0x5A, 0x2B]),
];

/// `#RRGGBB`, `#RGB` (the `#` optional) or a colour name → sRGB bytes.
/// `accent`/`default` and unknown words are `None` (the orb accent).
pub fn parse_color(text: &str) -> Option<[u8; 3]> {
    let t = text.trim().to_ascii_lowercase();
    if let Some((_, rgb)) = NAMED.iter().find(|(name, _)| *name == t) {
        return Some(*rgb);
    }
    let hex = t.strip_prefix('#').unwrap_or(&t);
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let nib = |i: usize| u8::from_str_radix(&hex[i..i + 1], 16).ok();
    match hex.len() {
        6 => {
            let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
            Some([byte(0)?, byte(2)?, byte(4)?])
        }
        3 => Some([nib(0)? * 17, nib(1)? * 17, nib(2)? * 17]),
        _ => None,
    }
}

/// A colour a caller passed is understood (or names the accent).
pub fn color_ok(text: &str) -> bool {
    matches!(text.trim().to_ascii_lowercase().as_str(), "" | "accent" | "default" | "orb") || parse_color(text).is_some()
}

/// The hold a caller asked for, clamped; `None` → `fallback`.
pub fn clamp_hold(secs: Option<f64>, fallback: f32) -> f32 {
    match secs {
        Some(s) if s.is_finite() => (s as f32).clamp(HOLD_MIN_SECS, HOLD_MAX_SECS),
        _ => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_parse_from_hex_short_hex_and_names() {
        assert_eq!(parse_color("#FF8000"), Some([255, 128, 0]));
        assert_eq!(parse_color("ff8000"), Some([255, 128, 0]));
        assert_eq!(parse_color("#f80"), Some([255, 136, 0]));
        assert_eq!(parse_color(" Red "), Some([0xF0, 0x3E, 0x3E]));
        assert_eq!(parse_color("grey"), parse_color("gray"));
        assert_eq!(parse_color("accent"), None);
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("#ggg"), None);
        assert_eq!(parse_color("chartreuse-ish"), None);
        assert!(color_ok("accent") && color_ok("#abc") && color_ok("blue") && !color_ok("nope"));
    }

    #[test]
    fn holds_are_clamped() {
        assert_eq!(clamp_hold(None, 6.0), 6.0);
        assert_eq!(clamp_hold(Some(0.0), 6.0), HOLD_MIN_SECS);
        assert_eq!(clamp_hold(Some(1e9), 6.0), HOLD_MAX_SECS);
        assert_eq!(clamp_hold(Some(f64::NAN), 6.0), 6.0);
        assert_eq!(clamp_hold(Some(12.0), 6.0), 12.0);
    }
}
