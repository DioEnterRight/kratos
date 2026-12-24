//! Colour themes (`[general].theme`): per-mode accent pairs plus text and
//! backdrop tones. All values are linear RGB (the shaders blend in linear
//! space and the swapchain encodes sRGB).
//!
//! * `orb` (default) derives the whole palette from `[orb].color` — the HUD,
//!   the particle heart, the overlay orb and the cursors are one colour family,
//!   and recolouring the orb from its menu recolours everything live.
//! * `ion`, `crimson`, `gold`, `mono` are fixed presets.
//!
//! A hard stop must never look like anything else: presets use crimson; the
//! orb theme uses crimson too unless the orb itself is red-ish, in which case
//! alerts go white-hot yellow (and the core/fx add motion: pulse, jitter).

pub type Rgb = [f32; 3];

/// sRGB `0xRRGGBB` → linear RGB.
pub fn srgb(hex: u32) -> Rgb {
    let channel = |shift: u32| srgb_to_linear(((hex >> shift) & 0xff) as f32 / 255.0);
    [channel(16), channel(8), channel(0)]
}

pub fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Straight sRGB 0..1 triple (e.g. `parse_hex_color`) → linear RGB.
pub fn linear_from_srgb(c: [f32; 3]) -> Rgb {
    c.map(srgb_to_linear)
}

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

pub fn rgba(c: Rgb, a: f32) -> [f32; 4] {
    [c[0], c[1], c[2], a]
}

/// Default `[orb].color` (#FF3B1F) as straight sRGB.
pub const DEFAULT_ORB_SRGB: [f32; 3] = [1.0, 59.0 / 255.0, 31.0 / 255.0];

/// HSV (hue in degrees) of a straight sRGB colour.
pub fn hsv(c: [f32; 3]) -> (f32, f32, f32) {
    let [r, g, b] = c.map(|v| v.clamp(0.0, 1.0));
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 1e-6 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max <= 1e-6 { 0.0 } else { d / max };
    (h, s, max)
}

/// Straight sRGB from HSV (hue in degrees).
pub fn from_hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = h.rem_euclid(360.0);
    let (s, v) = (s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r + m, g + m, b + m]
}

/// Shortest distance between two hues, in degrees.
pub fn hue_distance(a: f32, b: f32) -> f32 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub name: &'static str,
    /// (primary, secondary) accent per mode, indexed by `AssistantMode::code()`.
    pub modes: [(Rgb, Rgb); 6],
    pub text: Rgb,
    pub dim: Rgb,
    pub faint: Rgb,
    pub bg_top: Rgb,
    pub bg_bottom: Rgb,
    pub good: Rgb,
    pub warn: Rgb,
    pub bad: Rgb,
}

pub const THEMES: [&str; 5] = ["orb", "ion", "crimson", "gold", "mono"];

fn halted() -> (Rgb, Rgb) {
    (srgb(0xFF3A4C), srgb(0xFF9A7A))
}

impl Theme {
    /// Resolve a theme name; unknown names fall back to `orb` (`known = false`).
    /// `orb_srgb` is `[orb].color` as straight sRGB 0..1.
    pub fn resolve(name: &str, orb_srgb: [f32; 3]) -> (Theme, bool) {
        match name.trim().to_ascii_lowercase().as_str() {
            "" | "orb" | "default" => (Self::from_orb(orb_srgb), true),
            "ion" | "stark" | "cyan" => (Self::ion(), true),
            "crimson" | "red" => (Self::crimson(), true),
            "gold" | "bronze" => (Self::gold(), true),
            "mono" | "monochrome" | "graphite" => (Self::mono(), true),
            _ => (Self::from_orb(orb_srgb), false),
        }
    }

    /// The palette derived from the orb colour (straight sRGB 0..1).
    pub fn from_orb(orb_srgb: [f32; 3]) -> Theme {
        let (h, s, v) = hsv(orb_srgb);
        // keep the accent vivid and bright enough to read as light on dark glass
        let s = s.clamp(0.0, 1.0);
        let v = v.max(0.78);
        let lin = |c: [f32; 3]| linear_from_srgb(c);
        let white = [1.0, 1.0, 1.0];
        let base = from_hsv(h, s, v);
        let pale = |c: [f32; 3], t: f32| lin(mix(c, white, t));
        let red_family = s > 0.35 && hue_distance(h, 0.0) < 30.0;
        let halt = if red_family {
            // white-hot yellow: unmistakable against a red HUD
            (srgb(0xFFF1A6), srgb(0xFFFFFF))
        } else {
            halted()
        };
        let warn = if red_family {
            srgb(0xFFC94A)
        } else if s > 0.35 && hue_distance(h, 38.0) < 36.0 {
            srgb(0xFFE680)
        } else {
            srgb(0xFFB23F)
        };
        let good = if s > 0.35 && hue_distance(h, 150.0) < 40.0 { srgb(0x5FD8FF) } else { srgb(0x45F0A0) };
        let modes = [
            (lin(base), pale(base, 0.55)),
            (pale(from_hsv(h, s * 0.92, 1.0), 0.18), pale(base, 0.78)),
            (lin(from_hsv(h + 24.0, (s * 0.9).max(0.2), 1.0)), pale(from_hsv(h + 24.0, s, 1.0), 0.6)),
            (lin(from_hsv(h + 34.0, (s * 0.85).max(0.2), 1.0)), pale(from_hsv(h + 40.0, s, 1.0), 0.7)),
            halt,
            (pale(base, 0.12), lin(white)),
        ];
        let tint = |amount: f32| lin(mix([0.93, 0.95, 0.97], base, amount));
        let bg = lin(from_hsv(h, (s * 0.6).min(0.6), 0.075));
        let bg_low = lin(from_hsv(h, (s * 0.5).min(0.5), 0.03));
        Theme {
            name: "orb",
            modes,
            text: tint(0.1),
            dim: lin(mix([0.62, 0.66, 0.70], base, 0.28)),
            faint: lin(mix([0.45, 0.48, 0.52], base, 0.3)),
            bg_top: bg,
            bg_bottom: bg_low,
            good,
            warn,
            bad: halt.0,
        }
    }

    pub fn ion() -> Theme {
        Theme {
            name: "ion",
            modes: [
                (srgb(0x48D8FF), srgb(0xC4F6FF)),
                (srgb(0x36F0D0), srgb(0xD2FFF6)),
                (srgb(0x8C8AFF), srgb(0xE0B8FF)),
                (srgb(0xFFB23F), srgb(0xFFE3A8)),
                halted(),
                (srgb(0x5FE2FF), srgb(0xFFFFFF)),
            ],
            text: srgb(0xEAF6FF),
            dim: srgb(0xA9C3D4),
            faint: srgb(0x7E9AAE),
            bg_top: [0.0105, 0.0205, 0.033],
            bg_bottom: [0.0032, 0.0072, 0.0125],
            good: srgb(0x45F0A0),
            warn: srgb(0xFFB23F),
            bad: halted().0,
        }
    }

    pub fn crimson() -> Theme {
        Theme {
            name: "crimson",
            modes: [
                (srgb(0xFF4A5A), srgb(0xFFB08A)),
                (srgb(0xFF7A59), srgb(0xFFD2B8)),
                (srgb(0xFF5C9A), srgb(0xFFB3D1)),
                (srgb(0xFFB23F), srgb(0xFFE3A8)),
                (srgb(0xFFF1A6), srgb(0xFFFFFF)),
                (srgb(0xFF6B6B), srgb(0xFFE0D6)),
            ],
            text: srgb(0xFFF0EC),
            dim: srgb(0xC8A39C),
            faint: srgb(0xA47C76),
            bg_top: [0.028, 0.0095, 0.011],
            bg_bottom: [0.0095, 0.0032, 0.0042],
            good: srgb(0x45F0A0),
            warn: srgb(0xFFE680),
            bad: srgb(0xFFF1A6),
        }
    }

    pub fn gold() -> Theme {
        Theme {
            name: "gold",
            modes: [
                (srgb(0xFFC45C), srgb(0xFFE6B0)),
                (srgb(0xFFD98A), srgb(0xFFF2D2)),
                (srgb(0xF0A040), srgb(0xFFD09A)),
                (srgb(0xFFCF4A), srgb(0xFFF0B0)),
                halted(),
                (srgb(0xFFE0A0), srgb(0xFFFFFF)),
            ],
            text: srgb(0xFFF6E8),
            dim: srgb(0xCBB596),
            faint: srgb(0xA48F73),
            bg_top: [0.025, 0.0165, 0.0075],
            bg_bottom: [0.0078, 0.0053, 0.0028],
            good: srgb(0x9BE86A),
            warn: srgb(0xFF8A3D),
            bad: halted().0,
        }
    }

    pub fn mono() -> Theme {
        Theme {
            name: "mono",
            modes: [
                (srgb(0xE6EDF2), srgb(0xFFFFFF)),
                (srgb(0xF4F8FA), srgb(0xFFFFFF)),
                (srgb(0xC9D2DA), srgb(0xFFFFFF)),
                (srgb(0xFFFFFF), srgb(0xE6EDF2)),
                halted(),
                (srgb(0xF0F4F7), srgb(0xFFFFFF)),
            ],
            text: srgb(0xF3F6F8),
            dim: srgb(0xA9B3BB),
            faint: srgb(0x89939B),
            bg_top: [0.0155, 0.0165, 0.0185],
            bg_bottom: [0.0048, 0.0052, 0.0058],
            good: srgb(0xD8F5E6),
            warn: srgb(0xFFC870),
            bad: halted().0,
        }
    }

    pub fn is_orb(&self) -> bool {
        self.name == "orb"
    }

    /// Alert colour (hard stop, failures): distinct from the accent in every theme.
    #[cfg(test)]
    pub fn alert(&self) -> Rgb {
        self.modes[4].0
    }

    #[cfg(test)]
    pub fn accent(&self, mode: kratos_core::AssistantMode) -> (Rgb, Rgb) {
        self.modes[mode.code() as usize]
    }

    /// Accent pair blended by the per-mode weights (indexed by mode code).
    pub fn blend(&self, weights: &[f32; 6]) -> (Rgb, Rgb) {
        let total: f32 = weights.iter().map(|w| w.max(0.0)).sum();
        if total <= 1e-4 {
            return self.modes[0];
        }
        let mut primary = [0.0; 3];
        let mut secondary = [0.0; 3];
        for (i, w) in weights.iter().enumerate() {
            let w = w.max(0.0) / total;
            for c in 0..3 {
                primary[c] += self.modes[i].0[c] * w;
                secondary[c] += self.modes[i].1[c] * w;
            }
        }
        (primary, secondary)
    }
}

/// Relative luminance (WCAG).
fn luminance(c: Rgb) -> f32 {
    let f = |v: f32| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
}

/// WCAG contrast ratio, 1..21.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// `color`, lifted towards white just enough to read on the dark `backdrop`.
pub fn legible(color: Rgb, backdrop: Rgb, ratio: f32) -> Rgb {
    let mut out = color;
    for step in 1..=20 {
        if contrast(out, backdrop) >= ratio {
            break;
        }
        out = mix(color, [1.0; 3], step as f32 / 20.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_orb_colour_tints_to_readable_text() {
        let hex = |v: u32| [(v >> 16) as u8, (v >> 8) as u8, v as u8].map(|c| f32::from(c) / 255.0);
        let colours = [0x00E5FF, 0x2F6BFF, 0x35E07A, 0xFFB000, 0xFF2D2D, 0xB45CFF, 0xFFFFFF, 0xFFE24A, 0x101080];
        for colour in colours {
            let (theme, _) = Theme::resolve("orb", hex(colour));
            let back = mix(theme.bg_bottom, [1.0; 3], 0.04);
            for tone in [theme.text, theme.dim, theme.faint, hex(colour)] {
                let shown = legible(tone, back, 4.5);
                assert!(contrast(shown, back) >= 4.5, "{colour:06x}: {tone:?}");
            }
        }
    }
    use kratos_core::AssistantMode;

    fn distance(a: Rgb, b: Rgb) -> f32 {
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
    }

    #[test]
    fn srgb_conversion_hits_the_known_points() {
        assert_eq!(srgb(0x000000), [0.0, 0.0, 0.0]);
        assert_eq!(srgb(0xFFFFFF), [1.0, 1.0, 1.0]);
        let mid = srgb(0x808080)[0];
        assert!((mid - 0.2158).abs() < 1e-3, "{mid}");
    }

    #[test]
    fn hsv_round_trips() {
        for c in [[1.0, 0.231, 0.122], [0.0, 0.898, 1.0], [0.2, 0.9, 0.3], [0.5, 0.5, 0.5]] {
            let (h, s, v) = hsv(c);
            let back = from_hsv(h, s, v);
            for i in 0..3 {
                assert!((back[i] - c[i]).abs() < 1e-4, "{c:?} → {back:?}");
            }
        }
        assert!((hsv(DEFAULT_ORB_SRGB).0 - 8.4).abs() < 1.0, "#FF3B1F is a red-orange");
        assert_eq!(hue_distance(350.0, 10.0), 20.0);
    }

    #[test]
    fn every_theme_resolves_and_unknown_falls_back_to_the_orb() {
        for name in THEMES {
            let (theme, known) = Theme::resolve(name, DEFAULT_ORB_SRGB);
            assert!(known);
            assert_eq!(theme.name, name);
        }
        let (theme, known) = Theme::resolve("vaporwave", DEFAULT_ORB_SRGB);
        assert!(!known);
        assert!(theme.is_orb());
        assert!(Theme::resolve(" GOLD ", DEFAULT_ORB_SRGB).1);
    }

    #[test]
    fn the_orb_theme_follows_the_orb_colour() {
        let red = Theme::from_orb(DEFAULT_ORB_SRGB);
        let idle = red.accent(AssistantMode::Idle).0;
        assert!(idle[0] > 0.9 && idle[1] < 0.1, "idle accent is the orb's red-orange: {idle:?}");
        let cyan = Theme::from_orb([0.0, 0.898, 1.0]);
        let c = cyan.accent(AssistantMode::Idle).0;
        assert!(c[2] > 0.9 && c[0] < 0.05, "{c:?}");
        let green = Theme::from_orb([0.2, 1.0, 0.3]);
        assert!(distance(green.good, green.accent(AssistantMode::Idle).0) > 0.3, "success stays distinct from a green accent");
    }

    #[test]
    fn alerts_never_look_like_the_accent() {
        let mut themes: Vec<Theme> = ["ion", "crimson", "gold", "mono"].iter().map(|n| Theme::resolve(n, DEFAULT_ORB_SRGB).0).collect();
        for orb in
            [DEFAULT_ORB_SRGB, [1.0, 0.0, 0.0], [0.9, 0.1, 0.4], [0.0, 0.898, 1.0], [0.2, 1.0, 0.3], [1.0, 0.8, 0.2], [0.8, 0.8, 0.8]]
        {
            themes.push(Theme::from_orb(orb));
        }
        for theme in themes {
            let alert = theme.alert();
            let idle = theme.accent(AssistantMode::Idle).0;
            assert!(distance(alert, idle) > 0.45, "{}: alert {alert:?} vs accent {idle:?}", theme.name);
            assert_eq!(theme.bad, alert, "{}: failures use the alert colour", theme.name);
        }
        // a red orb turns hard stops white-hot yellow; other orbs keep crimson
        let red = Theme::from_orb(DEFAULT_ORB_SRGB).alert();
        assert!(red[0] > 0.9 && red[1] > 0.8, "{red:?}");
        let cyan = Theme::from_orb([0.0, 0.898, 1.0]).alert();
        assert!(cyan[0] > 0.9 && cyan[1] < 0.1, "{cyan:?}");
    }

    #[test]
    fn blending_weights_is_normalised() {
        let theme = Theme::ion();
        let mut w = [0.0; 6];
        w[AssistantMode::Executing.code() as usize] = 2.0;
        assert_eq!(theme.blend(&w), theme.accent(AssistantMode::Executing));
        w[AssistantMode::Idle.code() as usize] = 2.0;
        let (mixed, _) = theme.blend(&w);
        let expect = mix(theme.accent(AssistantMode::Idle).0, theme.accent(AssistantMode::Executing).0, 0.5);
        for c in 0..3 {
            assert!((mixed[c] - expect[c]).abs() < 1e-5);
        }
        assert_eq!(theme.blend(&[0.0; 6]), theme.modes[0]);
    }
}
