//! Screen capture through GDI (`BitBlt` with `CAPTUREBLT`, cursor composited
//! with `DrawIconEx`) and fast PNG encoding.
//!
//! The HUD excludes itself with `WDA_EXCLUDEFROMCAPTURE`, so it never shows
//! up in a frame. Frames are 32-bit BGRA with opaque alpha, top-down.

use super::windows_mgmt;
use crate::platform::logic::layout::Area;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::ImageEncoder;
use kratos_core::{KratosError, Result};
use std::ffi::c_void;
use std::ptr;
use std::time::Instant;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, GetSystemMetrics, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO, SM_CXSCREEN,
    SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// One captured frame.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Top-down BGRA, alpha forced to 255.
    pub bgra: Vec<u8>,
    /// Virtual-desktop origin of the captured area.
    pub origin: (i32, i32),
    /// Cursor position relative to the frame (may be outside it).
    pub cursor: (i32, i32),
    pub captured_ms: f32,
}

/// Owns the GDI objects of one capture; `Drop` releases whatever exists.
struct Gdi {
    screen_dc: HDC,
    mem_dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
}

impl Drop for Gdi {
    fn drop(&mut self) {
        // SAFETY: each handle is null or owned by this struct and released once.
        unsafe {
            if !self.mem_dc.is_null() && !self.old.is_null() {
                SelectObject(self.mem_dc, self.old);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
            }
            if !self.screen_dc.is_null() {
                ReleaseDC(ptr::null_mut(), self.screen_dc);
            }
        }
    }
}

/// Draw the current cursor into `dc` whose top-left is `origin` on the
/// virtual desktop. Returns the cursor position relative to the frame.
fn draw_cursor(dc: HDC, origin: (i32, i32)) -> (i32, i32) {
    // SAFETY: CURSORINFO/ICONINFO are plain out-structs; the icon bitmaps
    // returned by GetIconInfo are deleted here.
    unsafe {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 {
            return (0, 0);
        }
        let rel = (ci.ptScreenPos.x - origin.0, ci.ptScreenPos.y - origin.1);
        if ci.flags & CURSOR_SHOWING == 0 || ci.hCursor.is_null() {
            return rel;
        }
        let mut ii: ICONINFO = std::mem::zeroed();
        let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii) != 0 {
            if !ii.hbmMask.is_null() {
                DeleteObject(ii.hbmMask);
            }
            if !ii.hbmColor.is_null() {
                DeleteObject(ii.hbmColor);
            }
            (ii.xHotspot as i32, ii.yHotspot as i32)
        } else {
            (0, 0)
        };
        DrawIconEx(dc, rel.0 - hx, rel.1 - hy, ci.hCursor, 0, 0, 0, ptr::null_mut(), DI_NORMAL);
        rel
    }
}

/// Capture a rectangle of the virtual desktop.
pub fn capture_area(area: Area, with_cursor: bool) -> Result<Frame> {
    if area.w <= 0 || area.h <= 0 {
        return Err(KratosError::Backend("no display area is available for capture".into()));
    }
    let started = Instant::now();
    let (w, h) = (area.w, area.h);
    // SAFETY: the GDI capture sequence; every object is owned by `gdi`.
    let mut gdi =
        Gdi { screen_dc: unsafe { GetDC(ptr::null_mut()) }, mem_dc: ptr::null_mut(), bitmap: ptr::null_mut(), old: ptr::null_mut() };
    if gdi.screen_dc.is_null() {
        return Err(KratosError::Backend("GetDC failed for the screen".into()));
    }
    // SAFETY: as above.
    gdi.mem_dc = unsafe { CreateCompatibleDC(gdi.screen_dc) };
    if gdi.mem_dc.is_null() {
        return Err(KratosError::Backend("CreateCompatibleDC failed".into()));
    }
    // SAFETY: as above.
    gdi.bitmap = unsafe { CreateCompatibleBitmap(gdi.screen_dc, w, h) };
    if gdi.bitmap.is_null() {
        return Err(KratosError::Backend(format!("CreateCompatibleBitmap failed for {w}x{h}")));
    }
    // SAFETY: selects our bitmap; the previous object is restored in Drop.
    gdi.old = unsafe { SelectObject(gdi.mem_dc, gdi.bitmap) };
    // SAFETY: copies screen pixels (CAPTUREBLT includes layered windows).
    if unsafe { BitBlt(gdi.mem_dc, 0, 0, w, h, gdi.screen_dc, area.x, area.y, SRCCOPY | CAPTUREBLT) } == 0 {
        return Err(KratosError::Backend("BitBlt failed while copying the screen (secure desktop or locked session?)".into()));
    }
    let cursor = if with_cursor { draw_cursor(gdi.mem_dc, (area.x, area.y)) } else { (0, 0) };

    // SAFETY: a zeroed BITMAPINFO is valid; the header is filled below.
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // negative: top-down rows
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bgra = vec![0u8; w as usize * h as usize * 4];
    // GetDIBits requires that the bitmap is NOT selected into a device
    // context, so put the original object back before reading the pixels.
    if !gdi.old.is_null() {
        // SAFETY: `old` came from the SelectObject above on this same DC.
        unsafe { SelectObject(gdi.mem_dc, gdi.old) };
        gdi.old = ptr::null_mut();
    }
    // SAFETY: the buffer holds exactly w*h 32-bit pixels as described by `info`;
    // the bitmap is deselected, as GetDIBits requires.
    let rows = unsafe { GetDIBits(gdi.mem_dc, gdi.bitmap, 0, h as u32, bgra.as_mut_ptr() as *mut c_void, &mut info, DIB_RGB_COLORS) };
    drop(gdi);
    if rows == 0 {
        return Err(KratosError::Backend("GetDIBits failed to read the captured pixels".into()));
    }
    for px in bgra.chunks_exact_mut(4) {
        px[3] = 255;
    }
    Ok(Frame {
        width: w as u32,
        height: h as u32,
        bgra,
        origin: (area.x, area.y),
        cursor,
        captured_ms: started.elapsed().as_secs_f32() * 1000.0,
    })
}

/// Cells per side of a [`pixel_probe`] grid.
pub const PROBE_GRID: usize = 16;

/// Mean luma of each cell of an `n` x `n` grid over a top-down BGRA frame
/// (BT.601 weights, 0..255). Pure, so the action verifier's fingerprint is
/// testable without a display.
pub fn luma_grid(bgra: &[u8], width: u32, height: u32, n: usize) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || n == 0 || bgra.len() < w * h * 4 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n * n);
    for gy in 0..n {
        let (y0, y1) = (gy * h / n, ((gy + 1) * h / n).max(gy * h / n + 1).min(h));
        for gx in 0..n {
            let (x0, x1) = (gx * w / n, ((gx + 1) * w / n).max(gx * w / n + 1).min(w));
            let mut sum = 0u64;
            let mut count = 0u64;
            for y in y0..y1 {
                let row = &bgra[(y * w + x0) * 4..(y * w + x1) * 4];
                for px in row.chunks_exact(4) {
                    sum += u64::from(px[0]) * 114 + u64::from(px[1]) * 587 + u64::from(px[2]) * 299;
                    count += 1;
                }
            }
            out.push((sum / (count.max(1) * 1000)) as u8);
        }
    }
    out
}

/// A cheap fingerprint of a screen rectangle for checking that an action did
/// something: the rectangle (clipped to the virtual desktop) is captured
/// without the cursor and reduced to a [`PROBE_GRID`]² luma grid.
pub fn pixel_probe(x: i32, y: i32, w: i32, h: i32) -> Result<(Area, Vec<u8>)> {
    // SAFETY: plain metric queries.
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let (left, top) = (x.max(vx), y.max(vy));
    let (right, bottom) = ((x + w).min(vx + vw), (y + h).min(vy + vh));
    if right <= left || bottom <= top {
        return Err(KratosError::Denied(format!("({x}, {y}, {w}x{h}) is off every display")));
    }
    let area = Area::new(left, top, right - left, bottom - top);
    let frame = capture_area(area, false)?;
    Ok((area, luma_grid(&frame.bgra, frame.width, frame.height, PROBE_GRID)))
}

/// Capture the primary monitor (its top-left is always (0, 0)).
pub fn capture_primary(with_cursor: bool) -> Result<Frame> {
    // SAFETY: plain metric queries.
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    capture_area(Area::new(0, 0, w, h), with_cursor)
}

/// Capture monitor `index` (0 = primary, ordering as in `monitors`).
pub fn capture_monitor(index: usize, with_cursor: bool) -> Result<Frame> {
    let area = windows_mgmt::monitor_bounds(index).ok_or_else(|| KratosError::Denied(format!("there is no display #{index}")))?;
    capture_area(area, with_cursor)
}

/// Encode a frame as RGB PNG with fast compression (screens compress well
/// with the Sub filter).
pub fn encode_png(frame: &Frame) -> Result<Vec<u8>> {
    let mut rgb = Vec::with_capacity(frame.width as usize * frame.height as usize * 3);
    for px in frame.bgra.chunks_exact(4) {
        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let mut png = Vec::with_capacity(rgb.len() / 4);
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Sub)
        .write_image(&rgb, frame.width, frame.height, image::ExtendedColorType::Rgb8)
        .map_err(|e| KratosError::Backend(format!("PNG encoding failed: {e}")))?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let [b, g, r] = f(x, y);
                out.extend_from_slice(&[b, g, r, 255]);
            }
        }
        out
    }

    #[test]
    fn the_luma_grid_averages_cells_and_sees_a_small_change() {
        let white = frame(64, 64, |_, _| [255, 255, 255]);
        let grid = luma_grid(&white, 64, 64, 4);
        assert_eq!(grid, vec![255; 16]);
        // a 16x16 dark square in the top-left cell only
        let marked = frame(64, 64, |x, y| if x < 16 && y < 16 { [0, 0, 0] } else { [255, 255, 255] });
        let g2 = luma_grid(&marked, 64, 64, 4);
        assert_eq!(g2[0], 0);
        assert!(g2[1..].iter().all(|v| *v == 255));
        // green weighs most (BT.601)
        let green = frame(8, 8, |_, _| [0, 255, 0]);
        assert_eq!(luma_grid(&green, 8, 8, 1), vec![149]);
        // frames smaller than the grid still give n*n cells
        assert_eq!(luma_grid(&frame(3, 3, |_, _| [10, 10, 10]), 3, 3, 16).len(), 256);
        assert!(luma_grid(&[], 0, 0, 16).is_empty());
    }
}
