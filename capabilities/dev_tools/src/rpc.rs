//! A small JSON-RPC 2.0 client over a child process's stdio, for language servers (Content-Length framing) and MCP
//! servers (one JSON message per line). One reader thread parses messages; calls wait with a timeout. Requests that
//! the server sends to us (progress, configuration, ...) are answered with `null` so the server never stalls.

use nexdra_kernel::json::{self, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

#[cfg(not(unix))]
use crate::platform_other as platform_adapter;
#[cfg(unix)]
use crate::platform_unix as platform_adapter;

const MAX_MESSAGE: usize = 32 << 20;
const MAX_KEPT_NOTES: usize = 2000;
const ENV_ALLOWLIST: [&str; 9] = ["PATH", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "HOME", "CARGO_HOME", "RUSTUP_HOME", "PREFIX"];

#[derive(Clone, Copy, PartialEq)]
pub enum Framing {
    ContentLength,
    Lines,
}

pub struct Rpc {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    framing: Framing,
    next: i64,
    notes: VecDeque<Value>,
}

fn read_content_length<R: BufRead>(r: &mut R) -> Option<Value> {
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().ok();
        }
    }
    let n = len.filter(|n| *n <= MAX_MESSAGE)?;
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).ok()?;
    json::parse(std::str::from_utf8(&buf).ok()?).ok()
}

impl Rpc {
    pub fn spawn(argv: &[String], cwd: &Path, framing: Framing) -> Result<Rpc, String> {
        let first = argv.first().ok_or("the server command is empty")?;
        let mut cmd = Command::new(first);
        cmd.args(&argv[1..]).current_dir(cwd).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        for k in ENV_ALLOWLIST {
            if let Ok(v) = std::env::var(k) {
                cmd.env(k, v);
            }
        }
        platform_adapter::configure(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("cannot start '{}': {}", first, e))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            loop {
                let msg = match framing {
                    Framing::ContentLength => read_content_length(&mut r),
                    Framing::Lines => {
                        let mut l = String::new();
                        loop {
                            l.clear();
                            match r.by_ref().take(MAX_MESSAGE as u64).read_line(&mut l) {
                                Ok(0) | Err(_) => break None,
                                Ok(_) if l.trim().is_empty() => continue,
                                Ok(_) => break json::parse(l.trim()).ok().or(Some(Value::Null)),
                            }
                        }
                    }
                };
                match msg {
                    Some(Value::Null) => continue, // a line that is not JSON (server log output): ignored
                    Some(v) => {
                        if tx.send(v).is_err() {
                            return;
                        }
                    }
                    None => return,
                }
            }
        });
        Ok(Rpc { child, stdin, rx, framing, next: 0, notes: VecDeque::new() })
    }

    fn send(&mut self, v: &Value) -> Result<(), String> {
        let body = json::to_string(v);
        let r = match self.framing {
            Framing::ContentLength => write!(self.stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body),
            Framing::Lines => writeln!(self.stdin, "{}", body),
        };
        r.and_then(|_| self.stdin.flush()).map_err(|e| format!("the server closed its input: {}", e))
    }

    pub fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.send(&Value::obj().with("jsonrpc", Value::str("2.0")).with("method", Value::str(method)).with("params", params))
    }

    /// Sends a request and waits for its response. Notifications that arrive meanwhile are kept for `wait_note`.
    pub fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.send(&Value::obj().with("jsonrpc", Value::str("2.0")).with("id", Value::Num(id as f64)).with("method", Value::str(method)).with("params", params))?;
        let until = Instant::now() + timeout;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let msg = match self.rx.recv_timeout(left) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => return Err(format!("the server did not answer '{}' within {} ms", method, timeout.as_millis())),
                Err(RecvTimeoutError::Disconnected) => return Err(format!("the server exited before answering '{}'", method)),
            };
            let (mid, meth) = (msg.get("id").cloned(), msg.get("method").and_then(|m| m.as_str()).map(str::to_string));
            match (mid, meth) {
                (Some(i), None) if i.as_i64() == Some(id) => {
                    if let Some(e) = msg.get("error") {
                        let m = e.get("message").and_then(|m| m.as_str()).unwrap_or("unknown error");
                        return Err(format!("the server returned an error for '{}': {}", method, m));
                    }
                    return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                }
                (Some(i), Some(_)) => {
                    // A request from the server: acknowledge with null so it does not wait for us.
                    let _ = self.send(&Value::obj().with("jsonrpc", Value::str("2.0")).with("id", i).with("result", Value::Null));
                }
                (None, Some(_)) => self.keep(msg),
                _ => {}
            }
        }
    }

    fn keep(&mut self, msg: Value) {
        if self.notes.len() >= MAX_KEPT_NOTES {
            self.notes.pop_front();
        }
        self.notes.push_back(msg);
    }

    /// Waits for a notification of `method` whose params satisfy `pred` (already received ones count).
    pub fn wait_note(&mut self, method: &str, pred: &dyn Fn(&Value) -> bool, timeout: Duration) -> Option<Value> {
        let until = Instant::now() + timeout;
        loop {
            if let Some(i) = self.notes.iter().position(|n| n.get("method").and_then(|m| m.as_str()) == Some(method) && n.get("params").map(pred).unwrap_or(false)) {
                return self.notes.remove(i).and_then(|n| n.get("params").cloned());
            }
            let left = until.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(m) => {
                    if m.get("method").is_some() && m.get("id").is_some() {
                        let i = m.get("id").cloned().unwrap_or(Value::Null);
                        let _ = self.send(&Value::obj().with("jsonrpc", Value::str("2.0")).with("id", i).with("result", Value::Null));
                    } else if m.get("method").is_some() {
                        self.keep(m);
                    }
                }
                Err(_) => return None,
            }
        }
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        platform_adapter::kill_tree(&mut self.child);
        let _ = self.child.wait();
    }
}
