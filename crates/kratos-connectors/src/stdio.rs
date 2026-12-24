//! stdio transport: spawn a local MCP server, newline-delimited JSON-RPC on
//! its stdin/stdout, stderr drained to the log. The child is killed when the
//! transport closes; on Windows it also joins a kill-on-close Job Object, so
//! it dies with KRATOS even after a crash.

use crate::client::{Event, Sink, Transport};
use crate::jsonrpc;
use crate::{CResult, ConnError};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Longest stdout line accepted from a server (16 MiB).
const MAX_LINE: usize = 16 * 1024 * 1024;

/// Resolve a bare command the way a shell would: an explicit path is used as
/// is; otherwise each `PATH` entry is tried with each extension (Windows:
/// `.exe`, `.cmd`, `.bat`, `.com`, so `npx` finds `npx.cmd`).
pub fn resolve_command(command: &str, path_var: &str, exts: &[&str], exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let p = Path::new(command);
    if p.components().count() > 1 || p.is_absolute() {
        return exists(p).then(|| p.to_path_buf());
    }
    let has_ext = p.extension().is_some();
    let sep = if cfg!(windows) { ';' } else { ':' };
    for dir in path_var.split(sep).map(str::trim).filter(|d| !d.is_empty()) {
        let dir = Path::new(dir.trim_matches('"'));
        if has_ext || exts.is_empty() {
            let c = dir.join(command);
            if exists(&c) {
                return Some(c);
            }
        }
        for ext in exts {
            let c = dir.join(format!("{command}{ext}"));
            if exists(&c) {
                return Some(c);
            }
        }
    }
    None
}

pub struct StdioTransport {
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    alive: Arc<AtomicBool>,
}

impl StdioTransport {
    /// Spawn `command args…` with `env` added to the environment.
    pub fn spawn(command: &str, args: &[String], env: &[(String, String)], sink: Sink) -> CResult<Self> {
        let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ".com"] } else { &[] };
        let path_var = std::env::var("PATH").unwrap_or_default();
        let program = resolve_command(command, &path_var, exts, |p| p.is_file())
            .ok_or_else(|| ConnError::NotConfigured(format!("`{command}` was not found on PATH; install it or use a full path")))?;
        let mut cmd = crate::rights::command(&program);
        cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: a console server never flashes a window.
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|e| ConnError::Transport(format!("could not start `{}`: {e}", program.display())))?;
        #[cfg(windows)]
        crate::job::adopt(&child);
        let stdout = child.stdout.take().ok_or_else(|| ConnError::Transport("no stdout pipe".into()))?;
        let stderr = child.stderr.take();
        let stdin = child.stdin.take();
        let alive = Arc::new(AtomicBool::new(true));

        let alive_r = alive.clone();
        let reader_sink = sink.clone();
        std::thread::Builder::new()
            .name("kratos-mcp-stdout".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = Vec::new();
                let reason = loop {
                    line.clear();
                    match reader.by_ref().take(MAX_LINE as u64 + 1).read_until(b'\n', &mut line) {
                        Ok(0) => break "the server exited".to_string(),
                        Ok(_) if line.len() > MAX_LINE => break "the server sent an oversized message".to_string(),
                        Ok(_) => {
                            let text = String::from_utf8_lossy(&line);
                            match jsonrpc::decode(&text) {
                                Ok(msgs) => msgs.into_iter().for_each(|m| reader_sink(Event::Message(m))),
                                // Some servers print banners on stdout; skip non-protocol lines.
                                Err(e) => tracing::debug!("mcp stdio: skipped a non-JSON-RPC line ({e})"),
                            }
                        }
                        Err(e) => break format!("read failed: {e}"),
                    }
                };
                alive_r.store(false, Ordering::SeqCst);
                reader_sink(Event::Closed(reason));
            })
            .map_err(|e| ConnError::Transport(e.to_string()))?;
        if let Some(stderr) = stderr {
            let _ = std::thread::Builder::new().name("kratos-mcp-stderr".into()).spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok).take(10_000) {
                    tracing::debug!("mcp stderr: {}", crate::safety::clip(&line, 300));
                }
            });
        }
        Ok(Self { child: Mutex::new(Some(child)), stdin: Mutex::new(stdin), alive })
    }
}

impl Transport for StdioTransport {
    fn send(&self, msg: &Value) -> CResult<()> {
        let mut guard = self.stdin.lock().map_err(|_| ConnError::Transport("stdin lock poisoned".into()))?;
        let stdin = guard.as_mut().ok_or_else(|| ConnError::Transport("the server is closed".into()))?;
        stdin
            .write_all(jsonrpc::encode_line(msg).as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|e| ConnError::Transport(format!("write to server failed: {e}")))
    }

    fn close(&self) {
        // Closing stdin asks the server to exit; it gets a moment, then is killed.
        if let Ok(mut s) = self.stdin.lock() {
            s.take();
        }
        let child = self.child.lock().ok().and_then(|mut c| c.take());
        if let Some(mut child) = child {
            let deadline = Instant::now() + Duration::from_millis(800);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
        self.alive.store(false, Ordering::SeqCst);
    }

    fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_resolve_through_path_and_extensions() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let path = format!("/a{sep}/b{sep}");
        let exists = |p: &Path| p == Path::new("/b/npx.cmd") || p == Path::new("/a/tool");
        assert_eq!(resolve_command("npx", &path, &[".exe", ".cmd"], exists), Some(PathBuf::from("/b/npx.cmd")));
        assert_eq!(resolve_command("tool", &path, &[], exists), Some(PathBuf::from("/a/tool")));
        assert_eq!(resolve_command("missing", &path, &[".exe"], exists), None);
        assert_eq!(resolve_command("/a/tool", "", &[], exists), Some(PathBuf::from("/a/tool")));
    }
}
