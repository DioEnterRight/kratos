//! KRATOS cursor theme (system-wide) and the Win32 helpers of the orb overlay
//! window: round / orb-plus-panel window regions, one-step move+resize, work
//! areas, the physical cursor position, the double-click time and the
//! no-activate / tool-window styles (focusable while the glass panel is open).
//!
//! The theme turns the procedural cursors of `hud::cursor` into per-pixel
//! alpha cursors (32-bpp top-down DIB + 1-bpp mask → `CreateIconIndirect`) and
//! installs them with `SetSystemCursor` for `OCR_NORMAL`, `OCR_HAND`,
//! `OCR_IBEAM`, `OCR_WAIT` and `OCR_APPSTARTING`. `restore` reloads the user's
//! own scheme with `SystemParametersInfoW(SPI_SETCURSORS)`; both are
//! idempotent. The bitmap conversion is portable and tested on every OS.

use crate::hud::cursor::CursorImage;

/// The two planes of a Win32 alpha cursor: top-down BGRA with straight alpha,
/// and the 1-bpp AND mask (rows padded to 16 bits; a set bit is transparent),
/// which Windows uses on displays without alpha.
pub fn icon_planes(img: &CursorImage) -> (Vec<u8>, Vec<u8>) {
    let w = usize::from(img.width);
    let h = usize::from(img.height);
    let mut bgra = img.rgba.clone();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let stride = w.div_ceil(16) * 2;
    let mut mask = vec![0u8; stride * h];
    for y in 0..h {
        for x in 0..w {
            if img.rgba[(y * w + x) * 4 + 3] < 128 {
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    (bgra, mask)
}

/// Cursor scale honouring the user's pointer-size setting (`CursorBaseSize`
/// is the 100 % size, 32 by default).
pub fn effective_scale(monitor_scale: f32, base_size: u32) -> f32 {
    let monitor_scale = if monitor_scale.is_finite() && monitor_scale > 0.0 { monitor_scale } else { 1.0 };
    let base = base_size.clamp(32, 256) as f32;
    (monitor_scale * base / 32.0).clamp(0.5, 8.0)
}

#[cfg(target_os = "windows")]
pub use native::{
    apply_theme, bring_to_front, cursor_position, double_click_ms, ex_style, foreground_window, foreground_work_area, make_passive,
    mouse_button_down, primary_work_area, restore, set_focusable, set_rect, set_region, work_area_at,
};

#[cfg(target_os = "windows")]
mod native {
    use super::{effective_scale, icon_planes};
    use crate::hud::cursor::{cursor_image, working_cursor_image, CursorImage, CursorKind};
    use crate::platform::logic::wide;
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreateBitmap, CreateDIBSection, CreateEllipticRgn, CreatePolygonRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject,
        GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, SetWindowRgn, BITMAPINFO, BITMAPV5HEADER, BI_BITFIELDS, DIB_RGB_COLORS,
        HMONITOR, HRGN, MONITORINFO, MONITOR_DEFAULTTONEAREST, RGN_OR, WINDING,
    };
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetDoubleClickTime, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyCursor, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic,
        IsWindow, IsWindowVisible, SetForegroundWindow, SetSystemCursor, SetWindowLongPtrW, SetWindowPos, SystemParametersInfoW,
        GWL_EXSTYLE, HCURSOR, ICONINFO, OCR_APPSTARTING, OCR_HAND, OCR_IBEAM, OCR_NORMAL, OCR_WAIT, SPI_GETWORKAREA, SPI_SETCURSORS,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW,
    };

    /// Colour (8-bit) and size (px) of the theme currently installed.
    static APPLIED: Mutex<Option<([u8; 3], u16)>> = Mutex::new(None);

    fn cursor_base_size() -> u32 {
        let key = wide("Control Panel\\Cursors");
        let value = wide("CursorBaseSize");
        let mut data: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        // SAFETY: valid NUL-terminated strings and an out-buffer of `len` bytes.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut data as *mut u32).cast::<c_void>(),
                &mut len,
            )
        };
        if rc == 0 {
            data
        } else {
            32
        }
    }

    fn create_cursor(img: &CursorImage) -> Option<HCURSOR> {
        let (bgra, mask) = icon_planes(img);
        let w = i32::from(img.width);
        let h = i32::from(img.height);
        // SAFETY: BITMAPV5HEADER is plain old data; all-zero is a valid start.
        let mut header: BITMAPV5HEADER = unsafe { std::mem::zeroed() };
        header.bV5Size = std::mem::size_of::<BITMAPV5HEADER>() as u32;
        header.bV5Width = w;
        header.bV5Height = -h; // top-down
        header.bV5Planes = 1;
        header.bV5BitCount = 32;
        header.bV5Compression = BI_BITFIELDS;
        header.bV5RedMask = 0x00FF_0000;
        header.bV5GreenMask = 0x0000_FF00;
        header.bV5BlueMask = 0x0000_00FF;
        header.bV5AlphaMask = 0xFF00_0000;
        let mut bits: *mut c_void = null_mut();
        // SAFETY: the header describes a w×h 32-bpp DIB; `bits` receives its pixel pointer.
        let color = unsafe {
            CreateDIBSection(null_mut(), (&header as *const BITMAPV5HEADER).cast::<BITMAPINFO>(), DIB_RGB_COLORS, &mut bits, null_mut(), 0)
        };
        if color.is_null() || bits.is_null() {
            return None;
        }
        // SAFETY: the DIB section owns exactly w*h*4 bytes at `bits`; `bgra` has that length.
        unsafe { std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len()) };
        // SAFETY: `mask` holds h rows of WORD-aligned 1-bpp scanlines.
        let mask_bitmap = unsafe { CreateBitmap(w, h, 1, 1, mask.as_ptr().cast::<c_void>()) };
        if mask_bitmap.is_null() {
            // SAFETY: we created `color` above and nothing else references it.
            unsafe { DeleteObject(color) };
            return None;
        }
        let info = ICONINFO {
            fIcon: 0,
            xHotspot: u32::from(img.hotspot.0),
            yHotspot: u32::from(img.hotspot.1),
            hbmMask: mask_bitmap,
            hbmColor: color,
        };
        // SAFETY: `info` references two live bitmaps; CreateIconIndirect copies them.
        let cursor = unsafe { CreateIconIndirect(&info) };
        // SAFETY: the cursor holds its own copies; ours can go.
        unsafe {
            DeleteObject(color);
            DeleteObject(mask_bitmap);
        }
        (!cursor.is_null()).then_some(cursor)
    }

    pub fn apply_theme(color: [f32; 3], scale: f32) -> bool {
        let scale = effective_scale(scale, cursor_base_size());
        let key = (color.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8), crate::hud::cursor::cursor_side(scale));
        let Ok(mut applied) = APPLIED.lock() else { return false };
        if *applied == Some(key) {
            return true;
        }
        let set = [
            (OCR_NORMAL, cursor_image(CursorKind::Arrow, color, scale)),
            (OCR_HAND, cursor_image(CursorKind::Hand, color, scale)),
            (OCR_IBEAM, cursor_image(CursorKind::Text, color, scale)),
            (OCR_WAIT, cursor_image(CursorKind::Busy, color, scale)),
            (OCR_APPSTARTING, working_cursor_image(color, scale)),
        ];
        let mut ok = true;
        for (id, img) in &set {
            match create_cursor(img) {
                Some(cursor) => {
                    // SAFETY: `cursor` is a fresh cursor; on success the system owns it.
                    if unsafe { SetSystemCursor(cursor, *id) } == 0 {
                        // SAFETY: still ours after a failed SetSystemCursor.
                        unsafe { DestroyCursor(cursor) };
                        ok = false;
                    }
                }
                None => ok = false,
            }
        }
        if ok {
            *applied = Some(key);
        } else {
            // never leave a half-applied theme behind
            // SAFETY: SPI_SETCURSORS takes no buffer.
            unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, null_mut(), 0) };
            *applied = None;
            tracing::warn!("could not install the KRATOS cursor theme; system cursors restored");
        }
        ok
    }

    pub fn restore() {
        // SAFETY: SPI_SETCURSORS reloads the user's scheme and takes no buffer.
        unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, null_mut(), 0) };
        if let Ok(mut applied) = APPLIED.lock() {
            *applied = None;
        }
    }

    /// ORs `extra` into `base` and frees `extra`.
    fn union_into(base: HRGN, extra: HRGN) {
        if extra.is_null() {
            return;
        }
        // SAFETY: both are valid regions owned by us; `extra` is freed right after.
        unsafe {
            CombineRgn(base, base, extra, RGN_OR);
            DeleteObject(extra);
        }
    }

    pub fn set_region(hwnd: isize, ellipses: &[[i32; 4]], round_rects: &[([i32; 4], i32)], polygons: &[Vec<[i32; 2]>]) -> bool {
        let hwnd = hwnd as HWND;
        if hwnd.is_null() {
            return false;
        }
        // SAFETY: plain GDI object creation (an empty region to OR into).
        let region = unsafe { CreateRectRgn(0, 0, 0, 0) };
        if region.is_null() {
            return false;
        }
        for e in ellipses.iter().filter(|e| e[2] > e[0] && e[3] > e[1]) {
            // SAFETY: plain GDI object creation.
            union_into(region, unsafe { CreateEllipticRgn(e[0], e[1], e[2] + 1, e[3] + 1) });
        }
        for (r, diameter) in round_rects.iter().filter(|(r, _)| r[2] > r[0] && r[3] > r[1]) {
            // SAFETY: plain GDI object creation.
            union_into(region, unsafe { CreateRoundRectRgn(r[0], r[1], r[2] + 1, r[3] + 1, (*diameter).max(0), (*diameter).max(0)) });
        }
        for poly in polygons.iter().filter(|p| p.len() >= 3) {
            let pts: Vec<POINT> = poly.iter().map(|p| POINT { x: p[0], y: p[1] }).collect();
            // SAFETY: `pts` holds `pts.len()` valid points for the duration of the call.
            union_into(region, unsafe { CreatePolygonRgn(pts.as_ptr(), pts.len() as i32, WINDING) });
        }
        // SAFETY: `hwnd` is a window of this process; on success the system owns `region`.
        let ok = unsafe { SetWindowRgn(hwnd, region, 1) } != 0;
        if !ok {
            // SAFETY: the region was not handed over.
            unsafe { DeleteObject(region) };
        }
        ok
    }

    pub fn set_rect(hwnd: isize, rect: [i32; 4]) -> bool {
        let hwnd = hwnd as HWND;
        if hwnd.is_null() || rect[2] <= rect[0] || rect[3] <= rect[1] {
            return false;
        }
        // SAFETY: `hwnd` is a window of this process.
        unsafe {
            SetWindowPos(
                hwnd,
                null_mut(),
                rect[0],
                rect[1],
                rect[2] - rect[0],
                rect[3] - rect[1],
                // the swapchain is re-presented right after: never blit the old pixels around
                SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS,
            ) != 0
        }
    }

    /// The foreground window (`None` when no window is active).
    pub fn foreground_window() -> Option<isize> {
        // SAFETY: no arguments.
        let hwnd = unsafe { GetForegroundWindow() };
        (!hwnd.is_null()).then_some(hwnd as isize)
    }

    /// Activates `hwnd` with a plain `SetForegroundWindow` — no synthetic Alt
    /// tap (winit's `focus_window` injects one, which pops the menu bar of the
    /// app underneath). Allowed while this process owns the last input event
    /// (the click that opened the panel) or the foreground. Refuses windows
    /// that are gone, hidden or minimized.
    pub fn bring_to_front(hwnd: isize) -> bool {
        let hwnd = hwnd as HWND;
        if hwnd.is_null() {
            return false;
        }
        // SAFETY: these calls only read window state and tolerate stale handles.
        let usable = unsafe { IsWindow(hwnd) != 0 && IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
        if !usable {
            return false;
        }
        // SAFETY: `hwnd` is a live top-level window; activation may be refused, never unsafe.
        unsafe { SetForegroundWindow(hwnd) != 0 }
    }

    /// Any mouse button is physically down right now.
    pub fn mouse_button_down() -> bool {
        // SAFETY: GetAsyncKeyState has no preconditions.
        [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|vk| unsafe { GetAsyncKeyState(i32::from(*vk)) } as u16 & 0x8000 != 0)
    }

    pub fn set_focusable(hwnd: isize, focusable: bool) -> bool {
        let hwnd = hwnd as HWND;
        if hwnd.is_null() {
            return false;
        }
        let flag = WS_EX_NOACTIVATE as isize;
        // SAFETY: `hwnd` is a window of this process.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let wanted = if focusable { ex & !flag } else { ex | flag };
            if wanted != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted);
                SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            }
        }
        true
    }

    pub fn primary_work_area() -> Option<[i32; 4]> {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: SPI_GETWORKAREA writes one RECT.
        let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut r as *mut RECT).cast::<c_void>(), 0) } != 0;
        (ok && r.right > r.left && r.bottom > r.top).then_some([r.left, r.top, r.right, r.bottom])
    }

    pub fn work_area_at(x: i32, y: i32) -> Option<[i32; 4]> {
        // SAFETY: MonitorFromPoint has no preconditions.
        work_area(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
    }

    pub fn foreground_work_area() -> Option<[i32; 4]> {
        // SAFETY: plain queries; a window that closes in between yields no process id.
        unsafe {
            let hwnd = GetForegroundWindow();
            let mut pid = 0;
            if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == GetCurrentProcessId() {
                return None;
            }
            work_area(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST))
        }
    }

    fn work_area(monitor: HMONITOR) -> Option<[i32; 4]> {
        if monitor.is_null() {
            return None;
        }
        // SAFETY: MONITORINFO is plain old data; cbSize is set before the call.
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        // SAFETY: `info` is a valid out-parameter of the declared size.
        let ok = unsafe { GetMonitorInfoW(monitor, &mut info) } != 0;
        let r = info.rcWork;
        (ok && r.right > r.left && r.bottom > r.top).then_some([r.left, r.top, r.right, r.bottom])
    }

    pub fn cursor_position() -> Option<[i32; 2]> {
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: a plain out-parameter call.
        (unsafe { GetCursorPos(&mut p) } != 0).then_some([p.x, p.y])
    }

    pub fn double_click_ms() -> u32 {
        // SAFETY: no arguments.
        unsafe { GetDoubleClickTime() }
    }

    pub fn ex_style(hwnd: isize) -> Option<u32> {
        let hwnd = hwnd as HWND;
        // SAFETY: IsWindow tolerates any handle value.
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return None;
        }
        // SAFETY: `hwnd` is a live window; GWL_EXSTYLE only reads its style.
        Some(unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32)
    }

    pub fn make_passive(hwnd: isize) -> bool {
        let hwnd = hwnd as HWND;
        if hwnd.is_null() {
            return false;
        }
        let wanted = (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize;
        // SAFETY: `hwnd` is a window of this process.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if ex & wanted != wanted {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | wanted);
                SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::cursor::{cursor_image, CursorKind};

    #[test]
    fn planes_swap_to_bgra_and_mask_clear_pixels() {
        let img = cursor_image(CursorKind::Arrow, [1.0, 0.231, 0.122], 1.0);
        let (bgra, mask) = icon_planes(&img);
        assert_eq!(bgra.len(), img.rgba.len());
        for (b, r) in bgra.chunks_exact(4).zip(img.rgba.chunks_exact(4)) {
            assert_eq!([b[0], b[1], b[2], b[3]], [r[2], r[1], r[0], r[3]]);
        }
        let stride = usize::from(img.width).div_ceil(16) * 2;
        assert_eq!(mask.len(), stride * usize::from(img.height));
        // the far corner is clear → its mask bit is set; the tip is opaque → bit clear
        let (w, h) = (usize::from(img.width), usize::from(img.height));
        let bit = |x: usize, y: usize| mask[y * stride + x / 8] & (0x80 >> (x % 8)) != 0;
        assert!(bit(w - 1, h - 1));
        let (hx, hy) = (usize::from(img.hotspot.0) + 1, usize::from(img.hotspot.1) + 3);
        assert!(img.alpha_at(hx as u16, hy as u16) >= 128);
        assert!(!bit(hx, hy));
    }

    #[test]
    fn odd_widths_pad_mask_rows_to_words() {
        let img = CursorImage { rgba: vec![255; 17 * 2 * 4], width: 17, height: 2, hotspot: (0, 0) };
        let (_, mask) = icon_planes(&img);
        assert_eq!(mask.len(), 4 * 2, "17 px → 3 bytes → padded to 4");
        assert!(mask.iter().all(|b| *b == 0), "fully opaque → no transparent bits");
    }

    #[test]
    fn the_pointer_size_setting_scales_the_theme() {
        assert_eq!(effective_scale(1.0, 32), 1.0);
        assert_eq!(effective_scale(1.5, 48), 2.25);
        assert_eq!(effective_scale(f32::NAN, 32), 1.0);
        assert_eq!(effective_scale(1.0, 0), 1.0, "a missing value means the default 32 px");
        assert_eq!(effective_scale(4.0, 256), 8.0);
    }
}
