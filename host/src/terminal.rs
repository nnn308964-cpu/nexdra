//! Managed Terminal host mode (`nexdra-host terminal`): the person's own commands, run by the same Shell and background tools the agent uses.
//!
//! This module owns NO process, NO permission and NO policy. Every command is submitted to the Executor as an ordinary tool call, so the
//! permission engine, the rules, the approval prompt and the audit log apply exactly as they do to the agent; a denied command stays denied.
//! What it adds is only (1) a line protocol so a front end can keep several commands alive and look at them later, and (2) a lifecycle
//! record per session so a stale or impossible update is ignored instead of shown as fact.
//!
//! Protocol (JSON Lines). In: `{"op":"run","ref":"r1","command":"...","background":true}`, `sessions`, `output` (id, cursor), `wait`
//! (id, cursor, pattern, timeout_ms), `stop` (id), `cancel` (ref), `approval` (id, approve, session), `pty_*` (see `pty.rs`), `shutdown`.
//! Out: `terminal_ready`, `approval_request`, `terminal_result` (ref, output), `terminal_error` (ref, error, denied), `terminal_state`.

use crate::session::{ApprovalAsk, ApprovalScope, Ui};
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::Principal;
use nexdra_tool_runtime::{ExecError, Executor};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One input line is never longer than this (a longer line is refused, not cut).
pub const MAX_LINE: usize = 1 << 20;

static OUT: Mutex<()> = Mutex::new(());

/// Writes one JSON line. Lines are written whole under a lock, so two threads can never interleave one line.
pub fn emit_line(v: &Value) {
    let _g = OUT.lock().unwrap_or_else(|e| e.into_inner());
    let stdout = std::io::stdout();
    let mut l = stdout.lock();
    let _ = writeln!(l, "{}", json::to_string(v));
    let _ = l.flush();
}

// ---- session lifecycle -----------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Created,
    Starting,
    Running,
    /// Waiting for input or for a condition; says nothing about the process being paused.
    Waiting,
    Stopping,
    Completed,
    Failed,
    Terminated,
}

impl SessionState {
    pub fn name(self) -> &'static str {
        match self {
            SessionState::Created => "created",
            SessionState::Starting => "starting",
            SessionState::Running => "running",
            SessionState::Waiting => "waiting",
            SessionState::Stopping => "stopping",
            SessionState::Completed => "completed",
            SessionState::Failed => "failed",
            SessionState::Terminated => "terminated",
        }
    }
    pub fn is_final(self) -> bool {
        matches!(self, SessionState::Completed | SessionState::Failed | SessionState::Terminated)
    }
    /// The valid moves: created, starting, running (or waiting), stopping, then one final state. A final state never changes.
    pub fn can_go(self, to: SessionState) -> bool {
        use SessionState::*;
        match self {
            Created => matches!(to, Starting | Failed),
            Starting => matches!(to, Running | Failed),
            Running => matches!(to, Waiting | Stopping | Completed | Failed | Terminated),
            Waiting => matches!(to, Running | Stopping | Completed | Failed | Terminated),
            Stopping => matches!(to, Completed | Failed | Terminated),
            Completed | Failed | Terminated => false,
        }
    }
}

/// The state a backend status text means (`running`, `exited N`, `killed by signal`), given whether the person asked to stop it.
pub fn state_from_status(status: &str, stop_requested: bool) -> SessionState {
    let s = status.trim();
    if s == "running" {
        if stop_requested {
            SessionState::Stopping
        } else {
            SessionState::Running
        }
    } else if s == "exited 0" {
        SessionState::Completed
    } else if s.starts_with("exited") {
        SessionState::Failed
    } else if s.starts_with("killed") || s.starts_with("stopped") {
        SessionState::Terminated
    } else {
        SessionState::Failed
    }
}

pub struct SessionMeta {
    pub command: String,
    pub io_mode: &'static str,
    pub state: SessionState,
    pub stop_requested: bool,
}

/// Session records the front end can list. An update that is not a valid move (a stale poll after the end, say) is ignored.
#[derive(Default)]
pub struct Tracker {
    sessions: HashMap<String, SessionMeta>,
}

impl Tracker {
    pub fn add(&mut self, id: &str, command: &str, io_mode: &'static str) {
        self.sessions.insert(id.to_string(), SessionMeta { command: command.to_string(), io_mode, state: SessionState::Running, stop_requested: false });
    }
    pub fn request_stop(&mut self, id: &str) {
        if let Some(m) = self.sessions.get_mut(id) {
            m.stop_requested = true;
            if m.state.can_go(SessionState::Stopping) {
                m.state = SessionState::Stopping;
            }
        }
    }
    /// Applies a status reported by the backend. Returns the new state when it changed.
    pub fn observe(&mut self, id: &str, status: &str) -> Option<SessionState> {
        let m = self.sessions.get_mut(id)?;
        let to = state_from_status(status, m.stop_requested);
        if to != m.state && m.state.can_go(to) {
            m.state = to;
            return Some(to);
        }
        None
    }
    pub fn state_of(&self, id: &str) -> Option<SessionState> {
        self.sessions.get(id).map(|m| m.state)
    }
    pub fn io_mode(&self, id: &str) -> &'static str {
        self.sessions.get(id).map(|m| m.io_mode).unwrap_or("pipes")
    }
    pub fn live_ids(&self) -> Vec<String> {
        self.sessions.iter().filter(|(_, m)| !m.state.is_final()).map(|(k, _)| k.clone()).collect()
    }
}

// ---- approvals and output ---------------------------------------------------------------------------------------------------------------

/// The channel between the line reader and the approval prompt the engine raises from a worker thread.
pub struct TermChannel {
    tx: Mutex<Sender<(u64, ApprovalScope)>>,
    rx: Mutex<Receiver<(u64, ApprovalScope)>>,
    cancel: AtomicBool,
    timeout: Duration,
    next: Mutex<u64>,
    conv: crate::conversational::Conversational,
}

impl TermChannel {
    pub fn new(timeout: Duration) -> Arc<TermChannel> {
        let (tx, rx) = channel();
        Arc::new(TermChannel {
            tx: Mutex::new(tx),
            rx: Mutex::new(rx),
            cancel: AtomicBool::new(false),
            timeout,
            next: Mutex::new(0),
            conv: crate::conversational::Conversational::new(None, "terminal"),
        })
    }
    fn answer(&self, id: u64, scope: ApprovalScope) {
        let _ = self.tx.lock().unwrap_or_else(|e| e.into_inner()).send((id, scope));
    }
}

pub struct TerminalUi(pub Arc<TermChannel>);

impl Ui for TerminalUi {
    fn emit(&self, v: Value) {
        emit_line(&v);
    }
    fn set_reply_judge(&self, judge: nexdra_kernel::pending::ReplyJudge) {
        self.0.conv.set_judge(Some(judge));
    }
    fn approval_settled(&self, ok: bool) {
        self.0.conv.settle_thread(ok);
    }
    fn approve(&self, a: &ApprovalAsk) -> bool {
        self.approve_scope(a) != ApprovalScope::Deny
    }
    fn approve_scope(&self, a: &ApprovalAsk) -> ApprovalScope {
        let id = {
            let mut n = self.0.next.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            *n
        };
        let (question, pending) = self.0.conv.ask(id, a);
        emit_line(
            &Value::obj()
                .with("type", Value::str("approval_request"))
                .with("question", Value::str(&question))
                .with("pending_request_id", Value::str(&pending.id))
                .with("id", Value::Num(id as f64))
                .with("principal", Value::str(&a.principal))
                .with("category", Value::str(&a.category))
                .with("target", Value::str(&a.target))
                .with("reason", Value::str(&a.reason))
                .with("risk", Value::str(&a.risk)),
        );
        let rx = self.0.rx.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + self.0.timeout;
        while std::time::Instant::now() < deadline {
            if self.0.cancel.load(Ordering::SeqCst) {
                self.0.conv.lapse(id, "cancelled while the question was open");
                return ApprovalScope::Deny;
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok((got, scope)) if got == id => {
                    self.0.conv.track(id, scope);
                    return scope;
                }
                Ok(_) => continue, // an answer to another prompt: one-time, never reused
                Err(RecvTimeoutError::Timeout) => continue,
                Err(_) => {
                    self.0.conv.lapse(id, "input closed while the question was open");
                    return ApprovalScope::Deny;
                }
            }
        }
        self.0.conv.lapse(id, "no reply in time");
        emit_line(&Value::obj().with("type", Value::str("approval_expired")).with("id", Value::Num(id as f64)));
        ApprovalScope::Deny
    }
    fn cancelled(&self) -> bool {
        self.0.cancel.load(Ordering::SeqCst)
    }
}

// ---- the loop ---------------------------------------------------------------------------------------------------------------------------

static PTY_PROBE: std::sync::OnceLock<Result<String, String>> = std::sync::OnceLock::new();

/// Records what the terminal check found on this machine, so `terminal_ready` can say why interactive sessions are or are not available.
pub fn note_pty(r: &Result<String, String>) {
    let _ = PTY_PROBE.set(r.clone());
}

/// Operations on a session that has an interactive terminal use the terminal tools; the id says which kind it is.
fn tool_for_id(op: &str, id: Option<&str>) -> Option<&'static str> {
    if id.map(|i| i.starts_with("pty")).unwrap_or(false) {
        return Some(match op {
            "output" | "wait" => "pty_read",
            "stop" => "pty_stop",
            _ => return tool_for(op),
        });
    }
    tool_for(op)
}

/// The tool each operation calls. Nothing else can be reached through this protocol.
pub fn tool_for(op: &str) -> Option<&'static str> {
    Some(match op {
        "sessions" => "bg_list",
        "output" => "bg_output",
        "wait" => "bg_wait",
        "stop" => "bg_kill",
        "pty_start" => "pty_start",
        "pty_read" => "pty_read",
        "pty_write" => "pty_write",
        "pty_resize" => "pty_resize",
        "pty_stop" => "pty_stop",
        "pty_list" => "pty_list",
        _ => return None,
    })
}

fn error_line(r: &str, e: &ExecError) -> Value {
    Value::obj().with("type", Value::str("terminal_error")).with("ref", Value::str(r)).with("error", Value::str(&e.to_string())).with("denied", Value::Bool(matches!(e, ExecError::Denied(_))))
}

/// The input of a tool call: the message without the protocol keys.
fn input_of(msg: &Value, drop: &[&str]) -> Value {
    let mut o = Value::obj();
    if let Some(m) = msg.as_object() {
        for (k, v) in m {
            if !drop.contains(&k.as_str()) {
                o = o.with(k, v.clone());
            }
        }
    }
    o
}

pub struct Served {
    pub lines: u64,
}

/// Reads operations until `shutdown` or end of input, then stops every session that is still running. Each operation runs on its own
/// thread, so a long wait never stops the reader from delivering an approval answer.
pub fn serve(chan: Arc<TermChannel>, exec: Arc<Executor>, principal: Arc<Principal>, mut input: impl BufRead) -> Result<Served, String> {
    let tracker = Arc::new(Mutex::new(Tracker::default()));
    let cancels: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> = Arc::new(Mutex::new(HashMap::new()));
    let pty = exec.spec_of("pty_start").is_some();
    emit_line(
        &Value::obj()
            .with("type", Value::str("terminal_ready"))
            .with("pty", Value::Bool(pty))
            .with(
                "pty_detail",
                Value::str(&match PTY_PROBE.get() {
                    Some(Ok(m)) => m.clone(),
                    Some(Err(e)) => e.clone(),
                    None => "not checked".to_string(),
                }),
            )
            .with("max_line", Value::Num(MAX_LINE as f64)),
    );
    let done = Arc::new(AtomicBool::new(false));
    // Completion of a session is reported even while the person looks at another one: a once-a-second status check, only while one runs.
    let poller = {
        let (exec, principal, tracker, done) = (exec.clone(), principal.clone(), tracker.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(500));
                let live = tracker.lock().unwrap_or_else(|e| e.into_inner()).live_ids();
                if live.is_empty() {
                    continue;
                }
                for (tool, mode) in [("bg_list", "pipes"), ("pty_list", "pty")] {
                    if mode == "pty" && !pty {
                        continue;
                    }
                    let Ok(v) = exec.execute(&principal, tool, &Value::obj(), None) else { continue };
                    for c in v.get("commands").and_then(|c| c.as_array()).into_iter().flatten() {
                        let (Some(id), Some(st)) = (c.get("id").and_then(|x| x.as_str()), c.get("status").and_then(|x| x.as_str())) else { continue };
                        let changed = tracker.lock().unwrap_or_else(|e| e.into_inner()).observe(id, st);
                        if let Some(s) = changed {
                            emit_line(
                                &Value::obj()
                                    .with("type", Value::str("terminal_state"))
                                    .with("session", Value::str(id))
                                    .with("state", Value::str(s.name()))
                                    .with("status", Value::str(st))
                                    .with("io_mode", Value::str(mode)),
                            );
                        }
                    }
                }
            }
        })
    };
    let mut lines = 0u64;
    let mut buf = String::new();
    loop {
        buf.clear();
        let n = std::io::Read::take(&mut input, MAX_LINE as u64 + 1).read_line(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        lines += 1;
        if n > MAX_LINE {
            emit_line(&Value::obj().with("type", Value::str("terminal_error")).with("ref", Value::str("")).with("error", Value::str("an input line longer than 1 MiB was refused")));
            let mut rest = buf.ends_with('\n');
            let mut skip = String::new();
            while !rest {
                skip.clear();
                let k = std::io::Read::take(&mut input, MAX_LINE as u64).read_line(&mut skip).map_err(|e| e.to_string())?;
                rest = k == 0 || skip.ends_with('\n');
            }
            continue;
        }
        let msg = match json::parse(buf.trim_end()) {
            Ok(m) => m,
            Err(_) => {
                emit_line(&Value::obj().with("type", Value::str("terminal_error")).with("ref", Value::str("")).with("error", Value::str("the line is not valid JSON")));
                continue;
            }
        };
        let op = msg.get("op").and_then(|o| o.as_str()).unwrap_or("").to_string();
        let rf = msg.get("ref").and_then(|o| o.as_str()).unwrap_or("").to_string();
        match op.as_str() {
            "shutdown" => break,
            "approval" => {
                let id = msg.get("id").and_then(|v| v.as_i64()).unwrap_or(-1);
                if id >= 0 {
                    // The card's buttons settle the same pending record as a typed reply.
                    let scope = chan.conv.card(id as u64, msg.get("approve").and_then(|v| v.as_bool()) == Some(true), msg.get("session").and_then(|v| v.as_bool()) == Some(true));
                    chan.answer(id as u64, scope);
                }
            }
            "approval_reply" => {
                let named = msg.get("id").and_then(|v| v.as_i64()).filter(|i| *i >= 0).map(|i| i as u64);
                match chan.conv.typed(named, msg.get("text").and_then(|t| t.as_str()).unwrap_or("")) {
                    crate::conversational::Settle::Answer(n, scope) => chan.answer(n, scope),
                    crate::conversational::Settle::Notice(m) => emit_line(&Value::obj().with("type", Value::str("approval_notice")).with("message", Value::str(&m))),
                    _ => {} // only `message` produces the others
                }
            }
            "cancel" => {
                if let Some(f) = cancels.lock().unwrap_or_else(|e| e.into_inner()).get(&rf) {
                    f.store(true, Ordering::SeqCst);
                }
            }
            "run" | "sessions" | "output" | "wait" | "stop" | "pty_start" | "pty_read" | "pty_write" | "pty_resize" | "pty_stop" | "pty_list" => {
                let (exec, principal, tracker, cancels) = (exec.clone(), principal.clone(), tracker.clone(), cancels.clone());
                std::thread::spawn(move || run_op(&op, &rf, &msg, &exec, &principal, &tracker, &cancels));
            }
            _ => emit_line(&Value::obj().with("type", Value::str("terminal_error")).with("ref", Value::str(&rf)).with("error", Value::str(&format!("unknown operation '{}'", op)))),
        }
    }
    // Normal shutdown: nothing is left running unseen. Sessions still running are stopped, through the same tools.
    chan.cancel.store(true, Ordering::SeqCst);
    done.store(true, Ordering::SeqCst);
    let _ = poller.join();
    let live = tracker.lock().unwrap_or_else(|e| e.into_inner()).live_ids();
    for id in live {
        let tool = if tracker.lock().unwrap_or_else(|e| e.into_inner()).io_mode(&id) == "pty" { "pty_stop" } else { "bg_kill" };
        let _ = exec.execute(&principal, tool, &Value::obj().with("id", Value::str(&id)), None);
    }
    Ok(Served { lines })
}

fn run_op(op: &str, rf: &str, msg: &Value, exec: &Executor, principal: &Principal, tracker: &Mutex<Tracker>, cancels: &Mutex<HashMap<String, Arc<AtomicBool>>>) {
    let (tool, input, io_mode, command): (&str, Value, &'static str, Option<String>) = if op == "run" {
        let background = msg.get("background").and_then(|b| b.as_bool()).unwrap_or(false);
        let command = msg.get("command").and_then(|c| c.as_str()).unwrap_or("").to_string();
        (if background { "bg_start" } else { "shell" }, input_of(msg, &["op", "ref", "background"]), "pipes", Some(command))
    } else if let Some(t) = tool_for_id(op, msg.get("id").and_then(|i| i.as_str())) {
        (t, input_of(msg, &["op", "ref"]), if t.starts_with("pty_") { "pty" } else { "pipes" }, msg.get("command").and_then(|c| c.as_str()).map(String::from))
    } else {
        return;
    };
    if tool == "bg_kill" || tool == "pty_stop" {
        if let Some(id) = msg.get("id").and_then(|v| v.as_str()) {
            tracker.lock().unwrap_or_else(|e| e.into_inner()).request_stop(id);
        }
    }
    let flag = Arc::new(AtomicBool::new(false));
    if !rf.is_empty() {
        cancels.lock().unwrap_or_else(|e| e.into_inner()).insert(rf.to_string(), flag.clone());
    }
    let r = exec.execute(principal, tool, &input, Some(flag));
    cancels.lock().unwrap_or_else(|e| e.into_inner()).remove(rf);
    match r {
        Ok(v) => {
            // A started session is recorded; a status in any reply updates the record (a stale one is ignored).
            if tool == "bg_start" || tool == "pty_start" {
                if let Some(id) = v.get("id").and_then(|x| x.as_str()) {
                    tracker.lock().unwrap_or_else(|e| e.into_inner()).add(id, command.as_deref().unwrap_or(""), io_mode);
                }
            }
            let mut v = v;
            if let Some(id) = v.get("id").and_then(|x| x.as_str()).map(String::from) {
                let st = v.get("status").and_then(|x| x.as_str()).map(String::from);
                let mut t = tracker.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(st) = st {
                    t.observe(&id, &st);
                }
                if let Some(s) = t.state_of(&id) {
                    v = v.with("state", Value::str(s.name())).with("io_mode", Value::str(t.io_mode(&id)));
                }
            }
            if let Some(list) = v.get("commands").and_then(|c| c.as_array()).cloned() {
                let mut t = tracker.lock().unwrap_or_else(|e| e.into_inner());
                let enriched: Vec<Value> = list
                    .into_iter()
                    .map(|c| {
                        let id = c.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                        if let Some(st) = c.get("status").and_then(|x| x.as_str()) {
                            t.observe(&id, st);
                        }
                        let state = t.state_of(&id).map(|s| s.name()).unwrap_or("unknown");
                        c.with("state", Value::str(state)).with("io_mode", Value::str(t.io_mode(&id)))
                    })
                    .collect();
                v = v.with("commands", Value::Arr(enriched));
            }
            emit_line(&Value::obj().with("type", Value::str("terminal_result")).with("ref", Value::str(rf)).with("op", Value::str(op)).with("output", v));
        }
        Err(e) => emit_line(&error_line(rf, &e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_moves_only_and_final_states_never_change() {
        use SessionState::*;
        assert!(Created.can_go(Starting) && Starting.can_go(Running) && Running.can_go(Stopping) && Stopping.can_go(Terminated));
        assert!(Running.can_go(Waiting) && Waiting.can_go(Running), "waiting is not a pause: it can return to running");
        for f in [Completed, Failed, Terminated] {
            for to in [Created, Starting, Running, Waiting, Stopping, Completed, Failed, Terminated] {
                assert!(!f.can_go(to), "{:?} is final", f);
            }
        }
        assert!(!Running.can_go(Created) && !Created.can_go(Running) && !Stopping.can_go(Running));
    }

    #[test]
    fn backend_status_maps_to_a_state_and_stale_polls_are_ignored() {
        assert_eq!(state_from_status("running", false), SessionState::Running);
        assert_eq!(state_from_status("running", true), SessionState::Stopping);
        assert_eq!(state_from_status("exited 0", false), SessionState::Completed);
        assert_eq!(state_from_status("exited 2", false), SessionState::Failed);
        assert_eq!(state_from_status("killed by signal", true), SessionState::Terminated);
        let mut t = Tracker::default();
        t.add("bg1", "sleep 5", "pipes");
        assert_eq!(t.observe("bg1", "exited 0"), Some(SessionState::Completed));
        assert_eq!(t.observe("bg1", "running"), None, "a late 'running' reply after the end changes nothing");
        assert_eq!(t.state_of("bg1"), Some(SessionState::Completed));
        assert!(t.live_ids().is_empty());
        assert_eq!(t.observe("nope", "running"), None, "an unknown id is ignored, never invented");
    }

    #[test]
    fn stop_request_shows_stopping_until_the_backend_confirms() {
        let mut t = Tracker::default();
        t.add("bg2", "x", "pipes");
        t.request_stop("bg2");
        assert_eq!(t.state_of("bg2"), Some(SessionState::Stopping));
        assert_eq!(t.observe("bg2", "running"), None);
        assert_eq!(t.observe("bg2", "killed by signal"), Some(SessionState::Terminated));
    }

    #[test]
    fn only_listed_operations_reach_a_tool() {
        assert_eq!(tool_for("stop"), Some("bg_kill"));
        assert_eq!(tool_for("shell"), None, "the raw tool name is not an operation");
        assert_eq!(tool_for("write"), None);
        assert_eq!(tool_for("bg_start"), None);
    }
}
