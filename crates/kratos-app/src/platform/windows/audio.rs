//! Master volume and mute of the default playback device through Core Audio
//! (`IMMDeviceEnumerator` → default render endpoint → `IAudioEndpointVolume`).
//!
//! Unlike the media keys, these calls set exact levels and read the real state
//! back, so "volume 40" lands on 40 % and the HUD can show the true value.
//! All COM work runs on one dedicated multithreaded-apartment thread owned by
//! this module; the default endpoint is resolved on every call so plugging in
//! headphones is picked up immediately.

/// Pure helpers shared by the Windows implementation; compiled and tested on
/// every OS.
pub(crate) mod portable {
    /// Endpoint scalar (0.0–1.0) to a whole percentage.
    pub fn scalar_to_percent(scalar: f32) -> u8 {
        if !scalar.is_finite() {
            return 0;
        }
        (scalar.clamp(0.0, 1.0) * 100.0).round() as u8
    }

    /// Whole percentage (clamped to 100) to an endpoint scalar.
    pub fn percent_to_scalar(percent: u8) -> f32 {
        f32::from(percent.min(100)) / 100.0
    }

    /// The microphone is off only when no default microphone is live.
    pub fn all_muted(microphones: &[bool]) -> bool {
        !microphones.is_empty() && microphones.iter().all(|muted| *muted)
    }

    /// The `{GUID}` part of an MMDevice endpoint id such as
    /// `{0.0.0.00000000}.{9a3f…}`.
    pub fn endpoint_guid(id: &str) -> Option<&str> {
        let (_, guid) = id.trim().rsplit_once("}.")?;
        let guid = guid.trim();
        let shaped = guid.len() == 38
            && guid.starts_with('{')
            && guid.ends_with('}')
            && guid[1..37].chars().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() });
        shaped.then_some(guid)
    }

    /// Registry key (under `HKEY_LOCAL_MACHINE`) holding the property store of
    /// a render endpoint.
    pub fn render_properties_key(guid: &str) -> String {
        format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render\\{guid}\\Properties")
    }

    /// Same for a capture (microphone) endpoint.
    pub fn capture_properties_key(guid: &str) -> String {
        format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Capture\\{guid}\\Properties")
    }

    /// `PKEY_Device_DeviceDesc` value name ("Speakers", "Headphones").
    pub const DEVICE_DESC_VALUE: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";
    /// `PKEY_DeviceInterface_FriendlyName` value name ("Realtek(R) Audio").
    pub const INTERFACE_NAME_VALUE: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";

    /// Compose the friendly name Windows shows ("Speakers (Realtek(R) Audio)").
    pub fn friendly_name(description: Option<&str>, interface: Option<&str>) -> Option<String> {
        let description = description.map(str::trim).filter(|d| !d.is_empty());
        let interface = interface.map(str::trim).filter(|i| !i.is_empty());
        match (description, interface) {
            (Some(d), Some(i)) => Some(format!("{d} ({i})")),
            (Some(d), None) => Some(d.to_string()),
            (None, Some(i)) => Some(i.to_string()),
            (None, None) => None,
        }
    }
}

#[cfg(windows)]
pub use imp::{capture_muted, default_device_name, endpoints, set_capture_mute, set_mute, set_volume, volume};

#[cfg(windows)]
mod imp {
    use super::portable;
    use kratos_core::{KratosError, Result};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;
    use windows::core::{IUnknown, HRESULT};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eCapture, eCommunications, eConsole, eRender, EDataFlow, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};

    /// `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)`: no active endpoint of that kind.
    const E_NOTFOUND: HRESULT = HRESULT(0x8007_0490_u32 as i32);

    type Task = Box<dyn FnOnce(std::result::Result<&IMMDeviceEnumerator, &str>) + Send>;

    static WORKER: OnceLock<Mutex<Sender<Task>>> = OnceLock::new();

    /// Current master volume (percent) and mute state.
    pub fn volume() -> Result<(u8, bool)> {
        run("volume query", |enumerator| {
            let endpoint = endpoint_volume(enumerator)?;
            read_state(&endpoint)
        })
    }

    /// Set the master volume to `percent` (clamped to 100); returns the level
    /// read back from the device.
    pub fn set_volume(percent: u8) -> Result<u8> {
        run("volume change", move |enumerator| {
            let endpoint = endpoint_volume(enumerator)?;
            // SAFETY: the endpoint lives on this worker thread; a NULL event
            // context is allowed.
            unsafe { endpoint.SetMasterVolumeLevelScalar(portable::percent_to_scalar(percent), std::ptr::null()) }
                .map_err(|err| KratosError::Backend(format!("could not set the volume: {err}")))?;
            Ok(read_state(&endpoint)?.0)
        })
    }

    /// Mute (`Some(true)`), unmute (`Some(false)`) or toggle (`None`); returns
    /// the mute state read back from the device.
    pub fn set_mute(mute: Option<bool>) -> Result<bool> {
        run("mute change", move |enumerator| {
            let endpoint = endpoint_volume(enumerator)?;
            let (_, muted) = read_state(&endpoint)?;
            let target = mute.unwrap_or(!muted);
            // SAFETY: as in `set_volume`.
            unsafe { endpoint.SetMute(target, std::ptr::null()) }
                .map_err(|err| KratosError::Backend(format!("could not change mute: {err}")))?;
            Ok(read_state(&endpoint)?.1)
        })
    }

    /// The endpoint id Windows gives a device.
    fn device_id(device: &IMMDevice) -> Result<String> {
        // SAFETY: GetId returns a CoTaskMem string that we own and free.
        unsafe {
            let raw = device.GetId().map_err(|err| KratosError::Backend(format!("could not read the endpoint id: {err}")))?;
            let text = raw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw.0 as *const _));
            Ok(text)
        }
    }

    /// Volume controls of the default microphones. Windows keeps two defaults,
    /// one for apps in general (KRATOS records from it) and one for calls; when
    /// both are the same device it is listed once.
    fn default_microphones(enumerator: &IMMDeviceEnumerator) -> Result<Vec<IAudioEndpointVolume>> {
        let mut ids: Vec<String> = Vec::new();
        let mut found = Vec::new();
        for role in [eConsole, eCommunications] {
            // SAFETY: the enumerator was created on this worker thread.
            let device = match unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, role) } {
                Ok(device) => device,
                Err(err) if err.code() == E_NOTFOUND => continue,
                Err(err) => return Err(KratosError::Backend(format!("could not open the default microphone: {err}"))),
            };
            let id = device_id(&device)?;
            if ids.contains(&id) {
                continue;
            }
            ids.push(id);
            // SAFETY: activation of a documented interface on a live device object.
            let endpoint = unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }
                .map_err(|err| KratosError::Backend(format!("could not open the microphone volume control: {err}")))?;
            found.push(endpoint);
        }
        if found.is_empty() {
            return Err(KratosError::NotConfigured("no microphone is active".into()));
        }
        Ok(found)
    }

    fn mute_states(microphones: &[IAudioEndpointVolume]) -> Result<Vec<bool>> {
        microphones.iter().map(|m| Ok(read_state(m)?.1)).collect()
    }

    /// Friendly name of the default playback device, e.g.
    /// "Speakers (Realtek(R) Audio)".
    pub fn default_device_name() -> Result<String> {
        run("device query", |enumerator| {
            let device = default_device(enumerator)?;
            let id = device_id(&device)?;
            let name = portable::endpoint_guid(&id).and_then(|guid| {
                let key = portable::render_properties_key(guid);
                portable::friendly_name(
                    registry_string(&key, portable::DEVICE_DESC_VALUE).as_deref(),
                    registry_string(&key, portable::INTERFACE_NAME_VALUE).as_deref(),
                )
            });
            Ok(name.unwrap_or_else(|| "default playback device".to_string()))
        })
    }

    /// Mute (`Some(true)`), unmute (`Some(false)`) or toggle (`None`) the
    /// default microphones, the general one and the one for calls. Returns the
    /// state read back: muted only when both are.
    pub fn set_capture_mute(mute: Option<bool>) -> Result<bool> {
        run("microphone mute", move |enumerator| {
            let microphones = default_microphones(enumerator)?;
            let target = mute.unwrap_or(!portable::all_muted(&mute_states(&microphones)?));
            for endpoint in &microphones {
                // SAFETY: as in `set_volume`.
                unsafe { endpoint.SetMute(target, std::ptr::null()) }
                    .map_err(|err| KratosError::Backend(format!("could not change the microphone mute: {err}")))?;
            }
            let now = mute_states(&microphones)?;
            // one that stayed muted after an unmute counts as muted, so the answer is never better than the truth
            Ok(if target { portable::all_muted(&now) } else { now.contains(&true) })
        })
    }

    /// Whether the default microphones are all muted (changes nothing).
    pub fn capture_muted() -> Result<bool> {
        run("microphone state", |enumerator| Ok(portable::all_muted(&mute_states(&default_microphones(enumerator)?)?)))
    }

    /// Active audio endpoints: `(friendly name, is_output)`.
    pub fn endpoints() -> Result<Vec<(String, bool)>> {
        run("endpoint list", |enumerator| {
            let mut out = Vec::new();
            for (flow, output) in [(eRender, true), (eCapture, false)] {
                for id in endpoint_ids(enumerator, flow)? {
                    let name = portable::endpoint_guid(&id).and_then(|guid| {
                        let key = if output { portable::render_properties_key(guid) } else { portable::capture_properties_key(guid) };
                        portable::friendly_name(
                            registry_string(&key, portable::DEVICE_DESC_VALUE).as_deref(),
                            registry_string(&key, portable::INTERFACE_NAME_VALUE).as_deref(),
                        )
                    });
                    out.push((name.unwrap_or(id), output));
                }
            }
            Ok(out)
        })
    }

    fn endpoint_ids(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Result<Vec<String>> {
        // SAFETY: the enumerator lives on this worker thread; the collection
        // and its devices are used only here, and every id string is freed.
        unsafe {
            let list = enumerator
                .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
                .map_err(|err| KratosError::Backend(format!("could not list audio endpoints: {err}")))?;
            let count = list.GetCount().map_err(|err| KratosError::Backend(format!("could not count audio endpoints: {err}")))?;
            let mut ids = Vec::with_capacity(count as usize);
            for i in 0..count {
                let Ok(device) = list.Item(i) else { continue };
                let Ok(raw) = device.GetId() else { continue };
                ids.push(raw.to_string().unwrap_or_default());
                CoTaskMemFree(Some(raw.0 as *const _));
            }
            Ok(ids)
        }
    }

    fn read_state(endpoint: &IAudioEndpointVolume) -> Result<(u8, bool)> {
        // SAFETY: plain getters on an endpoint owned by this worker thread.
        unsafe {
            let level =
                endpoint.GetMasterVolumeLevelScalar().map_err(|err| KratosError::Backend(format!("could not read the volume: {err}")))?;
            let muted = endpoint.GetMute().map_err(|err| KratosError::Backend(format!("could not read the mute state: {err}")))?;
            Ok((portable::scalar_to_percent(level), muted.as_bool()))
        }
    }

    fn default_device(enumerator: &IMMDeviceEnumerator) -> Result<IMMDevice> {
        // SAFETY: the enumerator was created on this worker thread.
        unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(|err| {
            if err.code() == E_NOTFOUND {
                KratosError::NotConfigured("no audio playback device is active (connect speakers or headphones)".into())
            } else {
                KratosError::Backend(format!("could not open the default playback device: {err}"))
            }
        })
    }

    fn endpoint_volume(enumerator: &IMMDeviceEnumerator) -> Result<IAudioEndpointVolume> {
        let device = default_device(enumerator)?;
        // SAFETY: activation of a documented interface on a live device object.
        unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }
            .map_err(|err| KratosError::Backend(format!("could not open the endpoint volume control: {err}")))
    }

    /// Read a `REG_SZ` value below `HKEY_LOCAL_MACHINE`.
    fn registry_string(subkey: &str, value: &str) -> Option<String> {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let value_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let mut buffer = vec![0u16; 256];
        for _ in 0..2 {
            let mut bytes = u32::try_from(buffer.len() * 2).unwrap_or(u32::MAX);
            // SAFETY: both names are NUL-terminated; the buffer pointer and its
            // byte length describe writable memory we own.
            let status = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    subkey_w.as_ptr(),
                    value_w.as_ptr(),
                    RRF_RT_REG_SZ,
                    std::ptr::null_mut(),
                    buffer.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if status == ERROR_SUCCESS {
                let units = (bytes as usize / 2).min(buffer.len());
                let end = buffer[..units].iter().position(|&u| u == 0).unwrap_or(units);
                let text = String::from_utf16_lossy(&buffer[..end]).trim().to_string();
                return (!text.is_empty()).then_some(text);
            }
            // ERROR_MORE_DATA: grow to the reported size and retry once.
            if status != windows_sys::Win32::Foundation::ERROR_MORE_DATA {
                return None;
            }
            buffer = vec![0u16; (bytes as usize).div_ceil(2) + 1];
        }
        None
    }

    /// Run `job` on the Core Audio worker thread and wait for its answer.
    fn run<T: Send + 'static>(what: &'static str, job: impl FnOnce(&IMMDeviceEnumerator) -> Result<T> + Send + 'static) -> Result<T> {
        let (reply, answer) = channel::<Result<T>>();
        let task: Task = Box::new(move |enumerator| {
            let result = match enumerator {
                Ok(enumerator) => job(enumerator),
                Err(reason) => Err(KratosError::NotConfigured(format!("Windows audio is unavailable: {reason}"))),
            };
            let _ = reply.send(result);
        });
        submit(task)?;
        match answer.recv_timeout(Duration::from_secs(5)) {
            Ok(result) => result,
            Err(_) => Err(KratosError::Backend(format!("the audio {what} did not finish in time"))),
        }
    }

    fn submit(task: Task) -> Result<()> {
        let sender = WORKER.get_or_init(|| Mutex::new(spawn_worker()));
        let mut guard = sender.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.send(task) {
            Ok(()) => Ok(()),
            Err(returned) => {
                *guard = spawn_worker();
                guard.send(returned.0).map_err(|_| KratosError::Backend("could not start the Core Audio thread".into()))
            }
        }
    }

    fn spawn_worker() -> Sender<Task> {
        let (tx, rx) = channel();
        if let Err(err) = std::thread::Builder::new().name("kratos-core-audio".into()).spawn(move || worker_main(rx)) {
            tracing::warn!("could not start the Core Audio thread: {err}");
        }
        tx
    }

    fn worker_main(tasks: Receiver<Task>) {
        // SAFETY: initialises COM (multithreaded apartment) for this worker
        // thread only; every Core Audio object stays on this thread.
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok();
        let mut enumerator: Option<IMMDeviceEnumerator> = None;
        for task in tasks {
            if let Err(err) = &com {
                task(Err(format!("COM initialisation failed: {err}").as_str()));
                continue;
            }
            if enumerator.is_none() {
                // SAFETY: COM is initialised on this thread; MMDeviceEnumerator
                // is the documented Core Audio entry point.
                enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL) }.ok();
            }
            match &enumerator {
                Some(enumerator) => task(Ok(enumerator)),
                None => task(Err("the Windows audio service (Audiosrv) did not answer")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::portable::*;

    #[test]
    fn scalar_and_percent_round_trip() {
        assert_eq!(scalar_to_percent(0.0), 0);
        assert_eq!(scalar_to_percent(1.0), 100);
        assert_eq!(scalar_to_percent(0.404), 40);
        assert_eq!(scalar_to_percent(0.405), 41);
        assert_eq!(scalar_to_percent(1.7), 100);
        assert_eq!(scalar_to_percent(-0.2), 0);
        assert_eq!(scalar_to_percent(f32::NAN), 0);
        assert_eq!(percent_to_scalar(0), 0.0);
        assert_eq!(percent_to_scalar(40), 0.4);
        assert_eq!(percent_to_scalar(250), 1.0);
        for percent in 0..=100u8 {
            assert_eq!(scalar_to_percent(percent_to_scalar(percent)), percent);
        }
    }

    #[test]
    fn endpoint_ids_yield_their_guid() {
        let id = "{0.0.0.00000000}.{9a3f1c2b-4d5e-4f60-8a7b-1c2d3e4f5a6b}";
        assert_eq!(endpoint_guid(id), Some("{9a3f1c2b-4d5e-4f60-8a7b-1c2d3e4f5a6b}"));
        assert_eq!(endpoint_guid("{0.0.0.00000000}.{not-a-guid}"), None);
        assert_eq!(endpoint_guid("garbage"), None);
        assert_eq!(endpoint_guid("{0.0.0.00000000}.{9a3f1c2b04d5e-4f60-8a7b-1c2d3e4f5a6b}"), None);
        assert_eq!(
            render_properties_key("{9a3f1c2b-4d5e-4f60-8a7b-1c2d3e4f5a6b}"),
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render\\{9a3f1c2b-4d5e-4f60-8a7b-1c2d3e4f5a6b}\\Properties"
        );
    }

    #[test]
    fn friendly_names_are_composed_like_windows() {
        assert_eq!(friendly_name(Some("Speakers"), Some("Realtek(R) Audio")).as_deref(), Some("Speakers (Realtek(R) Audio)"));
        assert_eq!(friendly_name(Some("Headphones"), None).as_deref(), Some("Headphones"));
        assert_eq!(friendly_name(Some("  "), Some("USB Audio")).as_deref(), Some("USB Audio"));
        assert_eq!(friendly_name(None, None), None);
        assert!(DEVICE_DESC_VALUE.ends_with(",2") && INTERFACE_NAME_VALUE.ends_with(",6"));
        assert!(capture_properties_key("{x}").contains("\\Audio\\Capture\\{x}\\"));
    }
}
