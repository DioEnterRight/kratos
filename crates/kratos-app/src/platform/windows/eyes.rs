//! The desktop as a picture source for live vision: DXGI Desktop Duplication
//! (blocks until the desktop changes, GPU copies only), GDI as the fallback,
//! plus the window list that says what must be hidden.
//!
//! Pixels stay in caller-owned memory. Nothing here writes or logs one.

use super::{capture, windows_mgmt};
use crate::eyes::{Grab, ScreenSource, Wait};
use crate::platform::logic::layout::Area;
use kratos_eyes::pixels::Rect;
use kratos_eyes::{Shown, WindowFacts};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND as SysHwnd, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE,
    WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

/// `WS_EX_NOREDIRECTIONBITMAP`: the window is composed elsewhere and may be see-through.
const NO_REDIRECTION: u32 = 0x0020_0000;
/// How long duplication is left alone after it failed (GDI serves meanwhile).
const RETRY: Duration = Duration::from_secs(2);
/// Browsers whose private windows are only named so for accessibility.
const BROWSERS: &[&str] = &["chrome.exe", "brave.exe", "msedge.exe", "vivaldi.exe", "opera.exe"];

fn monitor_area(monitor: isize) -> Option<Area> {
    // SAFETY: a zeroed MONITORINFO with its size set is the documented input.
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    // SAFETY: `info` is a valid out-struct; a stale handle just fails.
    if unsafe { GetMonitorInfoW(monitor as _, &mut info) } == 0 {
        return None;
    }
    let r = info.rcMonitor;
    Some(Area::new(r.left, r.top, r.right - r.left, r.bottom - r.top))
}

/// The monitor to watch: a fixed number (0 = primary) or the one with the
/// foreground window.
pub fn pick_monitor(choice: &str) -> isize {
    // SAFETY: both calls take any handle, including null.
    let active = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY) } as isize;
    let Ok(index) = choice.trim().parse::<usize>() else { return active };
    let Some(want) = windows_mgmt::monitor_bounds(index) else { return active };
    // SAFETY: MonitorFromPoint takes a plain point.
    let fixed = unsafe {
        windows_sys::Win32::Graphics::Gdi::MonitorFromPoint(
            windows_sys::Win32::Foundation::POINT { x: want.x + want.w / 2, y: want.y + want.h / 2 },
            MONITOR_DEFAULTTOPRIMARY,
        )
    };
    fixed as isize
}

/// True while another desktop owns the screen (lock, UAC, sign-in).
pub fn secure_desktop() -> bool {
    // SAFETY: the handle is closed below; the name buffer is sized in bytes.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, 0x0001 /* DESKTOP_READOBJECTS */);
        if desktop.is_null() {
            return true;
        }
        let mut name = [0u16; 64];
        let mut needed = 0u32;
        let ok = GetUserObjectInformationW(desktop, UOI_NAME, name.as_mut_ptr().cast(), std::mem::size_of_val(&name) as u32, &mut needed);
        CloseDesktop(desktop);
        if ok == 0 {
            return false;
        }
        let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        !String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case("default")
    }
}

struct Duplication {
    monitor: isize,
    area: Area,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output: IDXGIOutputDuplication,
    /// The newest desktop image, kept on the GPU.
    latest: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    filled: bool,
}

impl Duplication {
    /// Duplicate the output showing `monitor`, on the adapter that owns it
    /// (on a hybrid laptop that is usually the integrated GPU).
    fn open(monitor: isize) -> Result<Self, String> {
        let area = monitor_area(monitor).ok_or("that display is gone")?;
        let fail = |what: &str, e: windows::core::Error| format!("{what}: {}", e.code());
        // SAFETY: COM calls on objects this function owns; every out-pointer is
        // a local Option that is checked before use.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| fail("DXGI", e))?;
            for a in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(a) else { break };
                for o in 0.. {
                    let Ok(output) = adapter.EnumOutputs(o) else { break };
                    let desc = output.GetDesc().map_err(|e| fail("output", e))?;
                    if desc.Monitor.0 as isize != monitor {
                        continue;
                    }
                    if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
                        return Err("the display is rotated".into());
                    }
                    let (mut device, mut context) = (None, None);
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                    .map_err(|e| fail("Direct3D device", e))?;
                    let (Some(device), Some(context)) = (device, context) else { return Err("no Direct3D device".into()) };
                    let output1: IDXGIOutput1 = output.cast().map_err(|e| fail("output", e))?;
                    let duplication = output1.DuplicateOutput(&device).map_err(|e| fail("duplication", e))?;
                    let mode = duplication.GetDesc().ModeDesc;
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: mode.Width,
                        Height: mode.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: mode.Format,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: 0,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    };
                    let staging_desc =
                        D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc };
                    let (mut latest, mut staging) = (None, None);
                    device.CreateTexture2D(&desc, None, Some(&mut latest)).map_err(|e| fail("texture", e))?;
                    device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).map_err(|e| fail("texture", e))?;
                    let (Some(latest), Some(staging)) = (latest, staging) else { return Err("no capture texture".into()) };
                    let area = Area::new(area.x, area.y, mode.Width as i32, mode.Height as i32);
                    return Ok(Self { monitor, area, device, context, output: duplication, latest, staging, filled: false });
                }
            }
        }
        Err("no graphics output shows that display".into())
    }

    /// Block up to `timeout_ms` for a new desktop image. Pointer-only updates
    /// are not one. An error means the duplication must be reopened.
    fn acquire(&mut self, timeout_ms: u32) -> Result<bool, String> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: the frame is released before returning; `latest` has the
        // duplication's own size and format.
        unsafe {
            if let Err(e) = self.output.AcquireNextFrame(timeout_ms, &mut info, &mut resource) {
                return if e.code() == DXGI_ERROR_WAIT_TIMEOUT { Ok(false) } else { Err(format!("duplication lost: {}", e.code())) };
            }
            let new_image = info.LastPresentTime != 0 || !self.filled;
            let copied = match resource.filter(|_| new_image) {
                Some(r) => match r.cast::<ID3D11Texture2D>() {
                    Ok(texture) => {
                        self.context.CopyResource(&self.latest, &texture);
                        self.filled = true;
                        true
                    }
                    Err(_) => false,
                },
                None => false,
            };
            self.output.ReleaseFrame().map_err(|e| format!("duplication lost: {}", e.code()))?;
            Ok(copied)
        }
    }

    /// Copy the newest image into `out` as tightly packed BGRA.
    fn read(&mut self, out: &mut Vec<u8>) -> Result<(), String> {
        let (w, h) = (self.area.w as usize, self.area.h as usize);
        // SAFETY: the staging texture is mapped for reading and unmapped on
        // every path; each row copied lies inside the mapped pitch.
        unsafe {
            self.context.CopyResource(&self.staging, &self.latest);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(|e| format!("read back: {}", e.code()))?;
            let pitch = mapped.RowPitch as usize;
            let ok = !mapped.pData.is_null() && pitch >= w * 4;
            if ok {
                out.resize(w * h * 4, 0);
                for (y, row) in out.chunks_exact_mut(w * 4).enumerate() {
                    let src = std::slice::from_raw_parts((mapped.pData as *const u8).add(y * pitch), w * 4);
                    row.copy_from_slice(src);
                }
            }
            self.context.Unmap(&self.staging, 0);
            if !ok {
                return Err("read back returned no pixels".into());
            }
        }
        Ok(())
    }

    fn removed(&self) -> bool {
        // SAFETY: a plain status query on our own device.
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }
}

/// The live desktop: duplication when it works, GDI when it does not.
#[derive(Default)]
pub struct DesktopSource {
    duplication: Option<Duplication>,
    retry_at: Option<Instant>,
    /// Why duplication is not in use, once per change.
    last_error: String,
    uia: Option<IUIAutomation>,
    com: bool,
    /// Accessible names by window, so UI Automation is asked once per title.
    names: HashMap<(isize, String), String>,
}

impl DesktopSource {
    fn ensure(&mut self, monitor: isize) -> Option<&mut Duplication> {
        if self.duplication.as_ref().is_some_and(|d| d.monitor != monitor || d.removed()) {
            self.duplication = None;
        }
        if self.duplication.is_none() && self.retry_at.is_none_or(|t| Instant::now() >= t) {
            match Duplication::open(monitor) {
                Ok(d) => {
                    self.retry_at = None;
                    self.last_error.clear();
                    self.duplication = Some(d);
                }
                Err(e) => self.failed(e),
            }
        }
        self.duplication.as_mut()
    }

    fn failed(&mut self, error: String) {
        if error != self.last_error {
            tracing::info!("live eyes use GDI for now ({error})");
            self.last_error = error;
        }
        self.duplication = None;
        self.retry_at = Some(Instant::now() + RETRY);
    }

    fn accessible_name(&mut self, hwnd: isize, title: &str) -> String {
        if let Some(name) = self.names.get(&(hwnd, title.to_string())) {
            return name.clone();
        }
        if !self.com {
            // SAFETY: the capture thread joins the multithreaded apartment once.
            self.com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        }
        if self.uia.is_none() {
            // SAFETY: standard in-process COM activation.
            self.uia = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok();
        }
        let name = self.uia.as_ref().and_then(|uia| {
            // SAFETY: a window handle that died just makes the call fail.
            unsafe { uia.ElementFromHandle(HWND(hwnd as *mut _)).and_then(|e| e.CurrentName()) }.ok().map(|n| n.to_string())
        });
        let name = name.unwrap_or_default();
        if self.names.len() > 256 {
            self.names.clear();
        }
        self.names.insert((hwnd, title.to_string()), name.clone());
        name
    }
}

fn window_rect(hwnd: SysHwnd) -> Option<Rect> {
    // SAFETY: the out-struct matches the attribute's size.
    let mut r: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    let hr = unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&mut r as *mut RECT).cast(), std::mem::size_of::<RECT>() as u32)
    };
    (hr >= 0 && r.right > r.left && r.bottom > r.top).then(|| Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top })
}

fn cloaked(hwnd: SysHwnd) -> bool {
    let mut value = 0u32;
    // SAFETY: a DWORD attribute into a DWORD.
    let hr = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&mut value as *mut u32).cast(), 4) };
    hr >= 0 && value != 0
}

unsafe extern "system" fn collect(hwnd: SysHwnd, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the Vec passed by `visible`, alive for the whole enumeration.
    let out = unsafe { &mut *(data as *mut Vec<isize>) };
    out.push(hwnd as isize);
    1
}

/// Visible top-level windows, front first.
fn visible() -> Result<Vec<isize>, String> {
    let mut all: Vec<isize> = Vec::with_capacity(256);
    // SAFETY: the callback only pushes into `all`.
    if unsafe { EnumWindows(Some(collect), &mut all as *mut _ as LPARAM) } == 0 {
        return Err("the window list cannot be read".into());
    }
    all.retain(|&h| {
        let hwnd = h as SysHwnd;
        // SAFETY: plain queries; dead handles answer false.
        unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 && !cloaked(hwnd) }
    });
    Ok(all)
}

impl ScreenSource for DesktopSource {
    fn locked(&mut self) -> bool {
        secure_desktop()
    }

    fn monitor(&mut self, choice: &str) -> isize {
        pick_monitor(choice)
    }

    fn wait(&mut self, monitor: isize, timeout: Duration) -> Wait {
        let ms = timeout.as_millis().min(1_000) as u32;
        let Some(duplication) = self.ensure(monitor) else {
            // GDI cannot say what changed: wait, then let the tile hashes decide.
            std::thread::sleep(timeout);
            return Wait::Unknown;
        };
        match duplication.acquire(ms) {
            Ok(true) => Wait::Changed,
            Ok(false) => Wait::Unchanged,
            Err(e) => {
                // mode change, lock screen, GPU reset: reopen on the next round
                tracing::debug!("{e}");
                self.duplication = None;
                Wait::Unknown
            }
        }
    }

    fn grab(&mut self, monitor: isize, pixels: &mut Vec<u8>) -> Result<Grab, String> {
        let ready = match self.ensure(monitor) {
            Some(d) => {
                // the first image may still be waiting
                if !d.filled {
                    let _ = d.acquire(100);
                }
                d.filled
            }
            None => false,
        };
        if ready {
            if let Some(d) = self.duplication.as_mut() {
                match d.read(pixels) {
                    Ok(()) => return Ok(Grab { area: d.area, monitor, width: d.area.w as u32, height: d.area.h as u32, duplicated: true }),
                    Err(e) => self.failed(e),
                }
            }
        }
        let area = monitor_area(monitor).ok_or("that display is gone")?;
        let frame = capture::capture_area(area, false).map_err(|e| e.to_string())?;
        *pixels = frame.bgra;
        Ok(Grab { area, monitor, width: frame.width, height: frame.height, duplicated: false })
    }

    fn windows(&mut self) -> Result<Vec<Shown>, String> {
        // SAFETY: returns null when nothing is in front.
        let front = unsafe { GetForegroundWindow() } as isize;
        let mut out = Vec::new();
        for h in visible()? {
            let hwnd = h as SysHwnd;
            let Some(rect) = window_rect(hwnd) else { continue };
            let mut title = [0u16; 512];
            let mut pid = 0u32;
            // SAFETY: the buffer length is passed; `pid` is a plain out value.
            let (len, style) = unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
                (GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32), GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32)
            };
            let title = String::from_utf16_lossy(&title[..len.max(0) as usize]);
            let exe = windows_mgmt::process_exe_name(pid);
            let accessible = if BROWSERS.iter().any(|b| exe.to_ascii_lowercase().ends_with(b)) {
                self.accessible_name(h, &title)
            } else {
                String::new()
            };
            let see_through = style & (WS_EX_LAYERED | WS_EX_TRANSPARENT | NO_REDIRECTION) != 0;
            out.push(Shown {
                opaque: !see_through && !title.is_empty(),
                foreground: h == front,
                rect,
                facts: WindowFacts { exe, title, accessible },
            });
        }
        Ok(out)
    }

    fn release(&mut self) {
        self.duplication = None;
        self.retry_at = None;
        self.names.clear();
    }
}
