//! Event sources for routines and sentinels, WMI-free and event-driven.
//!
//! One `kratos-triggers` thread owns a message-only window and reports
//! [`SystemEvent`]s on a channel:
//!
//! - session lock / unlock (`WTSRegisterSessionNotification`);
//! - battery percentage and AC plug (`RegisterPowerSettingNotification`
//!   for `GUID_BATTERY_PERCENTAGE_REMAINING` / `GUID_ACDC_POWER_SOURCE`,
//!   values read with `GetSystemPowerStatus`);
//! - device arrival / removal (`RegisterDeviceNotificationW`, all interface
//!   classes), debounced, then diffed into new drive letters and audio
//!   endpoints (headphones arriving);
//! - foreground app changes (`SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`);
//! - network connectivity (`NotifyNetworkConnectivityHintChange`, WLAN
//!   notifications) with the connected Wi-Fi SSID;
//! - idle and return (`GetLastInputInfo` on a 2 s timer).
//!
//! Watched folders each get a `ReadDirectoryChangesW` thread (overlapped,
//! cancellable) via [`watch_folders`].

/// Pure helpers, tested on every OS.
pub(crate) mod portable {
    /// Drive letters present in `now` but not in `before` (`GetLogicalDrives` masks).
    pub fn new_drives(before: u32, now: u32) -> Vec<char> {
        (0..26u8).filter(|i| now & (1 << i) != 0 && before & (1 << i) == 0).map(|i| char::from(b'A' + i)).collect()
    }

    /// Names in `now` missing from `before`.
    pub fn added<T: PartialEq + Clone>(before: &[T], now: &[T]) -> Vec<T> {
        now.iter().filter(|x| !before.contains(x)).cloned().collect()
    }

    /// `NL_NETWORK_CONNECTIVITY_LEVEL_HINT`: internet (3) or constrained internet (4).
    pub fn has_internet(level: i32) -> bool {
        matches!(level, 3 | 4)
    }

    /// Idle state machine step: returns `(idle event secs, returned after secs)`.
    pub struct IdleTracker {
        pub idle_since_ms: Option<u64>,
        pub last_report_secs: u64,
    }

    impl IdleTracker {
        pub const fn new() -> Self {
            Self { idle_since_ms: None, last_report_secs: 0 }
        }

        /// `idle_ms` = time since the last input. Reports idle once a minute
        /// past one minute, and a return when input resumes after ≥ 2 min.
        pub fn step(&mut self, idle_ms: u64) -> (Option<u64>, Option<u64>) {
            let secs = idle_ms / 1000;
            if secs >= 60 {
                if self.idle_since_ms.is_none() {
                    self.idle_since_ms = Some(idle_ms);
                    self.last_report_secs = 0;
                }
                if secs >= self.last_report_secs + 60 {
                    self.last_report_secs = secs - secs % 60;
                    return (Some(secs), None);
                }
                return (None, None);
            }
            match self.idle_since_ms.take() {
                Some(_) if self.last_report_secs >= 120 => {
                    let away = self.last_report_secs;
                    self.last_report_secs = 0;
                    (None, Some(away))
                }
                _ => {
                    self.last_report_secs = 0;
                    (None, None)
                }
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{start, watch_folders};

#[cfg(windows)]
mod imp {
    use super::portable;
    use crate::platform::windows::wide;
    use kratos_actions::routines::SystemEvent;
    use kratos_core::{KratosError, Result};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WM_APP_NET: u32 = WM_APP + 41;
    const WM_APP_WIFI: u32 = WM_APP + 42;
    const TIMER_TICK: usize = 1;
    const DEVICE_SETTLE: Duration = Duration::from_millis(1200);

    struct State {
        tx: Sender<SystemEvent>,
        idle: portable::IdleTracker,
        last_exe: String,
        device_dirty: Option<Instant>,
        drives: u32,
        /// Name of each known drive, for the moment it is gone and cannot be asked.
        labels: HashMap<char, String>,
        /// `None` until the endpoints could be read once: then nothing has "arrived".
        audio: Option<Vec<(String, bool)>>,
        audio_polled: Instant,
        network: Option<(bool, Option<String>)>,
        battery: Option<(u8, bool)>,
    }

    // False positive on the windows-gnu build-std toolchain: the initializer is already `const`.
    thread_local! {
        #[allow(clippy::missing_const_for_thread_local)]
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    fn emit(state: &State, event: SystemEvent) {
        if state.tx.send(event).is_err() {
            tracing::debug!("trigger receiver is gone");
        }
    }

    fn with_state(f: impl FnOnce(&mut State)) {
        STATE.with(|s| {
            // A re-entrant message during a handler is skipped, never a panic.
            if let Ok(mut guard) = s.try_borrow_mut() {
                if let Some(state) = guard.as_mut() {
                    f(state);
                }
            }
        });
    }

    fn battery() -> Option<(u8, bool)> {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        // SAFETY: zeroed out-struct written by the call.
        let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        // SAFETY: writes into `s`.
        if unsafe { GetSystemPowerStatus(&mut s) } == 0 || s.BatteryFlag == 128 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
            return None;
        }
        Some((s.BatteryLifePercent, s.ACLineStatus == 1))
    }

    fn logical_drives() -> u32 {
        // SAFETY: no arguments.
        unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() }
    }

    fn drive_label(letter: char) -> String {
        use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW};
        let root = wide(&format!("{letter}:\\"));
        let mut name = [0u16; 128];
        // SAFETY: NUL-terminated root; buffers sized as passed; optional outputs null.
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                name.as_mut_ptr(),
                name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        // SAFETY: NUL-terminated root.
        let removable = unsafe { GetDriveTypeW(root.as_ptr()) } == 2;
        let end = name.iter().position(|c| *c == 0).unwrap_or(0);
        let label = if ok != 0 && end > 0 { String::from_utf16_lossy(&name[..end]) } else { String::new() };
        let kind = if removable { "USB drive" } else { "Drive" };
        if label.is_empty() {
            format!("{kind} {letter}:")
        } else {
            format!("{kind} {letter}: ({label})")
        }
    }

    /// Names of the drives present at start. Network drives are left out: asking
    /// one that is away can take many seconds.
    fn local_labels(drives: u32) -> HashMap<char, String> {
        const DRIVE_REMOTE: u32 = 4;
        portable::new_drives(0, drives)
            .into_iter()
            .filter(|letter| {
                let root = wide(&format!("{letter}:\\"));
                // SAFETY: NUL-terminated root.
                unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) != DRIVE_REMOTE }
            })
            .map(|letter| (letter, drive_label(letter)))
            .collect()
    }

    /// Tell a change of the connection or of the Wi-Fi network it goes through.
    fn note_network(s: &mut State, connected: bool) {
        let ssid = if connected { crate::platform::windows::wlan::current_ssid() } else { None };
        let now = (connected, ssid);
        if s.network.as_ref() != Some(&now) {
            s.network = Some(now.clone());
            emit(s, SystemEvent::Network { connected: now.0, ssid: now.1 });
        }
    }

    fn foreground_exe(hwnd: HWND) -> Option<String> {
        use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
        let mut pid = 0u32;
        // SAFETY: valid out-pointer; a stale hwnd just yields pid 0.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == 0 {
            return None;
        }
        // SAFETY: query-only access; the handle is closed below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: the buffer holds `len` UTF-16 units.
        let ok = unsafe { QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len) };
        // SAFETY: closes the handle opened above.
        unsafe { CloseHandle(process) };
        (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }

    unsafe extern "system" fn on_foreground(
        _hook: WinEventHook,
        _event: u32,
        hwnd: HWND,
        _obj: i32,
        _child: i32,
        _thread: u32,
        _time: u32,
    ) {
        let Some(exe) = foreground_exe(hwnd) else { return };
        with_state(|s| {
            let stem = kratos_actions::routines::exe_stem(&exe);
            if stem != s.last_exe {
                s.last_exe = stem;
                emit(s, SystemEvent::AppFocused { exe });
            }
        });
    }

    type WinEventHook = windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK;

    unsafe extern "system" fn on_network(
        context: *const core::ffi::c_void,
        hint: windows_sys::Win32::Networking::WinSock::NL_NETWORK_CONNECTIVITY_HINT,
    ) {
        // Thread-pool callback: hop to the trigger thread.
        // SAFETY: `context` is the message window handle registered below; PostMessageW is thread-safe.
        unsafe { PostMessageW(context as HWND, WM_APP_NET, hint.ConnectivityLevel as usize, 0) };
    }

    fn settle_devices(s: &mut State) {
        let drives = logical_drives();
        for letter in portable::new_drives(s.drives, drives) {
            let name = drive_label(letter);
            s.labels.insert(letter, name.clone());
            emit(s, SystemEvent::DeviceArrived { name });
        }
        for letter in portable::new_drives(drives, s.drives) {
            let name = s.labels.remove(&letter).unwrap_or_else(|| format!("Drive {letter}:"));
            emit(s, SystemEvent::DeviceRemoved { name });
        }
        s.drives = drives;
        poll_audio(s);
    }

    fn poll_audio(s: &mut State) {
        s.audio_polled = Instant::now();
        let Ok(now) = crate::platform::windows::audio::endpoints() else { return };
        if let Some(before) = &s.audio {
            for (name, output) in portable::added(before, &now) {
                emit(s, SystemEvent::AudioArrived { name, output });
            }
            for (name, output) in portable::added(&now, before) {
                emit(s, SystemEvent::AudioRemoved { name, output });
            }
        }
        s.audio = Some(now);
    }

    fn tick(s: &mut State) {
        use windows_sys::Win32::System::SystemInformation::GetTickCount;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        // SAFETY: cbSize is set; writes into `info`.
        if unsafe { GetLastInputInfo(&mut info) } != 0 {
            // SAFETY: no arguments.
            let idle_ms = u64::from(unsafe { GetTickCount() }.wrapping_sub(info.dwTime));
            match s.idle.step(idle_ms) {
                (Some(secs), _) => emit(s, SystemEvent::Idle { secs }),
                (_, Some(away)) => emit(s, SystemEvent::Returned { idle_secs: away }),
                _ => {}
            }
        }
        if s.device_dirty.is_some_and(|t| t.elapsed() >= DEVICE_SETTLE) {
            s.device_dirty = None;
            settle_devices(s);
        } else if s.audio_polled.elapsed() >= Duration::from_secs(30) {
            // Bluetooth headsets can connect without a device-interface arrival.
            poll_audio(s);
        }
        // Battery drift between power notifications (some drivers only send AC changes).
        if let Some(b) = battery() {
            if s.battery != Some(b) {
                s.battery = Some(b);
                emit(s, SystemEvent::Battery { percent: b.0, on_ac: b.1 });
            }
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_WTSSESSION_CHANGE => {
                let event = match wparam as u32 {
                    WTS_SESSION_UNLOCK => Some(SystemEvent::Unlock),
                    WTS_SESSION_LOCK => Some(SystemEvent::Lock),
                    _ => None,
                };
                if let Some(e) = event {
                    with_state(|s| emit(s, e));
                }
                0
            }
            WM_POWERBROADCAST => {
                if wparam as u32 == PBT_POWERSETTINGCHANGE {
                    with_state(|s| {
                        if let Some(b) = battery() {
                            if s.battery != Some(b) {
                                s.battery = Some(b);
                                emit(s, SystemEvent::Battery { percent: b.0, on_ac: b.1 });
                            }
                        }
                    });
                }
                1
            }
            WM_DEVICECHANGE => {
                if matches!(wparam as u32, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) {
                    with_state(|s| s.device_dirty = Some(Instant::now()));
                }
                1
            }
            WM_APP_NET => {
                let connected = portable::has_internet(wparam as i32);
                with_state(|s| note_network(s, connected));
                0
            }
            WM_APP_WIFI => {
                // joined or left a Wi-Fi network; a PC that is online by cable too gets no connectivity hint for it
                with_state(|s| {
                    if let Some((connected, _)) = s.network {
                        note_network(s, connected);
                    }
                });
                0
            }
            WM_TIMER if wparam == TIMER_TICK => {
                with_state(tick);
                0
            }
            // SAFETY: default handling for everything else.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    static STARTED: AtomicBool = AtomicBool::new(false);

    /// Start the trigger thread (once per process). Events go to `tx`.
    pub fn start(tx: Sender<SystemEvent>) -> Result<()> {
        if STARTED.swap(true, Ordering::SeqCst) {
            return Err(KratosError::Denied("the trigger thread is already running".into()));
        }
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
        std::thread::Builder::new()
            .name("kratos-triggers".into())
            .spawn(move || run(tx, ready_tx))
            .map_err(|e| KratosError::Backend(format!("could not start the trigger thread: {e}")))?;
        ready_rx.recv_timeout(Duration::from_secs(5)).map_err(|_| KratosError::Backend("the trigger thread did not start".into()))?
    }

    fn run(tx: Sender<SystemEvent>, ready: Sender<Result<()>>) {
        use windows_sys::Win32::NetworkManagement::IpHelper::NotifyNetworkConnectivityHintChange;
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::System::Power::RegisterPowerSettingNotification;
        use windows_sys::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
        use windows_sys::Win32::System::SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING};
        use windows_sys::Win32::UI::Accessibility::SetWinEventHook;

        let class = wide("KratosTriggers");
        // SAFETY: null module name = this executable.
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance, lpszClassName: class.as_ptr(), ..unsafe_zeroed_class() };
        // SAFETY: the class struct and its name outlive the call.
        unsafe { RegisterClassW(&wc) };
        // SAFETY: message-only window of the class registered above.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            let _ =
                ready.send(Err(KratosError::Backend(format!("could not create the trigger window: {}", std::io::Error::last_os_error()))));
            return;
        }
        let audio =
            crate::platform::windows::audio::endpoints().map_err(|e| tracing::warn!("audio devices could not be listed yet: {e}")).ok();
        let drives = logical_drives();
        STATE.with(|s| {
            *s.borrow_mut() = Some(State {
                tx,
                idle: portable::IdleTracker::new(),
                last_exe: String::new(),
                device_dirty: None,
                drives,
                labels: local_labels(drives),
                audio,
                audio_polled: Instant::now(),
                network: None,
                battery: None,
            })
        });
        // SAFETY: every registration targets the window owned by this thread,
        // which lives (and pumps messages) for the rest of the process.
        unsafe {
            WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
            RegisterPowerSettingNotification(hwnd, &GUID_ACDC_POWER_SOURCE, DEVICE_NOTIFY_WINDOW_HANDLE);
            RegisterPowerSettingNotification(hwnd, &GUID_BATTERY_PERCENTAGE_REMAINING, DEVICE_NOTIFY_WINDOW_HANDLE);
            let mut filter: DEV_BROADCAST_DEVICEINTERFACE_W = std::mem::zeroed();
            filter.dbcc_size = std::mem::size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32;
            filter.dbcc_devicetype = DBT_DEVTYP_DEVICEINTERFACE;
            RegisterDeviceNotificationW(
                hwnd,
                (&filter as *const DEV_BROADCAST_DEVICEINTERFACE_W).cast(),
                DEVICE_NOTIFY_WINDOW_HANDLE | DEVICE_NOTIFY_ALL_INTERFACE_CLASSES,
            );
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                std::ptr::null_mut(),
                Some(on_foreground),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            let mut net: HANDLE = std::ptr::null_mut();
            let status = NotifyNetworkConnectivityHintChange(Some(on_network), hwnd as *const core::ffi::c_void, true, &mut net);
            if status != 0 {
                tracing::warn!("network change notifications unavailable (error {status})");
            }
            SetTimer(hwnd, TIMER_TICK, 2000, None);
        }
        crate::platform::windows::wlan::watch_connections(hwnd, WM_APP_WIFI);
        let _ = ready.send(Ok(()));
        let mut msg: MSG = MSG {
            hwnd: std::ptr::null_mut(),
            message: 0,
            wParam: 0,
            lParam: 0,
            time: 0,
            pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
        };
        // SAFETY: standard message pump for the window created on this thread.
        while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
            // SAFETY: as above.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn unsafe_zeroed_class() -> WNDCLASSW {
        // SAFETY: WNDCLASSW is plain data; all-zero is a valid "unset" value.
        unsafe { std::mem::zeroed() }
    }

    // ---------------------------------------------------------------
    // Folder watchers
    // ---------------------------------------------------------------

    struct Watcher {
        stop: Arc<AtomicBool>,
    }

    fn watchers() -> &'static Mutex<HashMap<String, Watcher>> {
        static W: OnceLock<Mutex<HashMap<String, Watcher>>> = OnceLock::new();
        W.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Watch exactly `folders` (start new watchers, stop removed ones).
    pub fn watch_folders(folders: &[String], tx: Sender<SystemEvent>) {
        let mut map = watchers().lock().unwrap_or_else(|p| p.into_inner());
        map.retain(|path, w| {
            let keep = folders.iter().any(|f| f.eq_ignore_ascii_case(path));
            if !keep {
                w.stop.store(true, Ordering::SeqCst);
            }
            keep
        });
        for folder in folders {
            if map.keys().any(|k| k.eq_ignore_ascii_case(folder)) {
                continue;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let (path, flag, tx) = (folder.clone(), stop.clone(), tx.clone());
            let spawned = std::thread::Builder::new().name("kratos-folder-watch".into()).spawn(move || watch(&path, &flag, &tx));
            match spawned {
                Ok(_) => {
                    map.insert(folder.clone(), Watcher { stop });
                }
                Err(e) => tracing::warn!("could not watch {folder}: {e}"),
            }
        }
    }

    /// Pause before a folder that is away (an unplugged or network drive) is tried again.
    const RETRY: Duration = Duration::from_secs(10);

    /// Watch `folder` until told to stop. When it is not there, or goes away, wait for it.
    fn watch(folder: &str, stop: &AtomicBool, tx: &Sender<SystemEvent>) {
        let mut said = false;
        while !stop.load(Ordering::SeqCst) {
            let started = Instant::now();
            let Some(problem) = watch_once(folder, stop, tx) else { return };
            // one line for each time it goes away, not one for every try
            if !said || started.elapsed() >= RETRY {
                tracing::warn!("watching {folder} is paused until it is back: {problem}");
                said = true;
            }
            let waiting = Instant::now();
            while waiting.elapsed() < RETRY && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }

    /// One watch: `None` = told to stop or nobody listens, else why it ended.
    fn watch_once(folder: &str, stop: &AtomicBool, tx: &Sender<SystemEvent>) -> Option<std::io::Error> {
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
            FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
        let path = wide(folder);
        // SAFETY: NUL-terminated path; directory handle for change notifications.
        let dir = unsafe {
            CreateFileW(
                path.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        if dir == INVALID_HANDLE_VALUE || dir.is_null() {
            return Some(std::io::Error::last_os_error());
        }
        let mut problem = None;
        // SAFETY: manual-reset event, unnamed.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        let mut buf = vec![0u32; 16 * 1024];
        let mut last_emit: Option<Instant> = None;
        while !stop.load(Ordering::SeqCst) {
            // SAFETY: zeroed OVERLAPPED with our event.
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = event;
            // SAFETY: the buffer is DWORD-aligned and outlives the I/O (we wait for completion below).
            let ok = unsafe {
                ReadDirectoryChangesW(
                    dir,
                    buf.as_mut_ptr().cast(),
                    (buf.len() * 4) as u32,
                    1,
                    FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE,
                    std::ptr::null_mut(),
                    &mut ov,
                    None,
                )
            };
            if ok == 0 {
                problem = Some(std::io::Error::last_os_error());
                break;
            }
            let mut bytes = 0u32;
            loop {
                // SAFETY: waits on our own event handle.
                if unsafe { WaitForSingleObject(event, 1000) } == 0 {
                    break;
                }
                if stop.load(Ordering::SeqCst) {
                    // SAFETY: cancels the I/O issued above on this handle.
                    unsafe { CancelIoEx(dir, &ov) };
                    break;
                }
            }
            // SAFETY: waits for the (completed or cancelled) I/O so `buf` is no longer in use.
            let done = unsafe { GetOverlappedResult(dir, &ov, &mut bytes, 1) };
            let failed = (done == 0).then(std::io::Error::last_os_error);
            if stop.load(Ordering::SeqCst) {
                break;
            }
            if failed.is_some() {
                problem = failed;
                break;
            }
            if bytes == 0 {
                continue;
            }
            // Walk the FILE_NOTIFY_INFORMATION chain for the first file name.
            let base = buf.as_ptr().cast::<u8>();
            let mut offset = 0usize;
            let mut first: Option<String> = None;
            loop {
                if offset + std::mem::size_of::<FILE_NOTIFY_INFORMATION>() > bytes as usize {
                    break;
                }
                // SAFETY: offsets come from the kernel's NextEntryOffset chain inside `bytes`.
                let info = unsafe { &*base.add(offset).cast::<FILE_NOTIFY_INFORMATION>() };
                let len = (info.FileNameLength / 2) as usize;
                // SAFETY: FileName holds FileNameLength bytes of UTF-16 within the buffer.
                let name = unsafe { std::slice::from_raw_parts(info.FileName.as_ptr(), len) };
                if first.is_none() {
                    first = Some(String::from_utf16_lossy(name));
                }
                if info.NextEntryOffset == 0 {
                    break;
                }
                offset += info.NextEntryOffset as usize;
            }
            // At most one event per 2 s per folder (a save is many notifications).
            if last_emit.is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) {
                last_emit = Some(Instant::now());
                let changed = match first {
                    Some(n) => format!("{}\\{}", folder.trim_end_matches('\\'), n),
                    None => folder.to_string(),
                };
                if tx.send(SystemEvent::FileChanged { path: changed }).is_err() {
                    break;
                }
            }
        }
        // SAFETY: closes the handles opened above.
        unsafe {
            CloseHandle(event);
            CloseHandle(dir);
        }
        problem
    }
}

#[cfg(test)]
mod tests {
    use super::portable::*;

    #[test]
    fn drive_and_endpoint_diffs() {
        assert_eq!(new_drives(0b0100, 0b10100), vec!['E']);
        assert!(new_drives(0b111, 0b011).is_empty());
        assert_eq!(added(&["a", "b"], &["b", "c"]), vec!["c"]);
        assert!(has_internet(3) && has_internet(4) && !has_internet(2) && !has_internet(1));
    }

    #[test]
    fn idle_reports_once_a_minute_and_return_after_two() {
        let mut t = IdleTracker::new();
        assert_eq!(t.step(30_000), (None, None));
        assert_eq!(t.step(61_000), (Some(61), None));
        assert_eq!(t.step(90_000), (None, None));
        assert_eq!(t.step(125_000), (Some(125), None));
        assert_eq!(t.step(500), (None, Some(120)));
        assert_eq!(t.step(70_000), (Some(70), None));
        assert_eq!(t.step(100), (None, None), "a one-minute pause is not 'away'");
    }
}
