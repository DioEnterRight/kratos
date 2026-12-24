//! stdio transport: spawn a local MCP server, newline-delimited JSON-RPC on
//! its stdin/stdout, stderr drained to the log. Closing the transport ends
//! the server with everything it started: on Windows each server has a
//! kill-on-close Job Object of its own (`npx` is a `cmd.exe` that runs the
//! real server), so it dies with KRATOS too, even after a crash.
//!
//! Messages are written on a thread of their own: a server that stops
//! reading its stdin holds up neither a call's timeout nor [`close`].
//!
//! [`close`]: Transport::close

use crate::client::{Event, Sink, Transport};
use crate::jsonrpc;
use crate::{CResult, ConnError};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Longest stdout line accepted from a server (16 MiB).
const MAX_LINE: usize = 16 * 1024 * 1024;
/// Most messages waiting for a server that does not read.
const MAX_QUEUED: usize = 256;
/// Longest piece of a stderr line handled at once, and most lines logged.
const MAX_STDERR_LINE: u64 = 64 * 1024;
const MAX_STDERR_LOGGED: usize = 10_000;
/// Time a server gets to exit by itself once its stdin is closed.
const GRACE: Duration = Duration::from_millis(800);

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

/// A message on its way to the server.
struct Outgoing {
    /// The id of a request (`None` for notifications and answers).
    request: Option<u64>,
    line: String,
}

/// What the writer thread still has to send; `None` once the transport is closed.
struct Outbox {
    queue: Mutex<Option<VecDeque<Outgoing>>>,
    changed: Condvar,
}

impl Outbox {
    fn new() -> Self {
        Self { queue: Mutex::new(Some(VecDeque::new())), changed: Condvar::new() }
    }

    fn lock(&self) -> MutexGuard<'_, Option<VecDeque<Outgoing>>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, msg: &Value) -> CResult<()> {
        let mut guard = self.lock();
        let queue = guard.as_mut().ok_or_else(|| ConnError::Transport("the server is closed".into()))?;
        if msg.get("method").and_then(Value::as_str) == Some("notifications/cancelled") {
            // A request that never left needs no cancelling: it just does not go.
            let id = msg.pointer("/params/requestId").and_then(Value::as_u64);
            if let Some(at) = queue.iter().position(|m| id.is_some() && m.request == id) {
                queue.remove(at);
                return Ok(());
            }
        }
        if queue.len() >= MAX_QUEUED {
            return Err(ConnError::Transport("the server does not read what it is sent".into()));
        }
        let request = msg.get("method").and_then(|_| msg.get("id")).and_then(Value::as_u64);
        queue.push_back(Outgoing { request, line: jsonrpc::encode_line(msg) });
        self.changed.notify_all();
        Ok(())
    }

    /// The next message, or `None` once closed.
    fn next(&self) -> Option<Outgoing> {
        let mut guard = self.lock();
        loop {
            if let Some(msg) = guard.as_mut()?.pop_front() {
                return Some(msg);
            }
            guard = self.changed.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn close(&self) {
        *self.lock() = None;
        self.changed.notify_all();
    }
}

/// Write what `outbox` holds until it is closed or the server stops taking
/// it; the reason then. Dropping `stdin` at the end tells the server to exit.
fn write_out(outbox: &Outbox, mut stdin: ChildStdin) -> Option<String> {
    while let Some(msg) = outbox.next() {
        if let Err(e) = stdin.write_all(msg.line.as_bytes()).and_then(|_| stdin.flush()) {
            outbox.close();
            return Some(format!("write to server failed: {e}"));
        }
    }
    None
}

/// Read `stderr` to its end, whatever is in it: a server whose stderr pipe
/// closes fails on its next log line. `log` gets the first lines.
fn drain_stderr(stderr: impl Read, mut log: impl FnMut(&str)) {
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    let mut logged = 0;
    while reader.by_ref().take(MAX_STDERR_LINE).read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        if logged < MAX_STDERR_LOGGED {
            logged += 1;
            log(String::from_utf8_lossy(&line).trim_end());
        }
        line.clear();
    }
}

pub struct StdioTransport {
    child: Mutex<Option<Child>>,
    /// Everything the server started. It stays until the transport is dropped.
    #[cfg(windows)]
    job: Mutex<Option<crate::job::RunJob>>,
    outbox: Arc<Outbox>,
    alive: Arc<AtomicBool>,
}

impl StdioTransport {
    /// Spawn `command args…` with `env` added to the environment.
    pub fn spawn(command: &str, args: &[String], env: &[(String, String)], sink: Sink) -> CResult<Self> {
        let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ".com"] } else { &[] };
        let path_var = std::env::var("PATH").unwrap_or_default();
        let program = resolve_command(command, &path_var, exts, |p| p.is_file())
            .ok_or_else(|| ConnError::NotConfigured(format!("`{command}` was not found on PATH; install it or use a full path")))?;
        let mut cmd = Command::new(&program);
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
        let job = {
            let job = crate::job::RunJob::new().filter(|j| j.adopt(&child));
            if job.is_none() {
                // At least it ends with KRATOS.
                crate::job::adopt(&child);
            }
            job
        };
        let stdout = child.stdout.take().ok_or_else(|| ConnError::Transport("no stdout pipe".into()))?;
        let stderr = child.stderr.take();
        let stdin = child.stdin.take().ok_or_else(|| ConnError::Transport("no stdin pipe".into()))?;
        let alive = Arc::new(AtomicBool::new(true));

        let outbox = Arc::new(Outbox::new());
        let (alive_w, writer_sink, queue) = (alive.clone(), sink.clone(), outbox.clone());
        std::thread::Builder::new()
            .name("kratos-mcp-stdin".into())
            .spawn(move || {
                if let Some(reason) = write_out(&queue, stdin) {
                    alive_w.store(false, Ordering::SeqCst);
                    writer_sink(Event::Closed(reason));
                }
            })
            .map_err(|e| ConnError::Transport(e.to_string()))?;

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
                drain_stderr(stderr, |line| tracing::debug!("mcp stderr: {}", crate::safety::clip(line, 300)));
            });
        }
        Ok(Self {
            child: Mutex::new(Some(child)),
            #[cfg(windows)]
            job: Mutex::new(job),
            outbox,
            alive,
        })
    }

    /// End everything the server started; false when that is not possible.
    fn end_tree(&self) -> bool {
        #[cfg(windows)]
        if let Some(job) = self.job.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            job.terminate();
            return true;
        }
        false
    }
}

impl Transport for StdioTransport {
    fn send(&self, msg: &Value) -> CResult<()> {
        self.outbox.push(msg)
    }

    fn close(&self) {
        // Closing stdin asks the server to exit; it gets a moment, then it is
        // ended with everything it started. A writer stuck in a full pipe is
        // freed by that: the pipe breaks.
        self.outbox.close();
        let child = self.child.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(mut child) = child {
            let deadline = Instant::now() + GRACE;
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            // Also after a clean exit: the server may be a grandchild still running.
            if !self.end_tree() {
                let _ = child.kill();
            }
            let _ = child.wait();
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
    fn a_cancelled_request_that_has_not_left_yet_never_leaves() {
        let outbox = Outbox::new();
        outbox.push(&jsonrpc::request(1, "tools/call", Value::Null)).unwrap();
        outbox.push(&jsonrpc::request(2, "tools/call", Value::Null)).unwrap();
        let cancel = |id: u64| jsonrpc::notification("notifications/cancelled", serde_json::json!({ "requestId": id }));
        outbox.push(&cancel(2)).unwrap();
        assert_eq!(outbox.next().unwrap().request, Some(1));
        // The first one has left: the server is told.
        outbox.push(&cancel(1)).unwrap();
        assert!(outbox.next().unwrap().line.contains("notifications/cancelled"));
        for _ in 0..MAX_QUEUED {
            outbox.push(&cancel(9)).unwrap();
        }
        assert!(outbox.push(&cancel(9)).unwrap_err().to_string().contains("does not read"));
        outbox.close();
        assert!(outbox.next().is_none() && outbox.push(&cancel(9)).is_err());
    }

    #[test]
    fn stderr_is_read_to_its_end() {
        let mut text = b"caf\xe9 in an ANSI code page\r\n".to_vec();
        text.extend(b"line\n".repeat(MAX_STDERR_LOGGED + 50));
        text.extend(vec![b'x'; MAX_STDERR_LINE as usize * 2]);
        let mut rest = text.as_slice();
        let mut lines = Vec::new();
        drain_stderr(&mut rest, |l| lines.push(l.to_string()));
        assert!(rest.is_empty(), "nothing is left in the pipe");
        assert_eq!(lines.len(), MAX_STDERR_LOGGED);
        assert!(lines[0].starts_with("caf") && lines[0].ends_with("code page"), "{}", lines[0]);
    }

    /// `npx` in small: a `cmd.exe` whose child ignores stdin and runs for a minute.
    #[cfg(windows)]
    #[test]
    fn closing_ends_the_real_server_and_never_waits_for_a_blocked_write() {
        let sink: Sink = Arc::new(|_| {});
        let args = ["/D", "/C", "ping -n 60 127.0.0.1 >NUL"].map(String::from);
        let t = StdioTransport::spawn("cmd", &args, &[], sink).unwrap();
        let running = || t.job.lock().unwrap().as_ref().expect("job").active();
        let wait_for = |what: &dyn Fn(u32) -> bool| {
            let end = Instant::now() + Duration::from_secs(10);
            while !what(running()) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
            what(running())
        };
        assert!(wait_for(&|n| n >= 2), "cmd.exe and the program it runs");
        // Far more than a pipe holds; nobody reads it.
        let start = Instant::now();
        for id in 0..3 {
            t.send(&jsonrpc::request(id, "tools/call", serde_json::json!({ "text": "x".repeat(1024 * 1024) }))).unwrap();
        }
        assert!(start.elapsed() < Duration::from_secs(2), "sending does not wait for the server");
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        t.close();
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        assert!(wait_for(&|n| n == 0), "nothing of the server is left");
        assert!(!t.alive() && t.send(&jsonrpc::request(9, "ping", Value::Null)).is_err());
    }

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
