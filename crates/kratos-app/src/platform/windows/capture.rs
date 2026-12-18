//! Primary-screen capture through GDI and PNG encoding through `image`.
//!
//! The HUD excludes itself from capture with `SetWindowDisplayAffinity`
//! (`WDA_EXCLUDEFROMCAPTURE`), so it does not show up in the frame.

use kratos_core::{KratosError, Result};
use std::ffi::c_void;
use std::ptr;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
    DIB_RGB_COLORS, SRCCOPY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

/// Owns the GDI handles of one capture and releases them in `Drop`, so an
/// early error return can never leak a device context or bitmap.
struct Gdi {
    screen_dc: *mut c_void,
    mem_dc: *mut c_void,
    bitmap: *mut c_void,
    old_bitmap: *mut c_void,
}

impl Gdi {
    /// Call the destructor (which is safe to call on partially created state).
    fn release(mut self) {
        self.cleanup();
    }

    fn cleanup(&mut self) {
        // SAFETY: every handle is either null (ignored by GDI) or was created by
        // this struct and is released exactly once.
        unsafe {
            if !self.mem_dc.is_null() && !self.old_bitmap.is_null() {
                SelectObject(self.mem_dc, self.old_bitmap);
                self.old_bitmap = ptr::null_mut();
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
                self.bitmap = ptr::null_mut();
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
                self.mem_dc = ptr::null_mut();
            }
            if !self.screen_dc.is_null() {
                ReleaseDC(ptr::null_mut(), self.screen_dc);
                self.screen_dc = ptr::null_mut();
            }
        }
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Capture the primary display and return `(width, height, png_bytes)`.
pub fn capture_primary_png() -> Result<(u32, u32, Vec<u8>)> {
    // SAFETY: plain queries of the primary display metrics.
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if width <= 0 || height <= 0 {
        return Err(KratosError::Backend("no primary display is available for capture".into()));
    }
    let (w, h) = (width, height);

    // SAFETY: GDI screen capture sequence; every handle is owned by `Gdi`.
    let mut gdi = Gdi {
        screen_dc: unsafe { GetDC(ptr::null_mut()) },
        mem_dc: ptr::null_mut(),
        bitmap: ptr::null_mut(),
        old_bitmap: ptr::null_mut(),
    };
    if gdi.screen_dc.is_null() {
        return Err(KratosError::Backend("GetDC(NULL) failed for the primary screen".into()));
    }
    gdi.mem_dc = unsafe { CreateCompatibleDC(gdi.screen_dc) };
    if gdi.mem_dc.is_null() {
        return Err(KratosError::Backend("CreateCompatibleDC failed".into()));
    }
    gdi.bitmap = unsafe { CreateCompatibleBitmap(gdi.screen_dc, w, h) };
    if gdi.bitmap.is_null() {
        return Err(KratosError::Backend("CreateCompatibleBitmap failed".into()));
    }
    gdi.old_bitmap = unsafe { SelectObject(gdi.mem_dc, gdi.bitmap) };
    // CAPTUREBLT also includes layered windows; SRCCOPY copies the pixels as-is.
    if unsafe { BitBlt(gdi.mem_dc, 0, 0, w, h, gdi.screen_dc, 0, 0, SRCCOPY | CAPTUREBLT) } == 0 {
        return Err(KratosError::Backend("BitBlt failed while copying the screen".into()));
    }

    // Top-down 32-bit DIB: negative height means rows are stored top to bottom.
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    // SAFETY: the buffer is `w * h * 4` bytes and `info` describes it exactly.
    let rows = unsafe { GetDIBits(gdi.mem_dc, gdi.bitmap, 0, h as u32, bgra.as_mut_ptr() as *mut c_void, &mut info, DIB_RGB_COLORS) };
    // Release the GDI objects before doing the CPU work.
    gdi.release();
    if rows == 0 {
        return Err(KratosError::Backend("GetDIBits failed to read the captured pixels".into()));
    }

    // BGRA (with an unused alpha byte) -> tightly packed RGB.
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in bgra.chunks_exact(4) {
        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let image = image::RgbImage::from_raw(w as u32, h as u32, rgb).ok_or_else(|| KratosError::Backend("captured pixel buffer has the wrong size".into()))?;
    let mut png = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png);
    image::ImageEncoder::write_image(encoder, image.as_raw(), w as u32, h as u32, image::ExtendedColorType::Rgb8)
        .map_err(|e| KratosError::Backend(format!("PNG encoding failed: {e}")))?;
    Ok((w as u32, h as u32, png))
}
