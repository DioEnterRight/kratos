//! Paired phones and their keys.

use crate::crypto::{b64, unb64, Secret};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::{Arc, Mutex, MutexGuard};

pub const MAX_DEVICES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    #[serde(serialize_with = "put_key", deserialize_with = "take_key")]
    pub key: Secret,
    pub name: String,
    #[serde(default)]
    pub platform: String,
}

fn put_key<S: Serializer>(key: &Secret, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&b64(&key.0))
}

fn take_key<'de, D: Deserializer<'de>>(d: D) -> Result<Secret, D::Error> {
    unb64(&String::deserialize(d)?).map(Secret).map_err(serde::de::Error::custom)
}

/// Where the device keys live between runs (the desktop app: the DPAPI vault).
pub trait DeviceStore: Send + Sync {
    /// Every stored device; an empty list when nothing was stored yet.
    fn load(&self) -> Result<Vec<Device>, String>;
    fn save(&self, devices: &[Device]) -> Result<(), String>;
}

/// Keeps devices for this process only.
#[derive(Default)]
pub struct MemoryStore(Mutex<Vec<Device>>);

impl DeviceStore for MemoryStore {
    fn load(&self) -> Result<Vec<Device>, String> {
        self.0.lock().map(|d| d.clone()).map_err(|e| e.to_string())
    }

    fn save(&self, devices: &[Device]) -> Result<(), String> {
        *self.0.lock().map_err(|e| e.to_string())? = devices.to_vec();
        Ok(())
    }
}

/// The paired phones, read from the store on first use. A store that cannot
/// be read is never overwritten: pairing fails instead.
pub struct DeviceBook {
    store: Arc<dyn DeviceStore>,
    devices: Mutex<Option<Vec<Device>>>,
}

impl DeviceBook {
    pub fn new(store: Arc<dyn DeviceStore>) -> Self {
        Self { store, devices: Mutex::new(None) }
    }

    fn open(&self) -> Result<MutexGuard<'_, Option<Vec<Device>>>, String> {
        let mut slot = self.devices.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_none() {
            *slot = Some(self.store.load()?);
        }
        Ok(slot)
    }

    pub fn list(&self) -> Result<Vec<Device>, String> {
        Ok(self.open()?.clone().unwrap_or_default())
    }

    /// The device with this id; `Err` when the store cannot be read.
    pub fn find(&self, id: &str) -> Result<Option<Device>, String> {
        Ok(self.open()?.as_ref().and_then(|all| all.iter().find(|d| d.id == id).cloned()))
    }

    pub fn get(&self, id: &str) -> Option<Device> {
        self.find(id).ok().flatten()
    }

    fn change(&self, edit: impl FnOnce(&mut Vec<Device>) -> Result<bool, String>) -> Result<bool, String> {
        let mut slot = self.open()?;
        let mut next = slot.clone().unwrap_or_default();
        if !edit(&mut next)? {
            return Ok(false);
        }
        self.store.save(&next)?;
        *slot = Some(next);
        Ok(true)
    }

    pub fn add(&self, device: Device) -> Result<(), String> {
        self.change(|all| {
            if all.len() >= MAX_DEVICES {
                return Err(format!("{MAX_DEVICES} phones are paired already; remove one first"));
            }
            all.push(device);
            Ok(true)
        })
        .map(drop)
    }

    /// The phone's current name; stored only when it changed.
    pub fn rename(&self, id: &str, name: &str, platform: &str) -> Result<bool, String> {
        self.change(|all| {
            let Some(d) = all.iter_mut().find(|d| d.id == id) else { return Ok(false) };
            if d.name == name && d.platform == platform {
                return Ok(false);
            }
            (d.name, d.platform) = (name.to_string(), platform.to_string());
            Ok(true)
        })
    }

    pub fn remove(&self, id: &str) -> Result<bool, String> {
        self.change(|all| {
            let before = all.len();
            all.retain(|d| d.id != id);
            Ok(all.len() != before)
        })
    }
}

/// A name a phone gave itself, made safe to show: one line, no control or
/// direction characters, at most 40 characters.
pub fn clean_name(raw: &str) -> String {
    let shown = |c: &char| {
        !c.is_control()
            && !matches!(*c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let name: String = raw.trim().chars().filter(shown).take(40).collect();
    if name.trim().is_empty() {
        "Phone".into()
    } else {
        name.trim().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(n: usize) -> Device {
        Device { id: format!("d-{n}"), key: Secret([n as u8; 32]), name: "Pixel".into(), platform: "android".into() }
    }

    #[test]
    fn the_book_survives_a_restart_and_caps_the_list() {
        let store: Arc<dyn DeviceStore> = Arc::new(MemoryStore::default());
        let book = DeviceBook::new(store.clone());
        for n in 0..MAX_DEVICES {
            book.add(device(n)).unwrap();
        }
        assert!(book.add(device(99)).is_err());
        assert!(book.rename("d-1", "Pixel 9", "android").unwrap());
        assert!(!book.rename("d-1", "Pixel 9", "android").unwrap(), "nothing changed, nothing written");
        assert!(book.remove("d-0").unwrap() && !book.remove("d-0").unwrap());
        let again = DeviceBook::new(store);
        assert_eq!(again.list().unwrap().len(), MAX_DEVICES - 1);
        assert_eq!(again.get("d-1").unwrap().name, "Pixel 9");
        let text = serde_json::to_string(&device(3)).unwrap();
        assert_eq!(serde_json::from_str::<Device>(&text).unwrap(), device(3));
    }

    struct Broken;
    impl DeviceStore for Broken {
        fn load(&self) -> Result<Vec<Device>, String> {
            Err("vault locked".into())
        }
        fn save(&self, _: &[Device]) -> Result<(), String> {
            panic!("an unreadable store must not be overwritten")
        }
    }

    #[test]
    fn an_unreadable_store_is_never_overwritten() {
        let book = DeviceBook::new(Arc::new(Broken));
        assert!(book.add(device(1)).is_err() && book.list().is_err() && book.get("d-1").is_none());
    }

    #[test]
    fn phone_names_are_safe_to_show() {
        assert_eq!(clean_name("  Pixel\n9\u{202e} "), "Pixel9");
        assert_eq!(clean_name("\u{200b}"), "Phone");
        assert_eq!(clean_name("\u{061c}"), "Phone");
        assert_eq!(clean_name("\u{061c}(1) Pixel"), "(1) Pixel");
        assert_eq!(clean_name(&"x".repeat(90)).len(), 40);
    }
}
