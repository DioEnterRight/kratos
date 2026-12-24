//! UI Automation provider for KRATOS's own windows: carries the element tree
//! of `hud::access` to Narrator, NVDA, Voice Access and the like.
//!
//! winit answers no `WM_GETOBJECT`, so the window procedure is wrapped. The
//! providers hold no window state: they read the latest tree under a short
//! lock, from whichever thread UI Automation calls on, and leave requests for
//! the HUD thread. Until a program asks for the tree nothing is built, kept
//! up to date or announced ([`Surface::wanted`]).

use crate::hud::access::{changes, Change, Live, Node, Request, Role, Tree, ROOT};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use windows::core::{implement, Error, IUnknown, Interface, Result, BOOL, BSTR, HRESULT, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GetClientRect, GetWindowLongPtrW, PostMessageW, SetWindowLongPtrW, GWLP_WNDPROC, WM_GETOBJECT,
    WM_NCDESTROY, WM_NULL, WNDPROC,
};

/// What the providers and the HUD thread share about one window.
struct Shared {
    hwnd: isize,
    tree: Mutex<Arc<Tree>>,
    requests: Mutex<Vec<Request>>,
    /// Somebody has asked for the tree.
    asked: AtomicBool,
}

impl Shared {
    fn tree(&self) -> Arc<Tree> {
        lock(&self.tree).clone()
    }

    /// Hands a request to the HUD thread and wakes it.
    fn ask(&self, request: Request) {
        lock(&self.requests).push(request);
        // SAFETY: an empty message to our own window; a window that is gone just refuses it.
        unsafe { PostMessageW(self.hwnd as _, WM_NULL, 0, 0) };
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A window whose procedure is wrapped, and the procedure to pass on to.
struct Wrapped {
    shared: Arc<Shared>,
    next: isize,
}

static WRAPPED: Mutex<Vec<Wrapped>> = Mutex::new(Vec::new());

fn wrapped(hwnd: isize) -> Option<(Arc<Shared>, isize)> {
    lock(&WRAPPED).iter().find(|w| w.shared.hwnd == hwnd).map(|w| (w.shared.clone(), w.next))
}

/// The accessible side of one window. Dropping it withdraws the elements.
pub struct Surface {
    shared: Arc<Shared>,
}

impl Surface {
    /// Wraps the window procedure of `hwnd`, a window of the calling thread.
    pub fn attach(hwnd: isize, tree: Tree) -> Option<Self> {
        if hwnd == 0 || wrapped(hwnd).is_some() {
            return None;
        }
        let shared =
            Arc::new(Shared { hwnd, tree: Mutex::new(Arc::new(tree)), requests: Mutex::new(Vec::new()), asked: AtomicBool::new(false) });
        // SAFETY: reads the window's current procedure, then replaces it by ours, which passes
        // everything on. The entry is stored first, so no message can miss it.
        unsafe {
            let next = GetWindowLongPtrW(hwnd as _, GWLP_WNDPROC);
            if next == 0 {
                return None;
            }
            lock(&WRAPPED).push(Wrapped { shared: shared.clone(), next });
            if SetWindowLongPtrW(hwnd as _, GWLP_WNDPROC, window_proc as *const () as isize) == 0 {
                lock(&WRAPPED).retain(|w| w.shared.hwnd != hwnd);
                return None;
            }
        }
        Some(Self { shared })
    }

    /// Whether anybody listens, so the tree is worth building.
    pub fn wanted(&self) -> bool {
        // SAFETY: plain query.
        self.shared.asked.load(Ordering::Acquire) && unsafe { UiaClientsAreListening() }.as_bool()
    }

    /// Replaces the tree and announces what is new in it.
    pub fn update(&self, tree: Tree) {
        let new = Arc::new(tree);
        let old = std::mem::replace(&mut *lock(&self.shared.tree), new.clone());
        if old == new {
            return;
        }
        for change in changes(&old, &new) {
            if let Err(err) = self.announce(&change) {
                tracing::debug!("accessibility: {change:?} not announced: {err}");
            }
        }
    }

    pub fn tree(&self) -> Arc<Tree> {
        self.shared.tree()
    }

    pub fn take_requests(&self) -> Vec<Request> {
        std::mem::take(&mut *lock(&self.shared.requests))
    }

    fn announce(&self, change: &Change) -> Result<()> {
        // SAFETY: the providers are live COM objects and the runtime id outlives its call.
        unsafe {
            match change {
                Change::Structure => {
                    let mut id = [UiaAppendRuntimeId as i32, ROOT];
                    UiaRaiseStructureChangedEvent(
                        &provider(&self.shared, ROOT),
                        StructureChangeType_ChildrenInvalidated,
                        id.as_mut_ptr(),
                        id.len() as i32,
                    )
                }
                Change::Said(id) => UiaRaiseAutomationEvent(&provider(&self.shared, *id), UIA_LiveRegionChangedEventId),
                Change::Focus(id) => UiaRaiseAutomationEvent(&provider(&self.shared, *id), UIA_AutomationFocusChangedEventId),
                Change::Value(id, old, new) => UiaRaiseAutomationPropertyChangedEvent(
                    &provider(&self.shared, *id),
                    UIA_ValueValuePropertyId,
                    &VARIANT::from(old.as_str()),
                    &VARIANT::from(new.as_str()),
                ),
                Change::Toggled(id, on) => UiaRaiseAutomationPropertyChangedEvent(
                    &provider(&self.shared, *id),
                    UIA_ToggleToggleStatePropertyId,
                    &VARIANT::from(toggle_state(!on).0),
                    &VARIANT::from(toggle_state(*on).0),
                ),
            }
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        let hwnd = self.shared.hwnd;
        if let Some((_, next)) = wrapped(hwnd) {
            // SAFETY: puts the original procedure back, unless somebody wrapped the window
            // after us (then ours stays and keeps passing messages on).
            unsafe {
                if GetWindowLongPtrW(hwnd as _, GWLP_WNDPROC) == window_proc as *const () as isize {
                    SetWindowLongPtrW(hwnd as _, GWLP_WNDPROC, next);
                    lock(&WRAPPED).retain(|w| w.shared.hwnd != hwnd);
                }
            }
        }
        if self.shared.asked.load(Ordering::Acquire) {
            // SAFETY: tells UI Automation that the elements of this window are gone.
            unsafe {
                let _ = UiaDisconnectProvider(&provider(&self.shared, ROOT));
            }
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: windows_sys::Win32::Foundation::HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    let Some((shared, next)) = wrapped(hwnd as isize) else {
        // SAFETY: default handling of untouched arguments.
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    };
    if message == WM_GETOBJECT && lparam as i32 == UiaRootObjectId {
        shared.asked.store(true, Ordering::Release);
        let root = provider(&shared, ROOT);
        // SAFETY: answers with the message's own arguments and a live provider.
        return unsafe { UiaReturnRawElementProvider(HWND(hwnd), WPARAM(wparam), LPARAM(lparam), &root) }.0;
    }
    if message == WM_NCDESTROY {
        lock(&WRAPPED).retain(|w| w.shared.hwnd != hwnd as isize);
    }
    // SAFETY: `next` is the procedure this window had before, as GetWindowLongPtrW gave it.
    unsafe {
        let next = std::mem::transmute::<isize, WNDPROC>(next);
        CallWindowProcW(next, hwnd, message, wparam, lparam)
    }
}

fn provider(shared: &Arc<Shared>, id: i32) -> IRawElementProviderSimple {
    if id == ROOT {
        Root { shared: shared.clone() }.into()
    } else {
        Element { shared: shared.clone(), id }.into()
    }
}

fn fragment(shared: &Arc<Shared>, id: i32) -> Result<IRawElementProviderFragment> {
    provider(shared, id).cast()
}

/// "There is none": success without a value, as UI Automation expects it.
fn none<T>() -> Result<T> {
    Err(Error::empty())
}

/// The element has left the window since the client got hold of it.
fn gone() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

fn refused() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTENABLED as i32))
}

fn toggle_state(on: bool) -> ToggleState {
    if on {
        ToggleState_On
    } else {
        ToggleState_Off
    }
}

fn find(shared: &Shared, id: i32) -> Result<Node> {
    shared.tree().get(id).cloned().ok_or_else(gone)
}

fn property(shared: &Shared, id: i32, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
    let n = find(shared, id)?;
    #[allow(non_upper_case_globals)] // UI Automation's own constant names
    Ok(match property {
        UIA_NamePropertyId => VARIANT::from(n.name.as_str()),
        UIA_AutomationIdPropertyId => VARIANT::from(format!("kratos-{id}").as_str()),
        UIA_ControlTypePropertyId => VARIANT::from(
            match n.role {
                Role::Window => UIA_WindowControlTypeId,
                Role::Group | Role::Dialog => UIA_GroupControlTypeId,
                Role::Text => UIA_TextControlTypeId,
                Role::Button => UIA_ButtonControlTypeId,
                Role::Switch(_) => UIA_CheckBoxControlTypeId,
                Role::Edit => UIA_EditControlTypeId,
            }
            .0,
        ),
        UIA_HelpTextPropertyId if !n.help.is_empty() => VARIANT::from(n.help.as_str()),
        UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => VARIANT::from(true),
        UIA_IsEnabledPropertyId => VARIANT::from(n.enabled),
        UIA_IsDialogPropertyId => VARIANT::from(n.role == Role::Dialog),
        UIA_IsPasswordPropertyId => VARIANT::from(n.password),
        UIA_HasKeyboardFocusPropertyId => VARIANT::from(n.focused),
        UIA_IsKeyboardFocusablePropertyId => VARIANT::from(n.role == Role::Edit),
        UIA_LiveSettingPropertyId => VARIANT::from(
            match n.live {
                Live::Off => Off,
                Live::Polite => Polite,
                Live::Assertive => Assertive,
            }
            .0,
        ),
        _ => VARIANT::default(),
    })
}

/// `[l, t, w, h]` on screen, in physical pixels.
fn bounds(shared: &Shared, id: i32) -> Result<UiaRect> {
    let n = find(shared, id)?;
    let mut origin = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    let mut client = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: plain out-parameter calls on our own window.
    unsafe {
        ClientToScreen(shared.hwnd as _, &mut origin);
        GetClientRect(shared.hwnd as _, &mut client);
    }
    let [x, y, w, h] = if id == ROOT { [0.0, 0.0, client.right as f32, client.bottom as f32] } else { n.rect };
    if w <= 0.0 || h <= 0.0 {
        return Ok(UiaRect::default());
    }
    Ok(UiaRect {
        left: f64::from(origin.x) + f64::from(x),
        top: f64::from(origin.y) + f64::from(y),
        width: f64::from(w),
        height: f64::from(h),
    })
}

#[allow(non_upper_case_globals)]
fn navigate(shared: &Arc<Shared>, id: i32, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
    let tree = shared.tree();
    tree.get(id).ok_or_else(gone)?;
    let to = match direction {
        NavigateDirection_Parent => tree.parent(id),
        NavigateDirection_FirstChild => tree.children(id).next(),
        NavigateDirection_LastChild => tree.children(id).next_back(),
        NavigateDirection_NextSibling => tree.sibling(id, 1),
        NavigateDirection_PreviousSibling => tree.sibling(id, -1),
        _ => None,
    };
    match to {
        Some(n) => fragment(shared, n.id),
        None => none(),
    }
}

/// The window itself.
#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot)]
struct Root {
    shared: Arc<Shared>,
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, _pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        none()
    }

    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        property(&self.shared, ROOT, id)
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        // SAFETY: the default provider of our own window.
        unsafe { UiaHostProviderFromHwnd(HWND(self.shared.hwnd as _)) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        // what surrounds the window is the business of its host provider
        if direction == NavigateDirection_FirstChild || direction == NavigateDirection_LastChild {
            navigate(&self.shared, ROOT, direction)
        } else {
            none()
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        bounds(&self.shared, ROOT)
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        provider(&self.shared, ROOT).cast()
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let mut p = windows_sys::Win32::Foundation::POINT { x: x as i32, y: y as i32 };
        // SAFETY: converts one point for our own window.
        unsafe { ScreenToClient(self.shared.hwnd as _, &mut p) };
        let tree = self.shared.tree();
        fragment(&self.shared, tree.at(p.x as f32, p.y as f32).map_or(ROOT, |n| n.id))
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        match self.shared.tree().focused() {
            Some(n) => fragment(&self.shared, n.id),
            None => none(),
        }
    }
}

/// Everything inside the window.
#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IInvokeProvider, IToggleProvider, IValueProvider)]
struct Element {
    shared: Arc<Shared>,
    id: i32,
}

impl Element {
    fn node(&self) -> Result<Node> {
        find(&self.shared, self.id)
    }

    fn press(&self) -> Result<()> {
        let n = self.node()?;
        if !n.enabled || n.act.is_none() {
            return Err(refused());
        }
        self.shared.ask(Request::Press(self.id));
        Ok(())
    }
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    #[allow(non_upper_case_globals)]
    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        let n = self.node()?;
        let offered = match pattern {
            UIA_InvokePatternId => n.role == Role::Button,
            UIA_TogglePatternId => matches!(n.role, Role::Switch(_)),
            UIA_ValuePatternId => n.role == Role::Edit,
            _ => false,
        };
        if offered {
            provider(&self.shared, self.id).cast()
        } else {
            none()
        }
    }

    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        property(&self.shared, self.id, id)
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        navigate(&self.shared, self.id, direction)
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // SAFETY: fills a new two-element integer array; the caller owns it afterwards.
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, 2);
            if array.is_null() {
                return Err(Error::from_hresult(HRESULT(0x8007_000E_u32 as i32)));
            }
            for (i, part) in [UiaAppendRuntimeId as i32, self.id].iter().enumerate() {
                SafeArrayPutElement(array, &(i as i32), (part as *const i32).cast())?;
            }
            Ok(array)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        bounds(&self.shared, self.id)
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        let n = self.node()?;
        if n.role == Role::Edit && n.enabled {
            self.shared.ask(Request::Focus(self.id));
        }
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        provider(&self.shared, ROOT).cast()
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        self.press()
    }
}

impl IToggleProvider_Impl for Element_Impl {
    fn Toggle(&self) -> Result<()> {
        self.press()
    }

    fn ToggleState(&self) -> Result<ToggleState> {
        Ok(toggle_state(self.node()?.role == Role::Switch(true)))
    }
}

impl IValueProvider_Impl for Element_Impl {
    fn SetValue(&self, value: &PCWSTR) -> Result<()> {
        let n = self.node()?;
        if n.role != Role::Edit || !n.enabled {
            return Err(refused());
        }
        // SAFETY: UI Automation passes a NUL-terminated string.
        let text = unsafe { value.to_string() }.map_err(|_| Error::from_hresult(HRESULT(0x8007_0057_u32 as i32)))?;
        self.shared.ask(Request::SetText(self.id, text));
        Ok(())
    }

    fn Value(&self) -> Result<BSTR> {
        Ok(BSTR::from(self.node()?.value))
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        let n = self.node()?;
        Ok(BOOL::from(n.role != Role::Edit || !n.enabled))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::access::Act;
    use crate::hud::orb::{OrbPanelInfo, OrbPending};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, PeekMessageW, MSG, PM_REMOVE, WS_POPUP,
    };

    fn asking() -> Tree {
        let info = OrbPanelInfo {
            caption: Some("Shall I delete them?".into()),
            status: Some("Waiting for you".into()),
            user: None,
            notice: None,
            pending: Some(OrbPending { id: "p1".into(), summary: "Delete 3 files in Downloads".into(), armed: true }),
        };
        crate::hud::access::orb_tree(&info, "Alt+Space", 176.0, false)
    }

    /// A window nobody sees, as winit would own it.
    fn window() -> isize {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: a system class; every pointer outlives the call.
        unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                WS_POPUP,
                0,
                0,
                200,
                200,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            ) as isize
        }
    }

    /// Serves the window until `done`: UI Automation asks it by message.
    fn serve(done: &std::sync::mpsc::Receiver<std::result::Result<(), String>>) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let mut msg = MSG::default();
            // SAFETY: pumps this thread's own queue.
            unsafe {
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
            }
            match done.try_recv() {
                Ok(Ok(())) => return,
                Ok(Err(why)) => panic!("{why}"),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => panic!("the client thread died"),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            assert!(std::time::Instant::now() < until, "UI Automation did not answer in a minute");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// What Narrator does: find the window, walk it, read it, press something.
    fn read_like_a_screen_reader(hwnd: isize) -> Result<Vec<String>> {
        // SAFETY: an ordinary UI Automation client on its own thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let root = uia.ElementFromHandle(HWND(hwnd as _))?;
            let mut read = vec![root.CurrentName()?.to_string()];
            let all = root.FindAll(TreeScope_Descendants, &uia.ControlViewCondition()?)?;
            for i in 0..all.Length()? {
                let el = all.GetElement(i)?;
                let name = el.CurrentName()?.to_string();
                let invoke = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId);
                match name.as_str() {
                    "Refuse" => invoke?.Invoke()?,
                    "Approve" => {
                        assert!(!el.CurrentIsEnabled()?.as_bool());
                        assert!(invoke?.Invoke().is_err(), "no program may approve");
                    }
                    _ => {}
                }
                read.push(name);
            }
            Ok(read)
        }
    }

    #[test]
    fn a_screen_reader_reads_the_approval_and_can_only_refuse_it() {
        let hwnd = window();
        let surface = Surface::attach(hwnd, asking()).expect("the window procedure is wrapped");
        assert!(!surface.wanted(), "nothing is kept up to date before somebody asks");
        let (tx, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = read_like_a_screen_reader(hwnd).map_err(|e| format!("UI Automation: {e}")).and_then(|read| {
                for part in ["KRATOS orb", "KRATOS needs your OK: Delete 3 files in Downloads", "Shall I delete them?", "Open KRATOS"] {
                    if !read.iter().any(|r| r == part) {
                        return Err(format!("`{part}` missing in {read:?}"));
                    }
                }
                Ok(())
            });
            let _ = tx.send(result);
        });
        serve(&done);
        let asked = surface.take_requests();
        let tree = surface.tree();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(matches!(&asked[0], Request::Press(id) if tree.get(*id).unwrap().act == Some(Act::Refuse("p1".into()))));
        drop(surface);
        assert!(wrapped(hwnd).is_none());
        // SAFETY: the window made above.
        unsafe { DestroyWindow(hwnd as _) };
    }

    #[test]
    fn the_wrapped_window_still_works_and_is_forgotten_when_it_closes() {
        let hwnd = window();
        let surface = Surface::attach(hwnd, asking()).unwrap();
        assert!(Surface::attach(hwnd, asking()).is_none(), "one surface per window");
        // SAFETY: the window made above.
        unsafe { DestroyWindow(hwnd as _) };
        assert!(wrapped(hwnd).is_none());
        drop(surface);
    }

    #[test]
    fn elements_that_left_say_so() {
        let shared = Arc::new(Shared {
            hwnd: 0,
            tree: Mutex::new(Arc::new(asking())),
            requests: Mutex::new(Vec::new()),
            asked: AtomicBool::new(false),
        });
        let refuse = shared.tree().nodes.iter().find(|n| n.name == "Refuse").unwrap().id;
        let held: IInvokeProvider = provider(&shared, refuse).cast().unwrap();
        *lock(&shared.tree) = Arc::new(crate::hud::access::orb_tree(&OrbPanelInfo::default(), "Alt+Space", 176.0, false));
        // SAFETY: a live COM object of this process.
        let err = unsafe { held.Invoke() }.unwrap_err();
        assert_eq!(err.code().0 as u32, UIA_E_ELEMENTNOTAVAILABLE);
        assert!(lock(&shared.requests).is_empty());
    }
}
