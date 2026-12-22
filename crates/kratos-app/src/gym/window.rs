//! The gym's native windows (Win32 controls, one menu, one painted canvas) and
//! the fence around the real desktop: input, reading and pictures are allowed
//! only for windows this process owns.

use super::retarget::World;
use super::run::Stage;
use super::sim::{Kind, Sim, TaskId, HEIGHT, WIDTH};
use crate::eyes::ScreenSource;
use crate::platform::logic::layout::Area;
use crate::platform::windows::capture;
use crate::platform::NativeHooks;
use kratos_actions::PlatformHooks;
use kratos_core::{KratosError, Observation, Result};
use kratos_eyes::{Bgra, FrameMeta, TileGrid};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, SelectObject,
    SetBkMode, UpdateWindow, COLOR_WINDOW, DT_CENTER, DT_SINGLELINE, DT_VCENTER, HFONT, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, AppendMenuW, CreateMenu, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetDlgItem, GetForegroundWindow, GetMessageW, GetWindowTextW, GetWindowThreadProcessId, KillTimer, PostMessageW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetCursorPos, SetForegroundWindow, SetTimer, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, TranslateMessage, WindowFromPoint, CS_HREDRAW, CS_VREDRAW, MF_POPUP, MF_STRING, MSG, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_LBUTTONDOWN, WM_PAINT,
    WM_SETFONT, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_TOPMOST, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};

/// The controls changed in the model: show them as they are now.
const WM_SYNC: u32 = WM_APP + 2;
/// Repaint the canvas in its other colour (the bench's "something changed").
pub const WM_FLASH: u32 = WM_APP + 1;
const FIRST_ID: usize = 100;
const EN_CHANGE_CODE: usize = 0x0300;

struct State {
    stage: Arc<Stage>,
    flash: bool,
    font: HFONT,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn lock(sim: &Mutex<Sim>) -> std::sync::MutexGuard<'_, Sim> {
    sim.lock().unwrap_or_else(|p| p.into_inner())
}

/// Show, hide and place the controls as the task says now.
fn sync(hwnd: HWND) {
    let widgets = STATE.with_borrow(|s| s.as_ref().map(|s| lock(&s.stage.sim).widgets.clone())).unwrap_or_default();
    for (i, w) in widgets.iter().enumerate() {
        // SAFETY: the id may name no child; a null handle is skipped.
        unsafe {
            let child = GetDlgItem(hwnd, (FIRST_ID + i) as i32);
            if child.is_null() {
                continue;
            }
            ShowWindow(child, if w.visible { SW_SHOW } else { SW_HIDE });
            SetWindowPos(child, std::ptr::null_mut(), w.rect[0], w.rect[1], 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

fn paint(hwnd: HWND) {
    let (widgets, flash, font) = STATE
        .with_borrow(|s| s.as_ref().map(|s| (lock(&s.stage.sim).widgets.clone(), s.flash, s.font)))
        .unwrap_or((Vec::new(), false, std::ptr::null_mut()));
    // SAFETY: BeginPaint/EndPaint bracket all drawing; every object is freed.
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        FillRect(dc, &ps.rcPaint, (COLOR_WINDOW + 1) as usize as _);
        SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        for w in widgets.iter().filter(|w| w.kind == Kind::Painted && w.visible) {
            let mut r = RECT { left: w.rect[0], top: w.rect[1], right: w.rect[0] + w.rect[2], bottom: w.rect[1] + w.rect[3] };
            let colour = match (w.key, flash) {
                ("start", false) => 0x0000_8CFF, // BGR: orange
                ("start", true) => 0x00FF_6E28,
                _ => 0x00D0_D0D0,
            };
            let brush = CreateSolidBrush(colour);
            FillRect(dc, &r, brush);
            DeleteObject(brush);
            let text = wide(w.label);
            DrawTextW(dc, text.as_ptr(), -1, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        EndPaint(hwnd, &ps);
    }
}

fn command(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
    let id = wparam & 0xFFFF;
    let code = (wparam >> 16) & 0xFFFF;
    let Some(index) = id.checked_sub(FIRST_ID) else { return };
    let Some(stage) = STATE.with_borrow(|s| s.as_ref().map(|s| s.stage.clone())) else { return };
    let now = stage.now_ms();
    let Some((key, kind)) = lock(&stage.sim).widgets.get(index).map(|w| (w.key, w.kind)) else { return };
    match kind {
        Kind::Field if code == EN_CHANGE_CODE => {
            let mut text = [0u16; 128];
            // SAFETY: lparam is the edit control; the length bounds the write.
            let len = unsafe { GetWindowTextW(lparam as HWND, text.as_mut_ptr(), text.len() as i32) };
            lock(&stage.sim).field = String::from_utf16_lossy(&text[..len.max(0) as usize]);
        }
        Kind::Button | Kind::Menu if code == 0 => {
            lock(&stage.sim).press(key, now);
            sync(hwnd);
        }
        _ => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => command(hwnd, wparam, lparam),
        WM_PAINT => paint(hwnd),
        WM_TIMER => {
            let changed = STATE.with_borrow(|s| s.as_ref().map(|s| lock(&s.stage.sim).tick(s.stage.now_ms())));
            if changed == Some(true) {
                sync(hwnd);
            }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = ((lparam & 0xFFFF) as i16 as i32, ((lparam >> 16) & 0xFFFF) as i16 as i32);
            STATE.with_borrow(|s| {
                if let Some(s) = s {
                    lock(&s.stage.sim).click(x, y, s.stage.now_ms());
                }
            });
            sync(hwnd);
        }
        WM_SYNC => {
            sync(hwnd);
            // SAFETY: our own window.
            unsafe { UpdateWindow(hwnd) };
        }
        WM_FLASH => {
            STATE.with_borrow_mut(|s| {
                if let Some(s) = s {
                    s.flash = !s.flash;
                }
            });
            // SAFETY: our own window.
            unsafe {
                InvalidateRect(hwnd, std::ptr::null(), 0);
                UpdateWindow(hwnd);
            }
        }
        // SAFETY: our own window; the timer and font die with it.
        WM_CLOSE => unsafe {
            KillTimer(hwnd, 1);
            DestroyWindow(hwnd);
        },
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        // SAFETY: the default handling of a message we do not use.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    0
}

/// Create the window and its controls on the calling thread.
fn create(sim: &Sim) -> Result<(HWND, HFONT, (i32, i32))> {
    static REGISTER: Once = Once::new();
    let class = wide("KratosGym");
    // SAFETY: plain Win32 window creation; every string outlives its call.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        REGISTER.call_once(|| {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(proc),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                hbrBackground: (COLOR_WINDOW + 1) as usize as _,
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
        });
        let has_menu = sim.widgets.iter().any(|w| w.kind == Kind::Menu);
        let menu = if has_menu {
            let (bar, file) = (CreateMenu(), CreatePopupMenu());
            for (i, w) in sim.widgets.iter().enumerate().filter(|(_, w)| w.kind == Kind::Menu) {
                // mnemonics, so the keyboard works the menu too
                let text = w.label.replace("PDF", "&PDF").replace("PNG", "P&NG");
                AppendMenuW(file, MF_STRING, FIRST_ID + i, wide(&text).as_ptr());
            }
            AppendMenuW(bar, MF_POPUP | MF_STRING, file as usize, wide("&File").as_ptr());
            bar
        } else {
            std::ptr::null_mut()
        };
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let mut outer = RECT { left: 0, top: 0, right: WIDTH, bottom: HEIGHT };
        AdjustWindowRectEx(&mut outer, style, i32::from(has_menu), WS_EX_TOPMOST);
        let title = wide(&sim.task.title());
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            class.as_ptr(),
            title.as_ptr(),
            style | WS_VISIBLE,
            80,
            80,
            outer.right - outer.left,
            outer.bottom - outer.top,
            std::ptr::null_mut(),
            menu,
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(KratosError::Backend("the gym window could not be created (no desktop?)".into()));
        }
        let font = CreateFontW(-18, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
        for (i, w) in sim.widgets.iter().enumerate() {
            let (kind, style) = match w.kind {
                Kind::Button => ("BUTTON", 0),
                Kind::Field => ("EDIT", WS_BORDER),
                Kind::Label => ("STATIC", 0),
                Kind::Menu | Kind::Painted => continue,
            };
            let text = wide(if w.kind == Kind::Field { "" } else { w.label });
            let [x, y, width, height] = w.rect;
            let child = CreateWindowExW(
                0,
                wide(kind).as_ptr(),
                text.as_ptr(),
                style | WS_CHILD | if w.visible { WS_VISIBLE } else { 0 },
                x,
                y,
                width,
                height,
                hwnd,
                (FIRST_ID + i) as _,
                instance,
                std::ptr::null(),
            );
            SendMessageW(child, WM_SETFONT, font as usize, 1);
        }
        let mut origin = POINT { x: 0, y: 0 };
        ClientToScreen(hwnd, &mut origin);
        SetTimer(hwnd, 1, 50, None);
        SetForegroundWindow(hwnd);
        UpdateWindow(hwnd);
        Ok((hwnd, font, (origin.x, origin.y)))
    }
}

/// One open gym window; it closes when dropped.
pub struct GymWindow {
    hwnd: isize,
    pub stage: Arc<Stage>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl GymWindow {
    pub fn open(sim: Sim) -> Result<Self> {
        let (ready, opened) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("kratos-gym".into())
            .spawn(move || match create(&sim) {
                Ok((hwnd, font, origin)) => {
                    let stage = Arc::new(Stage::new(Arc::new(Mutex::new(sim)), origin));
                    STATE.set(Some(State { stage: stage.clone(), flash: false, font }));
                    // the first paint ran before the state existed: paint again,
                    // or the canvas stays blank
                    // SAFETY: the window made above, on its own thread.
                    unsafe {
                        InvalidateRect(hwnd, std::ptr::null(), 1);
                        UpdateWindow(hwnd);
                    }
                    let _ = ready.send(Ok((hwnd as isize, stage)));
                    // SAFETY: the ordinary message loop of this thread's window.
                    unsafe {
                        let mut msg: MSG = std::mem::zeroed();
                        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        DeleteObject(font);
                    }
                    STATE.set(None);
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            })
            .map_err(|e| KratosError::Backend(format!("gym window thread: {e}")))?;
        let (hwnd, stage) = opened.recv().map_err(|_| KratosError::Backend("the gym window died while opening".into()))??;
        Ok(Self { hwnd, stage, thread: Some(thread) })
    }

    pub fn flash(&self) {
        // SAFETY: a posted message to our window; a dead handle is ignored.
        unsafe { PostMessageW(self.hwnd as HWND, WM_FLASH, 0, 0) };
    }

    /// Move the widget `key` to `at` (client coordinates), or hide it, and
    /// wait until Windows has done it.
    pub fn place(&self, key: &str, at: Option<[i32; 2]>) {
        {
            let mut sim = lock(&self.stage.sim);
            if let Some(w) = sim.widgets.iter_mut().find(|w| w.key == key) {
                w.visible = at.is_some();
                if let Some([x, y]) = at {
                    (w.rect[0], w.rect[1]) = (x, y);
                }
            }
        }
        // SAFETY: a sent message to our own window returns once handled.
        unsafe { SendMessageW(self.hwnd as HWND, WM_SYNC, 0, 0) };
    }

    /// Keep this window out of screen captures, as the KRATOS overlay is.
    pub fn exclude_from_capture(&self, on: bool) {
        // SAFETY: our own window.
        unsafe { SetWindowDisplayAffinity(self.hwnd as HWND, if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }) };
    }

    /// The fenced desktop for this window.
    pub fn hooks(&self) -> Arc<dyn PlatformHooks> {
        Arc::new(Fenced { inner: NativeHooks::new(), hwnd: self.hwnd, area: self.stage.area() })
    }
}

impl Drop for GymWindow {
    fn drop(&mut self) {
        // SAFETY: as in `flash`.
        unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn ours(hwnd: HWND) -> bool {
    let mut pid = 0;
    // SAFETY: a null or stale handle leaves pid at 0.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    pid == std::process::id()
}

/// Is the window under this screen point one of ours?
pub fn owns_point(x: i32, y: i32) -> bool {
    // SAFETY: takes a point by value.
    ours(unsafe { WindowFromPoint(POINT { x, y }) })
}

fn denied(what: &str) -> KratosError {
    KratosError::Denied(format!("the gym allows only its own window ({what})"))
}

/// Keys that stay inside the window: no Windows key, and nothing that closes,
/// switches away or reaches the system.
fn harmless_keys(args: &Value) -> bool {
    let mut keys: Vec<String> = args.get("key").and_then(Value::as_str).map(str::to_lowercase).into_iter().collect();
    for k in args.get("keys").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        keys.push(k.to_lowercase());
    }
    let banned = ["win", "windows", "super", "meta", "cmd", "f4", "esc", "escape", "tab", "delete", "del", "printscreen"];
    !keys.is_empty() && keys.iter().all(|k| k.split('+').all(|part| !banned.contains(&part.trim())))
}

/// The real desktop, limited to the gym window.
struct Fenced {
    inner: NativeHooks,
    hwnd: isize,
    area: Area,
}

impl Fenced {
    fn front(&self) -> Result<()> {
        // SAFETY: no pointers; asking for the foreground is harmless.
        let front = unsafe {
            SetForegroundWindow(self.hwnd as HWND);
            GetForegroundWindow()
        };
        if ours(front) {
            Ok(())
        } else {
            Err(denied("it is not in front"))
        }
    }

    fn point(&self, args: &Value) -> Result<bool> {
        let (Some(x), Some(y)) = (args.get("x").and_then(Value::as_i64), args.get("y").and_then(Value::as_i64)) else {
            return Ok(false);
        };
        if owns_point(x as i32, y as i32) {
            Ok(true)
        } else {
            Err(denied("that point is outside it"))
        }
    }

    fn picture(&self) -> Result<Observation> {
        self.front()?;
        let frame = capture::capture_area(self.area, false)?;
        Ok(Observation {
            revision: 0,
            monitor_index: 0,
            width: frame.width,
            height: frame.height,
            scale_factor: 1.0,
            cursor: frame.cursor,
            active_window: None,
            monitors: Vec::new(),
            captured_ms: 0.0,
            origin: frame.origin,
            png: capture::encode_png(&frame)?,
        })
    }
}

impl PlatformHooks for Fenced {
    fn open_target(&self, _: &str, _: &[String]) -> Result<String> {
        Err(denied("nothing is opened"))
    }

    fn open_url(&self, _: &str) -> Result<String> {
        Err(denied("nothing is opened"))
    }

    fn run_shell(&self, _: &str, _: Option<&str>) -> Result<String> {
        Err(denied("no commands"))
    }

    fn run_shell_timeout(&self, _: &str, _: Option<&str>, _: std::time::Duration) -> Result<String> {
        Err(denied("no commands"))
    }

    fn capture_screen(&self) -> Result<Observation> {
        self.picture()
    }

    fn capture_monitor(&self, _: usize) -> Result<Observation> {
        self.picture()
    }

    fn system_control(&self, op: &str, args: &Value) -> Result<Value> {
        match op {
            // pointer and keyboard only: anything that opens, closes, copies
            // or runs is not the gym's business
            "act" => {
                let kind = args.get("type").and_then(Value::as_str).unwrap_or("");
                match kind {
                    "move" | "click" | "double_click" | "scroll" => {
                        if !self.point(args)? {
                            self.front()?;
                        }
                    }
                    "type" | "wait" => self.front()?,
                    "key" | "hotkey" if harmless_keys(args) => self.front()?,
                    _ => return Err(denied(&format!("`{kind}` is not allowed"))),
                }
                self.inner.system_control(op, args)
            }
            "pointer_move" => {
                self.point(args)?;
                self.inner.system_control(op, args)
            }
            "cursor" => self.inner.system_control(op, args),
            "ui_target" | "ui_probe" | "ui_act" => {
                self.front()?;
                self.inner.system_control(op, args)
            }
            "ui_snapshot" => {
                self.front()?;
                let mut args = args.clone();
                if let Some(map) = args.as_object_mut() {
                    map.insert("hwnd".into(), json!(self.hwnd));
                }
                self.inner.system_control(op, &args)
            }
            other => Err(KratosError::NotConfigured(format!("the gym has no `{other}`"))),
        }
    }
}

/// The moving-target trials on a real window: the button is really moved, the
/// screen is really captured and the click really sent.
pub struct ScreenWorld {
    window: GymWindow,
    hooks: Arc<dyn PlatformHooks>,
    source: Box<dyn ScreenSource>,
    monitor: isize,
    /// Left, top, width, height of the captured display.
    area: Area,
    pixels: Vec<u8>,
    cursor: POINT,
}

impl ScreenWorld {
    pub fn open() -> Result<Self> {
        let mut sim = Sim::new(TaskId::Moving);
        sim.frozen = true;
        let window = GymWindow::open(sim)?;
        std::thread::sleep(Duration::from_millis(300));
        let hooks = window.hooks();
        let mut source = crate::platform::screen_source();
        let monitor = source.monitor("0");
        let mut pixels = Vec::new();
        let grab = source.grab(monitor, &mut pixels).map_err(KratosError::Backend)?;
        let mut cursor = POINT { x: 0, y: 0 };
        // SAFETY: writes one point.
        unsafe { GetCursorPos(&mut cursor) };
        Ok(Self { window, hooks, source, monitor, area: grab.area, pixels, cursor })
    }

    /// Keep the pointer off the button, so it is drawn the same every time.
    fn park_pointer(&self) {
        let o = self.window.stage.origin;
        // SAFETY: takes a point by value.
        unsafe { SetCursorPos(o.0 + WIDTH - 10, o.1 + HEIGHT - 10) };
    }
}

impl World for ScreenWorld {
    fn place(&mut self, at: Option<[i32; 2]>) {
        self.park_pointer();
        self.window.place("catch", at);
    }

    fn look(&mut self) -> std::result::Result<(FrameMeta, TileGrid), String> {
        // long enough for Windows to draw what was just changed
        std::thread::sleep(Duration::from_millis(120));
        self.source.wait(self.monitor, Duration::from_millis(30));
        let grab = self.source.grab(self.monitor, &mut self.pixels)?;
        self.area = grab.area;
        let picture = Bgra { data: &self.pixels, width: grab.width, height: grab.height };
        let grid = TileGrid::of(picture).ok_or("the screen picture is incomplete")?;
        let size = (grab.width, grab.height);
        let meta = FrameMeta {
            id: 0,
            monitor: grab.monitor,
            origin: (grab.area.x, grab.area.y),
            screen: size,
            image: size,
            captured_ms: self.window.stage.now_ms(),
        };
        Ok((meta, grid))
    }

    fn click(&mut self, (x, y): (i32, i32)) -> std::result::Result<bool, String> {
        let stage = &self.window.stage;
        let before = lock(&stage.sim).pressed.len();
        self.hooks.system_control("act", &json!({ "type": "click", "x": x, "y": y })).map_err(|e| e.to_string())?;
        let since = Instant::now();
        while lock(&stage.sim).pressed.len() == before && since.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(lock(&stage.sim).pressed.len() > before)
    }

    fn aim(&self, at: [i32; 2]) -> (f32, f32) {
        let o = self.window.stage.origin;
        let axis = |v: i32, start: i32, size: i32| (v - start) as f32 * 1000.0 / size.max(1) as f32;
        (axis(o.0 + at[0] + 80, self.area.x, self.area.w), axis(o.1 + at[1] + 20, self.area.y, self.area.h))
    }

    fn now_ms(&self) -> u64 {
        self.window.stage.now_ms()
    }

    fn wait(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

impl Drop for ScreenWorld {
    fn drop(&mut self) {
        self.source.release();
        // SAFETY: puts the pointer back where it was.
        unsafe { SetCursorPos(self.cursor.x, self.cursor.y) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_in_window_input_passes_the_fence() {
        assert!(harmless_keys(&json!({ "keys": ["alt", "f"] })));
        assert!(harmless_keys(&json!({ "key": "p" })));
        for bad in [json!({ "keys": ["win", "r"] }), json!({ "keys": ["alt", "f4"] }), json!({ "key": "Alt+Tab" }), json!({})] {
            assert!(!harmless_keys(&bad), "{bad}");
        }
    }
}
