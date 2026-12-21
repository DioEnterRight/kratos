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
    DrawIconEx, GetCursorInfo, GetIconInfo, GetSystemMetrics, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO, SM_CXSCREEN, SM_CYSCREEN,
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
