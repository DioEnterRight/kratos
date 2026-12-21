//! Enumerate `shell:AppsFolder` — every app in the Start menu's "All apps",
//! including Microsoft Store (packaged) apps that have no `.lnk` shortcut.
//!
//! Each item's parent-relative parsing name is its launch id: the AUMID
//! (`Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`) for packaged apps, a
//! path or known-folder-relative path for desktop apps. Launching
//! `shell:AppsFolder\<id>` through `ShellExecute` starts the app.
//!
//! `windows-sys` has no COM interface bindings, so the two interfaces used
//! here (`IShellItem`, `IEnumShellItems`) are declared with their vtables in
//! the documented method order (shobjidl_core.h). Only the methods called are
//! typed; the slots before them are kept as opaque pointers so the offsets
//! stay exact.

use kratos_core::{KratosError, Result};
use serde_json::{json, Value};
use std::ffi::c_void;
use windows_sys::core::{GUID, HRESULT, PWSTR};
use windows_sys::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED};
use windows_sys::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, SHGetKnownFolderItem, KF_FLAG_DEFAULT, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};

/// IID_IShellItem {43826D1E-E718-42EE-BC55-A1E261C37BFE}.
const IID_ISHELLITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
/// IID_IEnumShellItems {70629033-E363-4A28-A567-0DB78006E6D7}.
const IID_IENUMSHELLITEMS: GUID = GUID::from_u128(0x70629033_e363_4a28_a567_0db78006e6d7);

/// Upper bound on items read (a Start menu has a few hundred).
const MAX_ITEMS: usize = 4_000;

#[repr(C)]
struct IShellItemVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    bind_to_handler: unsafe extern "system" fn(*mut c_void, *mut c_void, *const GUID, *const GUID, *mut *mut c_void) -> HRESULT,
    get_parent: *const c_void,
    get_display_name: unsafe extern "system" fn(*mut c_void, SIGDN, *mut PWSTR) -> HRESULT,
    get_attributes: *const c_void,
    compare: *const c_void,
}

#[repr(C)]
struct IEnumShellItemsVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    next: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> HRESULT,
    skip: *const c_void,
    reset: *const c_void,
    clone: *const c_void,
}

/// An owned COM interface pointer, released on drop.
struct ComPtr(*mut c_void);

impl ComPtr {
    /// # Safety
    /// `self.0` must be a live COM object whose first field is a pointer to a
    /// vtable laid out as `V`.
    unsafe fn vtbl<V>(&self) -> &V {
        // SAFETY: guaranteed by the caller: a COM object starts with its vtable pointer.
        unsafe { &**(self.0 as *const *const V) }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: every ComPtr holds one reference to a live object; IUnknown::Release
            // sits in the third vtable slot of every COM interface (same as both vtables here).
            unsafe {
                let vtbl = &**(self.0 as *const *const IShellItemVtbl);
                (vtbl.release)(self.0);
            }
        }
    }
}

/// Read a display name of a shell item and free the shell's buffer.
fn display_name(item: &ComPtr, kind: SIGDN) -> Option<String> {
    let mut raw: PWSTR = std::ptr::null_mut();
    // SAFETY: `item` is a live IShellItem; GetDisplayName writes a CoTaskMem string or fails.
    let hr = unsafe { (item.vtbl::<IShellItemVtbl>().get_display_name)(item.0, kind, &mut raw) };
    if hr < 0 || raw.is_null() {
        return None;
    }
    // SAFETY: on success `raw` is a NUL-terminated UTF-16 string owned by us until freed.
    let text = unsafe {
        let mut len = 0usize;
        while *raw.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(raw, len))
    };
    // SAFETY: the buffer came from the shell's CoTaskMemAlloc.
    unsafe { CoTaskMemFree(raw as *const c_void) };
    Some(text)
}

/// Keeps COM initialised for this thread while alive (if we initialised it).
struct ComScope(bool);

impl ComScope {
    fn enter() -> Result<Self> {
        // SAFETY: plain COM initialisation of the calling thread.
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
        if hr >= 0 {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            // already an STA thread: shell objects work there too; leave it as it is
            Ok(Self(false))
        } else {
            Err(KratosError::Backend(format!("CoInitializeEx failed: 0x{:08X}", hr as u32)))
        }
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx in `enter` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Every entry of `shell:AppsFolder`: `[{ "name", "id" }]`.
pub fn list() -> Result<Value> {
    let _com = ComScope::enter()?;
    let mut folder = ComPtr(std::ptr::null_mut());
    // SAFETY: valid GUID pointers and an out pointer for the IShellItem.
    let hr = unsafe { SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, std::ptr::null_mut(), &IID_ISHELLITEM, &mut folder.0) };
    if hr < 0 || folder.0.is_null() {
        return Err(KratosError::Backend(format!("SHGetKnownFolderItem(AppsFolder) failed: 0x{:08X}", hr as u32)));
    }
    let mut items = ComPtr(std::ptr::null_mut());
    // SAFETY: `folder` is a live IShellItem; BindToHandler returns an IEnumShellItems.
    let hr = unsafe {
        (folder.vtbl::<IShellItemVtbl>().bind_to_handler)(
            folder.0,
            std::ptr::null_mut(),
            &BHID_EnumItems,
            &IID_IENUMSHELLITEMS,
            &mut items.0,
        )
    };
    if hr < 0 || items.0.is_null() {
        return Err(KratosError::Backend(format!("enumerating AppsFolder failed: 0x{:08X}", hr as u32)));
    }
    let mut out = Vec::new();
    while out.len() < MAX_ITEMS {
        let mut raw: *mut c_void = std::ptr::null_mut();
        let mut fetched = 0u32;
        // SAFETY: `items` is a live IEnumShellItems; Next writes at most one item pointer.
        let hr = unsafe { (items.vtbl::<IEnumShellItemsVtbl>().next)(items.0, 1, &mut raw, &mut fetched) };
        if hr != 0 || fetched == 0 || raw.is_null() {
            break; // S_FALSE (1) = end of the list
        }
        let item = ComPtr(raw);
        let (Some(name), Some(id)) = (display_name(&item, SIGDN_NORMALDISPLAY), display_name(&item, SIGDN_PARENTRELATIVEPARSING)) else {
            continue;
        };
        if !name.trim().is_empty() && !id.trim().is_empty() {
            out.push(json!({ "name": name, "id": id }));
        }
    }
    Ok(json!(out))
}
