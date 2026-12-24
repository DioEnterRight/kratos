//! What the connector layer needs from the application: the credential vault
//! (DPAPI on Windows) and the system browser.

use crate::{CResult, ConnError};
use std::collections::HashMap;
use std::sync::Mutex;

pub trait ConnectorHost: Send + Sync {
    /// A secret by vault / environment name.
    fn secret(&self, name: &str) -> Option<String>;
    fn store_secret(&self, name: &str, value: &str) -> CResult<()>;
    fn remove_secret(&self, name: &str) -> CResult<()>;
    /// Open `url` in the system browser (OAuth sign-in).
    fn open_browser(&self, url: &str) -> CResult<()>;
    /// Tell the owner something now (which site is about to ask for a sign-in).
    fn notice(&self, _line: &str) {}
}

/// An in-process vault: used by tests and by hosts without a persistent
/// store. `open_browser` records the URL and hands it to an optional
/// callback (tests drive the loopback redirect from there).
#[derive(Default)]
pub struct MemoryHost {
    secrets: Mutex<HashMap<String, String>>,
    opened: Mutex<Vec<String>>,
    #[allow(clippy::type_complexity)]
    on_open: Mutex<Option<Box<dyn Fn(&str) + Send>>>,
}

impl MemoryHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_secret(self, name: &str, value: &str) -> Self {
        if let Ok(mut s) = self.secrets.lock() {
            s.insert(name.to_string(), value.to_string());
        }
        self
    }

    pub fn on_open(&self, f: impl Fn(&str) + Send + 'static) {
        if let Ok(mut slot) = self.on_open.lock() {
            *slot = Some(Box::new(f));
        }
    }

    pub fn opened(&self) -> Vec<String> {
        self.opened.lock().map(|o| o.clone()).unwrap_or_default()
    }
}

impl ConnectorHost for MemoryHost {
    fn secret(&self, name: &str) -> Option<String> {
        self.secrets.lock().ok()?.get(name).cloned()
    }

    fn store_secret(&self, name: &str, value: &str) -> CResult<()> {
        self.secrets.lock().map_err(|_| ConnError::Transport("vault lock poisoned".into()))?.insert(name.to_string(), value.to_string());
        Ok(())
    }

    fn remove_secret(&self, name: &str) -> CResult<()> {
        self.secrets.lock().map_err(|_| ConnError::Transport("vault lock poisoned".into()))?.remove(name);
        Ok(())
    }

    fn open_browser(&self, url: &str) -> CResult<()> {
        if let Ok(mut o) = self.opened.lock() {
            o.push(url.to_string());
        }
        if let Ok(cb) = self.on_open.lock() {
            if let Some(cb) = cb.as_ref() {
                cb(url);
            }
        }
        Ok(())
    }
}
