//! Pointer gestures on the orb: click vs drag (movement threshold) and single
//! vs double click. A click resolves on release — the glass panel answers
//! instantly — and a second quick click on the same spot becomes a double
//! click (the overlay folds the panel back and starts listening).

/// Tunables in physical pixels / seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GestureConfig {
    /// Movement (px) after which a press becomes a drag.
    pub drag_threshold: f32,
    /// Maximum time from the first release to the second press of a double click (s).
    pub double_click: f64,
    /// Maximum distance between the two presses of a double click (px).
    pub double_click_slop: f32,
}

impl GestureConfig {
    /// Defaults scaled to the monitor DPI, with the system double-click time
    /// (clamped to 0.2..0.45 s).
    pub fn for_scale(scale: f32, double_click_ms: u32) -> Self {
        let scale = if scale.is_finite() { scale.clamp(0.5, 4.0) } else { 1.0 };
        Self {
            drag_threshold: 4.0 * scale,
            double_click: (f64::from(double_click_ms) / 1000.0).clamp(0.2, 0.45),
            double_click_slop: 6.0 * scale,
        }
    }
}

/// What a pointer sequence turned out to be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GestureEvent {
    /// The press moved past the threshold; `grab` is where the press started (window px).
    DragStart {
        grab: [f32; 2],
    },
    DragEnd,
    Click,
    DoubleClick,
}

#[derive(Clone, Copy, Debug)]
struct Press {
    pos: [f32; 2],
    second: bool,
}

/// The gesture state machine; times are seconds on any monotonic clock.
#[derive(Clone, Debug)]
pub struct Gesture {
    pub config: GestureConfig,
    press: Option<Press>,
    /// Position and time of the last click (a candidate first half of a double click).
    last_click: Option<([f32; 2], f64)>,
    dragging: bool,
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

impl Gesture {
    pub fn new(config: GestureConfig) -> Self {
        Self { config, press: None, last_click: None, dragging: false }
    }

    #[cfg(test)]
    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    #[cfg(test)]
    pub fn is_pressed(&self) -> bool {
        self.press.is_some()
    }

    /// Left button down.
    pub fn press(&mut self, pos: [f32; 2], now: f64) {
        // a drag the window manager finished without telling us
        self.dragging = false;
        let second = self
            .last_click
            .is_some_and(|(p, at)| now - at <= self.config.double_click && distance(p, pos) <= self.config.double_click_slop);
        self.press = Some(Press { pos, second });
    }

    /// Pointer moved (window px).
    pub fn moved(&mut self, pos: [f32; 2]) -> Option<GestureEvent> {
        let press = self.press?;
        if self.dragging || distance(press.pos, pos) <= self.config.drag_threshold {
            return None;
        }
        self.dragging = true;
        self.last_click = None;
        Some(GestureEvent::DragStart { grab: press.pos })
    }

    /// Left button up.
    pub fn release(&mut self, now: f64) -> Option<GestureEvent> {
        let press = self.press.take()?;
        if self.dragging {
            self.dragging = false;
            return Some(GestureEvent::DragEnd);
        }
        if press.second {
            self.last_click = None;
            return Some(GestureEvent::DoubleClick);
        }
        self.last_click = Some((press.pos, now));
        Some(GestureEvent::Click)
    }

    /// The window moved under the pointer: shift every remembered position by
    /// `delta` (window px) so a double click survives the window growing
    /// around the orb when the first click opens the panel.
    pub fn translate(&mut self, delta: [f32; 2]) {
        if let Some(p) = self.press.as_mut() {
            p.pos = [p.pos[0] + delta[0], p.pos[1] + delta[1]];
        }
        if let Some((p, _)) = self.last_click.as_mut() {
            *p = [p[0] + delta[0], p[1] + delta[1]];
        }
    }

    /// Rescale remembered positions after a DPI change (`ratio` = new / old scale).
    pub fn rescale(&mut self, ratio: f32) {
        if !(ratio.is_finite() && ratio > 0.0) {
            return;
        }
        if let Some(p) = self.press.as_mut() {
            p.pos = p.pos.map(|v| v * ratio);
        }
        if let Some((p, _)) = self.last_click.as_mut() {
            *p = p.map(|v| v * ratio);
        }
    }

    /// Forget an in-flight press (pointer capture lost, panel opened…).
    pub fn cancel(&mut self) {
        self.press = None;
        self.dragging = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g() -> Gesture {
        Gesture::new(GestureConfig { drag_threshold: 4.0, double_click: 0.3, double_click_slop: 6.0 })
    }

    #[test]
    fn config_scales_with_dpi_and_clamps_the_double_click_time() {
        let c = GestureConfig::for_scale(1.5, 500);
        assert_eq!(c.drag_threshold, 6.0);
        assert_eq!(c.double_click, 0.45);
        assert_eq!(GestureConfig::for_scale(1.0, 50).double_click, 0.2);
        assert_eq!(GestureConfig::for_scale(f32::NAN, 300).drag_threshold, 4.0);
    }

    #[test]
    fn a_still_press_clicks_on_release_without_delay() {
        let mut g = g();
        g.press([50.0, 50.0], 0.0);
        assert_eq!(g.moved([52.0, 51.0]), None, "jitter below the threshold");
        assert_eq!(g.release(0.08), Some(GestureEvent::Click));
        assert_eq!(g.release(0.09), None, "one release per press");
    }

    #[test]
    fn a_quick_second_click_is_a_double_click() {
        let mut g = g();
        g.press([50.0, 50.0], 0.0);
        assert_eq!(g.release(0.07), Some(GestureEvent::Click));
        g.press([52.0, 49.0], 0.18);
        assert_eq!(g.release(0.22), Some(GestureEvent::DoubleClick));
        // a third click starts over
        g.press([52.0, 49.0], 0.3);
        assert_eq!(g.release(0.33), Some(GestureEvent::Click));
    }

    #[test]
    fn far_or_late_second_clicks_are_single_clicks() {
        let mut g = g();
        g.press([50.0, 50.0], 0.0);
        g.release(0.05);
        g.press([80.0, 50.0], 0.1);
        assert_eq!(g.release(0.15), Some(GestureEvent::Click), "too far away");
        g.press([80.0, 50.0], 0.9);
        assert_eq!(g.release(0.95), Some(GestureEvent::Click), "too late");
    }

    #[test]
    fn moving_past_the_threshold_drags_instead_of_clicking() {
        let mut g = g();
        g.press([50.0, 50.0], 0.0);
        assert_eq!(g.moved([55.0, 50.0]), Some(GestureEvent::DragStart { grab: [50.0, 50.0] }));
        assert!(g.is_dragging());
        assert_eq!(g.moved([90.0, 70.0]), None, "one start per drag");
        assert_eq!(g.release(0.4), Some(GestureEvent::DragEnd));
        assert!(!g.is_dragging());
        // a drag never arms a double click
        g.press([90.0, 70.0], 0.5);
        assert_eq!(g.release(0.55), Some(GestureEvent::Click));
    }

    #[test]
    fn thresholds_at_100_125_150_percent() {
        for (scale, drag, slop) in [(1.0, 4.0, 6.0), (1.25, 5.0, 7.5), (1.5, 6.0, 9.0)] {
            let c = GestureConfig::for_scale(scale, 500);
            assert_eq!((c.drag_threshold, c.double_click_slop), (drag, slop), "{scale}");
            // 4 px of hand jitter at 125 % (physical px) is still a click
            let mut g = Gesture::new(c);
            g.press([75.0, 75.0], 0.0);
            assert_eq!(g.moved([75.0 + drag, 75.0]), None);
            assert_eq!(g.release(0.1), Some(GestureEvent::Click));
        }
    }

    #[test]
    fn a_double_click_survives_the_window_growing_around_the_orb() {
        // 150 px orb window at 125 %; the first click grows the window by
        // (412, 391) px up and to the left, so the orb's window coords jump
        let mut g = Gesture::new(GestureConfig::for_scale(1.25, 500));
        g.press([75.0, 75.0], 0.0);
        assert_eq!(g.release(0.06), Some(GestureEvent::Click));
        g.translate([412.0, 391.0]);
        g.press([488.0, 467.0], 0.2);
        assert_eq!(g.release(0.25), Some(GestureEvent::DoubleClick));
        // without the shift the same presses would have been two single clicks
        let mut stale = Gesture::new(GestureConfig::for_scale(1.25, 500));
        stale.press([75.0, 75.0], 0.0);
        stale.release(0.06);
        stale.press([488.0, 467.0], 0.2);
        assert_eq!(stale.release(0.25), Some(GestureEvent::Click));
    }

    #[test]
    fn translate_and_rescale_move_an_in_flight_press() {
        let mut g = g();
        g.press([10.0, 10.0], 0.0);
        g.translate([100.0, 0.0]);
        assert_eq!(g.moved([112.0, 10.0]), None, "still within the threshold of the shifted press");
        assert_eq!(g.moved([120.0, 10.0]), Some(GestureEvent::DragStart { grab: [110.0, 10.0] }));
        g.cancel();
        g.press([10.0, 10.0], 1.0);
        g.rescale(1.5);
        assert_eq!(g.moved([20.0, 15.0]), Some(GestureEvent::DragStart { grab: [15.0, 15.0] }));
        g.rescale(f32::NAN);
    }

    #[test]
    fn cancel_forgets_the_press_and_stale_drags_reset_on_press() {
        let mut g = g();
        g.press([10.0, 10.0], 0.0);
        g.moved([30.0, 10.0]);
        g.cancel();
        assert!(!g.is_pressed() && !g.is_dragging());
        assert_eq!(g.release(0.2), None);
        g.press([10.0, 10.0], 1.0);
        g.moved([40.0, 10.0]);
        // the window manager ate the release; the next press starts clean
        g.press([10.0, 10.0], 3.0);
        assert!(!g.is_dragging());
        assert_eq!(g.release(3.05), Some(GestureEvent::Click));
    }
}
