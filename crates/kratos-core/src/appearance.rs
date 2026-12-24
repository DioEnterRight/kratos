//! "Make the text yellow", "bigger captions", "darker background": how the
//! HUD's captions and density change by voice or by typing.
//!
//! The grammar is deliberately narrow: the whole utterance must be about the
//! HUD's own text, so "make the background of this slide darker" stays a task.

use serde::{Deserialize, Serialize};

/// Caption colours that stay readable on the HUD's dark backdrop.
pub const COLORS: &[(&str, [u8; 3])] = &[
    ("white", [244, 246, 252]),
    ("yellow", [255, 226, 110]),
    ("green", [150, 240, 175]),
    ("blue", [160, 205, 255]),
    ("cyan", [140, 235, 240]),
    ("pink", [255, 180, 215]),
    ("orange", [255, 190, 130]),
];

/// Largest caption size step (steps are 15 % each).
pub const MAX_SIZE_STEP: i8 = 4;
pub const MIN_SIZE_STEP: i8 = -1;
/// Darkest backdrop step.
pub const MAX_BACKDROP_STEP: i8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum Change {
    /// Index into [`COLORS`].
    Color(u8),
    /// Steps bigger (positive) or smaller.
    Size(i8),
    /// Steps darker (positive) or lighter.
    Backdrop(i8),
    /// Show every instrument (`true`) or the calm view.
    FullDetail(bool),
    Reset,
}

/// The owner's caption and density choices.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// Index into [`COLORS`]; `None` = the default text colour.
    pub color: Option<u8>,
    pub size_step: i8,
    pub backdrop_step: i8,
    /// `None` = follow `[hud] density`.
    pub full_detail: Option<bool>,
}

impl Appearance {
    pub fn apply(&mut self, change: Change) {
        match change {
            Change::Color(i) => self.color = (usize::from(i) < COLORS.len()).then_some(i),
            Change::Size(d) => self.size_step = self.size_step.saturating_add(d).clamp(MIN_SIZE_STEP, MAX_SIZE_STEP),
            Change::Backdrop(d) => self.backdrop_step = self.backdrop_step.saturating_add(d).clamp(0, MAX_BACKDROP_STEP),
            Change::FullDetail(on) => self.full_detail = Some(on),
            Change::Reset => *self = Self { full_detail: self.full_detail, ..Self::default() },
        }
    }

    pub fn size_scale(&self) -> f32 {
        1.0 + 0.15 * f32::from(self.size_step.clamp(MIN_SIZE_STEP, MAX_SIZE_STEP))
    }
}

/// Words that add nothing to the request.
const FILLER: &[&str] = &[
    "please", "kratos", "can", "could", "would", "you", "hey", "ok", "okay", "the", "your", "my", "a", "bit", "little", "more", "make",
    "set", "turn", "change", "to", "of", "me", "now", "colour", "color",
];
const TEXT_WORDS: &[&str] = &["text", "captions", "caption", "subtitles", "subtitle", "words", "font", "writing", "letters"];

/// The appearance change `text` asks for, when the whole utterance is one.
pub fn parse(text: &str) -> Option<Change> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && !FILLER.contains(w)).collect();
    let is_text = |w: &str| TEXT_WORDS.contains(&w);
    let size = |w: &str| match w {
        "bigger" | "larger" | "big" | "large" => Some(Change::Size(1)),
        "smaller" | "small" => Some(Change::Size(-1)),
        _ => None,
    };
    let color = |w: &str| COLORS.iter().position(|(name, _)| *name == w).map(|i| Change::Color(i as u8));
    let shade = |w: &str| match w {
        "darker" | "dark" => Some(Change::Backdrop(1)),
        "lighter" | "light" => Some(Change::Backdrop(-1)),
        _ => None,
    };
    match words.as_slice() {
        ["reset", b] if is_text(b) => Some(Change::Reset),
        [a, b] if is_text(a) => size(b).or_else(|| color(b)),
        [a, b] if is_text(b) => size(a).or_else(|| color(a)),
        [a, b] if *a == "background" => shade(b),
        [a, b] if *b == "background" => shade(a),
        [a, b, "background"] if is_text(b) => shade(a),
        [a, "background", b] if is_text(a) => shade(b),
        [a, "background", "behind", b] if is_text(b) => shade(a),
        ["calm", "view" | "mode"] | ["less", "detail"] | ["hide", "instruments"] | ["calm"] => Some(Change::FullDetail(false)),
        ["show", "full", "detail"] | ["full", "detail" | "view" | "mode"] | ["show", "all", "instruments"] | ["show", "instruments"] => {
            Some(Change::FullDetail(true))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spoken_forms_are_understood() {
        assert_eq!(parse("make the text yellow"), Some(Change::Color(1)));
        assert_eq!(parse("Kratos, make your captions bigger please."), Some(Change::Size(1)));
        assert_eq!(parse("smaller text"), Some(Change::Size(-1)));
        assert_eq!(parse("make the background darker"), Some(Change::Backdrop(1)));
        assert_eq!(parse("darker background behind the text"), Some(Change::Backdrop(1)));
        assert_eq!(parse("make the text background a bit lighter"), Some(Change::Backdrop(-1)));
        assert_eq!(parse("reset the captions"), Some(Change::Reset));
        assert_eq!(parse("show full detail"), Some(Change::FullDetail(true)));
        assert_eq!(parse("calm mode"), Some(Change::FullDetail(false)));
    }

    #[test]
    fn ordinary_requests_are_not_hijacked() {
        for text in [
            "make the background of this slide darker",
            "make the text in my document bigger",
            "open the yellow text file",
            "what colour is the background",
            "turn the lights yellow",
            "send a text to Sam",
            "",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn changes_stay_within_bounds_and_reset_keeps_the_density() {
        let mut a = Appearance::default();
        for _ in 0..20 {
            a.apply(Change::Size(1));
            a.apply(Change::Backdrop(1));
        }
        assert_eq!((a.size_step, a.backdrop_step), (MAX_SIZE_STEP, MAX_BACKDROP_STEP));
        a.apply(Change::Color(200));
        assert_eq!(a.color, None);
        a.apply(Change::FullDetail(true));
        a.apply(Change::Reset);
        assert_eq!(a, Appearance { full_detail: Some(true), ..Appearance::default() });
    }
}
