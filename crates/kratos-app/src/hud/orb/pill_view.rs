//! Composes, sizes and paints the live pill beside the desktop orb: a near
//! black glass capsule with a hairline rim and a soft shadow, so it reads on a
//! light desktop as well as on a dark one. Painted on the CPU into the
//! content texture and only when it changes.

use super::paint::{Canvas, Painter};
use super::pill::{PillInfo, PillState};
use super::render::srgb_to_linear;

/// Logical px.
pub const TITLE_PX: f32 = 13.0;
const LINE_PX: f32 = 11.5;
const LINE_STEP: f32 = 15.0;
const PAD_X: f32 = 13.0;
const DOT: f32 = 7.0;
const GAP: f32 = 8.0;
const EYE_W: f32 = 14.0;
/// Widest text column.
const MAX_TEXT: f32 = 264.0;
const MAX_LINES: usize = 3;
/// How the label of a pending approval starts.
pub const HOLD: &str = "Hold: ";
/// Room the shadow needs around the capsule.
pub const SHADOW: f32 = 14.0;

/// What the pill shows right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capsule {
    pub title: String,
    /// The smaller second line (an approval's summary, a transcript, a reply).
    pub detail: Option<String>,
    pub state: PillState,
    pub looking: bool,
}

impl Capsule {
    /// The capsule for the HUD's `pill`, the current caption (live transcript,
    /// reply summary or "Hold: …" label) and whether the pointer is on the
    /// orb. `None` hides the pill.
    pub fn compose(pill: &PillInfo, caption: Option<&str>, hovered: bool) -> Option<Self> {
        let caption = caption.map(str::trim).filter(|c| !c.is_empty());
        let (title, detail, state) = match pill.text() {
            Some(title) => {
                let detail = match pill.state {
                    PillState::NeedsYou => pill.detail().or(caption),
                    PillState::Listening | PillState::Speaking | PillState::Done | PillState::Idle => caption,
                    _ => None,
                };
                (title, detail.map(str::to_string), pill.state)
            }
            None => match caption {
                // more than a title holds: a headline and the whole text below it
                Some(c) if c.chars().count() > super::panel::CAPTION_CHARS + HOLD.len() => match c.strip_prefix(HOLD) {
                    Some(what) => ("Hold to approve".to_string(), Some(what.to_string()), pill.state),
                    None => ("KRATOS".to_string(), Some(c.to_string()), pill.state),
                },
                Some(c) => (c.to_string(), None, pill.state),
                None if hovered => ("Ready".to_string(), None, pill.state),
                None => return None,
            },
        };
        Some(Self { title, detail, state, looking: pill.looking })
    }
}

/// A capsule measured for a scale: its size and the text as it will be set.
#[derive(Clone, Debug, PartialEq)]
pub struct Set {
    pub size: [f32; 2],
    title: String,
    lines: Vec<String>,
    state: PillState,
    looking: bool,
}

/// `text` cut with an ellipsis so that it is at most `max` px wide.
fn fit(painter: &Painter, text: &str, px: f32, max: f32) -> String {
    if painter.body_width(text, px) <= max {
        return text.to_string();
    }
    let mut cut: String = text.to_string();
    while cut.pop().is_some() {
        let candidate = format!("{}…", cut.trim_end());
        if painter.body_width(&candidate, px) <= max {
            return candidate;
        }
    }
    "…".to_string()
}

/// Greedy word wrap into at most [`MAX_LINES`] lines; the rest is elided.
fn wrap(painter: &Painter, text: &str, px: f32, max: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut words = text.split_whitespace().peekable();
    while let Some(word) = words.next() {
        let mut line = word.to_string();
        while let Some(next) = words.peek() {
            let longer = format!("{line} {next}");
            if painter.body_width(&longer, px) > max {
                break;
            }
            line = longer;
            words.next();
        }
        if lines.len() + 1 == MAX_LINES && words.peek().is_some() {
            let rest: Vec<&str> = words.collect();
            lines.push(fit(painter, &format!("{line} {}", rest.join(" ")), px, max));
            break;
        }
        lines.push(fit(painter, &line, px, max));
    }
    lines
}

/// Measures `capsule` at `s` physical px per logical px.
pub fn set(painter: &Painter, capsule: &Capsule, s: f32) -> Set {
    let max = MAX_TEXT * s;
    let title = fit(painter, &capsule.title, TITLE_PX * s, max);
    let lines = capsule.detail.as_deref().map_or_else(Vec::new, |d| wrap(painter, d, LINE_PX * s, max));
    let text = lines.iter().map(|l| painter.body_width(l, LINE_PX * s)).fold(painter.body_width(&title, TITLE_PX * s), f32::max);
    let eye = if capsule.looking { (EYE_W + GAP) * s } else { 0.0 };
    let width = PAD_X * s + DOT * s + GAP * s + text + eye + PAD_X * s;
    let height = if lines.is_empty() { 30.0 * s } else { (30.0 + LINE_STEP * lines.len() as f32 + 3.0) * s };
    Set { size: [width.ceil(), height.round()], title, lines, state: capsule.state, looking: capsule.looking }
}

fn lin(c: [f32; 3]) -> [f32; 3] {
    c.map(srgb_to_linear)
}

/// Signed distance to a rounded box.
fn rounded(x: f32, y: f32, rect: [f32; 4], radius: f32) -> f32 {
    let half = [(rect[2] - rect[0]) * 0.5, (rect[3] - rect[1]) * 0.5];
    let q = [(x - rect[0] - half[0]).abs() - half[0] + radius, (y - rect[1] - half[1]).abs() - half[1] + radius];
    let out = (q[0].max(0.0).powi(2) + q[1].max(0.0).powi(2)).sqrt();
    out + q[0].max(q[1]).min(0.0) - radius
}

/// The state's colour; `accent` (sRGB) is the orb's own.
fn tone(state: PillState, accent: [f32; 3]) -> [f32; 3] {
    let bright = accent.map(|c| c * 0.7 + 0.3);
    lin(match state {
        PillState::NeedsYou => [1.0, 0.70, 0.25],
        PillState::Stopped => [1.0, 0.27, 0.23],
        PillState::Done => [0.19, 0.82, 0.35],
        PillState::Paused | PillState::Offline | PillState::Locked => [0.56, 0.58, 0.62],
        _ => bright,
    })
}

/// Paints `set` into `canvas` with its top left corner at `rect[0..2]`.
pub fn paint(painter: &Painter, canvas: &mut Canvas, set: &Set, rect: [f32; 4], s: f32, accent: [f32; 3]) {
    let radius = (15.0 * s).min((rect[3] - rect[1]) * 0.5);
    let color = tone(set.state, accent);
    let white = [1.0, 1.0, 1.0];
    let margin = SHADOW * s;
    let around = [rect[0] - margin, rect[1] - margin, rect[2] + margin, rect[3] + margin];
    // shadow, offset down; only outside the capsule
    let (x0, y0) = (around[0].floor().max(0.0) as i32, around[1].floor().max(0.0) as i32);
    let (x1, y1) = ((around[2].ceil() as i32).min(canvas.width as i32), (around[3].ceil() as i32).min(canvas.height as i32));
    let dropped = [rect[0], rect[1] + 3.0 * s, rect[2], rect[3] + 3.0 * s];
    for y in y0..y1 {
        for x in x0..x1 {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = rounded(px, py, dropped, radius).max(0.0) / (margin - 3.0 * s).max(1.0);
            let a = 0.34 * (1.0 - d.min(1.0)).powi(2);
            let inside = (0.5 - rounded(px, py, rect, radius)).clamp(0.0, 1.0);
            canvas.blend(x, y, [0.0; 3], a * (1.0 - inside));
        }
    }
    // the glass, then a hairline rim that is brighter along the top
    let glass = lin([0.075, 0.078, 0.095]);
    canvas.fill_sdf(around, glass, 0.93, |x, y| rounded(x, y, rect, radius));
    let edge = match set.state {
        PillState::NeedsYou | PillState::Stopped => (color, 0.75),
        _ => (white, 0.10),
    };
    canvas.fill_sdf(around, edge.0, edge.1, |x, y| (rounded(x, y, rect, radius) + 0.5 * s).abs() - 0.5 * s);
    canvas.fill_sdf([around[0], around[1], around[2], rect[1] + radius * 0.6], white, 0.12, |x, y| {
        (rounded(x, y, rect, radius) + 0.5 * s).abs() - 0.5 * s
    });
    // state dot, level with the title
    let title_mid = rect[1] + 15.0 * s;
    let dot = [rect[0] + (PAD_X + DOT * 0.5) * s, title_mid];
    let circle = |x: f32, y: f32, r: f32| ((x - dot[0]).powi(2) + (y - dot[1]).powi(2)).sqrt() - r;
    canvas.fill_sdf(around, color, 0.22, |x, y| circle(x, y, DOT * 0.5 * s + 2.5 * s));
    canvas.fill_sdf(around, color, 1.0, |x, y| circle(x, y, DOT * 0.5 * s));
    let left = rect[0] + (PAD_X + DOT + GAP) * s;
    painter.body_text(canvas, &set.title, TITLE_PX * s, left.round(), (title_mid + TITLE_PX * s * 0.36).round(), white, 0.97);
    for (i, line) in set.lines.iter().enumerate() {
        let base = title_mid + (LINE_STEP * (i as f32 + 1.0) + 2.0) * s + LINE_PX * s * 0.36;
        painter.body_text(canvas, line, LINE_PX * s, left.round(), base.round(), white, 0.66);
    }
    if set.looking {
        // an eye: a screen capture is in progress
        let c = [rect[2] - (PAD_X + EYE_W * 0.5) * s, title_mid];
        let half = EYE_W * 0.5 * s;
        let lid = 4.2 * s;
        let r = (half * half + lid * lid) / (2.0 * lid);
        let ink = lin([0.45, 0.82, 1.0]);
        canvas.fill_sdf(around, ink, 0.95, |x, y| {
            // the almond where two circles overlap
            let a = ((x - c[0]).powi(2) + (y - (c[1] - (r - lid))).powi(2)).sqrt() - r;
            let b = ((x - c[0]).powi(2) + (y - (c[1] + (r - lid))).powi(2)).sqrt() - r;
            (a.max(b) + 0.6 * s).abs() - 0.6 * s
        });
        canvas.fill_sdf(around, ink, 0.95, |x, y| ((x - c[0]).powi(2) + (y - c[1]).powi(2)).sqrt() - 1.9 * s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pill(state: PillState, step: Option<&str>) -> PillInfo {
        PillInfo { state, step: step.map(str::to_string), ..PillInfo::default() }
    }

    #[test]
    fn the_capsule_prefers_the_state_and_keeps_the_caption_below() {
        assert_eq!(Capsule::compose(&pill(PillState::Idle, None), None, false), None);
        assert_eq!(Capsule::compose(&pill(PillState::Idle, None), None, true).map(|c| c.title).as_deref(), Some("Ready"));
        let c = Capsule::compose(&pill(PillState::Speaking, None), Some("Chrome is open."), false).expect("shown");
        assert_eq!((c.title.as_str(), c.detail.as_deref()), ("Speaking", Some("Chrome is open.")));
        let c = Capsule::compose(&pill(PillState::NeedsYou, Some("Delete 3 files")), Some("Hold: delete…"), false).expect("shown");
        assert_eq!((c.title.as_str(), c.detail.as_deref()), ("Needs your OK", Some("Delete 3 files")));
        let c = Capsule::compose(&pill(PillState::Working, Some("Opening Chrome")), Some("open chrome"), false).expect("shown");
        assert_eq!((c.title.as_str(), c.detail), ("Working · Opening Chrome", None));
        let c = Capsule::compose(&pill(PillState::Idle, None), Some("Chrome is open."), false).expect("shown");
        assert_eq!((c.title.as_str(), c.detail), ("Chrome is open.", None));
        let long = "Delete the folder Reports 2019 to 2024 from the shared drive";
        let c = Capsule::compose(&pill(PillState::Idle, None), Some(&format!("{HOLD}{long}")), false).expect("shown");
        assert_eq!((c.title.as_str(), c.detail.as_deref()), ("Hold to approve", Some(long)));
        let c = Capsule::compose(&pill(PillState::Idle, None), Some(long), false).expect("shown");
        assert_eq!((c.title.as_str(), c.detail.as_deref()), ("KRATOS", Some(long)));
    }

    #[test]
    fn long_text_wraps_and_stays_bounded() {
        let painter = Painter::new();
        let capsule = Capsule {
            title: "Working · Moving every photo from the Downloads folder to the yearly album".into(),
            detail: Some("Move 86 photos from Downloads to Pictures and rename each one by the date it was taken".into()),
            state: PillState::NeedsYou,
            looking: true,
        };
        for s in [1.0f32, 1.5] {
            let set = set(&painter, &capsule, s);
            assert!(set.lines.len() <= MAX_LINES, "{:?}", set.lines);
            assert!(set.size[0] <= (MAX_TEXT + 2.0 * PAD_X + DOT + 2.0 * GAP + EYE_W + 1.0) * s, "{:?}", set.size);
            assert!(set.title.ends_with('…'));
        }
    }

    #[test]
    fn painting_covers_the_capsule_and_fades_into_the_shadow() {
        let painter = Painter::new();
        let capsule = Capsule { title: "Listening".into(), detail: None, state: PillState::Listening, looking: false };
        let set = set(&painter, &capsule, 1.0);
        let (w, h) = (set.size[0] + 2.0 * SHADOW, set.size[1] + 2.0 * SHADOW);
        let mut canvas = Canvas::new(w as u32, h as u32);
        let rect = [SHADOW, SHADOW, SHADOW + set.size[0], SHADOW + set.size[1]];
        paint(&painter, &mut canvas, &set, rect, 1.0, [0.9, 0.2, 0.2]);
        assert!(canvas.alpha_at(w as u32 / 2, h as u32 / 2) > 0.9);
        assert!(canvas.alpha_at(0, 0) < 0.02);
    }
}
