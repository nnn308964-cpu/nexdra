//! Wire protocol V2 between a client (the terminal interface, a module) and the host: several requests in flight on one
//! connection, each named by its own id.
//!
//! One JSON object per line, `"v": 2`. Inbound (client -> host):
//!   request           {"v":2,"type":"request","id":"ureq_0001","args":["--prompt","...", ...]}
//!   cancel            {"v":2,"type":"cancel","target_id":"ureq_0001"}      (that request only, queued or running)
//!   approval_response {"v":2,"type":"approval_response","request_id":"ureq_0001","id":3,"approve":true,"scope":"session"}
//!   shutdown          {"v":2,"type":"shutdown"}
//! Outbound lines carry `"request_id"`. The host answers every `request` with `accepted` or `rejected`
//! (`busy` = backpressure: the window of in-flight requests is full; `duplicate`; `invalid`).
//!
//! Correlation: a response, approval or cancel for an id that is not in flight is STALE and is dropped, never
//! delivered to a different request (ids are never reused while live, and finished ids are remembered).
//! The parser is mirrored in Python and TypeScript and all three are checked against
//! tests/fixtures/protocol_v2.golden.json.

use nexdra_kernel::json::{self, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const MAX_LINE: usize = 1 << 20;
pub const MAX_ARGS: usize = 64;
pub const MAX_ARG_LEN: usize = 64 * 1024;
pub const DEFAULT_WINDOW: usize = 64;
const FINISHED_MEMORY: usize = 256;

#[derive(Debug, PartialEq, Clone)]
pub enum Inbound {
    Request {
        id: String,
        args: Vec<String>,
    },
    Cancel {
        target_id: String,
    },
    Approval {
        request_id: String,
        approval_id: i64,
        approve: bool,
        session: bool,
    },
    /// The person's answer to a `question_request` (the `ask_user` tool): at most 8 answers of at most 4096 bytes.
    Question {
        request_id: String,
        question_id: i64,
        answers: Vec<String>,
    },
    /// The person's typed answer to a question asked in conversation (`approval_request` carries the question text). Only the host
    /// decides whether the words count as yes or no; the sender never says "approved".
    Reply {
        request_id: String,
        approval_id: Option<i64>,
        text: String,
    },
    Shutdown,
    /// A readiness check: the host answers `pong` (with its process id) once it is running. It changes nothing.
    Ping,
}

pub fn valid_request_id(id: &str) -> bool {
    id.len() <= 64 && id.starts_with("ureq_") && id.len() > 5 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn parse_inbound(line: &str) -> Result<Inbound, String> {
    if line.len() > MAX_LINE {
        return Err("line too long".into());
    }
    let v = json::parse(line).map_err(|_| "not JSON".to_string())?;
    if v.get("v").and_then(|x| x.as_i64()) != Some(2) {
        return Err("unsupported protocol version (expected \"v\": 2)".into());
    }
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    match v.get("type").and_then(|t| t.as_str()) {
        Some("request") => {
            let id = s("id").ok_or("request needs an id")?;
            if !valid_request_id(&id) {
                return Err(format!("invalid request id '{}'", id));
            }
            let arr = v.get("args").and_then(|a| a.as_array()).ok_or("request needs args")?;
            if arr.len() > MAX_ARGS {
                return Err("too many args".into());
            }
            let mut args = vec![];
            for a in arr {
                let t = a.as_str().ok_or("args must be strings")?;
                if t.len() > MAX_ARG_LEN {
                    return Err("arg too long".into());
                }
                args.push(t.to_string());
            }
            Ok(Inbound::Request { id, args })
        }
        Some("cancel") => {
            let t = s("target_id").ok_or("cancel needs target_id")?;
            if !valid_request_id(&t) {
                return Err("invalid target_id".into());
            }
            Ok(Inbound::Cancel { target_id: t })
        }
        Some("approval_response") => {
            let r = s("request_id").ok_or("approval_response needs request_id")?;
            if !valid_request_id(&r) {
                return Err("invalid request_id".into());
            }
            let id = v.get("id").and_then(|x| x.as_i64()).ok_or("approval_response needs a numeric id")?;
            let approve = v.get("approve").and_then(|x| x.as_bool()).ok_or("approval_response needs approve")?;
            Ok(Inbound::Approval { request_id: r, approval_id: id, approve, session: v.get("scope").and_then(|x| x.as_str()) == Some("session") })
        }
        Some("approval_reply") => {
            let r = s("request_id").ok_or("approval_reply needs request_id")?;
            if !valid_request_id(&r) {
                return Err("invalid request_id".into());
            }
            let text = s("text").ok_or("approval_reply needs text")?;
            if text.len() > 4096 {
                return Err("approval_reply text is too long".into());
            }
            Ok(Inbound::Reply { request_id: r, approval_id: v.get("id").and_then(|x| x.as_i64()), text })
        }
        Some("question_response") => {
            let r = s("request_id").ok_or("question_response needs request_id")?;
            if !valid_request_id(&r) {
                return Err("invalid request_id".into());
            }
            let id = v.get("id").and_then(|x| x.as_i64()).ok_or("question_response needs a numeric id")?;
            let list = v.get("answers").and_then(|x| x.as_array()).ok_or("question_response needs answers")?;
            if list.len() > 8 {
                return Err("too many answers".into());
            }
            let mut answers = vec![];
            for a in list {
                let a = a.as_str().ok_or("answers must be strings")?;
                if a.len() > 4096 {
                    return Err("answer too long".into());
                }
                answers.push(a.to_string());
            }
            Ok(Inbound::Question { request_id: r, question_id: id, answers })
        }
        Some("shutdown") => Ok(Inbound::Shutdown),
        Some("ping") => Ok(Inbound::Ping),
        Some(t) => Err(format!("unknown type '{}'", t)),
        None => Err("missing type".into()),
    }
}

/// Adds `request_id` (and `"v": 2`) to an outbound line.
pub fn tag(mut line: Value, request_id: &str) -> Value {
    if let Value::Obj(_) = &line {
        line = line.with("request_id", Value::str(request_id)).with("v", Value::Num(2.0));
    }
    line
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Reject {
    Busy,
    Duplicate,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Deliver,
    /// Not in flight (finished, cancelled earlier, or never accepted): dropped.
    Stale,
}

/// The in-flight table with a window (backpressure) and a short memory of finished ids.
type CancelState = (HashMap<String, Arc<AtomicBool>>, VecDeque<String>);

pub struct Mux {
    window: usize,
    inner: Mutex<MuxInner>,
}
struct MuxInner {
    live: HashSet<String>,
    finished: VecDeque<String>,
}

impl Mux {
    pub fn new(window: usize) -> Mux {
        Mux { window, inner: Mutex::new(MuxInner { live: HashSet::new(), finished: VecDeque::new() }) }
    }
    pub fn begin(&self, id: &str) -> Result<(), Reject> {
        let mut g = self.inner.lock().unwrap();
        if g.live.contains(id) || g.finished.iter().any(|f| f == id) {
            return Err(Reject::Duplicate);
        }
        if g.live.len() >= self.window {
            return Err(Reject::Busy);
        }
        g.live.insert(id.to_string());
        Ok(())
    }
    pub fn end(&self, id: &str) {
        let mut g = self.inner.lock().unwrap();
        if g.live.remove(id) {
            g.finished.push_back(id.to_string());
            if g.finished.len() > FINISHED_MEMORY {
                g.finished.pop_front();
            }
        }
    }
    pub fn check(&self, id: &str) -> Delivery {
        if self.inner.lock().unwrap().live.contains(id) {
            Delivery::Deliver
        } else {
            Delivery::Stale
        }
    }
    pub fn in_flight(&self) -> usize {
        self.inner.lock().unwrap().live.len()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CancelOutcome {
    /// The token was raised; the request stops at its next check.
    Requested,
    /// It already finished (or was cancelled before): nothing to do.
    Finished,
    Unknown,
}

/// One cancellation token per request (replacing the single process-wide flag).
pub struct CancelRegistry {
    inner: Mutex<CancelState>,
}
impl Default for CancelRegistry {
    fn default() -> Self {
        CancelRegistry::new()
    }
}
impl CancelRegistry {
    pub fn new() -> CancelRegistry {
        CancelRegistry { inner: Mutex::new((HashMap::new(), VecDeque::new())) }
    }
    pub fn register(&self, id: &str) -> Arc<AtomicBool> {
        let t = Arc::new(AtomicBool::new(false));
        self.inner.lock().unwrap().0.insert(id.to_string(), t.clone());
        t
    }
    pub fn cancel(&self, id: &str) -> CancelOutcome {
        let g = self.inner.lock().unwrap();
        match g.0.get(id) {
            Some(t) => {
                t.store(true, Ordering::SeqCst);
                CancelOutcome::Requested
            }
            None if g.1.iter().any(|f| f == id) => CancelOutcome::Finished,
            None => CancelOutcome::Unknown,
        }
    }
    pub fn finish(&self, id: &str) {
        let mut g = self.inner.lock().unwrap();
        if g.0.remove(id).is_some() {
            g.1.push_back(id.to_string());
            if g.1.len() > FINISHED_MEMORY {
                g.1.pop_front();
            }
        }
    }
    pub fn cancel_all(&self) {
        for t in self.inner.lock().unwrap().0.values() {
            t.store(true, Ordering::SeqCst);
        }
    }
}
