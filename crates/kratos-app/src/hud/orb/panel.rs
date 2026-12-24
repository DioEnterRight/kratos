//! The orb's holographic radial menu: pure geometry, hit testing, the bloom
//! choreography and the caption under the orb (no GPU, unit tested).
//!
//! Clicking the orb grows its window into a square-ish box around it (the orb
//! never moves on screen); the orb contracts, an energy sweep runs along a fan
//! facing the middle of the screen and six Liquid-Glass arc petals unfold on
//! two concentric rings with staggered spring timing — Listen / Open HUD /
//! Settings inside, Colour / Hide / Quit outside — over tick marks and
//! telemetry hairlines, with the mode and the clock as curved text along the
//! inner ring. Colour opens a third, outer arc of swatches; Quit fills a ring
//! while it is held. Closing plays the timeline backwards.

use super::OrbInput;

/// Preset swatch colours (sRGB): cyan, red, green, gold, violet, white.
pub const PRESETS: [[f32; 3]; 6] = [
    [0.0, 0.898, 1.0],   // #00E5FF cyan
    [1.0, 0.231, 0.122], // #FF3B1F red-orange fire (the default orb colour)
    [0.204, 1.0, 0.478], // #34FF7A green
    [1.0, 0.761, 0.239], // #FFC23D gold
    [0.651, 0.42, 1.0],  // #A66BFF violet
    [0.957, 0.973, 1.0], // #F4F8FF white
];

/// Most swatches the colour arc (and its shader uniform) can hold.
pub const MAX_SWATCHES: usize = 7;

/// The presets plus the configured colour when it is not one of them.
pub fn swatches_for(config_color: [f32; 3]) -> Vec<[f32; 3]> {
    let mut list = PRESETS.to_vec();
    let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.03);
    if !list.iter().any(|p| near(*p, config_color)) {
        list.push(config_color);
    }
    list.truncate(MAX_SWATCHES);
    list
}

/// Ring geometry in logical px, measured outward from the orb's visible edge.
pub const TEXT_R: f32 = 9.0;
pub const RING1: [f32; 2] = [20.0, 56.0];
pub const RING2: [f32; 2] = [61.0, 93.0];
pub const SWATCH_R: f32 = 108.0;
pub const DOT_R: f32 = 8.0;
pub const DOT_STEP: f32 = 24.0;
/// Outer reach of the menu (glow included).
pub const REACH: f32 = 124.0;
/// Gap between neighbouring petals along the ring (logical px).
pub const PETAL_GAP: f32 = 5.0;
/// Distance kept from the work-area edges (logical px).
pub const SCREEN_MARGIN: f32 = 6.0;
/// The orb's visible edge as a multiple of its sphere radius (sparks included).
pub const ORB_EDGE: f32 = 1.12;
/// Opening / closing durations.
pub const OPEN_SECS: f32 = 0.62;
pub const CLOSE_SECS: f32 = 0.36;
/// Colour arc opening time.
pub const SWATCH_SECS: f32 = 0.34;
/// Hold time that confirms Quit.
pub const QUIT_HOLD_SECS: f32 = 0.6;
/// How far a hovered petal lifts away from the orb (logical px).
pub const HOVER_LIFT: f32 = 3.0;
/// Petals in the menu.
pub const PETALS: usize = 6;

/// Something clickable on the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelItem {
    Listen,
    OpenHud,
    Settings,
    Colour,
    Hide,
    Quit,
    Swatch(usize),
}

impl PanelItem {
    /// The six petals: inner ring first, in fan order.
    pub const PETALS: [PanelItem; PETALS] =
        [PanelItem::Listen, PanelItem::OpenHud, PanelItem::Settings, PanelItem::Colour, PanelItem::Hide, PanelItem::Quit];

    /// Id in the present shader: 0..5 petals, 6.. swatches.
    pub fn shader_id(self) -> f32 {
        match self {
            PanelItem::Swatch(i) => (PETALS + i) as f32,
            other => Self::PETALS.iter().position(|p| *p == other).unwrap_or(0) as f32,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PanelItem::Listen => "LISTEN",
            PanelItem::OpenHud => "HUD",
            PanelItem::Settings => "SETTINGS",
            PanelItem::Colour => "COLOUR",
            PanelItem::Hide => "HIDE",
            PanelItem::Quit => "HOLD · QUIT",
            PanelItem::Swatch(_) => "",
        }
    }
}

/// Mode word for the dominant mode weight.
pub fn mode_word(input: &OrbInput) -> &'static str {
    const WORDS: [&str; 6] = ["STANDBY", "LISTENING", "THINKING", "EXECUTING", "HALTED", "SPEAKING"];
    let w = super::render::mode_weights(input);
    let mut best = 0;
    for (i, v) in w.iter().enumerate() {
        if *v > w[best] + 1e-4 {
            best = i;
        }
    }
    WORDS[best]
}

/// Smallest signed angle `a - b` in (-π, π].
pub fn angle_diff(a: f32, b: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let d = (a - b).rem_euclid(tau);
    if d > std::f32::consts::PI {
        d - tau
    } else {
        d
    }
}

/// One arc petal (window px; angles in radians relative to the fan centre,
/// screen convention: +x right, +y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Petal {
    pub item: PanelItem,
    pub r0: f32,
    pub r1: f32,
    pub a0: f32,
    pub a1: f32,
}

impl Petal {
    pub fn mid_angle(&self) -> f32 {
        (self.a0 + self.a1) * 0.5
    }

    pub fn mid_radius(&self) -> f32 {
        (self.r0 + self.r1) * 0.5
    }
}

/// Where everything sits while the menu is open (window-local physical px
/// unless noted).
#[derive(Clone, Debug, PartialEq)]
pub struct PanelLayout {
    /// The expanded window, screen px `[left, top, right, bottom]`.
    pub window: [i32; 4],
    /// The collapsed window's screen origin (restored on close).
    pub collapsed_origin: [i32; 2],
    /// Collapsed window side (px).
    pub side: u32,
    /// Orb centre.
    pub orb: [f32; 2],
    /// Orb sphere radius.
    pub orb_radius: f32,
    /// Fan centre angle (rad, absolute, screen convention) and half span.
    pub fan: f32,
    pub half_span: f32,
    /// Radius of the curved status text's baseline band centre.
    pub text_r: f32,
    /// Outer reach of the menu (px).
    pub reach: f32,
    pub petals: [Petal; PETALS],
    /// Swatch dots: centre x, y, radius.
    pub dots: Vec<[f32; 3]>,
    /// Physical px per logical px.
    pub scale: f32,
}

fn sector_points(c: [f32; 2], r: f32, fan: f32, half: f32, step_deg: f32) -> Vec<[f32; 2]> {
    let steps = ((2.0 * half).to_degrees() / step_deg).ceil().max(1.0) as usize;
    (0..=steps)
        .map(|i| {
            let a = fan - half + 2.0 * half * i as f32 / steps as f32;
            [c[0] + r * a.cos(), c[1] + r * a.sin()]
        })
        .collect()
}

impl PanelLayout {
    /// Lays the menu out for an orb whose collapsed `side`×`side` window sits
    /// at `origin` (screen px) inside `work` (the monitor work area): the fan
    /// faces the middle of the work area and narrows / turns until it fits.
    pub fn compute(work: [i32; 4], origin: [i32; 2], side: u32, scale: f32, swatches: usize) -> Self {
        let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let sidef = side.max(1) as f32;
        let half = sidef * 0.5;
        let c = [origin[0] as f32 + half, origin[1] as f32 + half];
        let orb_radius = sidef * super::stage::ORB_FRACTION;
        let edge = orb_radius * ORB_EDGE;
        let reach = edge + REACH * s;
        let m = SCREEN_MARGIN * s;
        let (wl, wt, wr, wb) = (work[0] as f32 + m, work[1] as f32 + m, work[2] as f32 - m, work[3] as f32 - m);
        let wc = [(wl + wr) * 0.5, (wt + wb) * 0.5];
        let toward = if (wc[0] - c[0]).abs() + (wc[1] - c[1]).abs() < 1.0 {
            -std::f32::consts::FRAC_PI_2
        } else {
            (wc[1] - c[1]).atan2(wc[0] - c[0])
        };
        let fits = |fan: f32, half_span: f32| {
            sector_points(c, reach, fan, half_span, 4.0).iter().all(|p| p[0] >= wl && p[0] <= wr && p[1] >= wt && p[1] <= wb)
        };
        let mut choice = (toward, 52f32.to_radians());
        'search: for span_deg in [150.0f32, 136.0, 120.0, 104.0] {
            for off_deg in [0.0f32, 15.0, -15.0, 30.0, -30.0, 45.0, -45.0, 60.0, -60.0] {
                let fan = toward + off_deg.to_radians();
                let hs = (span_deg * 0.5).to_radians();
                if fits(fan, hs) {
                    choice = (fan, hs);
                    break 'search;
                }
            }
        }
        let (fan, half_span) = choice;
        // window: the collapsed square ∪ the fan out to its reach
        let mut l = c[0] - half;
        let mut t = c[1] - half;
        let mut r = c[0] + half;
        let mut b = c[1] + half;
        for p in sector_points(c, reach, fan, half_span, 3.0) {
            l = l.min(p[0]);
            t = t.min(p[1]);
            r = r.max(p[0]);
            b = b.max(p[1]);
        }
        let window = [l.floor() as i32, t.floor() as i32, r.ceil() as i32, b.ceil() as i32];
        let orb = [c[0] - window[0] as f32, c[1] - window[1] as f32];
        let ring = |rr: [f32; 2], first: usize| -> [Petal; 3] {
            let (r0, r1) = (edge + rr[0] * s, edge + rr[1] * s);
            let w = 2.0 * half_span / 3.0;
            let gap = PETAL_GAP * s / ((r0 + r1) * 0.5);
            std::array::from_fn(|i| {
                let a0 = -half_span + i as f32 * w + gap * 0.5;
                Petal { item: PanelItem::PETALS[first + i], r0, r1, a0, a1: a0 + w - gap }
            })
        };
        let inner = ring(RING1, 0);
        let outer = ring(RING2, 3);
        let petals = [inner[0], inner[1], inner[2], outer[0], outer[1], outer[2]];
        // the colour arc: dots centred on the Colour petal, kept inside the fan
        let n = swatches.min(MAX_SWATCHES);
        let rs = edge + SWATCH_R * s;
        let step = DOT_STEP * s / rs;
        let total = step * n.saturating_sub(1) as f32;
        let lim = (half_span - DOT_R * s / rs).max(total * 0.5);
        let start = (petals[3].mid_angle() - total * 0.5).clamp(-lim, lim - total);
        let dots = (0..n)
            .map(|i| {
                let a = fan + start + i as f32 * step;
                [orb[0] + rs * a.cos(), orb[1] + rs * a.sin(), DOT_R * s]
            })
            .collect();
        Self {
            window,
            collapsed_origin: origin,
            side,
            orb,
            orb_radius,
            fan,
            half_span,
            text_r: edge + TEXT_R * s,
            reach,
            petals,
            dots,
            scale: s,
        }
    }

    #[cfg(test)]
    pub fn window_size(&self) -> (u32, u32) {
        ((self.window[2] - self.window[0]).max(1) as u32, (self.window[3] - self.window[1]).max(1) as u32)
    }

    /// Polar coordinates of a window point around the orb: radius and the
    /// angle relative to the fan centre.
    pub fn polar(&self, pos: [f32; 2]) -> (f32, f32) {
        let v = [pos[0] - self.orb[0], pos[1] - self.orb[1]];
        ((v[0] * v[0] + v[1] * v[1]).sqrt(), angle_diff(v[1].atan2(v[0]), self.fan))
    }

    /// Absolute angle of a fan-relative one.
    pub fn absolute(&self, rel: f32) -> f32 {
        self.fan + rel
    }

    /// The clickable item at `pos` (window px); swatches only while the colour arc is out.
    pub fn hit(&self, pos: [f32; 2], colour_open: bool) -> Option<PanelItem> {
        let (r, a) = self.polar(pos);
        let slop = 2.0 * self.scale;
        if let Some(p) = self.petals.iter().find(|p| r >= p.r0 - slop && r <= p.r1 + slop && a >= p.a0 && a <= p.a1) {
            return Some(p.item);
        }
        if !colour_open {
            return None;
        }
        let slop = 4.0 * self.scale;
        self.dots.iter().position(|d| ((pos[0] - d[0]).powi(2) + (pos[1] - d[1]).powi(2)).sqrt() <= d[2] + slop).map(PanelItem::Swatch)
    }

    /// Inside the menu's fan (petals, the rings between them, the status band).
    pub fn in_menu(&self, pos: [f32; 2]) -> bool {
        let (r, a) = self.polar(pos);
        r <= self.reach && a.abs() <= self.half_span + 0.05
    }

    /// On the orb itself (its sphere plus a little slop).
    pub fn on_orb(&self, pos: [f32; 2]) -> bool {
        ((pos[0] - self.orb[0]).powi(2) + (pos[1] - self.orb[1]).powi(2)).sqrt() <= self.side as f32 * 0.5
    }

    fn orb_ellipse(&self) -> [i32; 4] {
        let half = self.side as f32 * 0.5;
        [
            (self.orb[0] - half).floor() as i32,
            (self.orb[1] - half).floor() as i32,
            (self.orb[0] + half).ceil() as i32,
            (self.orb[1] + half).ceil() as i32,
        ]
    }

    /// Window region on a compositing (alpha) surface: the orb's disc and the
    /// whole fan out to its reach (glow included).
    pub fn region(&self) -> WindowShape {
        let pad = 4f32.to_radians();
        let (w, h) = ((self.window[2] - self.window[0]) as f32, (self.window[3] - self.window[1]) as f32);
        let mut poly = vec![ipt(self.orb)];
        poly.extend(
            sector_points(self.orb, self.reach + 2.0, self.fan, self.half_span + pad, 4.0)
                .into_iter()
                .map(|p| ipt([p[0].clamp(0.0, w), p[1].clamp(0.0, h)])),
        );
        WindowShape { ellipses: vec![self.orb_ellipse()], round_rects: Vec::new(), polygons: vec![poly] }
    }

    /// Window region for one frame on a surface without alpha (the opaque
    /// fallback): the orb's disc plus every petal, dot and the status band
    /// exactly as far as they have unfolded — never a dark box around them.
    pub fn opaque_region(&self, shape: &MenuShape) -> WindowShape {
        let mut out = WindowShape { ellipses: vec![self.orb_ellipse()], round_rects: Vec::new(), polygons: Vec::new() };
        let rim = self.scale.max(1.0);
        for (i, (p, u)) in self.petals.iter().zip(shape.unfold).enumerate() {
            if u <= 0.02 {
                continue;
            }
            let (a0, a1, r0, r1) = petal_extent(p, u, shape.hover[i].clamp(0.0, 1.0) * HOVER_LIFT * self.scale);
            out.polygons.push(annulus_polygon(self.orb, r0 - rim, r1 + rim, self.fan + a0, self.fan + a1));
        }
        if shape.text > 0.02 {
            let band = 6.0 * self.scale;
            out.polygons.push(annulus_polygon(
                self.orb,
                self.text_r - band,
                self.text_r + band,
                self.fan - self.half_span * shape.text,
                self.fan + self.half_span * shape.text,
            ));
        }
        for (d, k) in self.dots.iter().zip(shape.dots) {
            if k > 0.02 {
                let r = d[2] * k.min(1.1) + rim;
                out.ellipses.push([
                    (d[0] - r).floor() as i32,
                    (d[1] - r).floor() as i32,
                    (d[0] + r).ceil() as i32,
                    (d[1] + r).ceil() as i32,
                ]);
            }
        }
        out
    }
}

fn ipt(p: [f32; 2]) -> [i32; 2] {
    [p[0].round() as i32, p[1].round() as i32]
}

/// Polygon of an annular sector (window px, absolute angles).
pub fn annulus_polygon(c: [f32; 2], r0: f32, r1: f32, a0: f32, a1: f32) -> Vec<[i32; 2]> {
    let half = (a1 - a0).abs() * 0.5;
    let mid = (a0 + a1) * 0.5;
    let mut pts: Vec<[i32; 2]> = sector_points(c, r1, mid, half, 3.0).into_iter().map(ipt).collect();
    let mut inner: Vec<[i32; 2]> = sector_points(c, r0.max(0.0), mid, half, 3.0).into_iter().map(ipt).collect();
    inner.reverse();
    pts.extend(inner);
    pts
}

/// The petal as drawn at unfold `u` (0..≈1.06): it opens from its centre line
/// outward in angle and grows outward from its inner radius; `lift` px pushes
/// it away from the orb (hover).
pub fn petal_extent(p: &Petal, u: f32, lift: f32) -> (f32, f32, f32, f32) {
    let u = if u.is_finite() { u.clamp(0.0, 1.2) } else { 0.0 };
    let mid = p.mid_angle();
    let half = (p.a1 - p.a0) * 0.5 * u.min(1.04);
    let r0 = p.r0 + lift;
    let r1 = p.r0 + (p.r1 - p.r0) * u + lift;
    (mid - half, mid + half, r0, r1)
}

/// A window region: ellipses ∪ rounded rects (with corner diameter) ∪
/// polygons — all in window px.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowShape {
    pub ellipses: Vec<[i32; 4]>,
    pub round_rects: Vec<([i32; 4], i32)>,
    pub polygons: Vec<Vec<[i32; 2]>>,
}

impl WindowShape {
    /// The collapsed orb: the ellipse inscribed in its window.
    pub fn orb(width: u32, height: u32) -> Self {
        Self { ellipses: vec![[0, 0, width as i32, height as i32]], ..Self::default() }
    }
}

/// Open / close progress of the menu.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PanelAnim {
    /// Timeline position 0 (inside the orb) .. 1 (fully open).
    pub progress: f32,
    /// Heading for open.
    pub open: bool,
}

impl PanelAnim {
    pub fn advance(&mut self, dt: f32) {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        self.progress = if self.open { self.progress + dt / OPEN_SECS } else { self.progress - dt / CLOSE_SECS }.clamp(0.0, 1.0);
    }

    /// Nothing of the menu is left (the window can shrink back).
    pub fn is_closed(&self) -> bool {
        !self.open && self.progress <= 0.0
    }

    /// Fully open and settled.
    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.open && self.progress >= 1.0
    }

    #[cfg(test)]
    pub fn animating(&self) -> bool {
        !(self.is_closed() || self.is_open())
    }
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Damped spring step response on 0..1 (≈ 7 % overshoot, settles at 1).
pub fn spring(t: f32) -> f32 {
    if !t.is_finite() || t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let v = 1.0 - (-9.0 * t).exp() * (10.5 * t).cos();
    // land exactly on 1 at t = 1
    v + (-9.0f32).exp() * 10.5f32.cos() * t
}

/// The menu as it looks on one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MenuShape {
    /// Unfold of each petal (0..≈1.07, spring).
    pub unfold: [f32; PETALS],
    /// Hover lift of each petal (0..1), filled in by the overlay.
    pub hover: [f32; PETALS],
    /// Energy sweep head along the fan (0..1) and its intensity.
    pub sweep: f32,
    pub sweep_gain: f32,
    /// Tick marks / hairlines reveal.
    pub ticks: f32,
    /// Curved status text reveal.
    pub text: f32,
    /// Reveal of each colour dot (0..≈1.07).
    pub dots: [f32; MAX_SWATCHES],
}

impl MenuShape {
    /// The menu at timeline position `p` with the colour arc at `colour`
    /// (both 0..1).
    pub fn at(p: f32, colour: f32) -> Self {
        let p = if p.is_finite() { p.clamp(0.0, 1.0) } else { 0.0 };
        let colour = if colour.is_finite() { colour.clamp(0.0, 1.0) } else { 0.0 };
        let mut unfold = [0.0; PETALS];
        for (i, u) in unfold.iter_mut().enumerate() {
            // inner ring first, then the outer ring, each petal a beat later
            let delay = if i < 3 { 0.1 + 0.07 * i as f32 } else { 0.3 + 0.07 * (i - 3) as f32 };
            *u = spring((p - delay) / 0.55);
        }
        let sweep = smoothstep(0.04, 0.55, p);
        let mut dots = [0.0; MAX_SWATCHES];
        for (j, d) in dots.iter_mut().enumerate() {
            *d = spring((colour * p - 0.05 * j as f32) / 0.6);
        }
        Self {
            unfold,
            hover: [0.0; PETALS],
            sweep,
            sweep_gain: (std::f32::consts::PI * sweep).sin() * smoothstep(0.0, 0.08, p),
            ticks: smoothstep(0.12, 0.6, p),
            text: smoothstep(0.5, 0.85, p),
            dots,
        }
    }
}

/// How far window-local coordinates move when a window goes from screen
/// origin `from` to `to`: add the result to a position measured in the old window.
pub fn window_shift(from: [i32; 2], to: [i32; 2]) -> [f32; 2] {
    [(from[0] - to[0]) as f32, (from[1] - to[1]) as f32]
}

// ----- the caption under the orb ---------------------------------------------

/// Caption limits.
pub const CAPTION_WORDS: usize = 6;
pub const CAPTION_CHARS: usize = 34;
/// How long a caption stays, and its fades.
pub const CAPTION_SECS: f32 = 6.0;

const FILLERS: [&str; 24] = [
    "i'd be happy to",
    "i would be happy to",
    "i'd be glad to",
    "happy to help",
    "of course",
    "no problem",
    "got it",
    "sure thing",
    "certainly",
    "absolutely",
    "alright",
    "all right",
    "sure",
    "okay",
    "ok",
    "great",
    "well",
    "so",
    "yes",
    "yeah",
    "right",
    "hmm",
    "good question",
    "let me see",
];

fn strip_filler(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '!' | '-' | '—' | ':' | ';'));
        let lower = trimmed.to_lowercase();
        let hit = FILLERS
            .iter()
            .find(|f| lower.starts_with(**f) && lower[f.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '\''));
        match hit {
            Some(f) if trimmed.len() > f.len() => s = &trimmed[f.len()..],
            Some(_) => return "",
            None => return trimmed,
        }
    }
}

/// Cuts `words` to the caption limits, with an ellipsis when anything was dropped.
fn fit_words(words: &[&str], truncated: bool) -> String {
    let mut out = String::new();
    let mut cut = truncated || words.len() > CAPTION_WORDS;
    for w in words.iter().take(CAPTION_WORDS) {
        let next = if out.is_empty() { (*w).to_string() } else { format!("{out} {w}") };
        if next.chars().count() > CAPTION_CHARS - 1 {
            if out.is_empty() {
                out = w.chars().take(CAPTION_CHARS - 1).collect();
            }
            cut = true;
            break;
        }
        out = next;
    }
    let out = out.trim_end_matches([',', ';', ':', '-', '—']).to_string();
    if cut {
        format!("{out}…")
    } else {
        out
    }
}

/// A "caveman" one-liner of a KRATOS reply: its first clause, filler
/// ("Sure,", "Of course", "I'd be happy to"…) stripped, at most
/// [`CAPTION_WORDS`] words / [`CAPTION_CHARS`] characters with an ellipsis.
pub fn caveman_summary(reply: &str) -> String {
    let text = strip_filler(reply.trim());
    let end = text.char_indices().find(|(i, c)| {
        matches!(c, '.' | '!' | '?' | ';' | '\n' | '—')
            // "3.5" or "e.g." stay whole
            && !(*c == '.' && text[i + 1..].chars().next().is_some_and(|n| n.is_alphanumeric()))
    });
    let clause = match end {
        Some((i, _)) => &text[..i],
        None => text,
    };
    let mut clause = clause.trim();
    let mut cut = false;
    if clause.split_whitespace().count() > CAPTION_WORDS {
        if let Some(i) = clause.find(", ") {
            if clause[..i].split_whitespace().count() >= 2 {
                clause = &clause[..i];
                cut = true;
            }
        }
    }
    let clause = strip_filler(clause);
    let words: Vec<&str> = clause.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }
    fit_words(&words, cut)
}

/// How long a question stays under the orb: KRATOS waits for the answer.
pub const QUESTION_SECS: f32 = 60.0;

/// What the pill under the orb says, and for how many seconds. The owner's own words come
/// first, then a notice nobody has read yet (it stays), then the last reply. A notice and a
/// question are shown whole: six words of either would mislead.
pub fn caption_for(info: &super::OrbPanelInfo, listening: bool) -> Option<(String, f32)> {
    let said = |text: &Option<String>| text.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
    let heard = info.user.as_deref().filter(|_| listening).map(live_tail).filter(|t| !t.is_empty());
    if let Some(heard) = heard {
        return Some((heard, CAPTION_SECS));
    }
    if let Some(notice) = said(&info.notice) {
        return Some((notice, f32::INFINITY));
    }
    let reply = said(&info.caption)?;
    if reply.ends_with('?') {
        return Some((reply, QUESTION_SECS));
    }
    let short = caveman_summary(&reply);
    (!short.is_empty()).then_some((short, CAPTION_SECS))
}

/// The tail of what the user is saying (live partial): the last words,
/// with a leading ellipsis when cut.
pub fn live_tail(partial: &str) -> String {
    let words: Vec<&str> = partial.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }
    let mut out: Vec<&str> = Vec::new();
    let mut chars = 0;
    for w in words.iter().rev() {
        let add = w.chars().count() + usize::from(!out.is_empty());
        if out.len() == CAPTION_WORDS || chars + add > CAPTION_CHARS - 1 {
            break;
        }
        chars += add;
        out.push(w);
    }
    if out.is_empty() {
        let w = words[words.len() - 1];
        let n = w.chars().count();
        return format!("…{}", w.chars().skip(n.saturating_sub(CAPTION_CHARS - 1)).collect::<String>());
    }
    out.reverse();
    let body = out.join(" ");
    if out.len() < words.len() {
        format!("…{body}")
    } else {
        body
    }
}

/// The collapsed window while the pill shows beside the orb.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionGeom {
    /// The window, screen px.
    pub window: [i32; 4],
    /// The orb's collapsed square origin (screen px).
    pub square: [i32; 2],
    /// Orb centre and the pill `[x0, y0, x1, y1]`, window px.
    pub orb: [f32; 2],
    pub pill: [f32; 4],
}

/// How close (logical px) the pill may come to the control being used.
const AVOID_GAP: f32 = 48.0;

/// Distance between two rectangles; 0 when they overlap.
fn rect_gap(a: [f32; 4], b: [f32; 4]) -> f32 {
    let dx = (b[0] - a[2]).max(a[0] - b[2]).max(0.0);
    let dy = (b[1] - a[3]).max(a[1] - b[3]).max(0.0);
    dx.hypot(dy)
}

impl CaptionGeom {
    /// Places a `size` px pill centred under the orb, else over it, else to
    /// its left or right: the first of those that stays inside `work` and
    /// clear of `avoid` (screen px), or the one farthest from it.
    pub fn place(work: [i32; 4], square: [i32; 2], side: u32, scale: f32, size: [f32; 2], avoid: Option<[i32; 4]>) -> Self {
        let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let sidef = side.max(1) as f32;
        let c = [square[0] as f32 + sidef * 0.5, square[1] as f32 + sidef * 0.5];
        let [l, t, r, b] = work.map(|v| v as f32);
        let edge = 4.0 * s;
        let w = size[0].max(1.0).min(r - l - 2.0 * edge);
        let h = size[1].max(1.0);
        let (gap_y, gap_x) = (sidef * 0.40, sidef * 0.44);
        let keep = |x: f32, lo: f32, hi: f32| if hi < lo { lo } else { x.clamp(lo, hi) };
        let across = keep(c[0] - w * 0.5, l + edge, r - edge - w).round();
        let level = keep(c[1] - h * 0.5, t + edge, b - edge - h).round();
        let spots = [
            [across, (c[1] + gap_y).round()],
            [across, (c[1] - gap_y - h).round()],
            [(c[0] - gap_x - w).round(), level],
            [(c[0] + gap_x).round(), level],
        ]
        .map(|[x, y]| [x, y, x + w, y + h]);
        let fits = |p: &[f32; 4]| p[0] >= l + edge - 0.5 && p[2] <= r - edge + 0.5 && p[1] >= t && p[3] <= b - 2.0 * s;
        let clear = |p: &[f32; 4]| avoid.map_or(f32::MAX, |a| rect_gap(*p, a.map(|v| v as f32)));
        let pill = spots
            .iter()
            .find(|p| fits(p) && clear(p) >= AVOID_GAP * s)
            .or_else(|| spots.iter().filter(|p| fits(p)).max_by(|a, b| clear(a).total_cmp(&clear(b))))
            .copied()
            .unwrap_or(spots[0]);
        let m = super::pill_view::SHADOW * s;
        let wl = (square[0] as f32).min(pill[0] - m).floor() as i32;
        let wt = (square[1] as f32).min(pill[1] - m).floor() as i32;
        let wr = (square[0] as f32 + sidef).max(pill[2] + m).ceil() as i32;
        let wb = (square[1] as f32 + sidef).max(pill[3] + m).ceil() as i32;
        let (ox, oy) = (wl as f32, wt as f32);
        Self {
            window: [wl, wt, wr, wb],
            square,
            orb: [c[0] - ox, c[1] - oy],
            pill: [pill[0] - ox, pill[1] - oy, pill[2] - ox, pill[3] - oy],
        }
    }

    /// Region: the orb's disc ∪ the pill, grown by `margin` px for its shadow.
    pub fn region(&self, side: u32, margin: i32) -> WindowShape {
        let half = side as f32 * 0.5;
        let e = [
            (self.orb[0] - half).floor() as i32,
            (self.orb[1] - half).floor() as i32,
            (self.orb[0] + half).ceil() as i32,
            (self.orb[1] + half).ceil() as i32,
        ];
        let p = [
            self.pill[0].floor() as i32 - margin,
            self.pill[1].floor() as i32 - margin,
            self.pill[2].ceil() as i32 + margin,
            self.pill[3].ceil() as i32 + margin,
        ];
        WindowShape { ellipses: vec![e], round_rects: vec![(p, (p[3] - p[1]).min((p[2] - p[0]) / 2))], polygons: Vec::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: [i32; 4] = [0, 0, 1920, 1032];

    fn corner(scale: f32) -> PanelLayout {
        let side = (120.0 * scale).round() as u32;
        let m = (24.0 * scale).round() as i32;
        PanelLayout::compute(WORK, [WORK[2] - m - side as i32, WORK[3] - m - side as i32], side, scale, 6)
    }

    #[test]
    fn swatches_add_the_configured_colour_once() {
        assert_eq!(swatches_for(PRESETS[0]).len(), 6);
        let custom = swatches_for([0.5, 0.1, 0.9]);
        assert_eq!(custom.len(), 7);
        assert_eq!(custom[6], [0.5, 0.1, 0.9]);
    }

    #[test]
    fn a_corner_orb_fans_toward_the_screen_and_fits_at_100_125_150_percent() {
        for scale in [1.0f32, 1.25, 1.5] {
            let l = corner(scale);
            // facing up-left, into the screen
            let fan = l.fan.to_degrees();
            assert!((-180.0..=-90.0).contains(&fan), "{scale}: fan {fan}");
            // the orb stays put on screen
            let side = (120.0 * scale).round();
            let m = (24.0 * scale).round();
            let screen_orb = [l.window[0] as f32 + l.orb[0], l.window[1] as f32 + l.orb[1]];
            assert!((screen_orb[0] - (1920.0 - m - side * 0.5)).abs() < 0.01, "{scale}");
            assert!((screen_orb[1] - (1032.0 - m - side * 0.5)).abs() < 0.01, "{scale}");
            // the window stays on the monitor (the orb square itself may touch the margin)
            assert!(l.window[0] >= 0 && l.window[1] >= 0 && l.window[2] <= 1920 && l.window[3] <= 1032, "{scale}: {:?}", l.window);
            // every petal end point lies inside the window
            let (w, h) = l.window_size();
            for p in &l.petals {
                for a in [p.a0, p.a1] {
                    let x = l.orb[0] + p.r1 * l.absolute(a).cos();
                    let y = l.orb[1] + p.r1 * l.absolute(a).sin();
                    assert!(x >= 0.0 && y >= 0.0 && x <= w as f32 && y <= h as f32, "{scale}: {x},{y} in {w}x{h}");
                }
            }
            assert_eq!(l.dots.len(), 6);
            assert!(l.dots.iter().all(|d| d[0] >= 0.0 && d[1] >= 0.0 && d[0] <= w as f32 && d[1] <= h as f32));
        }
    }

    #[test]
    fn rings_scale_with_dpi_and_petals_do_not_overlap() {
        let a = corner(1.0);
        let b = corner(1.5);
        let ring = |l: &PanelLayout| l.petals[0].r1 - l.petals[0].r0;
        assert!((ring(&b) / ring(&a) - 1.5).abs() < 0.02);
        for l in [&a, &b] {
            assert!(l.petals[0].r0 > l.orb_radius * ORB_EDGE, "the inner ring clears the orb");
            assert!(l.petals[3].r0 > l.petals[0].r1, "rings are concentric, outer outside inner");
            for w in l.petals[..3].windows(2) {
                assert!(w[1].a0 > w[0].a1, "a gap between neighbours");
            }
            assert!(l.text_r < l.petals[0].r0 && l.text_r > l.orb_radius);
        }
    }

    #[test]
    fn a_free_orb_in_the_middle_opens_a_wide_fan() {
        let l = PanelLayout::compute(WORK, [900, 456], 120, 1.0, 7);
        assert!((l.half_span.to_degrees() - 75.0).abs() < 0.01);
        assert_eq!(l.dots.len(), 7);
    }

    #[test]
    fn a_secondary_monitor_left_of_the_primary_keeps_the_fan_on_it() {
        let work = [-1280, 0, 0, 984];
        let l = PanelLayout::compute(work, [-1280 + 24, 24], 120, 1.0, 6);
        assert!(l.window[0] >= -1280 && l.window[2] <= 0, "{:?}", l.window);
        let fan = l.fan.to_degrees();
        assert!((0.0..=90.0).contains(&fan), "down-right from the top-left corner: {fan}");
    }

    #[test]
    fn hit_testing_finds_petals_swatches_and_the_orb() {
        let l = corner(1.25);
        for p in &l.petals {
            let a = l.absolute(p.mid_angle());
            let r = p.mid_radius();
            let pos = [l.orb[0] + r * a.cos(), l.orb[1] + r * a.sin()];
            assert_eq!(l.hit(pos, false), Some(p.item));
            assert!(l.in_menu(pos));
        }
        let d = l.dots[2];
        assert_eq!(l.hit([d[0], d[1]], false), None, "swatches are hidden until Colour opens them");
        assert_eq!(l.hit([d[0] + d[2], d[1]], true), Some(PanelItem::Swatch(2)));
        assert_eq!(l.hit(l.orb, true), None);
        assert!(l.on_orb(l.orb));
        // behind the orb (away from the fan) is outside the menu
        let back = l.absolute(std::f32::consts::PI);
        let pos = [l.orb[0] + l.petals[0].mid_radius() * back.cos(), l.orb[1] + l.petals[0].mid_radius() * back.sin()];
        assert!(!l.in_menu(pos));
        assert_eq!(PanelItem::Swatch(2).shader_id(), 8.0);
        assert_eq!(PanelItem::Quit.shader_id(), 5.0);
    }

    #[test]
    fn the_bloom_is_staggered_springy_and_settles() {
        let start = MenuShape::at(0.0, 0.0);
        assert_eq!(start.unfold, [0.0; PETALS]);
        assert_eq!((start.ticks, start.text, start.sweep_gain), (0.0, 0.0, 0.0));
        let mid = MenuShape::at(0.25, 0.0);
        assert!(mid.unfold[0] > mid.unfold[1] && mid.unfold[1] > mid.unfold[2], "{:?}", mid.unfold);
        assert!(mid.unfold[2] > mid.unfold[3], "inner ring leads the outer ring");
        assert!(MenuShape::at(0.3, 0.0).sweep_gain > 0.5);
        let peak = (0..200).map(|i| MenuShape::at(i as f32 / 200.0, 0.0).unfold[0]).fold(0.0, f32::max);
        assert!(peak > 1.02 && peak < 1.12, "spring overshoot {peak}");
        let end = MenuShape::at(1.0, 0.0);
        assert!(end.unfold.iter().all(|u| (u - 1.0).abs() < 0.03), "{:?}", end.unfold);
        assert_eq!(end.dots, [0.0; MAX_SWATCHES]);
        let colour = MenuShape::at(1.0, 1.0);
        assert!(colour.dots.iter().all(|d| (d - 1.0).abs() < 0.03 || *d > 0.9));
        assert_eq!(MenuShape::at(f32::NAN, f32::NAN), start);
        assert_eq!(spring(0.0), 0.0);
        assert_eq!(spring(1.0), 1.0);
    }

    #[test]
    fn regions_cover_the_fan_and_follow_the_unfold_when_opaque() {
        let l = corner(1.25);
        let full = l.region();
        assert_eq!(full.polygons.len(), 1);
        let (w, h) = l.window_size();
        assert!(full.polygons[0].iter().all(|p| p[0] >= -8 && p[1] >= -8 && p[0] <= w as i32 + 8 && p[1] <= h as i32 + 8));
        let first = l.opaque_region(&MenuShape::at(0.0, 0.0));
        assert!(first.polygons.is_empty(), "no dark petals before they unfold");
        let open = l.opaque_region(&MenuShape::at(1.0, 0.0));
        assert_eq!(open.polygons.len(), PETALS + 1, "six petals + the status band");
        let colour = l.opaque_region(&MenuShape::at(1.0, 1.0));
        assert_eq!(colour.ellipses.len(), 1 + 6);
        let (a0, a1, r0, r1) = petal_extent(&l.petals[0], 0.5, 0.0);
        assert!((a1 - a0) < (l.petals[0].a1 - l.petals[0].a0) * 0.6 && r1 - r0 < (l.petals[0].r1 - l.petals[0].r0) * 0.6);
        let (_, _, lr0, _) = petal_extent(&l.petals[0], 1.0, 3.0);
        assert_eq!(lr0, l.petals[0].r0 + 3.0);
    }

    #[test]
    fn window_shift_round_trips() {
        let d = window_shift([100, 200], [40, 150]);
        assert_eq!(d, [60.0, 50.0]);
        assert_eq!(window_shift([40, 150], [100, 200]), [-60.0, -50.0]);
        assert!((angle_diff(3.1, -3.1) - (6.2 - std::f32::consts::TAU)).abs() < 1e-5);
    }

    #[test]
    fn the_animation_opens_and_closes_at_its_own_pace() {
        let mut a = PanelAnim::default();
        assert!(a.is_closed() && !a.animating());
        a.open = true;
        for _ in 0..5 {
            a.advance(OPEN_SECS / 10.0);
        }
        assert!(a.animating() && (a.progress - 0.5).abs() < 1e-4);
        a.advance(5.0);
        assert!((a.progress - 0.5 - 0.1 / OPEN_SECS).abs() < 1e-4, "a long hitch advances at most 100 ms");
        for _ in 0..20 {
            a.advance(0.05);
        }
        assert!(a.is_open());
        a.open = false;
        for _ in 0..20 {
            a.advance(0.05);
        }
        assert!(a.is_closed());
    }

    #[test]
    fn caveman_summaries_are_short_and_drop_filler() {
        assert_eq!(caveman_summary("Sure, I've opened Spotify for you. Anything else?"), "I've opened Spotify for you");
        assert_eq!(caveman_summary("Of course! The weather in Pune is 31 degrees and sunny today."), "The weather in Pune is 31…");
        assert_eq!(caveman_summary("I'd be happy to help with that. Opening Chrome now."), "help with that");
        assert_eq!(caveman_summary("Okay. Done."), "Done");
        assert_eq!(caveman_summary("Version 3.5 is installed"), "Version 3.5 is installed");
        assert_eq!(
            caveman_summary("Your CPU is at 12 percent, memory is fine, and the disk has plenty of room"),
            "Your CPU is at 12 percent…"
        );
        assert_eq!(caveman_summary("   "), "");
        assert_eq!(caveman_summary("Sure."), "");
        let long = caveman_summary("Supercalifragilisticexpialidocious-antidisestablishmentarianism rocks");
        assert!(long.chars().count() <= CAPTION_CHARS && long.ends_with('…'), "{long}");
        for s in ["No language model is reachable right now, so I'm using the offline brain.", "Absolutely — muting the volume."] {
            let c = caveman_summary(s);
            assert!(c.chars().count() <= CAPTION_CHARS && c.split_whitespace().count() <= CAPTION_WORDS, "{c}");
        }
        assert_eq!(caveman_summary("Absolutely — muting the volume."), "muting the volume");
    }

    #[test]
    fn live_tails_keep_the_latest_words() {
        assert_eq!(live_tail("open"), "open");
        assert_eq!(live_tail("hey kratos open spotify and play some lofi beats please"), "…and play some lofi beats please");
        assert!(live_tail(&"x".repeat(80)).chars().count() <= CAPTION_CHARS);
        assert_eq!(live_tail(""), "");
    }

    #[test]
    fn the_pill_sits_under_the_orb_stays_on_screen_and_avoids_the_target() {
        // corner orb at 125 %: below it there is the 30 px margin
        let side = 150;
        let sq = [1920 - 30 - 150, 1032 - 30 - 150];
        let size = [220.0, 38.0];
        let g = CaptionGeom::place(WORK, sq, side, 1.25, size, None);
        let on_screen = |g: &CaptionGeom| {
            let (x, y) = (g.window[0] as f32, g.window[1] as f32);
            [g.pill[0] + x, g.pill[1] + y, g.pill[2] + x, g.pill[3] + y]
        };
        let pill = on_screen(&g);
        assert!(pill[2] <= 1920.0 - 4.0 * 1.25 + 0.5, "kept off the right edge: {pill:?}");
        assert!(pill[1] > sq[1] as f32 + 75.0, "below the orb centre");
        // the orb keeps its place in screen space
        assert_eq!([g.orb[0] + g.window[0] as f32, g.orb[1] + g.window[1] as f32], [sq[0] as f32 + 75.0, sq[1] as f32 + 75.0]);
        // no room below → above
        let top = CaptionGeom::place(WORK, [800, 1032 - 150], 150, 1.25, size, None);
        assert!(top.pill[3] <= top.orb[1]);
        // the control being used is under the pill's usual spot → it moves away
        let target = [sq[0] + 20, sq[1] + 130, sq[0] + 20, sq[1] + 130];
        let moved = on_screen(&CaptionGeom::place(WORK, sq, side, 1.25, size, Some(target)));
        let gap = rect_gap(moved, target.map(|v| v as f32));
        assert!(gap >= AVOID_GAP * 1.25, "{moved:?} is {gap} px from the target");
        let r = g.region(side, 18);
        assert_eq!((r.ellipses.len(), r.round_rects.len()), (1, 1));
    }

    #[test]
    fn the_mode_word_follows_the_dominant_weight() {
        let mut i = OrbInput::default();
        assert_eq!(mode_word(&i), "STANDBY");
        i.mode_weights = [0.2, 0.1, 0.9, 0.0, 0.0, 0.3];
        assert_eq!(mode_word(&i), "THINKING");
        i.mode_weights = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        assert_eq!(mode_word(&i), "SPEAKING");
    }

    #[test]
    fn notices_and_questions_are_shown_whole_and_long_enough() {
        let swap = "The address you copied has been replaced. Do not paste it. Copy it again.";
        let mut info = crate::hud::orb::OrbPanelInfo { caption: Some("Sure! I've opened Spotify.".into()), ..Default::default() };
        let (short, secs) = caption_for(&info, false).unwrap();
        assert!(short.chars().count() <= CAPTION_CHARS && secs == CAPTION_SECS);
        info.caption = Some("Which of the two Rahul chats should I message?".into());
        assert_eq!(caption_for(&info, false), Some(("Which of the two Rahul chats should I message?".into(), QUESTION_SECS)));
        info.notice = Some(swap.into());
        assert_eq!(caption_for(&info, false), Some((swap.into(), f32::INFINITY)), "until it was read");
        info.user = Some("never mind".into());
        assert_eq!(caption_for(&info, true), Some(("never mind".into(), CAPTION_SECS)));
        assert_eq!(caption_for(&crate::hud::orb::OrbPanelInfo::default(), false), None);
    }
}
