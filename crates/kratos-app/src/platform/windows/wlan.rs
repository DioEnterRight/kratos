//! Wi-Fi survey through the native WLAN API (`wlanapi.dll`): open a client
//! handle, enumerate the wireless interfaces, request a fresh scan and wait
//! (bounded) for the scan-complete notification, then merge the available
//! network list with the BSS list for signal, security, BSSID and channel.
//!
//! No `netsh`, no PowerShell: every buffer the service returns is released
//! with `WlanFreeMemory` and the handle is closed on every path. Windows 11
//! 24H2 and later only return scan results when "Let desktop apps access your
//! location" is on; that case is reported as a setup step, not a failure.

/// Pure helpers shared by the Windows implementation; compiled and tested on
/// every OS.
pub(crate) mod portable {
    use serde::Serialize;
    use serde_json::{json, Value};
    use std::collections::HashMap;

    // DOT11_AUTH_ALGORITHM values (wlantypes.h).
    const AUTH_OPEN: i32 = 1;
    const AUTH_SHARED_KEY: i32 = 2;
    const AUTH_WPA: i32 = 3;
    const AUTH_WPA_PSK: i32 = 4;
    const AUTH_WPA_NONE: i32 = 5;
    const AUTH_RSNA: i32 = 6;
    const AUTH_RSNA_PSK: i32 = 7;
    const AUTH_WPA3_ENT_192: i32 = 8;
    const AUTH_WPA3_SAE: i32 = 9;
    const AUTH_OWE: i32 = 10;
    const AUTH_WPA3_ENT: i32 = 11;
    // DOT11_CIPHER_ALGORITHM values (wlantypes.h).
    const CIPHER_TKIP: i32 = 0x02;
    const CIPHER_CCMP: i32 = 0x04;
    const CIPHER_GCMP: i32 = 0x08;
    const CIPHER_GCMP_256: i32 = 0x09;
    const CIPHER_CCMP_256: i32 = 0x0a;

    /// One entry of `WlanGetAvailableNetworkList`.
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct RawNetwork {
        pub ssid: String,
        /// `wlanSignalQuality`, 0–100.
        pub signal: u8,
        pub secured: bool,
        pub auth: i32,
        pub cipher: i32,
        pub connected: bool,
        pub has_profile: bool,
        pub bss_count: u32,
    }

    /// One entry of `WlanGetNetworkBssList`.
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct RawBss {
        pub ssid: String,
        pub bssid: [u8; 6],
        pub rssi: i32,
        /// `uLinkQuality`, 0–100.
        pub quality: u32,
        pub freq_khz: u32,
    }

    /// A merged network as reported to the assistant.
    #[derive(Debug, Clone, PartialEq, Serialize)]
    pub struct Network {
        pub ssid: String,
        pub hidden: bool,
        /// 0–100.
        pub signal: u8,
        pub security: String,
        /// BSSID of the strongest access point (`aa:bb:cc:dd:ee:ff`).
        pub bssid: String,
        pub channel: Option<u32>,
        pub band: String,
        /// Every band this SSID was seen on.
        pub bands: Vec<String>,
        pub rssi: Option<i32>,
        pub connected: bool,
        /// A saved Windows profile exists for this network.
        pub saved: bool,
        pub access_points: u32,
    }

    /// 802.11 channel number for a centre frequency in kHz (2.4, 4.9/5 and
    /// 6 GHz bands).
    pub fn channel_from_khz(khz: u32) -> Option<u32> {
        if !khz.is_multiple_of(1000) {
            return None;
        }
        let mhz = khz / 1000;
        match mhz {
            2484 => Some(14),
            2412..=2472 if (mhz - 2407).is_multiple_of(5) => Some((mhz - 2407) / 5),
            4910..=4980 if mhz.is_multiple_of(5) => Some((mhz - 4000) / 5),
            5005..=5895 if mhz.is_multiple_of(5) => Some((mhz - 5000) / 5),
            5935 => Some(2),
            5955..=7115 if (mhz - 5950).is_multiple_of(5) => Some((mhz - 5950) / 5),
            _ => None,
        }
    }

    /// Band label for a centre frequency in kHz.
    pub fn band_from_khz(khz: u32) -> &'static str {
        match khz / 1000 {
            2400..=2500 => "2.4 GHz",
            4900..=5900 => "5 GHz",
            5925..=7125 => "6 GHz",
            57_000..=71_000 => "60 GHz",
            _ => "",
        }
    }

    /// Human security label from the default auth and cipher algorithms.
    pub fn security_label(secured: bool, auth: i32, cipher: i32) -> String {
        let base = match auth {
            AUTH_OPEN if secured => "WEP",
            AUTH_OPEN => "Open",
            AUTH_SHARED_KEY => "WEP (shared key)",
            AUTH_WPA => "WPA-Enterprise",
            AUTH_WPA_PSK => "WPA-Personal",
            AUTH_WPA_NONE => "WPA-None",
            AUTH_RSNA => "WPA2-Enterprise",
            AUTH_RSNA_PSK => "WPA2-Personal",
            AUTH_WPA3_ENT_192 => "WPA3-Enterprise 192-bit",
            AUTH_WPA3_SAE => "WPA3-Personal",
            AUTH_OWE => "Enhanced Open (OWE)",
            AUTH_WPA3_ENT => "WPA3-Enterprise",
            _ if secured => "Secured",
            _ => "Open",
        };
        let cipher_name = match cipher {
            CIPHER_CCMP => Some("AES"),
            CIPHER_CCMP_256 => Some("AES-256"),
            CIPHER_GCMP => Some("GCMP"),
            CIPHER_GCMP_256 => Some("GCMP-256"),
            CIPHER_TKIP => Some("TKIP"),
            _ => None,
        };
        let wpa_family = matches!(
            auth,
            AUTH_WPA
                | AUTH_WPA_PSK
                | AUTH_WPA_NONE
                | AUTH_RSNA
                | AUTH_RSNA_PSK
                | AUTH_WPA3_ENT_192
                | AUTH_WPA3_SAE
                | AUTH_WPA3_ENT
                | AUTH_OWE
        );
        match cipher_name {
            Some(name) if wpa_family => format!("{base} ({name})"),
            _ => base.to_string(),
        }
    }

    /// SSID bytes of a `DOT11_SSID` as text (lossy UTF-8, control characters
    /// removed). An empty result means a hidden network.
    pub fn decode_ssid(len: u32, bytes: &[u8; 32]) -> String {
        let used = usize::try_from(len).unwrap_or(0).min(bytes.len());
        let raw = &bytes[..used];
        if raw.iter().all(|&b| b == 0) {
            return String::new();
        }
        String::from_utf8_lossy(raw).chars().filter(|c| !c.is_control()).collect()
    }

    /// `aa:bb:cc:dd:ee:ff`.
    pub fn format_bssid(bssid: &[u8; 6]) -> String {
        bssid.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
    }

    /// Signal quality (0–100) from an RSSI in dBm, as Windows estimates it
    /// (-100 dBm → 0, -50 dBm → 100).
    pub fn rssi_quality(rssi: i32) -> u8 {
        (2 * (rssi.clamp(-100, -50) + 100)) as u8
    }

    /// `WLAN_INTERFACE_STATE` label.
    pub fn interface_state(state: i32) -> &'static str {
        match state {
            0 => "not ready",
            1 => "connected",
            2 => "ad hoc network formed",
            3 => "disconnecting",
            4 => "disconnected",
            5 => "associating",
            6 => "discovering",
            7 => "authenticating",
            _ => "unknown state",
        }
    }

    /// Merge the available-network list with the BSS list: one entry per
    /// SSID (hidden networks stay separate) with the strongest signal, the
    /// strongest access point's BSSID/channel/band, every band seen, and
    /// connected/saved flags. Sorted connected first, then by signal.
    pub fn merge(available: &[RawNetwork], bss: &[RawBss]) -> Vec<Network> {
        let mut networks: Vec<Network> = Vec::new();
        for raw in available {
            let existing = if raw.ssid.is_empty() { None } else { networks.iter().position(|n| n.ssid == raw.ssid) };
            match existing {
                Some(index) => {
                    let network = &mut networks[index];
                    network.connected |= raw.connected;
                    network.saved |= raw.has_profile;
                    network.access_points = network.access_points.max(raw.bss_count);
                    if raw.signal > network.signal {
                        network.signal = raw.signal;
                        network.security = security_label(raw.secured, raw.auth, raw.cipher);
                    }
                }
                None => networks.push(Network {
                    ssid: raw.ssid.clone(),
                    hidden: raw.ssid.is_empty(),
                    signal: raw.signal.min(100),
                    security: security_label(raw.secured, raw.auth, raw.cipher),
                    bssid: String::new(),
                    channel: None,
                    band: String::new(),
                    bands: Vec::new(),
                    rssi: None,
                    connected: raw.connected,
                    saved: raw.has_profile,
                    access_points: raw.bss_count,
                }),
            }
        }

        let mut seen_aps: HashMap<String, u32> = HashMap::new();
        for ap in bss {
            if ap.ssid.is_empty() {
                continue;
            }
            *seen_aps.entry(ap.ssid.clone()).or_default() += 1;
            let quality = if ap.quality > 0 { ap.quality.min(100) as u8 } else { rssi_quality(ap.rssi) };
            let index = match networks.iter().position(|n| n.ssid == ap.ssid) {
                Some(index) => index,
                None => {
                    networks.push(Network {
                        ssid: ap.ssid.clone(),
                        hidden: false,
                        signal: quality,
                        security: "unknown".to_string(),
                        bssid: String::new(),
                        channel: None,
                        band: String::new(),
                        bands: Vec::new(),
                        rssi: None,
                        connected: false,
                        saved: false,
                        access_points: 0,
                    });
                    networks.len() - 1
                }
            };
            let network = &mut networks[index];
            let band = band_from_khz(ap.freq_khz);
            if !band.is_empty() && !network.bands.iter().any(|b| b == band) {
                network.bands.push(band.to_string());
            }
            if network.rssi.is_none_or(|current| ap.rssi > current) {
                network.rssi = Some(ap.rssi);
                network.bssid = format_bssid(&ap.bssid);
                network.channel = channel_from_khz(ap.freq_khz);
                network.band = band.to_string();
            }
            network.signal = network.signal.max(quality);
        }
        for network in &mut networks {
            if let Some(&count) = seen_aps.get(&network.ssid) {
                network.access_points = network.access_points.max(count);
            }
            network.bands.sort();
        }
        networks.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)).then_with(|| a.ssid.cmp(&b.ssid)));
        networks
    }

    /// The JSON answer of the `wlan_scan` operation.
    pub fn report(networks: &[Network], interfaces: &[String], scanned: bool, notes: &[String]) -> Value {
        let connected = networks.iter().find(|n| n.connected).map(|n| n.ssid.clone());
        json!({
            "networks": networks,
            "count": networks.len(),
            "connected": connected,
            "interfaces": interfaces,
            "scanned": scanned,
            "notes": notes,
        })
    }
}

#[cfg(windows)]
pub use imp::{current_ssid, scan, watch_connections};

#[cfg(windows)]
mod imp {
    use super::portable::{self, RawBss, RawNetwork};
    use kratos_core::{KratosError, Result};
    use serde_json::Value;
    use std::ffi::c_void;
    use std::ptr::{addr_of, null, null_mut};
    use std::sync::{Condvar, Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_NDIS_DOT11_POWER_STATE_INVALID, ERROR_SERVICE_DISABLED, ERROR_SERVICE_NOT_ACTIVE, ERROR_SUCCESS, HANDLE,
        HWND,
    };
    use windows_sys::Win32::NetworkManagement::WiFi::{
        dot11_BSS_type_any, wlan_notification_acm_connection_complete, wlan_notification_acm_disconnected,
        wlan_notification_acm_scan_complete, wlan_notification_acm_scan_fail, WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory,
        WlanGetAvailableNetworkList, WlanGetNetworkBssList, WlanOpenHandle, WlanRegisterNotification, WlanScan, L2_NOTIFICATION_DATA,
        WLAN_AVAILABLE_NETWORK, WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_HAS_PROFILE, WLAN_AVAILABLE_NETWORK_LIST,
        WLAN_BSS_ENTRY, WLAN_BSS_LIST, WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WLAN_NOTIFICATION_SOURCE_ACM,
        WLAN_NOTIFICATION_SOURCE_NONE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

    /// WLAN API client version for Windows Vista and later.
    const CLIENT_VERSION: u32 = 2;
    /// Drivers must finish a scan within four seconds; allow a little more.
    const SCAN_WAIT: Duration = Duration::from_millis(4_500);
    /// Fixed wait when scan notifications cannot be registered.
    const SCAN_FALLBACK_WAIT: Duration = Duration::from_millis(3_000);

    /// SSID of the connected Wi-Fi network, if any. Windows 11 24H2+ asks for
    /// location permission first; without it this is `None`.
    pub fn current_ssid() -> Option<String> {
        use windows_sys::Win32::NetworkManagement::WiFi::{
            wlan_intf_opcode_current_connection, WlanQueryInterface, WLAN_CONNECTION_ATTRIBUTES,
        };
        let client = Client::open().ok()?;
        for iface in client.interfaces().ok()? {
            if iface.state != "connected" {
                continue;
            }
            let mut size = 0u32;
            let mut data: *mut c_void = null_mut();
            // SAFETY: valid handle, interface GUID and out-pointers; the buffer is freed by WlanMemory.
            let status = unsafe {
                WlanQueryInterface(client.0, &iface.guid, wlan_intf_opcode_current_connection, null(), &mut size, &mut data, null_mut())
            };
            if status != ERROR_SUCCESS || data.is_null() || (size as usize) < std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>() {
                continue;
            }
            let mem = WlanMemory(data.cast::<WLAN_CONNECTION_ATTRIBUTES>());
            // SAFETY: the service returned at least one WLAN_CONNECTION_ATTRIBUTES.
            let ssid = unsafe { addr_of!((*mem.0).wlanAssociationAttributes.dot11Ssid).read() };
            let name = portable::decode_ssid(ssid.uSSIDLength, &ssid.ucSSID);
            if !name.is_empty() {
                return Some(name);
            }
        }
        None
    }

    /// Post `message` to `window` whenever a Wi-Fi network was joined or left,
    /// for as long as this process runs. Without a WLAN service nothing happens.
    pub fn watch_connections(window: HWND, message: u32) {
        if CONNECTION_MESSAGE.set(message).is_err() {
            return;
        }
        let Ok(client) = Client::open() else { return };
        // SAFETY: valid handle; the callback gets the window as its context and only posts to it.
        let status = unsafe {
            WlanRegisterNotification(
                client.0,
                WLAN_NOTIFICATION_SOURCE_ACM,
                1,
                Some(on_connection),
                window.cast_const(),
                null(),
                null_mut(),
            )
        };
        if status == ERROR_SUCCESS {
            // closing the handle would end the notifications
            std::mem::forget(client);
        } else {
            tracing::warn!("Wi-Fi change notifications unavailable (error {status})");
        }
    }

    static CONNECTION_MESSAGE: OnceLock<u32> = OnceLock::new();

    unsafe extern "system" fn on_connection(data: *mut L2_NOTIFICATION_DATA, window: *mut c_void) {
        let Some(message) = CONNECTION_MESSAGE.get().filter(|_| !data.is_null()) else { return };
        // SAFETY: the service passes a record that is valid during the call.
        let (source, code) = unsafe { (addr_of!((*data).NotificationSource).read(), addr_of!((*data).NotificationCode).read()) };
        let change = [wlan_notification_acm_connection_complete, wlan_notification_acm_disconnected].contains(&(code as i32));
        if source == WLAN_NOTIFICATION_SOURCE_ACM && change {
            // SAFETY: PostMessageW may be called from any thread; the window lives as long as the process.
            unsafe { PostMessageW(window, *message, 0, 0) };
        }
    }

    /// Scan the air on every wireless interface and report the networks.
    pub fn scan() -> Result<Value> {
        let client = Client::open()?;
        let interfaces = client.interfaces()?;
        if interfaces.is_empty() {
            return Err(KratosError::NotConfigured("no Wi-Fi adapter is installed or enabled on this PC".into()));
        }
        // SAFETY: valid handle; the callback only touches process-wide state
        // and stays valid for the life of the process.
        let registered = unsafe {
            WlanRegisterNotification(client.0, WLAN_NOTIFICATION_SOURCE_ACM, 1, Some(on_notification), null(), null(), null_mut())
        } == ERROR_SUCCESS;

        let mut available: Vec<RawNetwork> = Vec::new();
        let mut bss: Vec<RawBss> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        let mut scanned = false;
        let mut radios_off = 0;
        for interface in &interfaces {
            let key = guid_key(&interface.guid);
            let before = current_seq();
            // SAFETY: valid handle and interface GUID; no SSID filter, no IE data.
            let status = unsafe { WlanScan(client.0, &interface.guid, null(), null(), null()) };
            match status {
                ERROR_SUCCESS if registered => match wait_for_scan(key, before, SCAN_WAIT) {
                    Some(true) => scanned = true,
                    Some(false) => {
                        notes.push(format!("{}: the adapter reported a failed scan; showing cached results", interface.description))
                    }
                    None => notes.push(format!(
                        "{}: the scan was still running after {} s; showing the networks seen so far",
                        interface.description,
                        SCAN_WAIT.as_secs_f32()
                    )),
                },
                ERROR_SUCCESS => {
                    std::thread::sleep(SCAN_FALLBACK_WAIT);
                    scanned = true;
                }
                ERROR_ACCESS_DENIED => return Err(location_denied()),
                ERROR_NDIS_DOT11_POWER_STATE_INVALID => {
                    notes.push(format!("{}: the Wi-Fi radio is off", interface.description));
                    radios_off += 1;
                    continue;
                }
                other => notes.push(format!("{}: the scan request failed (error {other}); showing cached results", interface.description)),
            }
            match client.available_networks(&interface.guid) {
                Ok(list) => available.extend(list),
                Err(ERROR_ACCESS_DENIED) => return Err(location_denied()),
                Err(ERROR_NDIS_DOT11_POWER_STATE_INVALID) => notes.push(format!("{}: the Wi-Fi radio is off", interface.description)),
                Err(code) => notes.push(format!("{}: could not read the network list (error {code})", interface.description)),
            }
            if let Ok(list) = client.bss_entries(&interface.guid) {
                bss.extend(list);
            }
        }
        if registered {
            // SAFETY: unregisters this handle's notifications before it closes.
            unsafe { WlanRegisterNotification(client.0, WLAN_NOTIFICATION_SOURCE_NONE, 1, None, null(), null(), null_mut()) };
        }
        drop(client);
        if radios_off == interfaces.len() {
            return Err(KratosError::NotConfigured("Wi-Fi is turned off; turn it on in Settings › Network & internet".into()));
        }

        let networks = portable::merge(&available, &bss);
        let names: Vec<String> = interfaces.iter().map(|i| format!("{} ({})", i.description, i.state)).collect();
        Ok(portable::report(&networks, &names, scanned, &notes))
    }

    fn location_denied() -> KratosError {
        KratosError::NotConfigured(
            "Windows blocked the Wi-Fi scan: turn on Settings › Privacy & security › Location › \"Let desktop apps access your location\" (Wi-Fi scans need it on Windows 11 24H2 and later)".into(),
        )
    }

    struct Interface {
        guid: GUID,
        description: String,
        state: &'static str,
    }

    /// An open WLAN client handle, closed on drop.
    struct Client(HANDLE);

    impl Client {
        fn open() -> Result<Self> {
            let mut negotiated = 0u32;
            let mut handle: HANDLE = null_mut();
            // SAFETY: both out-pointers are valid locals.
            let status = unsafe { WlanOpenHandle(CLIENT_VERSION, null(), &mut negotiated, &mut handle) };
            match status {
                ERROR_SUCCESS => Ok(Self(handle)),
                ERROR_SERVICE_NOT_ACTIVE | ERROR_SERVICE_DISABLED => Err(KratosError::NotConfigured(
                    "the WLAN AutoConfig service (WlanSvc) is not running — this PC may have no Wi-Fi adapter".into(),
                )),
                ERROR_ACCESS_DENIED => Err(location_denied()),
                other => Err(KratosError::Backend(format!("WlanOpenHandle failed with error {other}"))),
            }
        }

        fn interfaces(&self) -> Result<Vec<Interface>> {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
            // SAFETY: valid handle and out-pointer.
            let status = unsafe { WlanEnumInterfaces(self.0, null(), &mut list) };
            if status != ERROR_SUCCESS {
                return Err(KratosError::Backend(format!("WlanEnumInterfaces failed with error {status}")));
            }
            let list = WlanMemory(list);
            let mut found = Vec::new();
            // SAFETY: the service returned a list of `dwNumberOfItems` entries;
            // fields are read through raw pointers derived from the allocation.
            unsafe {
                let count = addr_of!((*list.0).dwNumberOfItems).read() as usize;
                let first = addr_of!((*list.0).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>();
                for index in 0..count {
                    let info = first.add(index);
                    let description = addr_of!((*info).strInterfaceDescription).read();
                    found.push(Interface {
                        guid: addr_of!((*info).InterfaceGuid).read(),
                        description: from_wide(&description),
                        state: portable::interface_state(addr_of!((*info).isState).read()),
                    });
                }
            }
            Ok(found)
        }

        fn available_networks(&self, guid: &GUID) -> std::result::Result<Vec<RawNetwork>, u32> {
            let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
            // SAFETY: valid handle, interface GUID and out-pointer.
            let status = unsafe { WlanGetAvailableNetworkList(self.0, guid, 0, null(), &mut list) };
            if status != ERROR_SUCCESS {
                return Err(status);
            }
            let list = WlanMemory(list);
            let mut found = Vec::new();
            // SAFETY: as in `interfaces`.
            unsafe {
                let count = addr_of!((*list.0).dwNumberOfItems).read() as usize;
                let first = addr_of!((*list.0).Network).cast::<WLAN_AVAILABLE_NETWORK>();
                for index in 0..count {
                    let network = first.add(index);
                    let ssid = addr_of!((*network).dot11Ssid).read();
                    let flags = addr_of!((*network).dwFlags).read();
                    found.push(RawNetwork {
                        ssid: portable::decode_ssid(ssid.uSSIDLength, &ssid.ucSSID),
                        signal: addr_of!((*network).wlanSignalQuality).read().min(100) as u8,
                        secured: addr_of!((*network).bSecurityEnabled).read() != 0,
                        auth: addr_of!((*network).dot11DefaultAuthAlgorithm).read(),
                        cipher: addr_of!((*network).dot11DefaultCipherAlgorithm).read(),
                        connected: flags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                        has_profile: flags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0,
                        bss_count: addr_of!((*network).uNumberOfBssids).read(),
                    });
                }
            }
            Ok(found)
        }

        fn bss_entries(&self, guid: &GUID) -> std::result::Result<Vec<RawBss>, u32> {
            let mut list: *mut WLAN_BSS_LIST = null_mut();
            // SAFETY: valid handle, interface GUID and out-pointer; a NULL SSID
            // asks for every BSS (the security flag is then ignored).
            let status = unsafe { WlanGetNetworkBssList(self.0, guid, null(), dot11_BSS_type_any, 0, null(), &mut list) };
            if status != ERROR_SUCCESS {
                return Err(status);
            }
            let list = WlanMemory(list);
            let mut found = Vec::new();
            // SAFETY: as in `interfaces`; the entries form a contiguous array
            // (information elements follow it and are not read).
            unsafe {
                let count = addr_of!((*list.0).dwNumberOfItems).read() as usize;
                let first = addr_of!((*list.0).wlanBssEntries).cast::<WLAN_BSS_ENTRY>();
                for index in 0..count {
                    let entry = first.add(index);
                    let ssid = addr_of!((*entry).dot11Ssid).read();
                    found.push(RawBss {
                        ssid: portable::decode_ssid(ssid.uSSIDLength, &ssid.ucSSID),
                        bssid: addr_of!((*entry).dot11Bssid).read(),
                        rssi: addr_of!((*entry).lRssi).read(),
                        quality: addr_of!((*entry).uLinkQuality).read(),
                        freq_khz: addr_of!((*entry).ulChCenterFrequency).read(),
                    });
                }
            }
            Ok(found)
        }
    }

    impl Drop for Client {
        fn drop(&mut self) {
            // SAFETY: the handle came from WlanOpenHandle and is closed once.
            unsafe { WlanCloseHandle(self.0, null()) };
        }
    }

    /// A buffer allocated by the WLAN service, released on drop.
    struct WlanMemory<T>(*mut T);

    impl<T> Drop for WlanMemory<T> {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the pointer was returned by a WLAN API call.
                unsafe { WlanFreeMemory(self.0 as *const c_void) };
            }
        }
    }

    /// Scan outcomes reported by the WLAN service, newest last.
    #[derive(Default)]
    struct ScanLog {
        seq: u64,
        events: Vec<(u64, u128, bool)>,
    }

    fn scan_log() -> &'static (Mutex<ScanLog>, Condvar) {
        static LOG: OnceLock<(Mutex<ScanLog>, Condvar)> = OnceLock::new();
        LOG.get_or_init(Default::default)
    }

    fn current_seq() -> u64 {
        scan_log().0.lock().map(|log| log.seq).unwrap_or(0)
    }

    /// Wait until the interface `key` reports a scan outcome newer than
    /// `after`: `Some(true)` complete, `Some(false)` failed, `None` timed out.
    fn wait_for_scan(key: u128, after: u64, timeout: Duration) -> Option<bool> {
        let (log, signal) = scan_log();
        let deadline = Instant::now() + timeout;
        let mut guard = log.lock().ok()?;
        loop {
            if let Some(&(_, _, ok)) = guard.events.iter().find(|(seq, interface, _)| *seq > after && *interface == key) {
                return Some(ok);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            guard = signal.wait_timeout(guard, deadline - now).ok()?.0;
        }
    }

    /// WLAN notification callback (runs on a service thread-pool thread).
    unsafe extern "system" fn on_notification(data: *mut L2_NOTIFICATION_DATA, _context: *mut c_void) {
        if data.is_null() {
            return;
        }
        // SAFETY: the service passes a record that is valid during the call.
        let (source, code, guid) = unsafe {
            (addr_of!((*data).NotificationSource).read(), addr_of!((*data).NotificationCode).read(), addr_of!((*data).InterfaceGuid).read())
        };
        if source != WLAN_NOTIFICATION_SOURCE_ACM {
            return;
        }
        let code = code as i32;
        let ok = if code == wlan_notification_acm_scan_complete {
            true
        } else if code == wlan_notification_acm_scan_fail {
            false
        } else {
            return;
        };
        let (log, signal) = scan_log();
        if let Ok(mut log) = log.lock() {
            log.seq += 1;
            let seq = log.seq;
            log.events.push((seq, guid_key(&guid), ok));
            let len = log.events.len();
            if len > 64 {
                log.events.drain(..len - 64);
            }
        }
        signal.notify_all();
    }

    fn guid_key(guid: &GUID) -> u128 {
        (u128::from(guid.data1) << 96)
            | (u128::from(guid.data2) << 80)
            | (u128::from(guid.data3) << 64)
            | u128::from(u64::from_be_bytes(guid.data4))
    }

    fn from_wide(buffer: &[u16]) -> String {
        let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end]).trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::portable::*;

    #[test]
    fn frequencies_map_to_channels_and_bands() {
        assert_eq!(channel_from_khz(2_412_000), Some(1));
        assert_eq!(channel_from_khz(2_437_000), Some(6));
        assert_eq!(channel_from_khz(2_472_000), Some(13));
        assert_eq!(channel_from_khz(2_484_000), Some(14));
        assert_eq!(channel_from_khz(5_180_000), Some(36));
        assert_eq!(channel_from_khz(5_825_000), Some(165));
        assert_eq!(channel_from_khz(4_920_000), Some(184));
        assert_eq!(channel_from_khz(5_955_000), Some(1));
        assert_eq!(channel_from_khz(5_935_000), Some(2));
        assert_eq!(channel_from_khz(6_115_000), Some(33));
        assert_eq!(channel_from_khz(7_115_000), Some(233));
        assert_eq!(channel_from_khz(2_413_000), None);
        assert_eq!(channel_from_khz(2_412_500), None);
        assert_eq!(channel_from_khz(0), None);
        assert_eq!(band_from_khz(2_437_000), "2.4 GHz");
        assert_eq!(band_from_khz(5_180_000), "5 GHz");
        assert_eq!(band_from_khz(5_955_000), "6 GHz");
        assert_eq!(band_from_khz(60_480_000), "60 GHz");
        assert_eq!(band_from_khz(900_000), "");
    }

    #[test]
    fn security_labels_cover_common_networks() {
        assert_eq!(security_label(false, 1, 0), "Open");
        assert_eq!(security_label(true, 1, 0x101), "WEP");
        assert_eq!(security_label(true, 2, 1), "WEP (shared key)");
        assert_eq!(security_label(true, 7, 4), "WPA2-Personal (AES)");
        assert_eq!(security_label(true, 6, 4), "WPA2-Enterprise (AES)");
        assert_eq!(security_label(true, 4, 2), "WPA-Personal (TKIP)");
        assert_eq!(security_label(true, 9, 4), "WPA3-Personal (AES)");
        assert_eq!(security_label(true, 11, 0x0a), "WPA3-Enterprise (AES-256)");
        assert_eq!(security_label(true, 8, 9), "WPA3-Enterprise 192-bit (GCMP-256)");
        assert_eq!(security_label(true, 10, 4), "Enhanced Open (OWE) (AES)");
        assert_eq!(security_label(true, 42, 0), "Secured");
        assert_eq!(security_label(false, 42, 0), "Open");
    }

    #[test]
    fn ssids_and_bssids_decode() {
        let mut bytes = [0u8; 32];
        bytes[..7].copy_from_slice(b"Stark\x07X");
        assert_eq!(decode_ssid(7, &bytes), "StarkX");
        assert_eq!(decode_ssid(0, &bytes), "");
        assert_eq!(decode_ssid(99, &[0u8; 32]), "");
        let mut utf8 = [0u8; 32];
        let name = "Café 5G".as_bytes();
        utf8[..name.len()].copy_from_slice(name);
        assert_eq!(decode_ssid(name.len() as u32, &utf8), "Café 5G");
        assert_eq!(format_bssid(&[0xaa, 0x0b, 0xcc, 0x01, 0xee, 0xff]), "aa:0b:cc:01:ee:ff");
        assert_eq!(rssi_quality(-50), 100);
        assert_eq!(rssi_quality(-75), 50);
        assert_eq!(rssi_quality(-120), 0);
        assert_eq!(rssi_quality(-20), 100);
        assert_eq!(interface_state(1), "connected");
        assert_eq!(interface_state(99), "unknown state");
    }

    fn net(ssid: &str, signal: u8, connected: bool, has_profile: bool) -> RawNetwork {
        RawNetwork { ssid: ssid.into(), signal, secured: true, auth: 7, cipher: 4, connected, has_profile, bss_count: 1 }
    }

    fn ap(ssid: &str, last: u8, rssi: i32, freq_khz: u32) -> RawBss {
        RawBss { ssid: ssid.into(), bssid: [0x10, 0x20, 0x30, 0x40, 0x50, last], rssi, quality: 0, freq_khz }
    }

    #[test]
    fn networks_merge_by_ssid_with_strongest_access_point() {
        let available = vec![
            net("Home", 60, false, true),
            net("Home", 80, true, false),
            net("Cafe", 90, false, false),
            net("", 40, false, false),
            net("", 30, false, false),
        ];
        let bss = vec![
            ap("Home", 1, -70, 2_437_000),
            ap("Home", 2, -48, 5_180_000),
            ap("Cafe", 3, -55, 2_412_000),
            ap("Neighbour", 4, -80, 5_745_000),
        ];
        let merged = merge(&available, &bss);
        assert_eq!(merged.len(), 5);
        // Connected network first even though Cafe is stronger.
        let home = &merged[0];
        assert_eq!(home.ssid, "Home");
        assert!(home.connected && home.saved);
        assert_eq!(home.signal, 100);
        assert_eq!(home.bssid, "10:20:30:40:50:02");
        assert_eq!(home.channel, Some(36));
        assert_eq!(home.band, "5 GHz");
        assert_eq!(home.bands, vec!["2.4 GHz".to_string(), "5 GHz".to_string()]);
        assert_eq!(home.access_points, 2);
        assert_eq!(home.security, "WPA2-Personal (AES)");
        assert_eq!(merged[1].ssid, "Cafe");
        assert_eq!(merged[1].channel, Some(1));
        // Seen only in the BSS list.
        let neighbour = merged.iter().find(|n| n.ssid == "Neighbour").unwrap();
        assert_eq!(neighbour.security, "unknown");
        assert_eq!(neighbour.signal, 40);
        assert_eq!(neighbour.channel, Some(149));
        // Hidden networks stay separate.
        assert_eq!(merged.iter().filter(|n| n.hidden).count(), 2);
    }

    #[test]
    fn report_has_the_contract_fields() {
        let merged = merge(&[net("Home", 70, true, true)], &[ap("Home", 9, -60, 2_462_000)]);
        let report = report(&merged, &["Intel(R) Wi-Fi 6 AX201 (connected)".into()], true, &[]);
        assert_eq!(report["count"], 1);
        assert_eq!(report["connected"], "Home");
        let first = &report["networks"][0];
        for field in ["ssid", "signal", "security", "bssid", "channel"] {
            assert!(first.get(field).is_some(), "missing {field}");
        }
        assert_eq!(first["channel"], 11);
        assert_eq!(report["scanned"], true);
        assert!(report["notes"].as_array().unwrap().is_empty());
    }
}
