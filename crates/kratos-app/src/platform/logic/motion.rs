//! Pointer motion: human-like Bézier paths, their timing, wheel chunking and
//! the normalized absolute coordinates `SendInput` expects on a multi-monitor
//! virtual desktop.

/// Duration of a human-like pointer move: ~120 ms for a nudge, saturating at
/// ~260 ms across a large desktop.
pub fn human_duration_ms(distance_px: f64) -> u64 {
    let d = distance_px.abs();
    (120.0 + 140.0 * (1.0 - (-d / 700.0).exp())).round() as u64
}

/// Number of motion steps for a move lasting `duration_ms` at ~240 Hz.
pub fn steps_for(duration_ms: u64) -> usize {
    ((duration_ms as f64 * 240.0 / 1000.0).round() as usize).clamp(2, 2400)
}

/// Cubic ease-in-out on 0..1 (slow start, fast middle, gentle landing).
pub fn ease_in_out(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Deterministic side (+1/-1) and strength for the path's bow, derived from
/// the endpoints so the same move always looks the same (and tests are
/// reproducible) while different moves curve differently.
fn bow_sign(from: (f64, f64), to: (f64, f64)) -> f64 {
    let h = (from.0 as i64).wrapping_mul(73_856_093)
        ^ (from.1 as i64).wrapping_mul(19_349_663)
        ^ (to.0 as i64).wrapping_mul(83_492_791)
        ^ (to.1 as i64);
    if h & 1 == 0 {
        1.0
    } else {
        -1.0
    }
}

/// Points of a cubic Bézier path from `from` to `to` (start excluded, the
/// last point is exactly `to`), sampled with [`ease_in_out`]. `bow` is the
/// sideways bulge as a fraction of the distance (0 = straight line).
/// Consecutive duplicate pixels are dropped.
pub fn bezier_path(from: (i32, i32), to: (i32, i32), steps: usize, bow: f64) -> Vec<(i32, i32)> {
    let (x0, y0) = (from.0 as f64, from.1 as f64);
    let (x3, y3) = (to.0 as f64, to.1 as f64);
    let (dx, dy) = (x3 - x0, y3 - y0);
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < 0.5 {
        return vec![to];
    }
    // Unit normal to the straight line.
    let (nx, ny) = (-dy / dist, dx / dist);
    let offset = bow * dist * bow_sign((x0, y0), (x3, y3));
    let c1 = (x0 + dx * 0.30 + nx * offset, y0 + dy * 0.30 + ny * offset);
    let c2 = (x0 + dx * 0.72 + nx * offset * 0.6, y0 + dy * 0.72 + ny * offset * 0.6);
    let steps = steps.max(1);
    let mut out: Vec<(i32, i32)> = Vec::with_capacity(steps);
    for i in 1..=steps {
        let t = ease_in_out(i as f64 / steps as f64);
        let u = 1.0 - t;
        let x = u * u * u * x0 + 3.0 * u * u * t * c1.0 + 3.0 * u * t * t * c2.0 + t * t * t * x3;
        let y = u * u * u * y0 + 3.0 * u * u * t * c1.1 + 3.0 * u * t * t * c2.1 + t * t * t * y3;
        let p = if i == steps { to } else { (x.round() as i32, y.round() as i32) };
        if out.last() != Some(&p) {
            out.push(p);
        }
    }
    if out.last() != Some(&to) {
        out.push(to);
    }
    out
}

/// Straight-line distance between two pixels.
pub fn distance(a: (i32, i32), b: (i32, i32)) -> f64 {
    let (dx, dy) = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
    (dx * dx + dy * dy).sqrt()
}

/// Map a virtual-desktop pixel to the 0..=65535 normalized coordinates used
/// with `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`. Windows maps a
/// normalized value `n` back to pixel `floor(n * size / 65536)`, so the value
/// is rounded up to land exactly on the requested pixel.
pub fn normalize_axis(pixel: i32, origin: i32, size: i32) -> i32 {
    let size = size.max(1) as i64;
    let rel = (pixel as i64 - origin as i64).clamp(0, size - 1);
    ((rel * 65_536 + size - 1) / size).clamp(0, 65_535) as i32
}

/// The pixel Windows lands on for a normalized coordinate (inverse of
/// [`normalize_axis`]).
#[cfg(test)]
pub fn denormalize_axis(normalized: i32, origin: i32, size: i32) -> i32 {
    origin + ((normalized.clamp(0, 65_535) as i64 * size.max(1) as i64) >> 16) as i32
}

/// Split a wheel delta into `SendInput` chunks of at most one notch (120),
/// keeping fractional remainders for smooth-scrolling apps. At most 40
/// notches are produced.
pub fn wheel_chunks(delta: i32) -> Vec<i32> {
    const NOTCH: i32 = 120;
    let sign = delta.signum();
    let mut left = delta.unsigned_abs().min(40 * NOTCH as u32) as i32;
    let mut out = Vec::new();
    while left > 0 {
        let step = left.min(NOTCH);
        out.push(step * sign);
        left -= step;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_grow_with_distance_inside_the_human_band() {
        assert_eq!(human_duration_ms(0.0), 120);
        let short = human_duration_ms(80.0);
        let mid = human_duration_ms(600.0);
        let long = human_duration_ms(2500.0);
        assert!(short < mid && mid < long, "{short} {mid} {long}");
        assert!((120..=260).contains(&long));
        assert!(human_duration_ms(100_000.0) <= 260);
        assert_eq!(steps_for(250), 60);
        assert_eq!(steps_for(0), 2);
    }

    #[test]
    fn easing_is_monotonic_and_pinned_at_the_ends() {
        assert_eq!(ease_in_out(0.0), 0.0);
        assert_eq!(ease_in_out(1.0), 1.0);
        assert!((ease_in_out(0.5) - 0.5).abs() < 1e-12);
        let mut last = 0.0;
        for i in 1..=100 {
            let v = ease_in_out(i as f64 / 100.0);
            assert!(v >= last);
            last = v;
        }
        // Slow start: the first 10% of time covers far less than 10% of the way.
        assert!(ease_in_out(0.1) < 0.01);
    }

    #[test]
    fn bezier_paths_end_exactly_on_target_and_stay_near_the_line() {
        let from = (100, 900);
        let to = (1700, 140);
        let path = bezier_path(from, to, 60, 0.1);
        assert_eq!(*path.last().unwrap(), to);
        assert!(path.len() > 20 && path.len() <= 60);
        assert!(!path.windows(2).any(|w| w[0] == w[1]), "no duplicate consecutive points");
        let len = distance(from, to);
        for p in &path {
            // Perpendicular distance from the straight line is bounded by the bow.
            let cross = ((to.0 - from.0) as f64 * (p.1 - from.1) as f64 - (to.1 - from.1) as f64 * (p.0 - from.0) as f64).abs() / len;
            assert!(cross <= 0.1 * len + 2.0, "{p:?} strays {cross}");
        }
        // Deterministic.
        assert_eq!(path, bezier_path(from, to, 60, 0.1));
        // Straight when bow is zero.
        let straight = bezier_path((0, 0), (100, 0), 10, 0.0);
        assert!(straight.iter().all(|p| p.1 == 0));
    }

    #[test]
    fn degenerate_paths_are_a_single_point() {
        assert_eq!(bezier_path((5, 5), (5, 5), 30, 0.2), vec![(5, 5)]);
        assert_eq!(bezier_path((5, 5), (6, 5), 1, 0.2), vec![(6, 5)]);
    }

    #[test]
    fn normalized_coordinates_round_trip_on_every_pixel() {
        // Single 1080p screen, a tall portrait setup, and a wide virtual
        // desktop that starts left of the primary monitor.
        for (origin, size) in [(0, 1920), (0, 1080), (0, 2560), (-1920, 5760), (-1440, 1440), (0, 1), (0, 7680)] {
            for pixel in origin..origin + size {
                let n = normalize_axis(pixel, origin, size);
                assert!((0..=65_535).contains(&n));
                assert_eq!(denormalize_axis(n, origin, size), pixel, "origin {origin} size {size} pixel {pixel}");
            }
        }
        // Off-desktop requests clamp to the nearest edge.
        assert_eq!(denormalize_axis(normalize_axis(-50, 0, 1920), 0, 1920), 0);
        assert_eq!(denormalize_axis(normalize_axis(99_999, 0, 1920), 0, 1920), 1919);
    }

    #[test]
    fn wheel_deltas_split_into_notches() {
        assert_eq!(wheel_chunks(-360), vec![-120, -120, -120]);
        assert_eq!(wheel_chunks(300), vec![120, 120, 60]);
        assert_eq!(wheel_chunks(50), vec![50]);
        assert!(wheel_chunks(0).is_empty());
        assert_eq!(wheel_chunks(i32::MIN).len(), 40);
        assert_eq!(wheel_chunks(i32::MAX).iter().sum::<i32>(), 4800);
    }
}
