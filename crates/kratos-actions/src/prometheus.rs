//! Project Prometheus: fuel-metered WebAssembly tool plugins.
//!
//! Plugins are `.wasm` binaries or `.wat` text files in the plugin folder.
//! They run inside the `wasmi` interpreter with a fuel budget (bounded CPU),
//! a memory cap and no ambient authority: the only host functions are
//! `kratos.log(ptr, len)` and `kratos.now_ms() -> i64`. No filesystem, no
//! network, no desktop access.
//!
//! Two calling conventions:
//! * **string ABI** — export `memory`, `alloc(len) -> ptr` and
//!   `run(ptr, len) -> i64`, where the result packs `(out_ptr << 32) | out_len`
//!   of a UTF-8 output buffer;
//! * **numeric ABI** — any exported function with i32/i64/f32/f64
//!   parameters, called with `call`.
//!
//! Self-evolution: the brain can author a new plugin as WAT with `create`;
//! it is compiled and validated before it is saved.

use kratos_core::{KratosError, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Instant;
use wasmi::{Caller, Config, Engine, Extern, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, Val, ValType};

#[derive(Debug, Clone, Serialize)]
pub struct PluginInfo {
    pub name: String,
    pub file: String,
    pub format: String,
    pub string_abi: bool,
    pub functions: Vec<String>,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginRun {
    pub plugin: String,
    pub output: Value,
    pub fuel_used: u64,
    pub elapsed_ms: f64,
    pub logs: Vec<String>,
}

struct HostState {
    limits: StoreLimits,
    logs: Vec<String>,
}

pub struct Prometheus {
    dir: PathBuf,
    fuel: u64,
    max_memory: usize,
    engine: Engine,
}

const EXAMPLES: &[(&str, &str)] = &[
    (
        "rot13.wat",
        r#";; KRATOS Prometheus example: ROT13 over the input text (string ABI).
(module
  (import "kratos" "log" (func $log (param i32 i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (data (i32.const 0) "rot13 plugin online")
  (func $alloc (export "alloc") (param $len i32) (result i32)
    (local $ptr i32) (local $end i32)
    (local.set $ptr (global.get $heap))
    (local.set $end (i32.add (local.get $ptr) (local.get $len)))
    (block $done
      (loop $grow
        (br_if $done (i32.le_u (local.get $end) (i32.mul (memory.size) (i32.const 65536))))
        (if (i32.lt_s (memory.grow (i32.const 1)) (i32.const 0)) (then (unreachable)))
        (br $grow)))
    (global.set $heap (i32.and (i32.add (local.get $end) (i32.const 7)) (i32.const -8)))
    (local.get $ptr))
  (func (export "run") (param $ptr i32) (param $len i32) (result i64)
    (local $out i32) (local $i i32) (local $c i32)
    (call $log (i32.const 0) (i32.const 19))
    (local.set $out (call $alloc (local.get $len)))
    (block $exit
      (loop $next
        (br_if $exit (i32.ge_u (local.get $i) (local.get $len)))
        (local.set $c (i32.load8_u (i32.add (local.get $ptr) (local.get $i))))
        (if (i32.and (i32.ge_u (local.get $c) (i32.const 97)) (i32.le_u (local.get $c) (i32.const 122)))
          (then (local.set $c (i32.add (i32.const 97) (i32.rem_u (i32.add (i32.sub (local.get $c) (i32.const 97)) (i32.const 13)) (i32.const 26)))))
          (else
            (if (i32.and (i32.ge_u (local.get $c) (i32.const 65)) (i32.le_u (local.get $c) (i32.const 90)))
              (then (local.set $c (i32.add (i32.const 65) (i32.rem_u (i32.add (i32.sub (local.get $c) (i32.const 65)) (i32.const 13)) (i32.const 26))))))))
        (i32.store8 (i32.add (local.get $out) (local.get $i)) (local.get $c))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $next)))
    (i64.or (i64.shl (i64.extend_i32_u (local.get $out)) (i64.const 32)) (i64.extend_i32_u (local.get $len))))
)
"#,
    ),
    (
        "wordcount.wat",
        r#";; KRATOS Prometheus example: count bytes, words and lines; returns JSON (string ABI).
(module
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (data (i32.const 0) "{\22bytes\22:")
  (data (i32.const 16) ",\22words\22:")
  (data (i32.const 32) ",\22lines\22:")
  (data (i32.const 48) "}")
  (func $alloc (export "alloc") (param $len i32) (result i32)
    (local $ptr i32) (local $end i32)
    (local.set $ptr (global.get $heap))
    (local.set $end (i32.add (local.get $ptr) (local.get $len)))
    (block $done
      (loop $grow
        (br_if $done (i32.le_u (local.get $end) (i32.mul (memory.size) (i32.const 65536))))
        (if (i32.lt_s (memory.grow (i32.const 1)) (i32.const 0)) (then (unreachable)))
        (br $grow)))
    (global.set $heap (i32.and (i32.add (local.get $end) (i32.const 7)) (i32.const -8)))
    (local.get $ptr))
  (func $put_u32 (param $dst i32) (param $n i32) (result i32)
    (local $len i32) (local $i i32)
    (if (i32.eqz (local.get $n))
      (then (i32.store8 (local.get $dst) (i32.const 48)) (return (i32.add (local.get $dst) (i32.const 1)))))
    (block $b (loop $l
      (br_if $b (i32.eqz (local.get $n)))
      (i32.store8 (i32.add (i32.const 512) (local.get $len)) (i32.add (i32.const 48) (i32.rem_u (local.get $n) (i32.const 10))))
      (local.set $n (i32.div_u (local.get $n) (i32.const 10)))
      (local.set $len (i32.add (local.get $len) (i32.const 1)))
      (br $l)))
    (block $b2 (loop $l2
      (br_if $b2 (i32.ge_u (local.get $i) (local.get $len)))
      (i32.store8 (i32.add (local.get $dst) (local.get $i))
        (i32.load8_u (i32.add (i32.const 512) (i32.sub (i32.sub (local.get $len) (local.get $i)) (i32.const 1)))))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br $l2)))
    (i32.add (local.get $dst) (local.get $len)))
  (func $put_lit (param $dst i32) (param $src i32) (param $n i32) (result i32)
    (memory.copy (local.get $dst) (local.get $src) (local.get $n))
    (i32.add (local.get $dst) (local.get $n)))
  (func (export "run") (param $ptr i32) (param $len i32) (result i64)
    (local $i i32) (local $c i32) (local $words i32) (local $lines i32) (local $inword i32) (local $out i32) (local $p i32)
    (block $exit
      (loop $next
        (br_if $exit (i32.ge_u (local.get $i) (local.get $len)))
        (local.set $c (i32.load8_u (i32.add (local.get $ptr) (local.get $i))))
        (if (i32.eq (local.get $c) (i32.const 10)) (then (local.set $lines (i32.add (local.get $lines) (i32.const 1)))))
        (if (i32.or (i32.or (i32.eq (local.get $c) (i32.const 32)) (i32.eq (local.get $c) (i32.const 10)))
                    (i32.or (i32.eq (local.get $c) (i32.const 9)) (i32.eq (local.get $c) (i32.const 13))))
          (then (local.set $inword (i32.const 0)))
          (else
            (if (i32.eqz (local.get $inword))
              (then (local.set $words (i32.add (local.get $words) (i32.const 1))) (local.set $inword (i32.const 1))))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $next)))
    (if (i32.gt_u (local.get $len) (i32.const 0)) (then (local.set $lines (i32.add (local.get $lines) (i32.const 1)))))
    (local.set $out (call $alloc (i32.const 64)))
    (local.set $p (call $put_lit (local.get $out) (i32.const 0) (i32.const 9)))
    (local.set $p (call $put_u32 (local.get $p) (local.get $len)))
    (local.set $p (call $put_lit (local.get $p) (i32.const 16) (i32.const 9)))
    (local.set $p (call $put_u32 (local.get $p) (local.get $words)))
    (local.set $p (call $put_lit (local.get $p) (i32.const 32) (i32.const 9)))
    (local.set $p (call $put_u32 (local.get $p) (local.get $lines)))
    (local.set $p (call $put_lit (local.get $p) (i32.const 48) (i32.const 1)))
    (i64.or (i64.shl (i64.extend_i32_u (local.get $out)) (i64.const 32)) (i64.extend_i32_u (i32.sub (local.get $p) (local.get $out)))))
)
"#,
    ),
    (
        "fib.wat",
        r#";; KRATOS Prometheus example: iterative Fibonacci (numeric ABI). call fib with [n].
(module
  (func (export "fib") (param $n i64) (result i64)
    (local $a i64) (local $b i64) (local $t i64)
    (local.set $b (i64.const 1))
    (block $done
      (loop $step
        (br_if $done (i64.eqz (local.get $n)))
        (local.set $t (i64.add (local.get $a) (local.get $b)))
        (local.set $a (local.get $b))
        (local.set $b (local.get $t))
        (local.set $n (i64.sub (local.get $n) (i64.const 1)))
        (br $step)))
    (local.get $a))
)
"#,
    ),
];

/// Marks a plugin folder that was given its examples.
const SEEDED: &str = ".examples-seeded";

/// `value` as a whole number of the range a plugin parameter takes. Rounding
/// or cutting it would compute with another number than the answer names.
fn integer(value: f64, min: f64, end: f64) -> Result<i64> {
    if value.fract() == 0.0 && value >= min && value < end {
        Ok(value as i64)
    } else {
        Err(KratosError::Denied(format!("{value} does not fit this parameter: it takes whole numbers from {min} to below {end}")))
    }
}

fn wasm_err(e: impl std::fmt::Display) -> KratosError {
    KratosError::Backend(format!("plugin error: {e}"))
}

impl Prometheus {
    pub fn new(dir: PathBuf, fuel: u64, max_memory_mb: u32) -> Self {
        let mut config = Config::default();
        config.consume_fuel(true);
        Self { dir, fuel: fuel.max(1_000), max_memory: (max_memory_mb.max(1) as usize) * 1024 * 1024, engine: Engine::new(&config) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Write the bundled example plugins once, into a folder that has no
    /// plugins yet. Examples the owner deleted stay deleted.
    pub fn seed_examples(&self) -> Result<usize> {
        std::fs::create_dir_all(&self.dir)?;
        let seeded = self.dir.join(SEEDED);
        if seeded.exists() {
            return Ok(0);
        }
        if !self.list().is_empty() {
            std::fs::write(&seeded, "")?;
            return Ok(0);
        }
        let mut n = 0;
        for (file, source) in EXAMPLES {
            let path = self.dir.join(file);
            if !path.exists() {
                std::fs::write(&path, source)?;
                n += 1;
            }
        }
        std::fs::write(&seeded, "")?;
        Ok(n)
    }

    fn sanitize(name: &str) -> Result<String> {
        let stem = name.trim().trim_end_matches(".wasm").trim_end_matches(".wat");
        let clean: String = stem.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
        if clean.is_empty() || clean.len() > 64 {
            return Err(KratosError::Denied("plugin names use 1-64 letters, digits, '-' or '_'".into()));
        }
        Ok(clean)
    }

    /// The plugin file called `name`. The names of the files in the folder are
    /// compared as they are, so everything `list` shows can be run and deleted.
    fn locate(&self, name: &str) -> Result<PathBuf> {
        let wanted = name.trim();
        for ext in ["wasm", "wat"] {
            let mut files = std::fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|e| e.path());
            let is = |part: Option<&std::ffi::OsStr>| part.is_some_and(|s| s.to_string_lossy() == wanted);
            let same = |p: &PathBuf| p.extension().is_some_and(|e| e == ext) && (is(p.file_stem()) || is(p.file_name())) && p.is_file();
            if let Some(found) = files.find(same) {
                return Ok(found);
            }
        }
        let stem = Self::sanitize(name)?;
        for ext in ["wasm", "wat"] {
            let p = self.dir.join(format!("{stem}.{ext}"));
            if p.is_file() {
                return Ok(p);
            }
        }
        Err(KratosError::Denied(format!("no plugin named `{stem}` in {}", self.dir.display())))
    }

    fn compile_path(&self, path: &Path) -> Result<Module> {
        let bytes = std::fs::read(path)?;
        self.compile_bytes(&bytes, path.extension().and_then(|e| e.to_str()) == Some("wat"))
    }

    fn compile_bytes(&self, bytes: &[u8], is_text: bool) -> Result<Module> {
        let wasm = if is_text {
            let text = std::str::from_utf8(bytes).map_err(|_| KratosError::Denied("WAT source is not UTF-8".into()))?;
            wat::parse_str(text).map_err(|e| KratosError::Denied(format!("WAT does not parse: {e}")))?
        } else {
            bytes.to_vec()
        };
        Module::new(&self.engine, &wasm).map_err(|e| KratosError::Denied(format!("module rejected: {e}")))
    }

    fn describe(&self, path: &Path) -> Option<PluginInfo> {
        let module = self.compile_path(path).ok()?;
        let mut functions = Vec::new();
        let mut has = (false, false, false);
        for export in module.exports() {
            match export.ty() {
                wasmi::ExternType::Func(_) => {
                    let name = export.name().to_string();
                    has.0 |= name == "run";
                    has.1 |= name == "alloc";
                    functions.push(name);
                }
                wasmi::ExternType::Memory(_) => has.2 |= export.name() == "memory",
                _ => {}
            }
        }
        Some(PluginInfo {
            name: path.file_stem()?.to_string_lossy().to_string(),
            file: path.to_string_lossy().to_string(),
            format: path.extension()?.to_string_lossy().to_string(),
            string_abi: has.0 && has.1 && has.2,
            functions,
            bytes: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        })
    }

    pub fn list(&self) -> Vec<PluginInfo> {
        let Ok(read) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut out: Vec<PluginInfo> = read
            .flatten()
            .map(|e| e.path())
            .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("wasm") | Some("wat")))
            .filter_map(|p| self.describe(&p))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    fn instantiate(&self, module: &Module) -> Result<(Store<HostState>, wasmi::Instance)> {
        let limits = StoreLimitsBuilder::new()
            .memory_size(self.max_memory)
            .instances(1)
            .memories(1)
            .tables(4)
            .table_elements(100_000)
            .trap_on_grow_failure(false)
            .build();
        let mut store = Store::new(&self.engine, HostState { limits, logs: Vec::new() });
        store.limiter(|s| &mut s.limits);
        store.set_fuel(self.fuel).map_err(wasm_err)?;
        let mut linker = <Linker<HostState>>::new(&self.engine);
        linker
            .func_wrap("kratos", "log", |mut caller: Caller<'_, HostState>, ptr: i32, len: i32| {
                let Some(Extern::Memory(mem)) = caller.get_export("memory") else { return };
                let len = (len.max(0) as usize).min(4096);
                let mut buf = vec![0u8; len];
                if mem.read(&caller, ptr.max(0) as usize, &mut buf).is_ok() && caller.data().logs.len() < 64 {
                    let line = String::from_utf8_lossy(&buf).to_string();
                    caller.data_mut().logs.push(line);
                }
            })
            .map_err(wasm_err)?;
        linker
            .func_wrap("kratos", "now_ms", |_caller: Caller<'_, HostState>| -> i64 { kratos_core::unix_ms() as i64 })
            .map_err(wasm_err)?;
        let instance = linker
            .instantiate_and_start(&mut store, module)
            .map_err(|e| KratosError::Denied(format!("plugin could not start (imports allowed: kratos.log, kratos.now_ms): {e}")))?;
        Ok((store, instance))
    }

    fn fuel_error(e: wasmi::Error) -> KratosError {
        if e.as_trap_code() == Some(wasmi::TrapCode::OutOfFuel) {
            KratosError::Denied("plugin exhausted its fuel budget (raise [prometheus].fuel for heavier tools)".into())
        } else {
            wasm_err(e)
        }
    }

    /// Run a string-ABI plugin on `input`.
    pub fn run(&self, name: &str, input: &str) -> Result<PluginRun> {
        let path = self.locate(name)?;
        let module = self.compile_path(&path)?;
        let started = Instant::now();
        let (mut store, instance) = self.instantiate(&module)?;
        let memory =
            instance.get_memory(&store, "memory").ok_or_else(|| KratosError::Denied("string plugins must export `memory`".into()))?;
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, "alloc")
            .map_err(|_| KratosError::Denied("string plugins must export alloc(len: i32) -> i32".into()))?;
        let run = instance
            .get_typed_func::<(i32, i32), i64>(&store, "run")
            .map_err(|_| KratosError::Denied("string plugins must export run(ptr: i32, len: i32) -> i64".into()))?;
        let bytes = input.as_bytes();
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(KratosError::Denied("plugin input exceeds 4 MB".into()));
        }
        let ptr = alloc.call(&mut store, bytes.len() as i32).map_err(Self::fuel_error)?;
        memory.write(&mut store, ptr.max(0) as usize, bytes).map_err(wasm_err)?;
        let packed = run.call(&mut store, (ptr, bytes.len() as i32)).map_err(Self::fuel_error)?;
        let (out_ptr, out_len) = (((packed as u64) >> 32) as usize, ((packed as u64) & 0xFFFF_FFFF) as usize);
        if out_len > 4 * 1024 * 1024 {
            return Err(KratosError::Denied("plugin output exceeds 4 MB".into()));
        }
        let mut out = vec![0u8; out_len];
        memory.read(&store, out_ptr, &mut out).map_err(wasm_err)?;
        let text = String::from_utf8_lossy(&out).to_string();
        let output = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
        let remaining = store.get_fuel().unwrap_or(0);
        Ok(PluginRun {
            plugin: path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            output,
            fuel_used: self.fuel.saturating_sub(remaining),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            logs: std::mem::take(&mut store.data_mut().logs),
        })
    }

    /// Call a numeric-ABI export with numbers converted to its parameter types.
    pub fn call(&self, name: &str, function: &str, args: &[f64]) -> Result<PluginRun> {
        let path = self.locate(name)?;
        let module = self.compile_path(&path)?;
        let started = Instant::now();
        let (mut store, instance) = self.instantiate(&module)?;
        let func = instance
            .get_func(&store, function)
            .ok_or_else(|| KratosError::Denied(format!("plugin has no exported function `{function}`")))?;
        let ty = func.ty(&store);
        if ty.params().len() != args.len() {
            return Err(KratosError::Denied(format!("`{function}` takes {} argument(s), got {}", ty.params().len(), args.len())));
        }
        let inputs: Vec<Val> = ty
            .params()
            .iter()
            .zip(args)
            .map(|(t, a)| match t {
                // up to 2^32: an unsigned number travels in the same 32 bits
                ValType::I32 => integer(*a, -2_147_483_648.0, 4_294_967_296.0).map(|n| Val::I32(n as i32)),
                ValType::I64 => integer(*a, -9_223_372_036_854_775_808.0, 9_223_372_036_854_775_808.0).map(Val::I64),
                ValType::F32 => Ok(Val::F32(wasmi::F32::from_float(*a as f32))),
                ValType::F64 => Ok(Val::F64(wasmi::F64::from_float(*a))),
                other => Err(KratosError::Denied(format!("unsupported parameter type {other:?}"))),
            })
            .collect::<Result<_>>()?;
        let mut outputs: Vec<Val> = ty.results().iter().map(|t| Val::default_for_ty(*t)).collect();
        func.call(&mut store, &inputs, &mut outputs).map_err(Self::fuel_error)?;
        let values: Vec<Value> = outputs
            .iter()
            .map(|v| match v {
                Val::I32(x) => json!(x),
                Val::I64(x) => json!(x),
                Val::F32(x) => json!(x.to_float()),
                Val::F64(x) => json!(x.to_float()),
                other => json!(format!("{other:?}")),
            })
            .collect();
        let remaining = store.get_fuel().unwrap_or(0);
        Ok(PluginRun {
            plugin: path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            output: if values.len() == 1 { values[0].clone() } else { Value::Array(values) },
            fuel_used: self.fuel.saturating_sub(remaining),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            logs: std::mem::take(&mut store.data_mut().logs),
        })
    }

    /// Compile, validate and save a new WAT plugin (self-evolution).
    pub fn create(&self, name: &str, wat_source: &str) -> Result<PluginInfo> {
        let stem = Self::sanitize(name)?;
        // never over the owner's own source, and a .wasm of this name would run instead of the new one
        if let Ok(old) = self.locate(&stem) {
            return Err(KratosError::Denied(format!(
                "a plugin called `{stem}` already exists ({}); delete it first or pick another name",
                old.display()
            )));
        }
        if wat_source.len() > 256 * 1024 {
            return Err(KratosError::Denied("plugin source exceeds 256 KB".into()));
        }
        let module = self.compile_bytes(wat_source.as_bytes(), true)?;
        // Instantiate once so missing imports are reported before saving.
        self.instantiate(&module)?;
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{stem}.wat"));
        std::fs::write(&path, wat_source)?;
        self.describe(&path).ok_or_else(|| KratosError::Backend("saved plugin could not be re-read".into()))
    }

    pub fn delete(&self, name: &str) -> Result<String> {
        let path = self.locate(name)?;
        std::fs::remove_file(&path)?;
        Ok(format!("Removed plugin {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> (tempfile::TempDir, Prometheus) {
        let dir = tempfile::tempdir().unwrap();
        let p = Prometheus::new(dir.path().join("plugins"), 5_000_000, 16);
        assert_eq!(p.seed_examples().unwrap(), 3);
        (dir, p)
    }

    #[test]
    fn examples_seed_and_list_with_abis() {
        let (_d, p) = runtime();
        let list = p.list();
        assert_eq!(list.len(), 3);
        let rot = list.iter().find(|i| i.name == "rot13").unwrap();
        assert!(rot.string_abi);
        let fib = list.iter().find(|i| i.name == "fib").unwrap();
        assert!(!fib.string_abi);
        assert_eq!(p.seed_examples().unwrap(), 0, "seeding is idempotent");
        for name in ["rot13", "wordcount", "fib"] {
            p.delete(name).unwrap();
        }
        assert_eq!(p.seed_examples().unwrap(), 0, "deleted examples stay deleted");
        assert!(p.list().is_empty());
    }

    #[test]
    fn string_abi_runs_with_logs_and_fuel_accounting() {
        let (_d, p) = runtime();
        let out = p.run("rot13", "Hello, Kratos!").unwrap();
        assert_eq!(out.output, json!("Uryyb, Xengbf!"));
        assert_eq!(out.logs, vec!["rot13 plugin online".to_string()]);
        assert!(out.fuel_used > 0);
        let wc = p.run("wordcount", "one two three\nfour").unwrap();
        assert_eq!(wc.output, json!({"bytes": 18, "words": 4, "lines": 2}));
    }

    #[test]
    fn numeric_abi_and_argument_checks() {
        let (_d, p) = runtime();
        assert_eq!(p.call("fib", "fib", &[30.0]).unwrap().output, json!(832040));
        assert!(p.call("fib", "fib", &[]).is_err());
        assert!(p.call("fib", "nope", &[1.0]).is_err());
        assert!(p.call("fib", "fib", &[2.9]).is_err(), "not computed with 2");
        p.create("same", "(module (func (export \"same\") (param i32) (result i32) local.get 0))").unwrap();
        assert_eq!(p.call("same", "same", &[-5.0]).unwrap().output, json!(-5));
        assert!(p.call("same", "same", &[5_000_000_000.0]).is_err());
        assert!(p.call("same", "same", &[f64::NAN]).is_err());
    }

    #[test]
    fn every_listed_plugin_answers_to_its_name_and_none_is_overwritten() {
        let (_d, p) = runtime();
        let source = "(module (func (export \"one\") (result i32) i32.const 1))";
        for file in ["hash.v2.wat", "word tool.wat"] {
            std::fs::write(p.dir().join(file), source).unwrap();
        }
        for name in ["hash.v2", "word tool"] {
            assert!(p.list().iter().any(|i| i.name == name));
            assert_eq!(p.call(name, "one", &[]).unwrap().output, json!(1), "{name}");
            p.delete(name).unwrap();
        }
        p.create("mine", source).unwrap();
        for again in ["mine", "mi.ne"] {
            let err = p.create(again, "(module)").unwrap_err().to_string();
            assert!(err.contains("already exists"), "{err}");
        }
        assert_eq!(std::fs::read_to_string(p.dir().join("mine.wat")).unwrap(), source);
    }

    #[test]
    fn fuel_budget_stops_runaway_plugins() {
        let dir = tempfile::tempdir().unwrap();
        let p = Prometheus::new(dir.path().to_path_buf(), 10_000, 16);
        p.create("spin", "(module (func (export \"spin\") (loop $l (br $l))))").unwrap();
        let err = p.call("spin", "spin", &[]).unwrap_err().to_string();
        assert!(err.contains("fuel"), "{err}");
    }

    #[test]
    fn create_rejects_bad_source_and_forbidden_imports() {
        let (_d, p) = runtime();
        assert!(p.create("broken", "(module (func").is_err());
        assert!(p.create("sneaky", "(module (import \"env\" \"system\" (func)))").is_err());
        assert!(p.create("../escape", "(module)").is_ok(), "names are sanitised");
        assert!(p.locate("escape").is_ok());
        assert!(p.delete("escape").is_ok());
        assert!(p.locate("escape").is_err());
    }
}
