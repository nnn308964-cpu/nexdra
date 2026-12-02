//! Module process host: runs one external module as a child process and talks
//! protocol v1 over its stdin/stdout.
//!
//! The caller passes an explicit command. Nothing here discovers or auto-runs files.
//! Production code must start modules with `spawn_authorized`, which requires an EXECUTE
//! decision from the Permission Engine (DECISIONS D-009, resolved in Phase 3). `spawn_unchecked`
//! exists for tests and is flagged by an architecture test if used outside this file.
//! The child gets a cleared environment plus a small allowlist and caller-supplied variables.

use crate::json::Value;
use crate::permissions::{Category, PermissionEngine, Principal, Target};
use crate::protocol::{self, Message, MAX_MESSAGE_BYTES, PROTOCOL_VERSION};
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Variables passed through from the parent when set. Everything else is dropped.
const ENV_ALLOWLIST: [&str; 5] = ["PATH", "SystemRoot", "TMPDIR", "TEMP", "TMP"];
const STDERR_TAIL_BYTES: usize = 8192;

#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Extra variables for the child, in addition to the allowlist.
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    Spawn(String),
    /// The Permission Engine refused to start the module.
    Denied(String),
    Io(String),
    Timeout,
    /// The module process ended (or was already dead) before answering.
    Exited,
    /// The module broke the protocol; the process was killed.
    Protocol(String),
    /// The module answered with an error message.
    Remote {
        code: String,
        message: String,
    },
    /// The caller's hook asked to abort; the process was killed (protocol v1 has no cancel message).
    Aborted,
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallError::Spawn(e) => write!(f, "cannot start module: {}", e),
            CallError::Denied(e) => write!(f, "module start denied: {}", e),
            CallError::Io(e) => write!(f, "I/O error: {}", e),
            CallError::Timeout => write!(f, "module timed out"),
            CallError::Aborted => write!(f, "request aborted by the caller; module stopped"),
            CallError::Exited => write!(f, "module process exited"),
            CallError::Protocol(e) => write!(f, "protocol violation: {}", e),
            CallError::Remote { code, message } => write!(f, "module error {}: {}", code, message),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModuleInfo {
    pub module_id: String,
    pub methods: Vec<String>,
}

enum Line {
    Text(String),
    Eof,
    Bad(String),
}

/// Called with each notification a module sends during a request (and with `None` on every 100 ms tick); returning
/// false stops the request and kills the module.
pub type NotificationHook<'a> = dyn FnMut(Option<(&str, &Value)>) -> bool + 'a;

pub struct ModuleProcess {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Line>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    next_id: u64,
    dead: bool,
    pub notifications: Vec<(String, Value)>,
}

fn read_lines(stdout: impl Read, tx: Sender<Line>) {
    let mut reader = BufReader::new(stdout);
    loop {
        let mut buf = String::new();
        // Bounded read: never buffer more than MAX_MESSAGE_BYTES + 1 bytes per line.
        let n = (&mut reader).take(MAX_MESSAGE_BYTES as u64 + 2).read_line(&mut buf);
        let line = match n {
            Ok(0) => {
                let _ = tx.send(Line::Eof);
                return;
            }
            Ok(_) => {
                if buf.ends_with('\n') {
                    buf.pop();
                    if buf.len() > MAX_MESSAGE_BYTES + 1 {
                        Line::Bad("line too long".to_string())
                    } else {
                        Line::Text(buf)
                    }
                } else if buf.len() > MAX_MESSAGE_BYTES {
                    Line::Bad("line too long".to_string())
                } else {
                    Line::Text(buf) // final line without newline, EOF follows
                }
            }
            Err(e) => Line::Bad(format!("unreadable output: {}", e)),
        };
        let stop = matches!(line, Line::Bad(_));
        if tx.send(line).is_err() || stop {
            return;
        }
    }
}

fn drain_stderr(stderr: impl Read, tail: Arc<Mutex<Vec<u8>>>) {
    let mut r = stderr;
    let mut chunk = [0u8; 1024];
    while let Ok(n) = r.read(&mut chunk) {
        if n == 0 {
            break;
        }
        let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
        t.extend_from_slice(&chunk[..n]);
        if t.len() > STDERR_TAIL_BYTES {
            let excess = t.len() - STDERR_TAIL_BYTES;
            t.drain(0..excess);
        }
    }
}

impl ModuleProcess {
    /// Starts a module only if the principal is authorized to EXECUTE it. Unknown programs such as
    /// interpreters always require user approval, so starting external code is never silent.
    pub fn spawn_authorized(engine: &PermissionEngine, principal: &Principal, spec: &SpawnSpec, correlation_id: Option<&str>) -> Result<ModuleProcess, CallError> {
        let mut command = spec.program.clone();
        for a in &spec.args {
            command.push(' ');
            command.push_str(a);
        }
        engine.authorize(principal, Category::Execute, &Target::Command(command), spec.cwd.as_deref(), correlation_id).map_err(|d| CallError::Denied(d.reason))?;
        Self::spawn_unchecked(spec)
    }

    /// Starts a process without any authorization. Do not call from production code.
    pub fn spawn_unchecked(spec: &SpawnSpec) -> Result<ModuleProcess, CallError> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for key in ENV_ALLOWLIST {
            if let Ok(v) = std::env::var(key) {
                cmd.env(key, v);
            }
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        if let Some(dir) = &spec.cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn().map_err(|e| CallError::Spawn(format!("{}: {}", spec.program, e)))?;
        let stdin = child.stdin.take().ok_or_else(|| CallError::Spawn("no stdin pipe".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| CallError::Spawn("no stdout pipe".into()))?;
        let stderr = child.stderr.take().ok_or_else(|| CallError::Spawn("no stderr pipe".into()))?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || read_lines(stdout, tx));
        let tail = Arc::new(Mutex::new(Vec::new()));
        let t2 = tail.clone();
        thread::spawn(move || drain_stderr(stderr, t2));
        Ok(ModuleProcess { child, stdin, rx, stderr_tail: tail, next_id: 0, dead: false, notifications: Vec::new() })
    }

    pub fn is_alive(&self) -> bool {
        !self.dead
    }

    pub fn stderr_tail(&self) -> String {
        let t = self.stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&t).into_owned()
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.dead = true;
    }

    /// Sends one request and waits for its answer. Timeouts and protocol violations kill the process.
    pub fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, CallError> {
        let mut seen: Vec<(String, Value)> = Vec::new();
        let result = self.request_with(method, params, timeout, &mut |n| {
            if let Some((m, p)) = n {
                seen.push((m.to_string(), p.clone()));
            }
            true
        });
        self.notifications.extend(seen);
        result
    }

    /// Like `request`, but `hook` sees every notification the moment it arrives (`Some((method, params))`)
    /// and is also called about every 100 ms while waiting (`None`). Returning false aborts the call:
    /// the module is killed (protocol v1 cannot cancel a call) and `CallError::Aborted` is returned.
    /// Notifications are given to the hook only and are not stored (long streams must not accumulate).
    pub fn request_with(&mut self, method: &str, params: Value, timeout: Duration, hook: &mut NotificationHook) -> Result<Value, CallError> {
        self.request_inner(method, params, timeout, hook, false)
    }

    /// Like `request_with`, but `timeout` is the longest the module may stay completely silent: every notification
    /// (a stream chunk, a progress or retry notice) starts the wait again. For a model call that may legitimately run
    /// long while data keeps arriving, where a fixed wall-clock limit would cut a healthy stream. The module bounds
    /// the total itself.
    pub fn request_idle(&mut self, method: &str, params: Value, idle: Duration, hook: &mut NotificationHook) -> Result<Value, CallError> {
        self.request_inner(method, params, idle, hook, true)
    }

    fn request_inner(&mut self, method: &str, params: Value, timeout: Duration, hook: &mut NotificationHook, reset_on_activity: bool) -> Result<Value, CallError> {
        if self.dead {
            return Err(CallError::Exited);
        }
        self.next_id += 1;
        let id = format!("h{}", self.next_id);
        let line = protocol::encode(&Message::Request { id: id.clone(), method: method.to_string(), params });
        if line.len() > MAX_MESSAGE_BYTES {
            return Err(CallError::Protocol("request exceeds the message size limit".to_string()));
        }
        let write = self.stdin.write_all(line.as_bytes()).and_then(|_| self.stdin.write_all(b"\n")).and_then(|_| self.stdin.flush());
        if let Err(e) = write {
            self.kill();
            return Err(if e.kind() == std::io::ErrorKind::BrokenPipe { CallError::Exited } else { CallError::Io(e.to_string()) });
        }
        let mut deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let slice = remaining.min(Duration::from_millis(100));
            match self.rx.recv_timeout(slice) {
                Err(RecvTimeoutError::Timeout) => {
                    if !hook(None) {
                        self.kill();
                        return Err(CallError::Aborted);
                    }
                    if Instant::now() >= deadline {
                        self.kill();
                        return Err(CallError::Timeout);
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) | Ok(Line::Eof) => {
                    self.kill();
                    return Err(CallError::Exited);
                }
                Ok(Line::Bad(e)) => {
                    self.kill();
                    return Err(CallError::Protocol(e));
                }
                Ok(Line::Text(text)) => match protocol::decode(&text) {
                    Err(e) => {
                        self.kill();
                        return Err(CallError::Protocol(e));
                    }
                    Ok(Message::Notification { method, params }) => {
                        if !hook(Some((&method, &params))) {
                            self.kill();
                            return Err(CallError::Aborted);
                        }
                        if reset_on_activity {
                            deadline = Instant::now() + timeout;
                        }
                    }
                    Ok(Message::Response { id: rid, result }) if rid == id => return Ok(result),
                    Ok(Message::Error { id: rid, code, message }) if rid == id => return Err(CallError::Remote { code, message }),
                    Ok(Message::Request { .. }) => {
                        self.kill();
                        return Err(CallError::Protocol("module-initiated requests are not supported".to_string()));
                    }
                    Ok(_) => {
                        self.kill();
                        return Err(CallError::Protocol("response id does not match the pending request".to_string()));
                    }
                },
            }
        }
    }

    /// Mandatory first call. Verifies protocol version and, when given, the module id.
    pub fn handshake(&mut self, expected_module_id: Option<&str>, timeout: Duration) -> Result<ModuleInfo, CallError> {
        let params = Value::obj().with("protocol_version", Value::Num(PROTOCOL_VERSION as f64)).with("host", Value::str("nexdra-kernel"));
        let result = self.request("hello", params, timeout)?;
        let bad = |this: &mut Self, msg: &str| -> Result<ModuleInfo, CallError> {
            this.kill();
            Err(CallError::Protocol(msg.to_string()))
        };
        if result.get("protocol_version").and_then(|v| v.as_i64()) != Some(PROTOCOL_VERSION) {
            return bad(self, "module speaks a different protocol version");
        }
        let module_id = match result.get("module_id").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => return bad(self, "hello result is missing module_id"),
        };
        if let Some(expected) = expected_module_id {
            if expected != module_id {
                return bad(self, "module_id does not match the registered manifest");
            }
        }
        let methods: Option<Vec<String>> = result.get("methods").and_then(|m| m.as_array()).and_then(|a| a.iter().map(|x| x.as_str().map(|s| s.to_string())).collect());
        match methods {
            Some(methods) => Ok(ModuleInfo { module_id, methods }),
            None => bad(self, "hello result has an invalid methods list"),
        }
    }

    /// Asks the module to exit, then waits briefly and kills it if it does not.
    pub fn shutdown(mut self) {
        if !self.dead {
            let _ = self.request("shutdown", Value::obj(), Duration::from_secs(2));
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = self.child.try_wait() {
                    self.dead = true;
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            self.kill();
        }
    }
}

impl Drop for ModuleProcess {
    fn drop(&mut self) {
        if !self.dead {
            self.kill();
        }
    }
}
