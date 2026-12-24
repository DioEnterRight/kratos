//! UI Automation backend: element grounding without screenshots.
//!
//! * A dedicated **MTA worker thread** owns `IUIAutomation` (CUIAutomation8)
//!   with 1.5 s connection/transaction timeouts. Callers wait on a reply
//!   channel with their own deadline; a provider that hangs past it gets its
//!   worker abandoned (the next call starts a fresh one), so a bad app can
//!   never freeze KRATOS.
//! * A walk is **one cross-process call**: `BuildUpdatedCache` on the window
//!   root with an `IUIAutomationCacheRequest` (`TreeScope_Subtree`, control
//!   view, on-screen only) that prefetches Name, ControlType, AutomationId,
//!   ClassName, BoundingRectangle, IsEnabled, IsOffscreen, focus, IsPassword,
//!   pattern availability and pattern state. The worker keeps the live
//!   elements of the last walk so `ui_act` by snapshot id needs no search.
//! * Re-finding an element (UI-map hit, stale snapshot) is one
//!   provider-side `FindAll(TreeScope_Descendants)` with a property
//!   condition, never a tree walk in our process.
//! * Actions go through Invoke / Value / Toggle / SelectionItem /
//!   ExpandCollapse / Scroll / ScrollItem patterns. When no pattern fits the
//!   reply names the input fallback (`pointer`, `keyboard`, `wheel`) and the
//!   engine drives SendInput behind the ghost cursor.
//! * A **WinEvent hook thread** (`SetWinEventHook`, out of context) counts
//!   foreground switches everywhere and structure / change events of the
//!   target process; the engine uses the counters to invalidate snapshots
//!   and to verify actions without asking a model.

use kratos_actions::uia::{
    compare_value, control_type_for_role, pat, role_from_control_type, ActReply, ElementRequest, Probe, RawElement, RawTree,
    SnapshotRequest, UiAction, UiEvents, UiTarget, UiWindow, MAX_RAW_ELEMENTS, NO_ANSWER, SHOWN_VALUE_CHARS,
};
use kratos_core::gate::Control;
use kratos_core::{KratosError, Result};
use serde_json::Value;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationScrollItemPattern, IUIAutomationScrollPattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern, PropertyConditionFlags_IgnoreCase,
    ScrollAmount, ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount, SetWinEventHook, TreeScope_Descendants,
    TreeScope_Element, TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
    UIA_ControlTypePropertyId, UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_ExpandCollapsePatternId,
    UIA_HasKeyboardFocusPropertyId, UIA_InvokePatternId, UIA_IsEnabledPropertyId, UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsInvokePatternAvailablePropertyId, UIA_IsKeyboardFocusablePropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_IsRangeValuePatternAvailablePropertyId, UIA_IsScrollItemPatternAvailablePropertyId, UIA_IsScrollPatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId, UIA_IsValuePatternAvailablePropertyId,
    UIA_NamePropertyId, UIA_ProcessIdPropertyId, UIA_ScrollItemPatternId, UIA_ScrollPatternId, UIA_SelectionItemIsSelectedPropertyId,
    UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId, UIA_ValueIsReadOnlyPropertyId, UIA_ValuePatternId,
    UIA_ValueValuePropertyId, UnhookWinEvent, HWINEVENTHOOK, UIA_PROPERTY_ID,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, IsWindow, KillTimer, PeekMessageW, PostThreadMessageW, SetTimer,
    EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_INVOKED, EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_REORDER,
    EVENT_OBJECT_SHOW, EVENT_OBJECT_STATECHANGE, EVENT_SYSTEM_FOREGROUND, MSG, PM_NOREMOVE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WM_APP, WM_TIMER,
};

/// Deadline for one walk (large browser pages take a few hundred ms).
const SNAPSHOT_TIMEOUT: Duration = Duration::from_millis(2500);
/// Deadline for one pattern action.
const ACT_TIMEOUT: Duration = Duration::from_millis(1500);
/// Deadline for one probe.
const PROBE_TIMEOUT: Duration = Duration::from_millis(400);
/// Deadline for asking a slow app once more what is under the pointer.
const SECOND_TIMEOUT: Duration = Duration::from_millis(1200);
/// UIA's own cross-process timeouts (ms).
const UIA_TIMEOUT_MS: u32 = 1500;
/// Object hooks are dropped after this long without a UIA call.
const HOOK_IDLE: Duration = Duration::from_secs(120);

/// `idObject` of the caret and the mouse cursor (their events are noise).
const OBJID_CARET: i32 = -8;
const OBJID_CURSOR: i32 = -9;
/// Thread message: retarget the object hooks to process `wParam`.
const WM_RETARGET: u32 = WM_APP + 0x51;

// ---------------------------------------------------------------------------
// WinEvent counters
// ---------------------------------------------------------------------------

static HOOKED_PID: AtomicU32 = AtomicU32::new(0);
static STRUCTURE_GEN: AtomicU64 = AtomicU64::new(0);
static CHANGE_GEN: AtomicU64 = AtomicU64::new(0);
static FOREGROUND_GEN: AtomicU64 = AtomicU64::new(0);
/// Milliseconds since `EPOCH` of the last UIA call (idle unhooking).
static LAST_USE_MS: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<Instant> = OnceLock::new();
/// Thread id of the hook thread, once it runs.
static HOOK_THREAD: OnceLock<u32> = OnceLock::new();

fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn touch() {
    LAST_USE_MS.store(now_ms(), Ordering::Relaxed);
}

/// WinEvent callback (runs on the hook thread's message loop).
unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    _hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        FOREGROUND_GEN.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if id_object == OBJID_CARET || id_object == OBJID_CURSOR {
        return;
    }
    match event {
        EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_REORDER => {
            STRUCTURE_GEN.fetch_add(1, Ordering::Relaxed);
        }
        _ => {
            CHANGE_GEN.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn hook(min: u32, max: u32, pid: u32, flags: u32) -> Option<HWINEVENTHOOK> {
    // SAFETY: out-of-context hook with a plain `extern "system"` callback;
    // the hook thread pumps messages and unhooks before it re-hooks.
    let h = unsafe { SetWinEventHook(min, max, None, Some(on_win_event), pid, 0, flags) };
    (!h.is_invalid()).then_some(h)
}

fn unhook_all(hooks: &mut Vec<HWINEVENTHOOK>) {
    for h in hooks.drain(..) {
        // SAFETY: each handle came from SetWinEventHook on this thread.
        unsafe {
            let _ = UnhookWinEvent(h);
        }
    }
}

/// The hook thread: a foreground hook for the whole session plus object
/// hooks for the current target process (skipping the noisy
/// EVENT_OBJECT_LOCATIONCHANGE), dropped again after two idle minutes.
fn hook_thread(ready: Sender<u32>) {
    // SAFETY: plain thread queries; PeekMessageW creates this thread's queue
    // so PostThreadMessageW cannot race it.
    let tid = unsafe {
        let mut msg: MSG = std::mem::zeroed();
        PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
        GetCurrentThreadId()
    };
    let foreground = hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
    let _ = ready.send(tid);
    // SAFETY: a thread timer (no window) posting WM_TIMER to this queue.
    let timer = unsafe { SetTimer(std::ptr::null_mut(), 0, 30_000, None) };
    let mut objects: Vec<HWINEVENTHOOK> = Vec::new();
    loop {
        // SAFETY: standard message loop on this thread's queue.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        let got = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if got <= 0 {
            break;
        }
        match msg.message {
            WM_RETARGET => {
                let pid = msg.wParam as u32;
                unhook_all(&mut objects);
                if pid != 0 {
                    let flags = WINEVENT_OUTOFCONTEXT;
                    objects.extend(hook(EVENT_OBJECT_CREATE, EVENT_OBJECT_STATECHANGE, pid, flags));
                    objects.extend(hook(EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_INVOKED, pid, flags));
                }
                HOOKED_PID.store(if objects.is_empty() { 0 } else { pid }, Ordering::SeqCst);
            }
            WM_TIMER => {
                let idle = now_ms().saturating_sub(LAST_USE_MS.load(Ordering::Relaxed));
                if !objects.is_empty() && idle > HOOK_IDLE.as_millis() as u64 {
                    unhook_all(&mut objects);
                    HOOKED_PID.store(0, Ordering::SeqCst);
                }
            }
            _ => {}
        }
    }
    unhook_all(&mut objects);
    if let Some(h) = foreground {
        // SAFETY: handle from SetWinEventHook on this thread.
        unsafe {
            let _ = UnhookWinEvent(h);
        }
    }
    if timer != 0 {
        // SAFETY: the timer was created on this thread with no window.
        unsafe { KillTimer(std::ptr::null_mut(), timer) };
    }
}

fn hook_thread_id() -> Option<u32> {
    if let Some(tid) = HOOK_THREAD.get() {
        return Some(*tid);
    }
    static STARTING: Mutex<()> = Mutex::new(());
    let _guard = STARTING.lock().ok()?;
    if let Some(tid) = HOOK_THREAD.get() {
        return Some(*tid);
    }
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name("kratos-winevent".into()).spawn(move || hook_thread(tx)).ok()?;
    let tid = rx.recv_timeout(Duration::from_secs(2)).ok()?;
    let _ = HOOK_THREAD.set(tid);
    Some(tid)
}

/// Point the object hooks at `pid` (waits ≤ 100 ms for the hook thread).
fn watch_process(pid: u32) {
    touch();
    if pid == 0 || HOOKED_PID.load(Ordering::SeqCst) == pid {
        return;
    }
    let Some(tid) = hook_thread_id() else { return };
    // SAFETY: posting a thread message with plain integer parameters.
    if unsafe { PostThreadMessageW(tid, WM_RETARGET, pid as usize, 0) } == 0 {
        return;
    }
    let until = Instant::now() + Duration::from_millis(100);
    while HOOKED_PID.load(Ordering::SeqCst) != pid && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn events() -> UiEvents {
    // SAFETY: plain query.
    let fg = unsafe { GetForegroundWindow() };
    UiEvents {
        hooked_pid: HOOKED_PID.load(Ordering::SeqCst),
        structure_gen: STRUCTURE_GEN.load(Ordering::SeqCst),
        change_gen: CHANGE_GEN.load(Ordering::SeqCst),
        foreground_gen: FOREGROUND_GEN.load(Ordering::SeqCst),
        foreground_hwnd: fg as i64,
    }
}

// ---------------------------------------------------------------------------
// Target window
// ---------------------------------------------------------------------------

fn pid_of(hwnd: isize) -> u32 {
    let mut pid = 0u32;
    // SAFETY: read-only query; an invalid handle leaves pid at 0.
    unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
    pid
}

fn window_of(hwnd: isize) -> UiWindow {
    let pid = pid_of(hwnd);
    let area = super::windows_mgmt::frame_area(hwnd as _);
    UiWindow {
        hwnd: hwnd as i64,
        pid,
        process: super::windows_mgmt::process_exe_name(pid),
        class: super::windows_mgmt::window_class(hwnd as _),
        title: super::windows_mgmt::window_title(hwnd as _),
        rect: [area.x, area.y, area.w, area.h],
    }
}

/// The foreground window unless it is KRATOS itself (the HUD had focus when
/// the user spoke or typed); then the front-most app window behind it.
fn target_window() -> Result<UiWindow> {
    // SAFETY: plain queries.
    let (own, fg) = unsafe { (GetCurrentProcessId(), GetForegroundWindow()) };
    let fg = fg as isize;
    if fg != 0 && pid_of(fg) != own && !super::windows_mgmt::is_shell_window(fg as _) {
        return Ok(window_of(fg));
    }
    super::windows_mgmt::front_app_window()
        .map(|h| window_of(h as isize))
        .ok_or_else(|| KratosError::Denied("no application window to read (only the desktop or KRATOS is open)".into()))
}

/// Refuse KRATOS's own windows: nothing may press the HUD's controls.
fn foreign_window(hwnd: i64) -> Result<u32> {
    // SAFETY: plain queries.
    let (valid, own) = unsafe { (IsWindow(hwnd as isize as _) != 0, GetCurrentProcessId()) };
    if !valid {
        return Err(KratosError::Denied("that window has closed; take a new ui_snapshot".into()));
    }
    let pid = pid_of(hwnd as isize);
    // `kratos mcp` and the command line are processes of their own, but the HUD is no less ours
    let class = super::windows_mgmt::window_class(hwnd as isize as _);
    if pid == own || class == crate::platform::HUD_WINDOW_CLASS || class == crate::hud::orb::ORB_WINDOW_CLASS {
        return Err(KratosError::Denied("KRATOS does not operate its own windows through UI Automation".into()));
    }
    Ok(pid)
}

// ---------------------------------------------------------------------------
// The MTA worker
// ---------------------------------------------------------------------------

type Reply<T> = Sender<Result<T>>;

enum Job {
    Snapshot(SnapshotRequest, UiWindow, Reply<RawTree>),
    Act(ElementRequest, Arc<AtomicU8>, Reply<ActReply>),
    Probe(ElementRequest, Reply<Probe>),
    /// The control at a point, or the one with the keyboard.
    ControlAt(Option<(i32, i32)>, Reply<Control>),
}

/// How far an [`Job::Act`] got. The caller that gives up waiting takes a job
/// that has not started yet back; one that is under way cannot be.
const QUEUED: u8 = 0;
const ACTING: u8 = 1;
const TAKEN_BACK: u8 = 2;

static WORKER: Mutex<Option<Sender<Job>>> = Mutex::new(None);

/// Live elements of the last walk, for acting by snapshot id.
struct Held {
    seq: u64,
    hwnd: i64,
    pid: u32,
    structure_gen: u64,
    elements: Vec<IUIAutomationElement>,
}

struct Worker {
    uia: IUIAutomation,
    walk: IUIAutomationCacheRequest,
    one: IUIAutomationCacheRequest,
    seq: u64,
    held: Option<Held>,
    last: Option<(i64, kratos_actions::uia::Locator, IUIAutomationElement)>,
}

const PROPS: [UIA_PROPERTY_ID; 22] = [
    UIA_NamePropertyId,
    UIA_ControlTypePropertyId,
    UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsEnabledPropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_IsKeyboardFocusablePropertyId,
    UIA_IsPasswordPropertyId,
    UIA_ProcessIdPropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsScrollPatternAvailablePropertyId,
    UIA_IsScrollItemPatternAvailablePropertyId,
    UIA_IsRangeValuePatternAvailablePropertyId,
    UIA_ValueValuePropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
];

/// Extra state properties prefetched alongside [`PROPS`].
const STATE_PROPS: [UIA_PROPERTY_ID; 2] = [UIA_SelectionItemIsSelectedPropertyId, UIA_ValueIsReadOnlyPropertyId];

fn backend(e: windows::core::Error) -> KratosError {
    KratosError::Backend(format!("UI Automation: {}", e.message()))
}

fn hwnd(h: i64) -> HWND {
    HWND(h as isize as *mut core::ffi::c_void)
}

fn clip(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        text
    } else {
        text.chars().take(max).collect()
    }
}

fn rect_of(r: RECT) -> [i32; 4] {
    [r.left, r.top, (r.right - r.left).max(0), (r.bottom - r.top).max(0)]
}

/// Cached properties of one element.
struct Props {
    name: String,
    role: &'static str,
    automation_id: String,
    class_name: String,
    rect: [i32; 4],
    enabled: bool,
    offscreen: bool,
    focused: bool,
    focusable: bool,
    password: bool,
    process_id: u32,
    patterns: u16,
    /// All of it; replies carry the start only.
    value: Option<String>,
    read_only: bool,
    toggle: Option<i32>,
    expanded: Option<i32>,
    selected: Option<bool>,
}

fn cached_value(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<VARIANT> {
    // SAFETY: COM call on an element whose cache holds `id`.
    unsafe { el.GetCachedPropertyValue(id) }.ok()
}

fn cached_bool(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> bool {
    cached_value(el, id).and_then(|v| bool::try_from(&v).ok()).unwrap_or(false)
}

fn cached_i32(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<i32> {
    cached_value(el, id).and_then(|v| i32::try_from(&v).ok())
}

fn read_props(el: &IUIAutomationElement) -> Props {
    // SAFETY: cached getters on an element built with a cache request that
    // holds every property read here; failures fall back to defaults.
    let (name, control_type, automation_id, class_name, rect, enabled, offscreen, focused, focusable, password, process_id) = unsafe {
        (
            el.CachedName().map(|b| b.to_string()).unwrap_or_default(),
            el.CachedControlType().map(|c| c.0).unwrap_or(0),
            el.CachedAutomationId().map(|b| b.to_string()).unwrap_or_default(),
            el.CachedClassName().map(|b| b.to_string()).unwrap_or_default(),
            el.CachedBoundingRectangle().map(rect_of).unwrap_or_default(),
            el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
            el.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false),
            el.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
            el.CachedIsKeyboardFocusable().map(|b| b.as_bool()).unwrap_or(false),
            el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false),
            el.CachedProcessId().map(|p| p as u32).unwrap_or(0),
        )
    };
    let mut patterns = 0u16;
    for (id, bit) in [
        (UIA_IsInvokePatternAvailablePropertyId, pat::INVOKE),
        (UIA_IsValuePatternAvailablePropertyId, pat::VALUE),
        (UIA_IsTogglePatternAvailablePropertyId, pat::TOGGLE),
        (UIA_IsSelectionItemPatternAvailablePropertyId, pat::SELECTION_ITEM),
        (UIA_IsExpandCollapsePatternAvailablePropertyId, pat::EXPAND_COLLAPSE),
        (UIA_IsScrollPatternAvailablePropertyId, pat::SCROLL),
        (UIA_IsScrollItemPatternAvailablePropertyId, pat::SCROLL_ITEM),
        (UIA_IsRangeValuePatternAvailablePropertyId, pat::RANGE_VALUE),
    ] {
        if cached_bool(el, id) {
            patterns |= bit;
        }
    }
    let value = (patterns & pat::VALUE != 0 && !password)
        .then(|| cached_value(el, UIA_ValueValuePropertyId).and_then(|v| BSTR::try_from(&v).ok()).map(|b| b.to_string()))
        .flatten();
    let read_only = patterns & pat::VALUE != 0 && cached_bool(el, UIA_ValueIsReadOnlyPropertyId);
    let toggle = (patterns & pat::TOGGLE != 0).then(|| cached_i32(el, UIA_ToggleToggleStatePropertyId)).flatten();
    let expanded =
        (patterns & pat::EXPAND_COLLAPSE != 0).then(|| cached_i32(el, UIA_ExpandCollapseExpandCollapseStatePropertyId)).flatten();
    let selected = (patterns & pat::SELECTION_ITEM != 0).then(|| cached_bool(el, UIA_SelectionItemIsSelectedPropertyId));
    Props {
        name,
        role: role_from_control_type(control_type),
        automation_id,
        class_name,
        rect,
        enabled,
        offscreen,
        focused,
        focusable,
        password,
        process_id,
        patterns,
        value,
        read_only,
        toggle,
        expanded,
        selected,
    }
}

fn cache_request(uia: &IUIAutomation, scope_subtree: bool) -> windows::core::Result<IUIAutomationCacheRequest> {
    // SAFETY: COM calls on a live IUIAutomation from this MTA thread.
    unsafe {
        let cr = uia.CreateCacheRequest()?;
        for id in PROPS.iter().chain(STATE_PROPS.iter()) {
            cr.AddProperty(*id)?;
        }
        if scope_subtree {
            cr.SetTreeScope(TreeScope_Subtree)?;
            let on_screen = uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
            let filter = uia.CreateAndCondition(&uia.ControlViewCondition()?, &on_screen)?;
            cr.SetTreeFilter(&filter)?;
        } else {
            cr.SetTreeScope(TreeScope_Element)?;
        }
        Ok(cr)
    }
}

impl Worker {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: creating the UIA client on this (MTA) thread.
        let uia: IUIAutomation = unsafe {
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))?
        };
        if let Ok(u2) = uia.cast::<IUIAutomation2>() {
            // SAFETY: plain setters on the client.
            unsafe {
                let _ = u2.SetConnectionTimeout(UIA_TIMEOUT_MS);
                let _ = u2.SetTransactionTimeout(UIA_TIMEOUT_MS);
            }
        }
        let walk = cache_request(&uia, true)?;
        let one = cache_request(&uia, false)?;
        Ok(Self { uia, walk, one, seq: 0, held: None, last: None })
    }

    fn snapshot(&mut self, req: &SnapshotRequest, window: UiWindow) -> Result<RawTree> {
        let started = Instant::now();
        let max = if req.max_raw == 0 { MAX_RAW_ELEMENTS } else { req.max_raw.min(MAX_RAW_ELEMENTS) };
        let structure_gen = STRUCTURE_GEN.load(Ordering::SeqCst);
        // SAFETY: COM calls on this MTA thread; one cross-process round trip
        // fills the whole cached subtree.
        let root =
            unsafe { self.uia.ElementFromHandle(hwnd(window.hwnd)).and_then(|r| r.BuildUpdatedCache(&self.walk)) }.map_err(backend)?;
        let mut elements = Vec::new();
        let mut live = Vec::new();
        let mut truncated = false;
        // pre-order DFS over the cached children
        let mut stack: Vec<(IUIAutomationElement, Option<u32>, u16)> = vec![(root, None, 0)];
        while let Some((el, parent, depth)) = stack.pop() {
            if elements.len() >= max {
                truncated = true;
                break;
            }
            let index = elements.len() as u32;
            let p = read_props(&el);
            elements.push(RawElement {
                index,
                parent,
                depth,
                role: p.role.to_string(),
                name: p.name,
                automation_id: p.automation_id,
                class_name: p.class_name,
                rect: p.rect,
                enabled: p.enabled,
                offscreen: p.offscreen,
                focused: p.focused,
                focusable: p.focusable,
                password: p.password,
                patterns: p.patterns,
                value: p.value.map(|v| clip(v, SHOWN_VALUE_CHARS)),
                toggle: p.toggle,
                expanded: p.expanded,
                selected: p.selected,
            });
            // SAFETY: cached tree navigation, no cross-process call.
            if let Ok(children) = unsafe { el.GetCachedChildren() } {
                let n = unsafe { children.Length() }.unwrap_or(0);
                for i in (0..n).rev() {
                    // SAFETY: index within the array length.
                    if let Ok(child) = unsafe { children.GetElement(i) } {
                        stack.push((child, Some(index), depth.saturating_add(1)));
                    }
                }
            }
            live.push(el);
        }
        self.seq += 1;
        self.held = Some(Held { seq: self.seq, hwnd: window.hwnd, pid: window.pid, structure_gen, elements: live });
        self.last = None;
        Ok(RawTree { seq: self.seq, window, elements, structure_gen, walk_ms: started.elapsed().as_secs_f64() * 1000.0, truncated })
    }

    fn alive(el: &IUIAutomationElement) -> bool {
        // SAFETY: a cheap current-property read; fails for vanished elements.
        unsafe { el.CurrentProcessId() }.is_ok()
    }

    fn condition(&self, id: UIA_PROPERTY_ID, value: &VARIANT, ignore_case: bool) -> windows::core::Result<IUIAutomationCondition> {
        // SAFETY: condition factory on the live client.
        unsafe {
            if ignore_case {
                self.uia.CreatePropertyConditionEx(id, value, PropertyConditionFlags_IgnoreCase)
            } else {
                self.uia.CreatePropertyCondition(id, value)
            }
        }
    }

    /// One provider-side search for the locator's conditions.
    fn search(&self, req: &ElementRequest, by_name: bool) -> windows::core::Result<Option<IUIAutomationElement>> {
        let loc = &req.locator;
        let mut cond = self.condition(UIA_IsOffscreenPropertyId, &VARIANT::from(false), false)?;
        // SAFETY: condition building and one FindAll on this MTA thread.
        unsafe {
            cond = self.uia.CreateAndCondition(&self.uia.ControlViewCondition()?, &cond)?;
            if let Some(ct) = control_type_for_role(&loc.role) {
                cond = self.uia.CreateAndCondition(&cond, &self.condition(UIA_ControlTypePropertyId, &VARIANT::from(ct), false)?)?;
            }
            let key = if by_name {
                self.condition(UIA_NamePropertyId, &VARIANT::from(loc.name.as_str()), true)?
            } else {
                self.condition(UIA_AutomationIdPropertyId, &VARIANT::from(loc.automation_id.as_str()), false)?
            };
            cond = self.uia.CreateAndCondition(&cond, &key)?;
            let root = self.uia.ElementFromHandle(hwnd(req.hwnd))?;
            let found = root.FindAll(TreeScope_Descendants, &cond)?;
            // the n-th match or none: the last one of a shorter list is another row
            let n = found.Length()?;
            let ordinal = i32::try_from(loc.ordinal).unwrap_or(i32::MAX);
            if ordinal >= n {
                return Ok(None);
            }
            found.GetElement(ordinal).map(Some)
        }
    }

    fn parent(&self, el: &IUIAutomationElement) -> Option<IUIAutomationElement> {
        // SAFETY: one navigation step on this MTA thread; the root has no parent.
        unsafe { self.uia.ControlViewWalker().and_then(|w| w.GetParentElementBuildCache(el, &self.one)) }.ok()
    }

    /// Name of the list row or table line an element stands in.
    fn row_of(&self, el: &IUIAutomationElement) -> String {
        let mut at = self.parent(el);
        for _ in 0..5 {
            let Some(up) = at else { break };
            let p = read_props(&up);
            if matches!(p.role, "listitem" | "dataitem" | "treeitem") && !p.name.trim().is_empty() {
                return clip(p.name, SHOWN_VALUE_CHARS);
            }
            at = self.parent(&up);
        }
        String::new()
    }

    /// Something inside `el` has the keyboard (an editor's text area, a combo box's field).
    fn holds_focus(&self, el: &IUIAutomationElement) -> bool {
        // SAFETY: COM calls on this MTA thread.
        let mut at = unsafe { self.uia.GetFocusedElementBuildCache(&self.one) }.ok();
        for _ in 0..7 {
            let Some(up) = at else { return false };
            // SAFETY: as above.
            if unsafe { self.uia.CompareElements(&up, el) }.is_ok_and(|same| same.as_bool()) {
                return true;
            }
            at = self.parent(&up);
        }
        false
    }

    /// The control a click or key would press. The text inside a button
    /// counts as that button, a column of a file list as its row. An app that
    /// does not answer is an error, never a blank spot.
    fn control_at(&self, point: Option<(i32, i32)>) -> Result<Control> {
        // SAFETY: COM calls on this MTA thread.
        let hit = unsafe {
            match point {
                Some((x, y)) => self.uia.ElementFromPointBuildCache(POINT { x, y }, &self.one),
                None => self.uia.GetFocusedElementBuildCache(&self.one),
            }
        };
        let hit = hit.map_err(backend)?;
        let own = read_props(&hit);
        // SAFETY: one property read; only the field with the keyboard is asked.
        let multiline = own.role == "edit"
            && point.is_none()
            && unsafe { hit.CurrentAriaProperties() }.is_ok_and(|p| p.to_string().contains("multiline=true"));
        // Explorer's columns are fields called "Name" with ids like System.ItemNameDisplay
        let column = own.role == "edit" && own.automation_id.starts_with("System.");
        let mut found = Control { name: own.name, role: own.role.to_string(), value: own.value, multiline };
        if column || matches!(own.role, "text" | "image" | "group" | "custom" | "pane") {
            let mut at = self.parent(&hit);
            for _ in 0..4 {
                let Some(up) = at else { break };
                let p = read_props(&up);
                if matches!(p.role, "button" | "splitbutton" | "link" | "menuitem" | "listitem" | "dataitem" | "checkbox" | "tabitem") {
                    let name = if p.name.trim().is_empty() { found.name.clone() } else { p.name };
                    found = Control { name, role: p.role.to_string(), ..Control::default() };
                    break;
                }
                at = self.parent(&up);
            }
        }
        Ok(found)
    }

    fn resolve(&mut self, req: &ElementRequest) -> Result<Option<IUIAutomationElement>> {
        let pid = foreign_window(req.hwnd)?;
        watch_process(pid);
        if let (Some(seq), Some(index), Some(held)) = (req.seq, req.index, self.held.as_ref()) {
            let current = held.seq == seq
                && held.hwnd == req.hwnd
                && HOOKED_PID.load(Ordering::SeqCst) == held.pid
                && STRUCTURE_GEN.load(Ordering::SeqCst) == held.structure_gen;
            if current {
                if let Some(el) = held.elements.get(index as usize).filter(|e| Self::alive(e)).cloned() {
                    // verification probes after the action find it here even once the layout moved
                    self.last = Some((req.hwnd, req.locator.clone(), el.clone()));
                    return Ok(Some(el));
                }
            }
        }
        if let Some((h, loc, el)) = &self.last {
            if *h == req.hwnd && *loc == req.locator && Self::alive(el) {
                return Ok(Some(el.clone()));
            }
        }
        if !req.locator.is_usable() {
            return Ok(None);
        }
        let mut found = None;
        if !req.locator.automation_id.is_empty() {
            found = self.search(req, false).map_err(backend)?;
        }
        if found.is_none() && !req.locator.name.trim().is_empty() {
            found = self.search(req, true).map_err(backend)?;
        }
        if let Some(el) = &found {
            self.last = Some((req.hwnd, req.locator.clone(), el.clone()));
        }
        Ok(found)
    }

    fn refreshed(&self, el: &IUIAutomationElement) -> Result<(IUIAutomationElement, Props)> {
        // SAFETY: one cross-process call refreshing the element's cache.
        let fresh = unsafe { el.BuildUpdatedCache(&self.one) }.map_err(backend)?;
        let props = read_props(&fresh);
        Ok((fresh, props))
    }

    fn probe(&mut self, req: &ElementRequest) -> Result<Probe> {
        let Some(el) = self.resolve(req)? else {
            return Ok(Probe { exists: false, events: events(), ..Probe::default() });
        };
        let (_, p) = match self.refreshed(&el) {
            Ok(r) => r,
            Err(_) => return Ok(Probe { exists: false, events: events(), ..Probe::default() }),
        };
        let pressed = matches!(p.role, "button" | "splitbutton" | "link" | "menuitem" | "checkbox" | "radio" | "image");
        let row = if req.context && pressed { self.row_of(&el) } else { String::new() };
        let focused = p.focused || (req.context && !pressed && self.holds_focus(&el));
        // compared here, where the whole value is; only its start travels
        let compared = req.expect.as_deref().and_then(|want| p.value.as_deref().map(|value| compare_value(want, value)));
        Ok(Probe {
            exists: true,
            name: p.name,
            role: p.role.to_string(),
            enabled: p.enabled,
            focused,
            password: p.password,
            patterns: p.patterns,
            value: p.value.map(|v| clip(v, SHOWN_VALUE_CHARS)),
            value_is: compared.map(|c| c.0),
            value_has: compared.map(|c| c.1),
            row,
            toggle: p.toggle,
            expanded: p.expanded,
            selected: p.selected,
            rect: p.rect,
            process_id: p.process_id,
            events: events(),
        })
    }

    fn act(&mut self, req: &ElementRequest, phase: &AtomicU8) -> Result<ActReply> {
        let el = self.resolve(req)?.ok_or_else(|| KratosError::Denied("the element is gone; take a new ui_snapshot".into()))?;
        let (el, p) = self.refreshed(&el)?;
        if phase.compare_exchange(QUEUED, ACTING, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Err(KratosError::Denied("the caller gave up waiting; nothing was pressed".into()));
        }
        let action = req.action.unwrap_or(UiAction::Click);
        let rect = p.rect;
        let done = |method: &str| Ok(ActReply { performed: true, method: method.into(), rect });
        let fallback = |method: &str| Ok(ActReply { performed: false, method: method.into(), rect });
        let has = |bit: u16| p.patterns & bit != 0;
        // SAFETY (whole match): pattern calls on this MTA thread against an
        // element freshly resolved in the target process.
        match action {
            UiAction::Click | UiAction::Invoke => {
                if has(pat::INVOKE) {
                    unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).and_then(|x| x.Invoke()) }
                        .map_err(backend)?;
                    done("invoke")
                } else if has(pat::TOGGLE) {
                    unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).and_then(|x| x.Toggle()) }
                        .map_err(backend)?;
                    done("toggle")
                } else if has(pat::SELECTION_ITEM) {
                    unsafe {
                        el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).and_then(|x| x.Select())
                    }
                    .map_err(backend)?;
                    done("select")
                } else if has(pat::EXPAND_COLLAPSE) {
                    let open = matches!(p.expanded, Some(1) | Some(2));
                    unsafe {
                        el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId).and_then(|x| {
                            if open {
                                x.Collapse()
                            } else {
                                x.Expand()
                            }
                        })
                    }
                    .map_err(backend)?;
                    done(if open { "collapse" } else { "expand" })
                } else {
                    fallback("pointer")
                }
            }
            UiAction::Toggle => {
                if has(pat::TOGGLE) {
                    unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).and_then(|x| x.Toggle()) }
                        .map_err(backend)?;
                    done("toggle")
                } else if has(pat::INVOKE) {
                    unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).and_then(|x| x.Invoke()) }
                        .map_err(backend)?;
                    done("invoke")
                } else {
                    fallback("pointer")
                }
            }
            UiAction::Select => {
                if has(pat::SELECTION_ITEM) {
                    unsafe {
                        el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).and_then(|x| x.Select())
                    }
                    .map_err(backend)?;
                    done("select")
                } else if has(pat::INVOKE) {
                    unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).and_then(|x| x.Invoke()) }
                        .map_err(backend)?;
                    done("invoke")
                } else {
                    fallback("pointer")
                }
            }
            UiAction::Expand | UiAction::Collapse => {
                if has(pat::EXPAND_COLLAPSE) {
                    let expand = action == UiAction::Expand;
                    unsafe {
                        el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId).and_then(|x| {
                            if expand {
                                x.Expand()
                            } else {
                                x.Collapse()
                            }
                        })
                    }
                    .map_err(backend)?;
                    done(if expand { "expand" } else { "collapse" })
                } else {
                    fallback("pointer")
                }
            }
            UiAction::SetValue => {
                if has(pat::VALUE) && !p.read_only {
                    let text = BSTR::from(req.text.as_deref().unwrap_or(""));
                    unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).and_then(|x| x.SetValue(&text)) }
                        .map_err(backend)?;
                    done("set_value")
                } else if p.focusable && unsafe { el.SetFocus() }.is_ok() {
                    fallback("keyboard")
                } else {
                    fallback("pointer")
                }
            }
            UiAction::Type => {
                if p.focusable && unsafe { el.SetFocus() }.is_ok() {
                    fallback("keyboard")
                } else {
                    fallback("pointer")
                }
            }
            UiAction::Scroll => {
                let dir = req.text.as_deref().unwrap_or("down").trim().to_ascii_lowercase();
                let (h, v): (ScrollAmount, ScrollAmount) = match dir.as_str() {
                    "up" => (ScrollAmount_NoAmount, ScrollAmount_LargeDecrement),
                    "left" => (ScrollAmount_LargeDecrement, ScrollAmount_NoAmount),
                    "right" => (ScrollAmount_LargeIncrement, ScrollAmount_NoAmount),
                    _ => (ScrollAmount_NoAmount, ScrollAmount_LargeIncrement),
                };
                if has(pat::SCROLL) {
                    unsafe { el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId).and_then(|x| x.Scroll(h, v)) }
                        .map_err(backend)?;
                    done("scroll")
                } else if has(pat::SCROLL_ITEM) {
                    unsafe {
                        el.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId).and_then(|x| x.ScrollIntoView())
                    }
                    .map_err(backend)?;
                    done("scroll_into_view")
                } else {
                    fallback("wheel")
                }
            }
            UiAction::Focus => {
                unsafe { el.SetFocus() }.map_err(backend)?;
                done("focus")
            }
        }
    }
}

/// The worker thread: COM in the multithreaded apartment, jobs until every
/// sender is gone (also when the caller abandoned it after a timeout).
fn worker_main(rx: mpsc::Receiver<Job>) {
    // SAFETY: COM init for this thread, balanced below.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let mut worker = Worker::new();
    while let Ok(job) = rx.recv() {
        let w = match worker.as_mut() {
            Ok(w) => w,
            Err(e) => {
                let err = || KratosError::NotConfigured(format!("UI Automation is unavailable: {}", e.message()));
                match job {
                    Job::Snapshot(_, _, tx) => {
                        let _ = tx.send(Err(err()));
                    }
                    Job::Act(_, _, tx) => {
                        let _ = tx.send(Err(err()));
                    }
                    Job::Probe(_, tx) => {
                        let _ = tx.send(Err(err()));
                    }
                    Job::ControlAt(_, tx) => {
                        let _ = tx.send(Err(err()));
                    }
                }
                continue;
            }
        };
        match job {
            Job::Snapshot(req, window, tx) => {
                let _ = tx.send(w.snapshot(&req, window));
            }
            Job::Act(req, phase, tx) => {
                let _ = tx.send(w.act(&req, &phase));
            }
            Job::ControlAt(point, tx) => {
                let _ = tx.send(w.control_at(point));
            }
            Job::Probe(req, tx) => {
                let _ = tx.send(w.probe(&req));
            }
        }
    }
    drop(worker);
    if com {
        // SAFETY: balances the successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

fn sender() -> Result<Sender<Job>> {
    let mut slot = WORKER.lock().map_err(|_| KratosError::Backend("UI Automation worker lock poisoned".into()))?;
    if let Some(tx) = slot.as_ref() {
        return Ok(tx.clone());
    }
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("kratos-uia".into())
        .spawn(move || worker_main(rx))
        .map_err(|e| KratosError::Backend(format!("could not start the UI Automation worker: {e}")))?;
    *slot = Some(tx.clone());
    Ok(tx)
}

fn abandon_worker() {
    if let Ok(mut slot) = WORKER.lock() {
        *slot = None;
    }
}

/// Run one job on the worker with a deadline. A hung provider costs one
/// abandoned worker thread, never a frozen caller.
fn call<T>(timeout: Duration, make: impl FnOnce(Reply<T>) -> Job) -> Result<T> {
    touch();
    let (tx, rx) = mpsc::channel();
    if sender()?.send(make(tx)).is_err() {
        abandon_worker();
        return Err(KratosError::Backend("the UI Automation worker stopped; try again".into()));
    }
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => {
            abandon_worker();
            Err(KratosError::Backend(format!(
                "the app's accessibility provider did not answer within {} ms; try again",
                timeout.as_millis()
            )))
        }
        Err(RecvTimeoutError::Disconnected) => {
            abandon_worker();
            Err(KratosError::Backend("the UI Automation worker stopped; try again".into()))
        }
    }
}

fn parse<T: serde::de::DeserializeOwned>(arg: &Value) -> Result<T> {
    serde_json::from_value(arg.clone()).map_err(|e| KratosError::Denied(format!("invalid UI request: {e}")))
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| KratosError::Backend(format!("UI reply encoding: {e}")))
}

/// `ui_target`: the window KRATOS would act on and the WinEvent counters.
pub fn ui_target() -> Result<Value> {
    let window = target_window()?;
    watch_process(window.pid);
    to_json(&UiTarget { window, events: events() })
}

/// `ui_snapshot`: one cached walk of the target (or the given) window.
pub fn ui_snapshot(arg: &Value) -> Result<Value> {
    let req: SnapshotRequest = if arg.is_null() { SnapshotRequest::default() } else { parse(arg)? };
    let window = match req.hwnd {
        Some(h) => {
            foreign_window(h)?;
            window_of(h as isize)
        }
        None => target_window()?,
    };
    watch_process(window.pid);
    let tree = call(SNAPSHOT_TIMEOUT, |tx| Job::Snapshot(req, window, tx))?;
    to_json(&tree)
}

/// `ui_act`: perform an action through a control pattern (or name the fallback).
pub fn ui_act(arg: &Value) -> Result<Value> {
    super::input::check()?;
    let req: ElementRequest = parse(arg)?;
    foreign_window(req.hwnd)?;
    let phase = Arc::new(AtomicU8::new(QUEUED));
    let job_phase = Arc::clone(&phase);
    match call(ACT_TIMEOUT, |tx| Job::Act(req, job_phase, tx)) {
        Ok(reply) => to_json(&reply),
        Err(KratosError::Backend(msg)) if msg.contains("did not answer") => match gave_up(&phase) {
            Some(reply) => to_json(&reply),
            None => Err(KratosError::Backend("the app is not responding; nothing was pressed".into())),
        },
        Err(e) => Err(e),
    }
}

/// The app did not answer in time. A job still waiting is taken back, so it
/// can never press later (`None`). A synchronous provider (a button that opens
/// a modal dialog) can hold Invoke past the deadline after the action already
/// happened; the engine's verification decides what really took place.
fn gave_up(phase: &AtomicU8) -> Option<ActReply> {
    let waiting = phase.compare_exchange(QUEUED, TAKEN_BACK, Ordering::SeqCst, Ordering::SeqCst).is_ok();
    (!waiting).then(|| ActReply { performed: true, method: NO_ANSWER.into(), rect: [0; 4] })
}

/// The control at `point`, or the one that has the keyboard. `patient`: the
/// app did not answer the first time.
pub(super) fn control_at(point: Option<(i32, i32)>, patient: bool) -> Result<Control> {
    call(if patient { SECOND_TIMEOUT } else { PROBE_TIMEOUT }, |tx| Job::ControlAt(point, tx))
}

/// `ui_probe`: live state of one element plus the counters.
pub fn ui_probe(arg: &Value) -> Result<Value> {
    let req: ElementRequest = parse(arg)?;
    let probe = call(PROBE_TIMEOUT, |tx| Job::Probe(req, tx))?;
    to_json(&probe)
}

/// `kratos doctor` line: can the UIA client be created?
pub fn available() -> std::result::Result<(), String> {
    // hwnd 0 is refused by the window check, which runs only once the client exists
    match call(SNAPSHOT_TIMEOUT, |tx| Job::Probe(ElementRequest::default(), tx)) {
        Ok(_) | Err(KratosError::Denied(_)) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_that_had_not_started_never_presses_later() {
        let waiting = AtomicU8::new(QUEUED);
        assert!(gave_up(&waiting).is_none());
        assert!(waiting.compare_exchange(QUEUED, ACTING, Ordering::SeqCst, Ordering::SeqCst).is_err(), "the worker finds it taken back");
        let acting = AtomicU8::new(ACTING);
        assert_eq!(gave_up(&acting).map(|r| r.method).as_deref(), Some(NO_ANSWER));
    }

    #[test]
    fn rects_and_clips_are_well_formed() {
        assert_eq!(rect_of(RECT { left: 10, top: 20, right: 30, bottom: 25 }), [10, 20, 20, 5]);
        assert_eq!(rect_of(RECT { left: 10, top: 20, right: 5, bottom: 10 }), [10, 20, 0, 0]);
        assert_eq!(clip("abcdef".into(), 3), "abc");
    }

    #[test]
    fn work_in_other_windows_asks_the_brakes_first() {
        use super::super::{sense, windows_mgmt};
        let gate = std::sync::Arc::new(kratos_core::SafetyGate::default());
        let epoch = gate.begin_run().expect("a run starts");
        let _fence = kratos_core::fence::arm(&gate, epoch);
        assert!(gate.on_physical_activity(), "the user takes over");
        let nowhere = serde_json::json!({});
        let refused = [
            ui_act(&nowhere).map(|_| ()),
            windows_mgmt::control("no such window 7f3a", "focus", None).map(|_| ()),
            windows_mgmt::tile_all("no such layout").map(|_| ()),
            sense::place_window(&nowhere).map(|_| ()),
        ];
        for (i, r) in refused.into_iter().enumerate() {
            let why = r.expect_err("nothing may go on").to_string();
            assert!(why.contains("took over"), "{i}: {why}");
        }
    }
}
