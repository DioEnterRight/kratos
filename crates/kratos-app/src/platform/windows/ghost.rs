//! The ghost cursor's window: a topmost, click-through, no-activate tool
//! window (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW |
//! WS_EX_NOACTIVATE | WS_EX_TOPMOST`) fed premultiplied BGRA bitmaps through
//! `UpdateLayeredWindow` — no GPU device, no swapchain. It is excluded from
//! screen capture (`WDA_EXCLUDEFROMCAPTURE`) so KRATOS's own OCR and
//! screenshots never see it, and answers every hit test with
//! `HTTRANSPARENT`, so clicks always reach the window underneath. Coordinates
//! are physical virtual-desktop pixels (the process is per-monitor-v2 DPI aware).

use crate::platform::logic::wide;
use crate::platform::logic::zorder::TopmostGuard;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::time::Instant;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow, RegisterClassExW, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, UpdateLayeredWindow, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // never a click target, never activated
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        // SAFETY: forwarding the unchanged message of our own window.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// The 32-bpp top-down DIB the frames are copied into.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl Surface {
    fn new(width: u32, height: u32) -> Option<Self> {
        // SAFETY: BITMAPINFO is plain old data; all-zero is a valid start.
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        // SAFETY: a memory DC compatible with the screen (null = screen).
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if dc.is_null() {
            return None;
        }
        let mut bits: *mut c_void = null_mut();
        // SAFETY: `info` describes a width×height 32-bpp DIB; `bits` receives its pixels.
        let bitmap = unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
        if bitmap.is_null() || bits.is_null() {
            // SAFETY: we created `dc` (and possibly `bitmap`) above and nothing else holds them.
            unsafe {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DeleteDC(dc);
            }
            return None;
        }
        // SAFETY: both handles are ours; the previous object is restored before deletion.
        let old = unsafe { SelectObject(dc, bitmap) };
        Some(Self { dc, bitmap, old, bits: bits.cast::<u8>(), width, height })
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: restores the DC's original bitmap, then frees what `new` created.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// A layered, click-through, capture-excluded overlay window.
pub struct LayeredWindow {
    hwnd: HWND,
    surface: Option<Surface>,
    visible: bool,
    /// Paces the z-order re-check (other topmost windows can slide above).
    guard: TopmostGuard,
    born: Instant,
}

impl LayeredWindow {
    /// Creates the (hidden) window with window class `class`.
    pub fn create(class: &str) -> Option<Self> {
        /// Registered classes by name. The names live as long as the process, like the classes.
        static CLASSES: Mutex<BTreeMap<String, &'static [u16]>> = Mutex::new(BTreeMap::new());
        // SAFETY: a null name asks for this executable's module handle.
        let instance = unsafe { GetModuleHandleW(null_mut()) };
        let mut classes = CLASSES.lock().unwrap_or_else(|p| p.into_inner());
        let class_name = match classes.get(class) {
            Some(name) => *name,
            None => {
                let name: &'static [u16] = Box::leak(wide(class).into_boxed_slice());
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(wndproc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: instance,
                    hIcon: null_mut(),
                    hCursor: null_mut(),
                    hbrBackground: null_mut(),
                    lpszMenuName: null_mut(),
                    lpszClassName: name.as_ptr(),
                    hIconSm: null_mut(),
                };
                // SAFETY: `wc` is fully initialised and `name` is never freed.
                if unsafe { RegisterClassExW(&wc) } == 0 {
                    tracing::warn!("window class {class} could not be registered: {}", std::io::Error::last_os_error());
                    return None;
                }
                classes.insert(class.to_string(), name);
                name
            }
        };
        drop(classes);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        // SAFETY: the class is registered; every pointer argument is valid or null.
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                class_name.as_ptr(),
                class_name.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                instance,
                null_mut(),
            )
        };
        if hwnd.is_null() {
            tracing::warn!("ghost cursor: the overlay window could not be created");
            return None;
        }
        // SAFETY: `hwnd` is our live window. Windows 10 2004+; older builds refuse and the ghost still works.
        if unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } == 0 {
            tracing::debug!("ghost cursor: capture exclusion unavailable on this Windows build");
        }
        Some(Self { hwnd, surface: None, visible: false, guard: TopmostGuard::new(), born: Instant::now() })
    }

    /// Shows `bgra` (premultiplied, top-down, `width × height`) at `origin`.
    pub fn present(&mut self, origin: [i32; 2], width: u32, height: u32, bgra: &[u8]) -> bool {
        if width == 0 || height == 0 || bgra.len() != (width * height * 4) as usize {
            return false;
        }
        if self.surface.as_ref().is_none_or(|s| s.width != width || s.height != height) {
            self.surface = None;
            self.surface = Surface::new(width, height);
        }
        let Some(surface) = self.surface.as_ref() else { return false };
        // SAFETY: the DIB holds exactly width*height*4 bytes at `bits`; `bgra` has that length.
        unsafe { std::ptr::copy_nonoverlapping(bgra.as_ptr(), surface.bits, bgra.len()) };
        let dst = POINT { x: origin[0], y: origin[1] };
        let size = SIZE { cx: width as i32, cy: height as i32 };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        // SAFETY: our window, our memory DC with the bitmap selected, valid in-pointers.
        let ok = unsafe { UpdateLayeredWindow(self.hwnd, null_mut(), &dst, &size, surface.dc, &src, 0, &blend, ULW_ALPHA) } != 0;
        if ok && !self.visible {
            // SAFETY: our window; shown without activation and lifted above other topmost windows.
            unsafe {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            self.visible = true;
            self.guard.nudge();
        }
        if ok {
            self.keep_on_top();
        }
        ok
    }

    /// Re-lifts the window when a foreign window slid above it (paced, never activates).
    fn keep_on_top(&mut self) {
        let now = self.born.elapsed().as_secs_f64();
        // SAFETY: no arguments.
        let foreground = unsafe { GetForegroundWindow() } as isize;
        if self.guard.due(now, (foreground != 0).then_some(foreground)) && super::windows::zorder::keep_topmost(self.hwnd as isize) {
            self.guard.raised(now);
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            // SAFETY: our window.
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.visible = false;
        }
        // free the bitmap while hidden
        self.surface = None;
    }
}

impl Drop for LayeredWindow {
    fn drop(&mut self) {
        self.surface = None;
        // SAFETY: our window, destroyed on the thread that created it (the HUD's).
        unsafe { DestroyWindow(self.hwnd) };
    }
}
