//! A scripted backend for the sense tests: nothing touches the real desktop.

use crate::engine::{test_support, CapabilityEngine};
use crate::host::PlatformHooks;
use kratos_core::{KratosConfig, KratosError, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct SenseHooks {
    idle: Mutex<Option<u64>>,
    spoken: Mutex<Vec<String>>,
    answers: Mutex<HashMap<String, Value>>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl SenseHooks {
    pub fn set_idle(&self, ms: Option<u64>) {
        *self.idle.lock().unwrap() = ms;
    }

    /// What `op` answers from now on.
    #[allow(dead_code)]
    pub fn answer(&self, op: &str, value: Value) {
        self.answers.lock().unwrap().insert(op.to_string(), value);
    }

    pub fn spoken(&self) -> Vec<String> {
        self.spoken.lock().unwrap().clone()
    }

    #[allow(dead_code)]
    pub fn calls_of(&self, op: &str) -> Vec<Value> {
        self.calls.lock().unwrap().iter().filter(|(o, _)| o == op).map(|(_, a)| a.clone()).collect()
    }
}

impl PlatformHooks for SenseHooks {
    fn open_target(&self, target: &str, _args: &[String]) -> Result<String> {
        self.calls.lock().unwrap().push(("open_target".into(), json!(target)));
        Ok(format!("Launched {target}"))
    }

    fn system_control(&self, op: &str, arg: &Value) -> Result<Value> {
        self.calls.lock().unwrap().push((op.to_string(), arg.clone()));
        if let Some(v) = self.answers.lock().unwrap().get(op) {
            return Ok(v.clone());
        }
        match op {
            "input_idle" => match *self.idle.lock().unwrap() {
                Some(ms) => Ok(json!({ "ms": ms })),
                None => Err(KratosError::NotConfigured("no idle clock".into())),
            },
            "speak" => {
                self.spoken.lock().unwrap().push(arg["text"].as_str().unwrap_or("").to_string());
                Ok(json!({ "summary": "spoken" }))
            }
            _ => Err(KratosError::NotConfigured(format!("the test backend has no `{op}`"))),
        }
    }
}

pub fn engine(hooks: Arc<SenseHooks>, tweak: impl FnOnce(&mut KratosConfig)) -> (tempfile::TempDir, CapabilityEngine) {
    test_support::engine_with_config(hooks, tweak)
}
