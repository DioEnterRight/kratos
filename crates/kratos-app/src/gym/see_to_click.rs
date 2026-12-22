//! `kratos bench --see-to-click`: how long the local part of "see, then
//! click" takes on this PC. A gym window changes, the change is captured and
//! encoded, and a click goes back into the same window. Pictures of the screen
//! stay in memory and are dropped; only times are reported. The model is not
//! part of this and is not measured here.

use super::sim::{Sim, TaskId};
use super::window::{owns_point, GymWindow};
use crate::bench::Latency;
use crate::eyes::Wait;
use kratos_core::config::EyesConfig;
use kratos_eyes::{pixels, Bgra};
use serde::Serialize;
use serde_json::json;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

#[derive(Debug, Serialize)]
pub struct Report {
    /// The screen was copied through desktop duplication (else GDI).
    pub duplication: bool,
    pub screen: (u32, u32),
    pub jpeg_kib: f64,
    /// Window repaint requested → new full-screen picture in memory.
    pub change_to_capture: Latency,
    /// Picture in memory → scaled JPEG ready to send.
    pub capture_to_encoded: Latency,
    /// Click handed to Windows.
    pub click_dispatch: Latency,
    /// Click handed to Windows → the window received it.
    pub click_received: Latency,
    /// A window excluded from capture (as the KRATOS overlay is) stayed out of
    /// the picture.
    pub excluded_window_hidden: bool,
    pub model: &'static str,
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// The colour (blue, green, red) of one screen point in a grabbed picture.
fn colour_at(data: &[u8], width: u32, origin: (i32, i32), (x, y): (i32, i32)) -> Option<[u8; 3]> {
    let (x, y) = (usize::try_from(x - origin.0).ok()?, usize::try_from(y - origin.1).ok()?);
    let at = (y * width as usize + x) * 4;
    data.get(at..at + 3).filter(|_| x < width as usize).map(|p| [p[0], p[1], p[2]])
}

fn orange([b, g, r]: [u8; 3]) -> bool {
    r > 200 && (90..200).contains(&g) && b < 80
}

pub fn run(samples: usize) -> Result<Report, String> {
    let window = GymWindow::open(Sim::new(TaskId::Canvas)).map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_millis(500));
    let hooks = window.hooks();
    let cfg = EyesConfig::default();
    let mut source = crate::platform::screen_source();
    let monitor = source.monitor("0");
    let mut pixel_buf = Vec::new();
    let (x, y) = window.stage.point("start").ok_or("no target")?;
    // a corner of the tile, clear of its label and the mouse pointer
    let probe = (x - 60, y - 14);

    // the first grab creates the GPU objects; it is not measured
    let first = source.grab(monitor, &mut pixel_buf)?;
    let origin = (first.area.x, first.area.y);
    let mut cursor = POINT { x: 0, y: 0 };
    // SAFETY: writes one point.
    unsafe { GetCursorPos(&mut cursor) };
    // the tile must be in the picture before anything is timed
    let since = Instant::now();
    loop {
        let seen = colour_at(&pixel_buf, first.width, origin, probe);
        if seen.is_some_and(orange) {
            break;
        }
        if since.elapsed() > Duration::from_secs(2) {
            return Err(format!("the gym window is not in the picture (colour {seen:?} at {probe:?})"));
        }
        source.wait(monitor, Duration::from_millis(100));
        source.grab(monitor, &mut pixel_buf)?;
    }

    let (mut capture, mut encode, mut dispatch, mut received) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut duplication, mut screen, mut bytes) = (first.duplicated, (first.width, first.height), 0);
    let result = (|| {
        for round in 0..samples {
            // every flash swaps the tile between orange and blue
            let expected = round % 2 == 1;
            let start = Instant::now();
            window.flash();
            let grab = loop {
                if source.wait(monitor, Duration::from_millis(100)) == Wait::Unchanged && start.elapsed() < Duration::from_secs(1) {
                    continue;
                }
                let grab = source.grab(monitor, &mut pixel_buf)?;
                // another part of the screen may have changed first
                let seen = colour_at(&pixel_buf, grab.width, origin, probe);
                if seen.map(orange) == Some(expected) {
                    break grab;
                }
                if start.elapsed() > Duration::from_secs(2) {
                    return Err(format!("the gym window's change never appeared (round {round}, colour {seen:?})"));
                }
            };
            capture.push(ms(start));
            (duplication, screen) = (grab.duplicated, (grab.width, grab.height));
            let start = Instant::now();
            let frame = Bgra { data: &pixel_buf, width: grab.width, height: grab.height };
            bytes = pixels::encode(frame, cfg.max_edge, cfg.jpeg_quality)?.jpeg.len();
            encode.push(ms(start));
            if !owns_point(x, y) {
                return Err("the gym window is covered".to_string());
            }
            let before = window.stage.sim.lock().unwrap_or_else(|p| p.into_inner()).pressed.len();
            let start = Instant::now();
            hooks.system_control("act", &json!({ "type": "click", "x": x, "y": y })).map_err(|e| e.to_string())?;
            dispatch.push(ms(start));
            while window.stage.sim.lock().unwrap_or_else(|p| p.into_inner()).pressed.len() == before {
                if start.elapsed() > Duration::from_secs(1) {
                    return Err("the click never reached the window".to_string());
                }
                std::thread::yield_now();
            }
            received.push(ms(start));
            std::thread::sleep(Duration::from_millis(30));
        }
        Ok(())
    })();
    // SAFETY: puts the pointer back where it was.
    unsafe { SetCursorPos(cursor.x, cursor.y) };
    result?;

    // excluded windows (the overlay) must not be in the picture
    window.exclude_from_capture(true);
    std::thread::sleep(Duration::from_millis(300));
    source.wait(monitor, Duration::from_millis(100));
    let grab = source.grab(monitor, &mut pixel_buf)?;
    let ended_orange = samples.is_multiple_of(2);
    let excluded = colour_at(&pixel_buf, grab.width, origin, probe).map(|c| orange(c) == ended_orange);
    window.exclude_from_capture(false);
    source.release();

    Ok(Report {
        duplication,
        screen,
        jpeg_kib: (bytes as f64 / 102.4).round() / 10.0,
        change_to_capture: Latency::from_samples(&mut capture),
        capture_to_encoded: Latency::from_samples(&mut encode),
        click_dispatch: Latency::from_samples(&mut dispatch),
        click_received: Latency::from_samples(&mut received),
        excluded_window_hidden: excluded == Some(false),
        model: "not measured",
    })
}

pub fn render(r: &Report) -> String {
    let line =
        |name: &str, l: &Latency| format!("  {name:<20} p50 {:>8.1} ms  p95 {:>8.1} ms  max {:>8.1} ms\n", l.p50_ms, l.p95_ms, l.max_ms);
    let mut out = format!(
        "see to click ({}x{}, {}, {} rounds, last JPEG {} KiB)\n",
        r.screen.0,
        r.screen.1,
        if r.duplication { "desktop duplication" } else { "GDI" },
        r.change_to_capture.samples,
        r.jpeg_kib
    );
    out.push_str(&line("change to capture", &r.change_to_capture));
    out.push_str(&line("capture to encoded", &r.capture_to_encoded));
    out.push_str(&line("click dispatch", &r.click_dispatch));
    out.push_str(&line("click received", &r.click_received));
    out.push_str(&format!(
        "  excluded window hidden from capture: {}\n  model: {}\n",
        if r.excluded_window_hidden { "yes" } else { "NO" },
        r.model
    ));
    out
}
