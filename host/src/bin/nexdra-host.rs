//! Machine interface of Nexdra: JSON Lines on stdout, control lines on stdin.
//! stdout: {"type": "event"|"delta"|"delta_reset"|"approval_request"|"warning"|"result"|"error", ...} (see docs/contracts/README.md)
//! stdin:  {"type":"approval_response","id":N (the request's id; required),"approve":bool,"scope":"session"?} | {"type":"cancel"} | {"type":"question_response","id":N,"answers":[...]} (answer to a `question_request`)
//! The user-facing CLI (interfaces/cli_typescript) renders this stream.

use nexdra_host::conversational::{Conversational, Settle};
use nexdra_host::session::ApprovalScope;
use nexdra_host::userconfig::UserConfig;
use nexdra_host::{inspect_session, list_conversations, list_sessions, models, open_conversation, run_session, ApprovalAsk, RunOptions, Ui};
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::Category;
use nexdra_request_runtime::clock::SystemClock;
use nexdra_request_runtime::contracts::{Priority, UserRequest};
use nexdra_request_runtime::journal::{Accepted, RecoveryAction};
use nexdra_request_runtime::lifecycle::RequestState as RS;
use nexdra_request_runtime::protocol_v2::{parse_inbound, tag, CancelOutcome, CancelRegistry, Delivery, Inbound, Mux, Reject, DEFAULT_WINDOW, MAX_LINE};
use nexdra_request_runtime::scheduler::{Pool, Scheduler};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The interface of a request the host makes itself (summarising a conversation): nothing is shown and nothing can be approved.
struct QuietUi;

impl Ui for QuietUi {
    fn emit(&self, _v: Value) {}
    fn approve(&self, _ask: &ApprovalAsk) -> bool {
        false
    }
    fn cancelled(&self) -> bool {
        false
    }
}

/// Carries out what a person's message came to: answer the waiting approval, stop, and/or say something back.
fn deliver(s: Settle, answer: impl Fn(u64, ApprovalScope), stop: impl Fn(), say: impl Fn(&Value)) {
    let withdrawn = |n: u64| Value::obj().with("type", Value::str("approval_withdrawn")).with("id", Value::Num(n as f64));
    let line = |kind: &str, m: &str| Value::obj().with("type", Value::str("approval_notice")).with("kind", Value::str(kind)).with("message", Value::str(m));
    match s {
        Settle::Answer(n, scope) => {
            say(&Value::obj().with("type", Value::str("approval_settled")).with("id", Value::Num(n as f64)).with("approved", Value::Bool(scope != ApprovalScope::Deny)));
            answer(n, scope);
        }
        Settle::Notice(m) => say(&line("notice", &m)),
        Settle::Say(m) => say(&line("reply", &m)),
        Settle::Change(n, m) => {
            // Withdrawn first, so no interface asks again for a question that is gone.
            say(&withdrawn(n));
            say(&line("reply", &m));
            answer(n, ApprovalScope::Deny);
        }
        Settle::Stop(gone, m) => {
            for n in gone {
                say(&withdrawn(n));
            }
            say(&line("reply", &m));
            stop();
        }
    }
}

/// A journal longer than this (in records) is compacted when `serve` starts, keeping the newest finished requests.
const JOURNAL_COMPACT_AT: usize = 5000;
const JOURNAL_KEEP_FINISHED: usize = 500;

type Questions = Arc<Mutex<HashMap<String, Sender<(i64, Vec<String>)>>>>;
type Approvals = Arc<Mutex<HashMap<String, Sender<(i64, ApprovalScope)>>>>;
type Convs = Arc<Mutex<HashMap<String, Arc<Conversational>>>>;

fn out(v: &Value) {
    let stdout = std::io::stdout();
    let mut l = stdout.lock();
    let _ = writeln!(l, "{}", json::to_string(v));
    let _ = l.flush();
}

/// A typed message on its way to be read: when it arrived, the approval it names, and the words.
type Typed = (u64, Option<u64>, String);

struct StdioUi {
    rx: Mutex<Receiver<(Option<u64>, ApprovalScope)>>,
    answers: Mutex<Receiver<(u64, Vec<String>)>>,
    /// How long a request waits for an answer before it expires and counts as declined.
    timeout: Duration,
    cancel: Arc<AtomicBool>,
    ask_lock: Mutex<()>,
    next: Mutex<u64>,
    conv: Arc<Conversational>,
}

impl StdioUi {
    fn start(timeout: Duration, state: Option<PathBuf>) -> Arc<StdioUi> {
        let conv = Arc::new(Conversational::new(state, "stdio"));
        let conv_r = conv.clone();
        let (tx, rx) = channel();
        let (atx, arx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        // Messages are read by a model, which takes time: their own thread, so cancel and the buttons are never held up.
        let (msg_tx, msg_rx) = channel::<Typed>();
        let conv_in = conv.clone();
        {
            let (conv, tx, cancel) = (conv.clone(), tx.clone(), cancel.clone());
            std::thread::spawn(move || {
                for (arrived, named, text) in msg_rx {
                    deliver(
                        conv.message_at(arrived, named, &text),
                        |n, s| {
                            let _ = tx.send((Some(n), s));
                        },
                        || cancel.store(true, Ordering::SeqCst),
                        out,
                    );
                }
            });
        }
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                let Ok(v) = json::parse(&line) else { continue };
                match v.get("type").and_then(|t| t.as_str()) {
                    Some("approval_response") => {
                        let yes = v.get("approve").and_then(|a| a.as_bool()).unwrap_or(false);
                        let id = v.get("id").and_then(|i| i.as_i64()).map(|i| i as u64);
                        // The card's buttons settle the same pending record as a typed reply.
                        let scope = match id {
                            Some(n) => conv_r.card(n, yes, v.get("scope").and_then(|s| s.as_str()) == Some("session")),
                            None => ApprovalScope::Deny,
                        };
                        let _ = tx.send((id, scope));
                    }
                    Some("approval_reply") => {
                        let text = v.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
                        let named = v.get("id").and_then(|i| i.as_i64()).map(|i| i as u64);
                        let _ = msg_tx.send((conv_in.stamp(), named, text));
                    }
                    Some("question_response") => {
                        let id = v.get("id").and_then(|i| i.as_i64()).map(|i| i as u64).unwrap_or(0);
                        let a: Vec<String> = v.get("answers").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                        let _ = atx.send((id, a));
                    }
                    Some("cancel") => c2.store(true, Ordering::SeqCst),
                    _ => {}
                }
            }
            // stdin closed: nobody can answer approvals any more (the sender drops, recv fails -> decline)
        });
        Arc::new(StdioUi { rx: Mutex::new(rx), answers: Mutex::new(arx), timeout, cancel, ask_lock: Mutex::new(()), next: Mutex::new(0), conv })
    }
}

impl Ui for StdioUi {
    fn emit(&self, v: Value) {
        out(&v);
    }
    fn set_reply_judge(&self, judge: nexdra_kernel::pending::ReplyJudge) {
        self.conv.set_judge(Some(judge));
    }
    fn approval_settled(&self, ok: bool) {
        self.conv.settle_thread(ok);
    }
    fn set_conversation_model(&self, model: Arc<dyn nexdra_agent_loop::ModelClient>, task: &str) {
        self.conv.heard(&format!("Task: {}", task));
        self.conv.set_model(Some(model));
    }
    fn take_messages(&self) -> Vec<String> {
        self.conv.take_messages()
    }
    fn approve(&self, a: &ApprovalAsk) -> bool {
        self.approve_scope(a) != ApprovalScope::Deny
    }
    fn approve_scope(&self, a: &ApprovalAsk) -> ApprovalScope {
        let _g = self.ask_lock.lock().unwrap_or_else(|e| e.into_inner());
        let id = {
            let mut n = self.next.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            *n
        };
        let (question, pending) = self.conv.ask(id, a);
        out(&Value::obj()
            .with("type", Value::str("approval_request"))
            .with("id", Value::Num(id as f64))
            .with("principal", Value::str(&a.principal))
            .with("category", Value::str(&a.category))
            .with("target", Value::str(&a.target))
            .with("reason", Value::str(&a.reason))
            .with("risk", Value::str(&a.risk))
            .with("question", Value::str(&question))
            .with("pending_request_id", Value::str(&pending.id)));
        let rx = self.rx.lock().unwrap_or_else(|e| e.into_inner());
        // Poll so that a cancel (or closed stdin) ends the wait instead of blocking for the full timeout.
        // An answer counts only if it names this request's id: each request is a one-time token, so a late or
        // replayed answer to an earlier request can never approve a later, different action.
        let deadline = std::time::Instant::now() + self.timeout;
        while std::time::Instant::now() < deadline {
            if self.cancel.load(Ordering::SeqCst) {
                self.conv.lapse(id, "the request was cancelled while the question was open");
                return ApprovalScope::Deny;
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok((Some(got), scope)) if got == id => {
                    self.conv.track(id, scope);
                    return scope;
                }
                Ok(_) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => {
                    self.conv.lapse(id, "input closed while the question was open");
                    return ApprovalScope::Deny;
                }
            }
        }
        self.conv.lapse(id, "no reply in time");
        out(&Value::obj()
            .with("type", Value::str("approval_expired"))
            .with("id", Value::Num(id as f64))
            .with("note", Value::str("no answer in time; the request is declined and cannot be approved later")));
        ApprovalScope::Deny
    }
    fn notify(&self, title: &str, body: &str) -> bool {
        out(&Value::obj().with("type", Value::str("notification")).with("title", Value::str(title)).with("body", Value::str(body)));
        true
    }
    fn ask_question(&self, question: &str, options: &[String], multi: bool) -> Option<Vec<String>> {
        let _g = self.ask_lock.lock().unwrap_or_else(|e| e.into_inner());
        let id = {
            let mut n = self.next.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            *n
        };
        out(&Value::obj()
            .with("type", Value::str("question_request"))
            .with("id", Value::Num(id as f64))
            .with("question", Value::str(question))
            .with("options", Value::Arr(options.iter().map(|o| Value::str(o)).collect()))
            .with("multi_select", Value::Bool(multi)));
        let rx = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + self.timeout;
        while std::time::Instant::now() < deadline {
            if self.cancel.load(Ordering::SeqCst) {
                return None;
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok((got, a)) if got == id => return Some(a), // only an answer naming this question counts
                Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return None,
            }
        }
        None
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// Per-request UI of `serve`: its lines carry the request id, its approvals are routed by (request id, approval id), and
/// its cancellation is its own token.
struct ServeUi {
    request_id: String,
    rx: Mutex<Receiver<(i64, ApprovalScope)>>,
    answers: Mutex<Receiver<(i64, Vec<String>)>>,
    timeout: Duration,
    cancel: Arc<AtomicBool>,
    next: Mutex<i64>,
    conv: Arc<Conversational>,
}

impl Ui for ServeUi {
    fn emit(&self, v: Value) {
        out(&tag(v, &self.request_id));
    }
    fn set_reply_judge(&self, judge: nexdra_kernel::pending::ReplyJudge) {
        self.conv.set_judge(Some(judge));
    }
    fn approval_settled(&self, ok: bool) {
        self.conv.settle_thread(ok);
    }
    fn set_conversation_model(&self, model: Arc<dyn nexdra_agent_loop::ModelClient>, task: &str) {
        self.conv.heard(&format!("Task: {}", task));
        self.conv.set_model(Some(model));
    }
    fn take_messages(&self) -> Vec<String> {
        self.conv.take_messages()
    }
    fn approve(&self, a: &ApprovalAsk) -> bool {
        self.approve_scope(a) != ApprovalScope::Deny
    }
    fn approve_scope(&self, a: &ApprovalAsk) -> ApprovalScope {
        let id = {
            let mut n = self.next.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            *n
        };
        let (question, pending) = self.conv.ask(id as u64, a);
        self.emit(
            Value::obj()
                .with("question", Value::str(&question))
                .with("pending_request_id", Value::str(&pending.id))
                .with("type", Value::str("approval_request"))
                .with("id", Value::Num(id as f64))
                .with("principal", Value::str(&a.principal))
                .with("category", Value::str(&a.category))
                .with("target", Value::str(&a.target))
                .with("reason", Value::str(&a.reason))
                .with("risk", Value::str(&a.risk)),
        );
        let rx = self.rx.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + self.timeout;
        while std::time::Instant::now() < deadline {
            if self.cancel.load(Ordering::SeqCst) {
                self.conv.lapse(id as u64, "the request was cancelled while the question was open");
                return ApprovalScope::Deny;
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok((got, scope)) if got == id => {
                    self.conv.track(id as u64, scope);
                    return scope;
                }
                Ok(_) => continue, // an answer to another approval: one-time tokens, never reused
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => {
                    self.conv.lapse(id as u64, "input closed while the question was open");
                    return ApprovalScope::Deny;
                }
            }
        }
        self.conv.lapse(id as u64, "no reply in time");
        self.emit(Value::obj().with("type", Value::str("approval_expired")).with("id", Value::Num(id as f64)));
        ApprovalScope::Deny
    }
    fn notify(&self, title: &str, body: &str) -> bool {
        self.emit(Value::obj().with("type", Value::str("notification")).with("title", Value::str(title)).with("body", Value::str(body)));
        true
    }
    fn ask_question(&self, question: &str, options: &[String], multi: bool) -> Option<Vec<String>> {
        let id = {
            let mut n = self.next.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            *n
        };
        self.emit(
            Value::obj()
                .with("type", Value::str("question_request"))
                .with("id", Value::Num(id as f64))
                .with("question", Value::str(question))
                .with("options", Value::Arr(options.iter().map(|o| Value::str(o)).collect()))
                .with("multi_select", Value::Bool(multi)),
        );
        let rx = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + self.timeout;
        while std::time::Instant::now() < deadline {
            if self.cancel.load(Ordering::SeqCst) {
                return None;
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok((got, a)) if got == id => return Some(a),
                Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return None,
            }
        }
        None
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// Model assistance is on by default (see `nexdra_host::model_assist`). The flags are read by the session through the
/// environment; they are set here, before any thread starts. `--model-ranking` is kept for compatibility (it forces ranking on).
fn apply_model_assist_flags(args: &Args) {
    if args.flag("model-ranking") {
        std::env::set_var("NEXDRA_MODEL_RANKING", "1");
    }
    if args.flag("no-model-ranking") {
        std::env::set_var("NEXDRA_MODEL_RANKING", "0");
    }
    if args.flag("no-model-assist") {
        std::env::set_var("NEXDRA_MODEL_ASSIST", "0");
    }
}

fn v2_error(msg: &str) {
    out(&Value::obj().with("v", Value::Num(2.0)).with("type", Value::str("error")).with("message", Value::str(msg)));
}

/// `nexdra-host serve`: protocol V2. Many requests may be submitted on one connection; each has its own id, queue
/// position, cancellation token, approvals and result. `--max-running N` (default 1) bounds how many run at once. The
/// engine takes an exclusive lock on its state directory, so more than one needs a state directory per request; the
/// default is therefore 1 and further requests wait in the queue (QUEUED) instead of failing on the lock.
fn serve(args: &Args, state: PathBuf) -> Result<(), String> {
    apply_model_assist_flags(args);
    let window = args.get("window").and_then(|v| v.parse::<usize>().ok()).filter(|n| *n >= 1).unwrap_or(DEFAULT_WINDOW);
    let mut sched = Scheduler::new(Arc::new(SystemClock::new()));
    sched.max_running = args.get("max-running").and_then(|v| v.parse::<usize>().ok()).filter(|n| *n >= 1).unwrap_or(1);
    sched.max_total = window;
    let pool = Arc::new(Pool::new(sched));
    let opened = nexdra_host::journal_open::open(&state)?;
    for n in &opened.notices {
        v2_error(n);
    }
    let _journal_guard = opened.guard; // lives as long as this function: the lock, and a private journal's removal at the end
                                       // Durable acceptance: a request is acknowledged only after its record is on disk. The prompt itself is never
                                       // journaled (only ids and states), so a request that had not started when the host died cannot be re-run from
                                       // here: it is cancelled on recovery and the client is told. A request that was running goes to reconciliation.
    let journal = Arc::new(
        Ok::<_, nexdra_request_runtime::journal::JournalError>((opened.journal, opened.recovery))
            .map(|(j, rec)| {
                for r in &rec.requests {
                    let (st, action) = match r.action {
                        RecoveryAction::Reconcile | RecoveryAction::Waiting => (r.state, "needs_reconciliation"),
                        RecoveryAction::Final => continue,
                        RecoveryAction::Resume => {
                            let _ = j.transition(&r.id, r.state, RS::Failed).or_else(|_| j.transition(&r.id, r.state, RS::Cancelled));
                            (j.state(&r.id).unwrap_or(r.state), "not_started_cancelled")
                        }
                    };
                    out(&tag(Value::obj().with("type", Value::str("recovered")).with("state", Value::str(st.name())).with("action", Value::str(action)), &r.id));
                }
                if rec.torn_tail_bytes > 0 {
                    v2_error(&format!("request journal: an incomplete last write ({} bytes) from a crash was discarded", rec.torn_tail_bytes));
                }
                // Keep the journal from growing without bound: once it is long, drop the oldest finished requests.
                if rec.records > JOURNAL_COMPACT_AT {
                    j.compact(JOURNAL_KEEP_FINISHED).map(|c| (j, Some(c)))
                } else {
                    Ok((j, None))
                }
            })
            .map_err(|e| format!("request journal: {:?}", e))?
            .map(|(j, c)| {
                if let Some(c) = c {
                    out(&Value::obj().with("type", Value::str("journal_compacted")).with("kept", Value::Num(c.kept as f64)).with("dropped", Value::Num(c.dropped as f64)));
                }
                j
            })
            .map_err(|e| format!("request journal compaction: {:?}", e))?,
    );
    let mux = Arc::new(Mux::new(window));
    let cancels = Arc::new(CancelRegistry::new());
    let approvals: Approvals = Arc::new(Mutex::new(HashMap::new()));
    let convs: Convs = Arc::new(Mutex::new(HashMap::new()));
    let messages: Arc<Mutex<HashMap<String, Sender<Typed>>>> = Arc::default();
    let questions: Questions = Arc::new(Mutex::new(HashMap::new()));
    let timeout = Duration::from_secs(args.get("approval-timeout").and_then(|v| v.parse::<u64>().ok()).filter(|n| *n >= 1).unwrap_or(300));
    let stdin = std::io::stdin();
    let mut line = String::new();
    loop {
        line.clear();
        let n = stdin.lock().take(MAX_LINE as u64 + 1).read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let msg = match parse_inbound(line.trim_end()) {
            Ok(m) => m,
            Err(e) => {
                v2_error(&e);
                continue;
            }
        };
        match msg {
            Inbound::Shutdown => break,
            Inbound::Ping => out(&Value::obj().with("v", Value::Num(2.0)).with("type", Value::str("pong")).with("pid", Value::Num(std::process::id() as f64))),
            Inbound::Cancel { target_id } => {
                if pool.cancel_queued(&target_id) {
                    let _ = journal.transition(&target_id, RS::Accepted, RS::Cancelled);
                    out(&tag(Value::obj().with("type", Value::str("cancel_ack")).with("status", Value::str("cancelled_queued")), &target_id));
                    out(&tag(Value::obj().with("type", Value::str("result")).with("outcome", Value::str("cancelled")).with("detail", Value::str("cancelled before it started")), &target_id));
                    out(&tag(Value::obj().with("type", Value::str("request_done")), &target_id));
                    cancels.finish(&target_id);
                    approvals.lock().unwrap().remove(&target_id);
                    mux.end(&target_id);
                } else {
                    let status = match cancels.cancel(&target_id) {
                        CancelOutcome::Requested => "cancelling",
                        CancelOutcome::Finished => "stale",
                        CancelOutcome::Unknown => "unknown",
                    };
                    out(&tag(Value::obj().with("type", Value::str("cancel_ack")).with("status", Value::str(status)), &target_id));
                }
            }
            Inbound::Question { request_id, question_id, answers } => {
                if mux.check(&request_id) == Delivery::Stale {
                    out(&tag(Value::obj().with("type", Value::str("stale")).with("note", Value::str("no such request in flight; the answer was dropped")), &request_id));
                    continue;
                }
                if let Some(tx) = questions.lock().unwrap().get(&request_id) {
                    let _ = tx.send((question_id, answers));
                }
            }
            Inbound::Approval { request_id, approval_id, approve, session } => {
                if mux.check(&request_id) == Delivery::Stale {
                    out(&tag(Value::obj().with("type", Value::str("stale")).with("note", Value::str("no such request in flight; the answer was dropped")), &request_id));
                    continue;
                }
                // The card's buttons settle the same pending record as a typed reply.
                let conv = convs.lock().unwrap().get(&request_id).cloned();
                let scope = match conv {
                    Some(c) if approval_id >= 0 => c.card(approval_id as u64, approve, session),
                    _ if !approve => ApprovalScope::Deny,
                    _ if session => ApprovalScope::Session,
                    _ => ApprovalScope::Once,
                };
                if let Some(tx) = approvals.lock().unwrap().get(&request_id) {
                    let _ = tx.send((approval_id, scope));
                }
            }
            Inbound::Reply { request_id, approval_id, text } => {
                if mux.check(&request_id) == Delivery::Stale {
                    out(&tag(Value::obj().with("type", Value::str("stale")).with("note", Value::str("no such request in flight; the reply was dropped")), &request_id));
                    continue;
                }
                let arrived = convs.lock().unwrap().get(&request_id).map(|c| c.stamp()).unwrap_or(0);
                let sent = messages.lock().unwrap().get(&request_id).map(|tx| tx.send((arrived, approval_id.filter(|i| *i >= 0).map(|i| i as u64), text)).is_ok());
                if sent != Some(true) {
                    out(&tag(Value::obj().with("type", Value::str("approval_notice")).with("message", Value::str("No question is waiting for an answer, so nothing was approved.")), &request_id))
                }
            }
            Inbound::Request { id, args: rargs } => {
                let reject = |why: &str, detail: &str| out(&tag(Value::obj().with("type", Value::str("rejected")).with("reason", Value::str(why)).with("detail", Value::str(detail)), &id));
                if let Err(r) = mux.begin(&id) {
                    reject(
                        if r == Reject::Busy { "busy" } else { "duplicate" },
                        if r == Reject::Busy { "too many requests in flight; retry when one finishes" } else { "this request id was already used" },
                    );
                    continue;
                }
                let built = parse_args(&rargs).and_then(|a| {
                    let owner = a.get("resume").unwrap_or("default").to_string();
                    run_options(&a, state.clone()).map(|o| (o, owner))
                });
                let (mut opts, owner) = match built {
                    Ok(x) => x,
                    Err(e) => {
                        mux.end(&id);
                        reject("invalid", &e);
                        continue;
                    }
                };
                // A request that supplies no session id gets a unique one (the default is per second and process).
                if opts.session_id.is_none() {
                    opts.session_id = Some(format!("s{}-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0), id));
                }
                let ureq = UserRequest {
                    user_request_id: id.clone(),
                    conversation_id: owner.clone(),
                    session_id: opts.session_id.clone().unwrap_or_default(),
                    sequence_number: journal.ids().len() as i64 + 1,
                    parent_request_id: None,
                    source: "cli".into(),
                    content_ref: "none".into(),
                    priority: Priority::Normal,
                    status: "accepted".into(),
                    created_at: nexdra_kernel::event::iso_from_epoch(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)),
                    deadline: None,
                    workspace_id: "workspace".into(),
                };
                match journal.accept(&ureq) {
                    Ok(Accepted::New { .. }) => {}
                    Ok(Accepted::Duplicate) => {
                        mux.end(&id);
                        reject("duplicate", "this request id was already accepted (ids must be unique across restarts)");
                        continue;
                    }
                    Err(e) => {
                        mux.end(&id);
                        reject("storage", &format!("the request could not be recorded durably, so it was not accepted: {:?}", e));
                        continue;
                    }
                }
                let token = cancels.register(&id);
                let (tx, rx) = channel();
                approvals.lock().unwrap().insert(id.clone(), tx.clone());
                let (qtx, qrx) = channel();
                questions.lock().unwrap().insert(id.clone(), qtx);
                // The questions of a served request are kept on disk, one file per request, so an approval is not lost with the process.
                let durable = (!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| state.join("serve-approvals").join(&id));
                let conv = Arc::new(Conversational::new(durable, "serve"));
                convs.lock().unwrap().insert(id.clone(), conv.clone());
                // One reader per request: its messages keep their order, and a slow model never holds up other requests.
                let (mtx, mrx) = channel::<Typed>();
                messages.lock().unwrap().insert(id.clone(), mtx);
                {
                    let (conv, tx, cancel, rid) = (conv.clone(), tx, token.clone(), id.clone());
                    std::thread::spawn(move || {
                        for (arrived, named, text) in mrx {
                            deliver(
                                conv.message_at(arrived, named, &text),
                                |n, s| {
                                    let _ = tx.send((n as i64, s));
                                },
                                || cancel.store(true, Ordering::SeqCst),
                                |v| out(&tag(v.clone(), &rid)),
                            );
                        }
                    });
                }
                let ui = Arc::new(ServeUi { request_id: id.clone(), rx: Mutex::new(rx), answers: Mutex::new(qrx), timeout, cancel: token, next: Mutex::new(0), conv });
                out(&tag(Value::obj().with("type", Value::str("accepted")), &id));
                let (mux2, cancels2, approvals2, questions2, id2, j2, tok2, convs2) =
                    (mux.clone(), cancels.clone(), approvals.clone(), questions.clone(), id.clone(), journal.clone(), ui.cancel.clone(), convs.clone());
                let messages2 = messages.clone();
                let job = move || {
                    for (a, b) in [(RS::Accepted, RS::Understanding), (RS::Understanding, RS::Planning), (RS::Planning, RS::Ready), (RS::Ready, RS::Running)] {
                        let _ = j2.transition(&id2, a, b);
                    }
                    let r = run_session(opts, ui);
                    let outcome = match &r {
                        Ok(v) if v.get("outcome").and_then(|o| o.as_str()) == Some("completed") => RS::Completed,
                        _ if tok2.load(Ordering::SeqCst) => RS::Cancelling,
                        _ => RS::Failed,
                    };
                    let _ = j2.transition(&id2, RS::Running, outcome);
                    if outcome == RS::Cancelling {
                        let _ = j2.transition(&id2, RS::Cancelling, RS::Cancelled);
                    }
                    match r {
                        Ok(v) => out(&tag(v, &id2)),
                        Err(e) => out(&tag(Value::obj().with("type", Value::str("error")).with("message", Value::str(&e)), &id2)),
                    }
                    // Unregister first: once `request_done` is on the wire, a cancel for this id must already be "stale".
                    cancels2.finish(&id2);
                    approvals2.lock().unwrap().remove(&id2);
                    convs2.lock().unwrap().remove(&id2);
                    messages2.lock().unwrap().remove(&id2);
                    questions2.lock().unwrap().remove(&id2);
                    out(&tag(Value::obj().with("type", Value::str("request_done")), &id2));
                    mux2.end(&id2);
                };
                if pool.submit(&id, &owner, Priority::Normal, job).is_err() {
                    cancels.finish(&id);
                    approvals.lock().unwrap().remove(&id);
                    messages.lock().unwrap().remove(&id);
                    convs.lock().unwrap().remove(&id);
                    mux.end(&id);
                    out(&tag(Value::obj().with("type", Value::str("rejected")).with("reason", Value::str("busy")), &id));
                }
            }
        }
    }
    cancels.cancel_all();
    pool.wait_idle();
    Ok(())
}

fn find_repo_root() -> Option<PathBuf> {
    if let Ok(h) = std::env::var("NEXDRA_HOME") {
        return Some(PathBuf::from(h));
    }
    let exe = std::env::current_exe().ok()?;
    let mut d = exe.parent()?.to_path_buf();
    loop {
        if d.join("intelligence/main.py").exists() {
            return Some(d);
        }
        if !d.pop() {
            return None;
        }
    }
}

struct Args {
    kv: Vec<(String, String)>,
    flags: Vec<String>,
}

fn parse_args(a: &[String]) -> Result<Args, String> {
    let mut kv = Vec::new();
    let mut flags = Vec::new();
    let mut i = 0;
    while i < a.len() {
        let k = a[i].strip_prefix("--").ok_or_else(|| format!("unexpected argument '{}'", a[i]))?;
        if [
            "transcript",
            "allow-test-providers",
            "key-stdin",
            "cached",
            "no-tools",
            "no-stream",
            "no-plan",
            "all-tools",
            "dry-run",
            "enable",
            "model-ranking",
            "no-model-ranking",
            "no-model-assist",
            "allow-unsigned",
            "allow-system-edit",
            "approve",
            "color",
            "unicode",
            "force",
            "authorize",
            "plan-only",
            "confirm",
            "summarize",
            "apply",
            "write",
            "forever",
            "keep-project",
        ]
        .contains(&k)
        {
            flags.push(k.to_string());
            i += 1;
        } else {
            let v = a.get(i + 1).ok_or_else(|| format!("--{} needs a value", k))?;
            kv.push((k.to_string(), v.clone()));
            i += 2;
        }
    }
    Ok(Args { kv, flags })
}

impl Args {
    fn get(&self, k: &str) -> Option<&str> {
        self.kv.iter().rev().find(|(x, _)| x == k).map(|(_, v)| v.as_str())
    }
    fn all(&self, k: &str) -> Vec<String> {
        self.kv.iter().filter(|(x, _)| x == k).map(|(_, v)| v.clone()).collect()
    }
    fn flag(&self, k: &str) -> bool {
        self.flags.iter().any(|f| f == k)
    }
}

/// A request is running in this state folder when someone holds its lock (the PID in the file is only the last owner's and may belong to
/// a host that is alive but idle, such as `serve` between requests).
fn lock_live(state: &Path) -> bool {
    nexdra_host::lock::is_held(state)
}

fn run_options(args: &Args, state: PathBuf) -> Result<RunOptions, String> {
    run_options_with(args, state, None)
}

/// The options of one request. `prompt_override` is for requests the host makes itself (summarising a conversation); otherwise `--prompt`.
fn run_options_with(args: &Args, state: PathBuf, prompt_override: Option<&str>) -> Result<RunOptions, String> {
    let repo_root = args.get("repo-root").map(PathBuf::from).or_else(find_repo_root).ok_or("cannot locate the Nexdra installation (set NEXDRA_HOME or --repo-root)")?;
    // Modes: dynamic (default) = read plus automatic, audited grants of WRITE/EXECUTE inside the workspace, asking for the
    // riskier categories; ask = read plus a question for WRITE/EXECUTE each time; read = read only, nothing can be requested.
    // Explicit --allow / --ask override the mode's defaults.
    // `--profile` only fills in what --mode / --allow / --ask did not say (see host/src/profiles.rs); explicit flags always win.
    let profile = match args.get("profile") {
        Some(n) => Some(nexdra_host::profiles::find(n)?),
        None => None,
    };
    let mode = args.get("mode").or(profile.map(|p| p.mode)).unwrap_or("dynamic").to_lowercase();
    let def_ask = match mode.as_str() {
        "dynamic" => "WRITE,EXECUTE,DELETE,INSTALL,NETWORK,EXTERNAL_SIDE_EFFECT",
        "ask" => "WRITE,EXECUTE",
        "read" => "none",
        other => return Err(format!("unknown mode '{}': use dynamic, ask or read", other)),
    };
    let parse_cats = |list: &str| -> Result<Vec<Category>, String> {
        let mut v = Vec::new();
        for c in list.split(',').filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("none")) {
            v.push(Category::parse(&c.to_uppercase()).ok_or_else(|| format!("unknown permission category '{}'", c))?);
        }
        Ok(v)
    };
    let requestable = parse_cats(args.get("ask").or(profile.map(|p| p.ask)).unwrap_or(def_ask))?;
    let categories = parse_cats(args.get("allow").or(profile.map(|p| p.allow)).unwrap_or("READ"))?;
    let opts = RunOptions {
        state_dir: state,
        workspace: PathBuf::from(args.get("workspace").unwrap_or(".")),
        providers_file: args.get("providers").map(PathBuf::from),
        config_dir: args.get("config").map(|s| s.to_string()),
        stream: !args.flag("no-stream"),
        repo_root,
        session_id: args.get("session").map(|s| s.to_string()),
        prompt: match prompt_override {
            Some(p) => p.to_string(),
            None => args.get("prompt").ok_or("--prompt is required")?.to_string(),
        },
        permission_mode: match args.get("permission-mode") {
            Some(m) => Some(nexdra_kernel::acs::PermissionMode::parse(m).ok_or_else(|| format!("unknown permission mode '{}': use acs, traditional or hybrid", m))?),
            None => None,
        },
        agent_profile: args.get("agent").unwrap_or(nexdra_kernel::acs::DEFAULT_PROFILE).to_string(),
        traditional_flags_given: args.get("allow").is_some() || args.get("ask").is_some() || args.get("mode").is_some() || profile.is_some(),
        categories,
        requestable,
        rules_relax: mode == "dynamic",
        require_plan: !args.flag("no-plan"),
        resume_checkpoint: args.get("resume-checkpoint").map(String::from),
        plan_enforcement: {
            let v = args.get("plan-enforcement").unwrap_or("warn").to_string();
            if nexdra_agent_loop::controller::Enforcement::parse(&v).is_none() {
                return Err(format!("--plan-enforcement must be off, warn or strict, not '{}'", v));
            }
            v
        },
        all_tools: args.flag("all-tools") || std::env::var("NEXDRA_ALL_TOOLS").map(|v| v == "1").unwrap_or(false),
        resume: args.get("resume").map(|s| s.to_string()),
        context_tokens: args.get("context-tokens").map(String::from).or_else(|| std::env::var("NEXDRA_CONTEXT_TOKENS").ok()).and_then(|s| s.trim().parse::<usize>().ok()).filter(|n| *n >= 500),
        max_steps: args.get("max-steps").and_then(|s| s.parse().ok()).unwrap_or(50),
        deadline_secs: args.get("deadline").and_then(|s| s.parse().ok()),
        max_total_tokens: args.get("max-tokens").and_then(|s| s.parse().ok()),
        max_steps_hard: args.get("max-steps").and_then(|s| s.parse().ok()),
        extensions_dir: args.get("extensions").map(PathBuf::from),
        agents_dir: args.get("agents").map(PathBuf::from),
        skills_dir: args.get("skills").map(PathBuf::from),
        register_models: args.all("register"),
        python: nexdra_host::pyfind::find_python(args.get("python")),
        allow_test_providers: args.flag("allow-test-providers"),
        summarize: false,
        delegated: args
            .get("delegate")
            .map(|s| {
                s.split(',')
                    .filter_map(|n| nexdra_kernel::permissions::ALL_CATEGORIES.iter().copied().find(|c| c.name().eq_ignore_ascii_case(n.trim())))
                    .filter(|c| nexdra_host::session::delegable(*c))
                    .collect()
            })
            .unwrap_or_default(),
        session_rules: args.all("session-rule"),
        allow_system_edit: nexdra_host::system_files::edit_allowed(args.flag("allow-system-edit"), std::env::var("NEXDRA_ALLOW_SYSTEM_EDIT").ok().as_deref()),
        attachments: args.get("attachments").map(|s| s.split(',').filter(|n| !n.is_empty()).map(String::from).collect()).unwrap_or_default(),
        terminal: None,
    };
    Ok(opts)
}

fn real_main() -> Result<(), String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cmd = argv.first().ok_or("usage: nexdra-host run|sessions|conversations|inspect|rules|acs|features|hooks|provider|model|version [options]")?.clone();
    // `provider <add|list|remove>` and `model <select|show>` take a sub-command before their options.
    // `models` keeps its old form (`models --provider NAME`); a word after it (`models card --id X`) is a sub-command.
    let has_sub = matches!(
        cmd.as_str(),
        "provider"
            | "model"
            | "rules"
            | "config"
            | "features"
            | "hooks"
            | "acs"
            | "deps"
            | "network"
            | "limits"
            | "usermem"
            | "toolmem"
            | "adapters"
            | "storage"
            | "access"
            | "trust"
            | "workspace"
            | "compression"
            | "behavior"
            | "preset"
            | "help-files"
            | "pending"
            | "create"
            | "lockdown"
    ) || (cmd == "models" && argv.get(1).map(|a| !a.starts_with("--")).unwrap_or(false));
    let sub = if has_sub { argv.get(1).map(|s| s.as_str()).unwrap_or("") } else { "" };
    // `memory <sub> [words...] [--options]` and `thinking <sub> [--options]`: words before the first option are the query / id.
    let (isub, irest, iskip) = if matches!(cmd.as_str(), "memory" | "thinking" | "resource" | "secrets" | "intent") {
        let sub = argv.get(1).filter(|a| !a.starts_with("--")).cloned().unwrap_or_default();
        let from = if sub.is_empty() { 1 } else { 2 };
        let words: Vec<String> = argv.iter().skip(from).take_while(|a| !a.starts_with("--")).cloned().collect();
        let skip = from + words.len();
        (sub, words, Some(skip))
    } else {
        (String::new(), Vec::new(), None)
    };
    let args = parse_args(if let Some(k) = iskip {
        argv.get(k..).unwrap_or(&[])
    } else if has_sub {
        argv.get(2..).unwrap_or(&[])
    } else {
        &argv[1..]
    })?;
    let nx_paths = nexdra_kernel::paths::resolve(args.get("state"), &nexdra_kernel::paths::Snapshot::capture())?;
    let state = nx_paths.root.clone();
    if nx_paths.source == nexdra_kernel::paths::Source::Legacy && !matches!(cmd.as_str(), "version" | "paths" | "migrate") {
        eprintln!("note: using the older state directory {} from the current directory; new data belongs in the central location (see `nexdra-host paths`)", state.display());
    }
    match cmd.as_str() {
        "migrate" => {
            // Where the data belongs: --state, the environment or the platform default (never the legacy directory itself).
            let snap = nexdra_kernel::paths::Snapshot::capture();
            let target = match args.get("state") {
                Some(_) => nx_paths.root.clone(),
                None => match snap.env.get("NEXDRA_STATE_DIR").or_else(|| snap.env.get("NEXDRA_DATA_DIR")) {
                    Some(e) if !e.is_empty() => PathBuf::from(e),
                    _ => nexdra_kernel::paths::platform_default(&snap)?,
                },
            };
            let from = match args.get("from") {
                Some(f) => PathBuf::from(f),
                None => snap.cwd.clone().ok_or("the current directory is unavailable; give --from DIR")?.join(".nexdra"),
            };
            let r = nexdra_kernel::paths::migrate(&from, &target, args.flag("dry-run"))?;
            out(&Value::obj()
                .with("type", Value::str("migrated"))
                .with("from", Value::str(&from.display().to_string()))
                .with("to", Value::str(&target.display().to_string()))
                .with("files", Value::Num(r.files as f64))
                .with("bytes", Value::Num(r.bytes as f64))
                .with("dry_run", Value::Bool(r.dry_run))
                .with("skipped_links", Value::Arr(r.skipped_links.iter().map(|s| Value::str(s)).collect()))
                .with("note", Value::str("the original directory was not changed or deleted")));
            Ok(())
        }
        "paths" => {
            let mut v = Value::obj().with("type", Value::str("paths")).with("root", Value::str(&nx_paths.root.display().to_string())).with("source", Value::str(nx_paths.source.name()));
            for (n, p) in nx_paths.all() {
                v = v.with(&n, Value::str(&p.display().to_string()));
            }
            out(&v);
            Ok(())
        }
        "version" => {
            out(&Value::obj().with("type", Value::str("version")).with("version", Value::str(env!("CARGO_PKG_VERSION"))));
            Ok(())
        }
        "sessions" => {
            let v = list_sessions(&state, lock_live(&state))?;
            out(&v.with("type", Value::str("sessions")));
            Ok(())
        }
        "diff" => {
            // The change viewer: what the Write tool changed in a session, from the rollback journal (authoritative) and the files now.
            let id = args.get("session").ok_or("--session is required")?;
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                return Err("invalid session id".into());
            }
            let list = nexdra_builtin_tools::journal::changes(&state.join("journal").join(id))?;
            out(&Value::obj()
                .with("type", Value::str("diff"))
                .with("session", Value::str(id))
                .with("changes", Value::Arr(list))
                .with("note", Value::str("Only changes made by the Write tool are listed. Files changed by shell commands are not shown here: the runtime cannot see inside a command. A diff is shown only while the file is exactly as the agent wrote it.")));
            Ok(())
        }
        "rollback" => {
            let id = args.get("session").ok_or("--session is required")?;
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                return Err("invalid session id".into());
            }
            let dir = state.join("journal").join(id);
            let dry = args.flag("dry-run");
            // `--path FILE` undoes only that file's changes; everything else stays as it is, records included.
            let only: Vec<std::path::PathBuf> = match args.get("path") {
                Some(p) => vec![std::fs::canonicalize(p).unwrap_or_else(|_| std::path::PathBuf::from(p))],
                None => vec![],
            };
            let r = nexdra_builtin_tools::journal::rollback_paths(&dir, dry, &only)?;
            let list = |v: &Vec<String>| Value::Arr(v.iter().map(|s| Value::str(s)).collect());
            out(&Value::obj()
                .with("type", Value::str("rollback"))
                .with("session", Value::str(id))
                .with("dry_run", Value::Bool(dry))
                .with("entries", Value::Num(r.entries as f64))
                .with("restored", list(&r.restored))
                .with("removed", list(&r.removed))
                .with("conflicts", list(&r.conflicts))
                .with("unrecoverable", list(&r.unrecoverable))
                .with("note", Value::str("Restores files changed by the Write tool and by shell commands (the workspace is copied before each command). Listed under unrecoverable: files without a copy (over 8 MiB, beyond the per-session copy budget, secret-looking names such as .env or *.pem, or past the scan limits). A file changed after the agent or a command wrote it is left alone (conflict).")));
            Ok(())
        }
        "conversations" => {
            // Managing conversations (see host/src/conv_admin.rs): rename, delete with everything kept for it, the projects folder.
            let cfg_dir = UserConfig::locate(args.get("config")).ok().map(|c| c.dir);
            let resolve = |id: &str| -> Result<String, String> {
                let all = list_conversations(&state)?;
                let hit = all
                    .get("conversations")
                    .and_then(|c| c.as_array())
                    .and_then(|a| a.iter().find(|c| c.get("conversation_id").and_then(|x| x.as_str()) == Some(id) || c.get("last_session_id").and_then(|x| x.as_str()) == Some(id)).cloned());
                hit.and_then(|c| c.get("conversation_id").and_then(|x| x.as_str()).map(String::from)).ok_or_else(|| format!("no conversation '{}' in this state directory", id))
            };
            if let Some(id) = args.get("rename") {
                let conv = resolve(id)?;
                let t = nexdra_host::conv_admin::rename(&state, &conv, args.get("title").ok_or("--title is required")?)?;
                out(&Value::obj().with("type", Value::str("conversation_renamed")).with("conversation_id", Value::str(&conv)).with("title", Value::str(&t)));
                return Ok(());
            }
            if let Some(id) = args.get("files") {
                let conv = resolve(id)?;
                out(&nexdra_host::conv_admin::files(&state, &conv));
                return Ok(());
            }
            if let Some(id) = args.get("delete") {
                if lock_live(&state) {
                    return Err("a request is running in this state folder; stop it before deleting a conversation".into());
                }
                let conv = resolve(id)?;
                let sessions = nexdra_host::inspect::sessions_of(&state, &conv)?;
                out(&nexdra_host::conv_admin::delete(&state, cfg_dir.as_deref(), &conv, &sessions, !args.flag("keep-project"))?);
                return Ok(());
            }
            if args.get("projects-dir").is_some() {
                let c = cfg_dir.clone().ok_or("no configuration folder")?;
                if let Some(d) = args.get("projects-dir").filter(|d| *d != "show") {
                    nexdra_host::conv_admin::set_projects_dir(&c, std::path::Path::new(d))?;
                }
                let dir = nexdra_host::conv_admin::projects_dir(Some(&c))?;
                out(&Value::obj().with("type", Value::str("projects_dir")).with("projects_dir", Value::str(&dir.display().to_string())).with("exists", Value::Bool(dir.is_dir())).with("note", Value::str("Conversations that have no folder of their own get one here, created when needed. Deleting a conversation deletes only the folders Nexdra created here for it; a folder you chose yourself is never deleted.")));
                return Ok(());
            }
            let v = match args.get("open") {
                Some(id) => open_conversation(&state, id)?.with("type", Value::str("conversation")),
                None => list_conversations(&state)?.with("type", Value::str("conversations")),
            };
            out(&v);
            Ok(())
        }
        "context" => {
            // Read-only and local: no model is started and nothing is written (see host/src/ctxcmd.rs).
            let sub = args.get("view").unwrap_or("summary");
            let mut registries = Vec::new();
            if let Ok(cfg) = UserConfig::locate(args.get("config")) {
                registries.push(cfg.registry_path());
            }
            registries.push(state.join("model_registry.json"));
            let ca = nexdra_host::ctxcmd::ContextArgs {
                sub,
                conversation: args.get("conversation"),
                session: args.get("session"),
                width: args.get("width").and_then(|w| w.parse().ok()).unwrap_or(60),
                color: args.flag("color"),
                unicode: args.flag("unicode"),
                registries,
            };
            out(&nexdra_host::ctxcmd::run(&state, &ca)?);
            Ok(())
        }
        "memory" | "thinking" => {
            // Read-only and local: no model is started, no network is used (see host/src/introspect.rs).
            let ia = nexdra_host::introspect::Args {
                sub: &isub,
                rest: irest.clone(),
                conversation: args.get("conversation"),
                lang: nexdra_host::introspect::lang_of(args.get("lang")),
                limit: args.get("limit").and_then(|x| x.parse().ok()).unwrap_or(8),
            };
            let text = if cmd == "memory" { nexdra_host::introspect::memory(&state, &ia)? } else { nexdra_host::introspect::thinking(&state, &ia)? };
            out(&Value::obj().with("type", Value::str(&cmd)).with("text", Value::str(&text)));
            Ok(())
        }
        "resource" | "secrets" | "intent" => {
            // Local; writes only <state>/resources; no model, no network (see host/src/resourcecmd.rs).
            let get = |k: &str| args.get(k).map(String::from);
            let ra = nexdra_host::resourcecmd::Args { sub: &isub, rest: irest.clone(), opt: &get };
            let text = match cmd.as_str() {
                "resource" => nexdra_host::resourcecmd::resource(&state, &ra)?,
                "secrets" => nexdra_host::resourcecmd::secrets(&state, &ra)?,
                _ => nexdra_host::resourcecmd::intent(&state, &ra)?,
            };
            out(&Value::obj().with("type", Value::str(&cmd)).with("text", Value::str(&text)));
            Ok(())
        }
        "inspect" => {
            let id = args.get("session").ok_or("--session is required")?;
            let v = inspect_session(&state, id, args.flag("transcript"))?;
            out(&v.with("type", Value::str("inspect")));
            Ok(())
        }
        "config" if sub == "encrypt-credentials" => {
            // The person's own command: keep stored provider keys encrypted instead of in plaintext (see UserConfig::encrypt_credentials).
            let cfg = UserConfig::locate(args.get("config"))?;
            let msg = cfg.encrypt_credentials()?;
            out(&Value::obj().with("type", Value::str("config_credentials")).with("encrypted", Value::Bool(cfg.credentials_encrypted())).with("message", Value::str(&msg)));
            Ok(())
        }
        "config" if sub == "repair" => {
            let cfg = UserConfig::locate(args.get("config"))?;
            let lines = cfg.repair()?;
            let list = Value::Arr(lines.iter().map(|l| Value::str(l)).collect());
            out(&Value::obj()
                .with("type", Value::str("config_repaired"))
                .with("changes", list)
                .with("note", Value::str(if lines.is_empty() { "nothing was damaged" } else { "damaged files were kept next to the originals with a .broken-<time> suffix" })));
            Ok(())
        }
        "redact-saved" => {
            // Local, no model, no network. Dry run unless --apply: credentials found in saved conversations, plan checkpoints and
            // suspended-task records are replaced with [REDACTED] (see kernel/src/redact.rs for what is recognised).
            let apply = args.flag("apply");
            let r = nexdra_state::scrub::scrub_state_dir(&state, apply);
            out(&Value::obj()
                .with("type", Value::str("redact_saved"))
                .with("applied", Value::Bool(apply))
                .with("files_scanned", Value::Num(r.files_scanned as f64))
                .with("files_with_secrets", Value::Num(r.changed.len() as f64))
                .with("secrets", Value::Num(r.changed.iter().map(|(_, n)| *n).sum::<usize>() as f64))
                .with("files", Value::Arr(r.changed.iter().map(|(p, n)| Value::obj().with("file", Value::str(&p.display().to_string())).with("secrets", Value::Num(*n as f64))).collect()))
                .with("unreadable", Value::Arr(r.unreadable.iter().map(|s| Value::str(s)).collect()))
                .with(
                    "note",
                    Value::str(if apply {
                        "Saved files were rewritten with [REDACTED]. A key that was already sent to a provider or pasted elsewhere must still be revoked: cleaning files does not make it safe again."
                    } else {
                        "Dry run: nothing was changed. Run again with --apply to rewrite these files."
                    }),
                ));
            Ok(())
        }
        "suspended" => {
            out(&nexdra_host::persist::latest_task(&state).unwrap_or_else(|| Value::obj().with("type", Value::str("none"))));
            Ok(())
        }
        "compact" => {
            // Local and deterministic: no model, no network. Shrinks the saved conversation that the next request continues (see host/src/compact.rs).
            let id = args.get("resume").ok_or("--resume SESSION is required")?;
            let keep = args.get("keep").and_then(|k| k.parse::<usize>().ok()).unwrap_or(2);
            // The limit: --if-over TOKENS, or --percent P of the selected model's context window (--fallback TOKENS when the window is not known). Neither: always.
            let mut window = None;
            let over = match (args.get("if-over").and_then(|k| k.parse::<usize>().ok()), args.get("percent").and_then(|k| k.parse::<usize>().ok())) {
                (Some(n), _) => Some(n),
                (None, Some(p)) => {
                    window = nexdra_host::compact::selected_window(args.get("config"), &state);
                    match window {
                        Some(w) => Some(w / 100 * p.clamp(1, 100) + w % 100 * p.clamp(1, 100) / 100),
                        None => Some(args.get("fallback").and_then(|k| k.parse::<usize>().ok()).unwrap_or(16000)),
                    }
                }
                (None, None) => None,
            };
            let limits =
                |v: Value| v.with("limit_tokens", over.map(|n| Value::Num(n as f64)).unwrap_or(Value::Null)).with("window_tokens", window.map(|n| Value::Num(n as f64)).unwrap_or(Value::Null));
            if !args.flag("summarize") {
                out(&limits(nexdra_host::compact::run(&state, id, keep, over)?));
                return Ok(());
            }
            // The summary is written by the model: one separate request, resumed on this conversation, with no tools and no memory work. When
            // it fails, the mechanical summary is used instead and the reply says so.
            if let Some(skip) = nexdra_host::compact::skip_reason(&state, id, keep, over)? {
                out(&limits(skip));
                return Ok(());
            }
            let mut opts = run_options_with(&args, state.clone(), Some(nexdra_host::compact::SUMMARIZE_PROMPT))?;
            opts.summarize = true;
            opts.resume = Some(id.to_string());
            opts.max_steps = 3;
            opts.require_plan = false;
            opts.all_tools = false;
            // The model must see the whole conversation it is asked to summarise, so the context budget follows the model's window.
            if opts.context_tokens.is_none() {
                let w = window.or_else(|| nexdra_host::compact::selected_window(args.get("config"), &state));
                opts.context_tokens = w.map(|w| w / 100 * 85).filter(|n| *n > 24_000);
            }
            let attempt: Result<(String, String), String> = match run_session(opts, Arc::new(QuietUi)) {
                Ok(r) if r.get("outcome").and_then(|o| o.as_str()) == Some("completed") => {
                    let text = r.get("final_text").and_then(|t| t.as_str()).unwrap_or("").to_string();
                    let sid = r.get("session_id").and_then(|t| t.as_str()).unwrap_or("").to_string();
                    if text.trim().chars().count() < 20 || sid.is_empty() {
                        Err("the model returned no usable summary".to_string())
                    } else {
                        Ok((text, sid))
                    }
                }
                Ok(r) => Err(format!("the summarising request ended with outcome '{}'", r.get("outcome").and_then(|o| o.as_str()).unwrap_or("unknown"))),
                Err(e) => Err(e),
            };
            let reply = match attempt {
                Ok((text, sid)) => match nexdra_host::compact::apply_summary(&state, &sid, &text, keep) {
                    Ok(Some(v)) => v.with("method", Value::str("model")).with("session_id", Value::str(&sid)),
                    Ok(None) => nexdra_host::compact::run(&state, id, keep, None)?
                        .with("method", Value::str("mechanical"))
                        .with("fallback_reason", Value::str("the model's summary would not make the conversation smaller")),
                    Err(e) => nexdra_host::compact::run(&state, id, keep, None)?.with("method", Value::str("mechanical")).with("fallback_reason", Value::str(&e)),
                },
                Err(why) => nexdra_host::compact::run(&state, id, keep, None)?.with("method", Value::str("mechanical")).with("fallback_reason", Value::str(&why)),
            };
            out(&limits(reply));
            Ok(())
        }
        "toolmem" => {
            let conv = args.get("conversation").ok_or("--conversation is required")?;
            match sub {
                "clear" => {
                    let removed = nexdra_host::persist::clear_tool_memory(&state, conv);
                    out(&Value::obj().with("type", Value::str("toolmem")).with("cleared", Value::Bool(removed)));
                    Ok(())
                }
                other => Err(format!("unknown toolmem command '{}': use clear", other)),
            }
        }
        "wos" => {
            // Workspace OS for the person (the web interface): ONE JSON request on stdin, run as the person (not as the model). The
            // bridge has already authenticated the request; the model's own access goes through the `workspace` tool and the permission engine.
            use std::io::Read;
            let mut text = String::new();
            std::io::stdin().lock().take(2 * 1024 * 1024 + 1).read_to_string(&mut text).map_err(|e| format!("reading the request: {}", e))?;
            if text.len() > 2 * 1024 * 1024 {
                return Err("the request is larger than 2 MiB".into());
            }
            let input = nexdra_kernel::json::parse(&text).map_err(|e| format!("the request is not JSON: {:?}", e))?;
            let wdir = state.join("workspace-os");
            let ws =
                if wdir.join("engine").exists() { nexdra_workspace::Workspace::open(&wdir) } else { nexdra_workspace::Workspace::create(&wdir, "My workspace", "this device", std::env::consts::OS) }
                    .map_err(|e| e.to_string())?;
            let tool = nexdra_workspace::tool::WorkspaceTool::new(ws);
            let o = tool.run_as_person(&input).map_err(|e| e.to_string())?;
            out(&Value::obj().with("type", Value::str("wos")).with("output", o));
            Ok(())
        }
        "wos-serve" => {
            // Lets another of the person's devices sync with this workspace. Runs until stopped (Ctrl-C). Every message is signed and
            // encrypted with the shared secret; an address outside this computer is only as safe as that secret and the network path.
            let wdir = state.join("workspace-os");
            let ws =
                if wdir.join("engine").exists() { nexdra_workspace::Workspace::open(&wdir) } else { nexdra_workspace::Workspace::create(&wdir, "My workspace", "this device", std::env::consts::OS) }
                    .map_err(|e| e.to_string())?;
            let secret = nexdra_workspace::net::secret_load(&wdir).map_err(|e| format!("{} (create one in the Workspace window, Sync tab)", e))?;
            let bind = args.get("bind").unwrap_or("127.0.0.1:7788").to_string();
            let srv = nexdra_workspace::net::SyncServer::start(std::sync::Arc::new(ws), &bind, secret).map_err(|e| e.to_string())?;
            out(&Value::obj()
                .with("type", Value::str("wos-serve"))
                .with("address", Value::str(&srv.addr().to_string()))
                .with("encrypted", Value::Bool(true))
                .with("note", Value::str("listening; press Ctrl-C to stop")));
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        "recommend" => {
            // Suggestions from a catalogue FILE (no network here): `recommend --file catalog.json --query "work with issues"`. Installs nothing.
            let file = args.get("file").ok_or("--file is required (a catalogue JSON document)")?;
            let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {}: {}", file, e))?;
            let ing = nexdra_tool_runtime::ingest::parse(&text)?;
            let rejected = Value::Arr(ing.rejected.iter().map(|r| Value::str(r)).collect());
            let src = nexdra_tool_runtime::ingest::RecommendationSource { ingested: ing, installed: vec![] };
            let hits = src.recommend(args.get("query").unwrap_or(""), 5);
            let rows: Vec<Value> = hits.iter().map(|d| Value::obj().with("id", Value::str(&d.id)).with("name", Value::str(&d.name)).with("summary", Value::str(&d.summary))).collect();
            out(&Value::obj().with("type", Value::str("recommend")).with("results", Value::Arr(rows)).with("rejected", rejected).with("installs_nothing", Value::Bool(true)));
            Ok(())
        }
        "permissions-screen" => {
            // Read-only data for the AI Permissions screen (the web interface asks for it); it never needs a running chat.
            out(&nexdra_host::permissions_view::screen(&state));
            Ok(())
        }
        "permissions-cancel" => {
            // The person withdraws one prepared action the AI was allowed to run once.
            let id = args.get("id").ok_or("--id is required")?;
            let did = nexdra_host::permissions_view::cancel_waiting(&state, id, "withdrawn by the person")?;
            let _ = nexdra_kernel::acs::audit(&state, "prepared.withdrawn", id, "person withdrew a prepared action", "person");
            out(&Value::obj().with("type", Value::str("permissions-cancel")).with("withdrawn", Value::Bool(did)));
            Ok(())
        }
        "profiles" => {
            // Read-only: the starting profiles and what each lets the AI do (see host/src/profiles.rs). Use one with `run --profile NAME`.
            let v = match args.get("profile") {
                Some(n) => nexdra_host::profiles::preview(nexdra_host::profiles::find(n)?),
                None => nexdra_host::profiles::list(),
            };
            println!("{}", nexdra_kernel::json::to_string(&v));
            Ok(())
        }
        "lockdown" => {
            // Emergency Lockdown (person-only: a command, never a chat operation). While the file exists every running host refuses everything but reading.
            let f = state.join(nexdra_kernel::permissions::LOCKDOWN_FILE);
            let mut audited = true;
            let mut withdrawn = 0usize;
            let mut mcp_revoked = 0usize;
            match sub {
                "on" => {
                    std::fs::create_dir_all(&state).map_err(|e| e.to_string())?;
                    std::fs::write(&f, b"on\n").map_err(|e| format!("could not switch lockdown on: {}", e))?;
                    audited = nexdra_kernel::acs::audit(&state, "lockdown.on", "all", "person switched Emergency Lockdown on", "person").is_ok();
                    // approved-but-unused actions must not come back to life when lockdown is lifted
                    withdrawn = nexdra_host::permissions_view::cancel_all_waiting(&state, "Emergency Lockdown was switched on");
                    // every standing per-tool MCP allowance is revoked right now (not only when the next call finds the marker)
                    mcp_revoked = nexdra_extensions::mcp_policy::McpGovernance::new(&state, "", "")
                        .policy
                        .revoke_all_allows(nexdra_extensions::mcp_policy::now_secs())
                        .map_err(|e| format!("lockdown is on, but MCP allowances could not be revoked: {}", e))?;
                    if mcp_revoked > 0 {
                        let _ = nexdra_kernel::acs::audit(&state, "lockdown.mcp_revoked", "mcp", &format!("{} standing allowance(s) revoked", mcp_revoked), "person");
                    }
                }
                "off" => {
                    match std::fs::remove_file(&f) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(format!("could not switch lockdown off: {}", e)),
                    }
                    audited = nexdra_kernel::acs::audit(&state, "lockdown.off", "all", "person switched Emergency Lockdown off", "person").is_ok();
                }
                "status" | "" => {}
                other => return Err(format!("unknown lockdown command '{}': use on, off or status", other)),
            }
            out(&Value::obj()
                .with("type", Value::str("lockdown"))
                .with("on", Value::Bool(f.exists()))
                .with("audited", Value::Bool(audited))
                .with("withdrawn_prepared_actions", Value::Num(withdrawn as f64))
                .with("mcp_allowances_revoked", Value::Num(mcp_revoked as f64)));
            Ok(())
        }
        "wos-join" => {
            // First sync of a new device: needs only the other device's address and the shared secret (from its Sync tab).
            let wdir = state.join("workspace-os");
            let addr = args.get("address").ok_or("--address is required (host:port of the device running wos-serve)")?;
            // The secret is read from the environment (NEXDRA_SYNC_SECRET) or one line of stdin, never from an argument: arguments are
            // visible to other programs and kept in shell history.
            let secret = match std::env::var("NEXDRA_SYNC_SECRET") {
                Ok(s) if !s.trim().is_empty() => s,
                _ => {
                    let mut l = String::new();
                    std::io::stdin().read_line(&mut l).map_err(|e| format!("reading the secret: {}", e))?;
                    l
                }
            };
            let (ws, rep) = nexdra_workspace::net::join(&wdir, addr, secret.trim(), "this device", std::env::consts::OS).map_err(|e| e.to_string())?;
            out(&Value::obj().with("type", Value::str("wos-join")).with("workspace_id", Value::str(&ws.id)).with("sync", rep.to_value()));
            Ok(())
        }
        "usermem" => {
            let g = |k: &str| args.get(k).map(String::from);
            let input =
                nexdra_host::usermem_cmd::UserMemInput { text: g("text"), id: g("id"), query: g("query"), scope: g("scope"), project: g("project"), file: g("file"), confirm: args.flag("confirm") };
            out(&nexdra_host::usermem_cmd::usermem_command(sub, &state, &input)?);
            Ok(())
        }
        "network" => {
            let cfg = UserConfig::locate(args.get("config"))?;
            let net = match sub {
                "show" | "" => cfg.network(),
                "set" => {
                    let k = args.get("key").ok_or("--key is required")?;
                    cfg.network_set(k, args.get("value").ok_or("--value is required")?)?
                }
                "reset" => cfg.network_reset()?,
                other => return Err(format!("unknown network command '{}': use show, set or reset", other)),
            };
            let mut v = Value::obj().with("type", Value::str("network")).with("settings", net.to_value()).with("file", Value::str(&cfg.dir.join("network.json").display().to_string()));
            if let Some(w) = &net.warning {
                v = v.with("warning", Value::str(w));
            }
            out(&v);
            Ok(())
        }
        "create" => {
            // Drafting a feature package (data only) into a draft folder and checking it; installing stays the person's `features install`.
            match sub {
                "scaffold" => out(&nexdra_host::create::scaffold(
                    Path::new(args.get("dir").ok_or("--dir DRAFT_FOLDER is required")?),
                    args.get("id").ok_or("--id is required")?,
                    args.get("description").unwrap_or(""),
                )?),
                "check" => out(&nexdra_host::create::check(Path::new(args.get("path").ok_or("--path DRAFT_FOLDER is required")?))?),
                other => return Err(format!("unknown create command '{}': use scaffold or check", other)),
            }
            Ok(())
        }
        "install-github" => {
            // The person's own command: install a feature package from a TRUSTED GitHub repository, inspected first and pinned to a commit
            // (see host/src/github_install.rs). Nothing is downloaded from a repository that is not trusted.
            let cfg = UserConfig::locate(args.get("config"))?;
            let root = args.get("repo-root").map(PathBuf::from).or_else(find_repo_root);
            let official = root.as_deref().and_then(nexdra_host::trust::official);
            let base = nexdra_host::github_install::github_base();
            let env = nexdra_host::github_install::Env { base: &base, state: &state, config: cfg.dir(), official: official.as_deref() };
            let v =
                nexdra_host::github_install::run(&env, args.get("repo").ok_or("--repo OWNER/NAME is required")?, args.get("commit"), args.flag("confirm"), nexdra_builtin_tools::access::now_secs())?;
            out(&v);
            Ok(())
        }
        "pending" => {
            // The person's own command: what the agent asked for while nobody could be asked (see capabilities/builtin_tools/src/pending.rs).
            // There is deliberately no "approve all": each request is decided by itself.
            use nexdra_builtin_tools::{access, pending};
            let pfile = state.join(pending::FILE);
            let gfile = state.join(access::FILE);
            let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from);
            let mut protected = vec![state.clone()];
            if let Ok(c) = UserConfig::locate(args.get("config")) {
                protected.push(c.dir);
            }
            let now = access::now_secs();
            let list = || Value::Arr(pending::load(&pfile, access::now_secs()).iter().map(|p| p.to_value()).collect());
            let mut done = Value::obj();
            match sub {
                "list" | "" => {}
                "approve" => {
                    let g = pending::approve(&pfile, &gfile, args.get("id").ok_or("--id is required")?, home.as_deref(), &protected, now)?;
                    done = done.with("approved", g.to_value());
                }
                "reject" => {
                    done = done.with("rejected", Value::Bool(pending::reject(&pfile, args.get("id").ok_or("--id is required")?, now)?));
                }
                "clear" => {
                    done = done.with("rejected", Value::Num(pending::clear(&pfile, now)? as f64));
                }
                other => return Err(format!("unknown pending command '{}': use list, approve, reject or clear (there is no approve-all)", other)),
            }
            let waiting = list();
            let count = waiting.as_array().map(|a| a.len()).unwrap_or(0);
            let mut v = done.with("type", Value::str("pending")).with("count", Value::Num(count as f64)).with("pending", waiting);
            v = v.with("note", Value::str("These are requests the agent made while nobody could be asked. They change nothing until you approve one with `nexdra pending approve ID`; each one is decided by itself and expires after 24 hours."));
            out(&v);
            Ok(())
        }
        "help-files" => {
            // The person's own setting: whether the agent gets the `nexdra_help` tool (see host/src/helpfiles.rs). Local, no model.
            let cfg = UserConfig::locate(args.get("config"))?;
            let root = args.get("repo-root").map(PathBuf::from).or_else(find_repo_root);
            match sub {
                "show" | "" => {}
                "on" => nexdra_host::helpfiles::set(cfg.dir(), true)?,
                "off" => nexdra_host::helpfiles::set(cfg.dir(), false)?,
                other => return Err(format!("unknown help-files command '{}': use show, on or off", other)),
            }
            out(&nexdra_host::helpfiles::value(cfg.dir(), &root.map(|r| r.join("docs").join("explain")).unwrap_or_default()));
            Ok(())
        }
        "preset" => {
            // The person's own command: the permission mode a project folder starts in (see host/src/preset.rs).
            let cfg = UserConfig::locate(args.get("config"))?;
            let ws = std::fs::canonicalize(args.get("workspace").unwrap_or(".")).map_err(|e| format!("workspace: {}", e))?;
            let project = nexdra_host::persist::project_id(&state, &ws);
            match sub {
                "show" | "list" | "" => {}
                "set" => {
                    nexdra_host::preset::set(
                        cfg.dir(),
                        &project,
                        &ws.display().to_string(),
                        args.get("mode").ok_or("--mode is required (acs, traditional or hybrid)")?,
                        nexdra_builtin_tools::access::now_secs(),
                    )?;
                }
                "clear" => {
                    let had = nexdra_host::preset::clear(cfg.dir(), &project)?;
                    out(&nexdra_host::preset::value(cfg.dir(), &project).with("cleared", Value::Bool(had)));
                    return Ok(());
                }
                other => return Err(format!("unknown preset command '{}': use show, set or clear", other)),
            }
            out(&nexdra_host::preset::value(cfg.dir(), &project));
            Ok(())
        }
        "trust" => {
            // The person's own command: which GitHub repositories Nexdra may install or update from (see host/src/trust.rs).
            let cfg = UserConfig::locate(args.get("config"))?;
            let root = args.get("repo-root").map(PathBuf::from).or_else(find_repo_root);
            let official = root.as_deref().and_then(nexdra_host::trust::official);
            match sub {
                "list" | "" => {}
                "add" => {
                    nexdra_host::trust::add(cfg.dir(), official.as_deref(), args.get("repo").ok_or("--repo is required")?, args.get("note").unwrap_or(""), nexdra_builtin_tools::access::now_secs())?;
                }
                "remove" => {
                    let removed = nexdra_host::trust::remove(cfg.dir(), official.as_deref(), args.get("repo").ok_or("--repo is required")?)?;
                    out(&nexdra_host::trust::list_value(official.as_deref(), cfg.dir()).with("removed", Value::Bool(removed)));
                    return Ok(());
                }
                "check" => {
                    let repo = args.get("repo").ok_or("--repo is required")?;
                    let t = nexdra_host::trust::classify(official.as_deref(), cfg.dir(), repo)?;
                    out(&Value::obj().with("type", Value::str("trust_check")).with("repo", Value::str(&nexdra_host::trust::parse_repo(repo)?)).with("trust", Value::str(t.word())));
                    return Ok(());
                }
                other => return Err(format!("unknown trust command '{}': use list, add, remove or check", other)),
            }
            out(&nexdra_host::trust::list_value(official.as_deref(), cfg.dir()));
            Ok(())
        }
        "compression" => {
            // The person's own switch for NACL and its totals (see host/src/compression_cfg.rs). Local, no model.
            let cfg = UserConfig::locate(args.get("config"))?;
            match sub {
                "show" | "stats" | "" => {}
                "on" => nexdra_host::compression_cfg::set(cfg.dir(), true)?,
                "off" => nexdra_host::compression_cfg::set(cfg.dir(), false)?,
                other => return Err(format!("unknown compression command '{}': use show, stats, on or off", other)),
            }
            out(&nexdra_host::compression_cfg::value(cfg.dir(), &state));
            Ok(())
        }
        "behavior" => {
            // The person's own command for behavioral rules (see capabilities/builtin_tools/src/behavior.rs): list, add, edit, enable, disable, delete, undo.
            use nexdra_builtin_tools::behavior::{prompt_section, Store};
            let cfg = UserConfig::locate(args.get("config"))?;
            let project = nexdra_host::persist::project_id(&state, std::path::Path::new(args.get("workspace").unwrap_or(".")));
            let mut store = Store::load(cfg.dir());
            let id = || args.get("id").ok_or("--id is required");
            let changed = match sub {
                "list" | "" => None,
                "add" => {
                    let scope = args.get("scope").unwrap_or("global");
                    let r = store.add(
                        args.get("text").ok_or("--text is required")?,
                        nexdra_builtin_tools::behavior::Meta {
                            scope,
                            project_id: args.get("project").unwrap_or(&project),
                            task_type: args.get("task-type").unwrap_or(""),
                            topic: args.get("topic").unwrap_or(""),
                            priority: args.get("priority").and_then(|p| p.parse().ok()).unwrap_or(0),
                            source: "command",
                        },
                    )?;
                    Some(format!("added {}", r.id))
                }
                "edit" => {
                    let r = store.edit(id()?, args.get("text"), args.get("priority").and_then(|p| p.parse().ok()), args.get("topic"))?;
                    Some(format!("changed {}", r.id))
                }
                "enable" | "disable" => {
                    let r = store.set_enabled(id()?, sub == "enable")?;
                    Some(format!("{}d {}", sub, r.id))
                }
                "delete" => Some(format!("deleted {}", store.delete(id()?)?.id)),
                "undo" => Some(store.undo()?),
                "show" => {
                    out(&Value::obj().with("type", Value::str("behavior_prompt")).with("text", Value::str(&prompt_section(&store, &project, &[]))));
                    return Ok(());
                }
                other => return Err(format!("unknown behavior command '{}': use list, add, edit, enable, disable, delete, undo or show", other)),
            };
            if changed.is_some() {
                store.save(cfg.dir())?;
            }
            let ap = store.applicable(&project);
            out(&Value::obj()
                .with("type", Value::str("behavior"))
                .with("changed", changed.map(|c| Value::str(&c)).unwrap_or(Value::Null))
                .with("behavior_rules", Value::Arr(store.rules.iter().map(|r| r.to_value().with("applies_here", Value::Bool(ap.iter().any(|a| a.id == r.id)))).collect()))
                .with("conflicts", Value::Arr(store.conflicts(&project).into_iter().map(|(t, w, l)| Value::obj().with("topic", Value::str(&t)).with("wins", Value::str(&w)).with("overridden", Value::Arr(l.iter().map(|x| Value::str(x)).collect()))).collect()))
                .with("note", Value::str("Behavioral rules guide how the agent works; they never grant permissions. Where two conflict the more specific one (project, then task, then global) wins. `nexdra behavior undo` reverts the last change.")));
            Ok(())
        }
        "workspace" => {
            // The Workspace Manager (see host/src/workspace_mgr.rs): identity, registry and file provenance of the folder an agent works in.
            use nexdra_host::workspace_mgr as wm;
            let mut protected = vec![state.clone()];
            if let Ok(c) = UserConfig::locate(args.get("config")) {
                protected.push(c.dir().to_path_buf());
            }
            // The installation is not refused as a workspace (Nexdra can be developed with Nexdra): its system files are guarded instead.
            let root = PathBuf::from(args.get("workspace").unwrap_or("."));
            let v = match sub {
                "status" | "" => {
                    let repo = args.get("repo-root").map(PathBuf::from).or_else(find_repo_root);
                    let sys = repo.as_deref().and_then(|r| nexdra_host::system_files::SystemFiles::load(r, &root));
                    wm::status(&state, &root, &protected)?.with(
                        "system_files",
                        match sys {
                            Some(s) if root.canonicalize().map(|w| s.root.starts_with(&w)).unwrap_or(false) => {
                                Value::str(if nexdra_host::system_files::edit_allowed(false, std::env::var("NEXDRA_ALLOW_SYSTEM_EDIT").ok().as_deref()) {
                                    "present, edits allowed by the person"
                                } else {
                                    "present, protected (read only)"
                                })
                            }
                            _ => Value::str("none in this workspace"),
                        },
                    )
                }
                "files" => wm::files(&state, &root, &protected)?,
                "register" => wm::register(&state, &root, args.get("conversation"), &protected)?.with("type", Value::str("workspace_registered")),
                "clean" => wm::clean(&state, &root, &protected, args.flag("apply"), args.get("older-than-hours").and_then(|h| h.parse::<u64>().ok()).unwrap_or(1).saturating_mul(3600))?,
                "explain" => {
                    let target = args.get("path").ok_or("--path is required")?;
                    let repo = args.get("repo-root").map(PathBuf::from).or_else(find_repo_root);
                    let sys = repo.as_deref().and_then(|r| nexdra_host::system_files::SystemFiles::load(r, &root));
                    wm::classify(&state, &root, sys.as_ref(), Path::new(target), &protected)?
                }
                "list" => Value::obj().with("type", Value::str("workspaces")).with("workspaces", Value::Arr(wm::list(&state))),
                "for" => {
                    let c = args.get("conversation").ok_or("--conversation is required")?;
                    wm::for_conversation(&state, c).unwrap_or_else(|| Value::obj().with("workspace_id", Value::Null)).with("type", Value::str("workspace_for"))
                }
                other => return Err(format!("unknown workspace command '{}': use status, list, files, explain, clean, register or for", other)),
            };
            out(&v);
            Ok(())
        }
        "access" => {
            // The person's own command: which folders outside the workspace the isolated shell may see (see capabilities/builtin_tools/src/access.rs).
            use nexdra_builtin_tools::access;
            let file = state.join(access::FILE);
            let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from);
            let mut protected = vec![state.clone()];
            if let Ok(c) = UserConfig::locate(args.get("config")) {
                protected.push(c.dir);
            }
            let list = || Value::Arr(access::load(&file, access::now_secs()).iter().map(|g| g.to_value()).collect());
            match sub {
                "list" | "" => {}
                "grant" => {
                    let raw = args.get("path").ok_or("--path is required")?;
                    let path = access::check_path(raw, home.as_deref(), &protected)?;
                    let secs = if args.flag("forever") { None } else { Some(access::parse_duration(args.get("for").unwrap_or("24h"))?) };
                    let g = access::AccessGrant {
                        path,
                        write: args.flag("write"),
                        expires: secs.map(|s| access::now_secs() + s),
                        by: "person".into(),
                        reason: args.get("reason").unwrap_or("").chars().take(300).collect(),
                        created: access::now_secs(),
                    };
                    access::add(&file, g)?;
                }
                "revoke" => {
                    let removed = access::revoke(&file, args.get("path").ok_or("--path is required")?)?;
                    out(&Value::obj().with("type", Value::str("access")).with("revoked", Value::Bool(removed)).with("grants", list()));
                    return Ok(());
                }
                "clear" => {
                    let n = access::clear(&file)?;
                    out(&Value::obj().with("type", Value::str("access")).with("revoked", Value::Num(n as f64)).with("grants", list()));
                    return Ok(());
                }
                other => return Err(format!("unknown access command '{}': use list, grant, revoke or clear", other)),
            }
            out(&Value::obj()
                .with("type", Value::str("access"))
                .with("grants", list())
                .with("file", Value::str(&file.display().to_string()))
                .with("note", Value::str("These are the folders and files outside the workspace that the sandboxed shell may see. They matter only while the sandbox is on (NEXDRA_SANDBOX). Read-only unless the mode says write.")));
            Ok(())
        }
        "doctor" => {
            // Local and read-only: no model, no network, no key printed (see host/src/doctor.rs).
            out(&nexdra_host::doctor::to_value(&nexdra_host::doctor::run(&state, args.get("config"), std::time::SystemTime::now())));
            Ok(())
        }
        "operations" => {
            // The operation registry (CHC spec 7.1): every state-changing thing conversation can ask for, how it is authorized, and whether it is built.
            let ops: Vec<Value> = nexdra_kernel::operations::REGISTRY.iter().map(|o| o.to_value()).collect();
            out(&Value::obj()
                .with("type", Value::str("operations"))
                .with("registry_version", Value::str(&nexdra_kernel::operations::registry_version()))
                .with("operations", Value::Arr(ops))
                .with("note", Value::str("implemented=false entries are refused honestly; nothing here grants authority")));
            Ok(())
        }
        "capabilities" => {
            // Local, no model: what this machine can do, with the evidence for each answer (PCC), and the state of each security control (ESM).
            // Checks run now; nothing here is a stored claim. `--probe` is accepted for clarity: probing is what this command does.
            use nexdra_kernel::capability::{self, Level, Record, Status};
            let reg = capability::global();
            reg.register_probe("sandbox.shell", Box::new(nexdra_builtin_tools::sandbox::capability_record));
            let python = nexdra_host::pyfind::find_python(args.get("python"));
            let helper = args
                .get("repo-root")
                .map(PathBuf::from)
                .or_else(find_repo_root)
                .ok_or("cannot locate the Nexdra installation (set NEXDRA_HOME or --repo-root)")?
                .join("capabilities/dev_tools/pty_helper.py");
            reg.register_probe(
                "terminal.pty",
                Box::new(move || {
                    match nexdra_dev_tools::pty::detect(std::path::Path::new(&python), &helper) {
                        Ok((_, ev)) => Record::new("terminal.pty", Status::Partial, Level::Probed, &format!("{}; experimental: tested on Linux only", ev), 1, 3600),
                        Err(why) => Record::new("terminal.pty", Status::Unsupported, Level::Probed, &why, 1, 3600),
                    }
                    .unwrap_or_else(|e| Record::unknown("terminal.pty", &e))
                }),
            );
            reg.register_probe(
                "platform.android",
                Box::new(|| {
                    // Termux is detected from what it really sets: its PREFIX and its data folder. Nothing is assumed from the OS name alone.
                    let prefix = std::env::var("PREFIX").unwrap_or_default();
                    let termux = prefix.contains("com.termux") || std::path::Path::new("/data/data/com.termux").exists();
                    if termux {
                        Record::new(
                            "platform.android",
                            Status::Available,
                            Level::Observed,
                            &format!(
                                "Termux detected (PREFIX={}); /bin/sh and /tmp may not exist here, so Nexdra looks for the shell on PREFIX and PATH; Termux was NOT tested by the Nexdra developers",
                                prefix
                            ),
                            1,
                            0,
                        )
                    } else {
                        Record::new("platform.android", Status::Unsupported, Level::Observed, "not running in Termux", 1, 0)
                    }
                    .unwrap_or_else(|e| Record::unknown("platform.android", &e))
                }),
            );
            reg.register_probe(
                "process.group",
                Box::new(|| {
                    let ok = std::process::Command::new("sh")
                        .args(["-c", "kill -0 $$"])
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false);
                    if cfg!(unix) && ok {
                        Record::new("process.group", Status::Available, Level::Probed, "started `sh` and signalled it; command trees are stopped by process group", 1, 3600)
                    } else {
                        Record::new("process.group", Status::Unsupported, Level::Probed, "no POSIX process groups here; stopping a command may leave what it started running", 1, 3600)
                    }
                    .unwrap_or_else(|e| Record::unknown("process.group", &e))
                }),
            );
            let now = capability::now();
            let records: Vec<_> = reg.refresh_all();
            out(&Value::obj()
                .with("type", Value::str("capabilities"))
                .with("platform", Value::str(&format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)))
                .with("capabilities", Value::Arr(records.iter().map(|r| r.to_value(now)).collect()))
                .with("enforcement", nexdra_kernel::enforcement::global().to_value())
                .with("note", Value::str("a declaration is not evidence: AVAILABLE and PARTIAL are shown only with a check that ran here; an old answer reads as UNKNOWN")));
            Ok(())
        }
        "sandbox" => {
            // Local, no model: whether the optional Bubblewrap sandbox for the sh Shell tool is on and usable (see capabilities/builtin_tools/src/sandbox.rs).
            out(&nexdra_builtin_tools::sandbox::status_value());
            Ok(())
        }
        "storage" => {
            // Local, no model, no network. `show` reports what uses the state directory; the retention policy (`<state>/retention.json`)
            // removes nothing until `prune --apply` is run (see host/src/storage.rs for the five prunable areas and what is never pruned).
            let now = std::time::SystemTime::now();
            match sub {
                "show" | "" => out(&nexdra_host::storage::show_value(&state, now)),
                "set" => {
                    nexdra_host::storage::set(&state, args.get("key").ok_or("--key is required")?, args.get("value").ok_or("--value is required")?)?;
                    out(&nexdra_host::storage::show_value(&state, now));
                }
                "reset" => {
                    nexdra_host::storage::reset(&state)?;
                    out(&nexdra_host::storage::show_value(&state, now));
                }
                "prune" => out(&nexdra_host::storage::prune_value(&nexdra_host::storage::prune(&state, &nexdra_host::storage::load(&state), now, args.flag("apply")))),
                other => return Err(format!("unknown storage command '{}': use show, set, reset or prune", other)),
            }
            Ok(())
        }
        "limits" => {
            let cfg = UserConfig::locate(args.get("config"))?;
            let lim = match sub {
                "show" | "" => cfg.limits(),
                "set" => {
                    let k = args.get("key").ok_or("--key is required")?;
                    cfg.limits_set(k, args.get("value").ok_or("--value is required")?)?
                }
                "reset" => cfg.limits_reset()?,
                other => return Err(format!("unknown limits command '{}': use show, set or reset", other)),
            };
            let mut v = Value::obj()
                .with("type", Value::str("limits"))
                .with("settings", lim.to_value())
                .with("active", Value::Bool(lim.any()))
                .with("file", Value::str(&cfg.dir.join("limits.json").display().to_string()));
            if let Some(w) = &lim.warning {
                v = v.with("warning", Value::str(w));
            }
            out(&v);
            Ok(())
        }
        "provider" | "model" | "models" => manage(cmd.as_str(), sub, &args),
        "rules" => {
            let cfg = UserConfig::locate(args.get("config"))?;
            let g = |k: &str| args.get(k).map(String::from);
            let input = nexdra_host::rules_admin::RulesInput {
                id: g("id"),
                action: g("action"),
                category: g("category"),
                pattern: g("pattern"),
                priority: g("priority"),
                reason: g("reason"),
                limit: g("limit"),
            };
            out(&nexdra_host::rules_admin::rules_command(sub, &cfg.dir, &input)?);
            Ok(())
        }
        "acs" => {
            let cfg = UserConfig::locate(args.get("config"))?;
            let g = |k: &str| args.get(k).map(String::from);
            let input = nexdra_host::acs_admin::AcsInput {
                agent: g("agent"),
                to: g("to"),
                reason: g("reason"),
                id: g("id"),
                auto_delegation: g("auto-delegation"),
                temporary: g("temporary"),
                auto_categories: g("auto-categories"),
                auto_max_risk: g("auto-max-risk"),
                baseline: g("baseline"),
                default_duration: g("default-duration"),
                max_duration: g("max-duration"),
                max_active: g("max-active"),
                limit: g("limit"),
                task: g("task"),
            };
            out(&nexdra_host::acs_admin::acs_command(sub, &cfg.dir, &input)?);
            Ok(())
        }
        "adapters" => {
            let cfg = UserConfig::locate(args.get("config"))?;
            let g = |k: &str| args.get(k).map(String::from);
            let input = nexdra_host::adapters_admin::AdapterInput {
                id: g("id"),
                description: g("description"),
                resource_types: g("types"),
                auth: g("auth"),
                secrets: g("secrets"),
                hosts: g("hosts"),
                operations: g("operations"),
                timeout_ms: g("timeout-ms"),
                reason: g("reason"),
                origin: g("origin"),
                confirm: args.flag("confirm"),
            };
            out(&nexdra_host::adapters_admin::adapters_command(sub, &cfg.dir, &input)?);
            Ok(())
        }
        "complete" => {
            let cfg = UserConfig::locate(args.get("config"))?;
            out(&nexdra_host::complete::complete(args.get("kind").unwrap_or(""), &cfg.dir, args.get("extensions").map(std::path::Path::new))?);
            Ok(())
        }
        "deps" => {
            out(&nexdra_host::deps_admin::deps_command(sub, args.get("id"), args.flag("approve"))?);
            Ok(())
        }
        "hooks" => {
            let cfg = UserConfig::locate(args.get("config"))?;
            out(&nexdra_host::hooks_admin::hooks_command(sub, &cfg.dir, args.get("extensions").map(std::path::Path::new), args.get("id"), args.get("reason"))?);
            Ok(())
        }
        "features" => {
            let cfg = UserConfig::locate(args.get("config"))?;
            if matches!(sub, "registry-add" | "registry-remove" | "registry-list" | "registry-index" | "registry-keygen" | "search" | "get") {
                out(&nexdra_host::features_admin::registry_command(
                    sub,
                    &cfg.dir,
                    args.get("id"),
                    args.get("path"),
                    args.get("query"),
                    args.get("version"),
                    args.flag("enable"),
                    args.get("key"),
                    args.get("sign-key"),
                    args.flag("allow-unsigned"),
                )?);
            } else {
                out(&nexdra_host::features_admin::features_command(sub, &cfg.dir, args.get("id"), args.get("path"))?);
            }
            Ok(())
        }
        "run" => {
            apply_model_assist_flags(&args);
            let opts = run_options(&args, state.clone())?;
            let ui = StdioUi::start(Duration::from_secs(args.get("approval-timeout").and_then(|v| v.parse::<u64>().ok()).filter(|n| *n >= 1).unwrap_or(300)), Some(state.join("conversation")));
            let result = run_session(opts, ui)?;
            out(&result);
            Ok(())
        }
        "serve" => serve(&args, state),
        "terminal" => {
            // Its own state folder (own lock, audit and artifacts): sessions stay alive while chat requests run in the main one.
            let tstate = state.join("terminal");
            std::fs::create_dir_all(&tstate).map_err(|e| format!("terminal state folder: {}", e))?;
            let mut a2 = args;
            a2.kv.push(("prompt".to_string(), "terminal".to_string()));
            let mut opts = run_options(&a2, tstate)?;
            let chan = nexdra_host::terminal::TermChannel::new(Duration::from_secs(a2.get("approval-timeout").and_then(|v| v.parse::<u64>().ok()).filter(|n| *n >= 1).unwrap_or(300)));
            opts.terminal = Some(chan.clone());
            let result = run_session(opts, Arc::new(nexdra_host::terminal::TerminalUi(chan)))?;
            out(&result);
            Ok(())
        }
        other => Err(format!("unknown command '{}'", other)),
    }
}

fn main() -> ExitCode {
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            out(&Value::obj().with("type", Value::str("error")).with("message", Value::str(&e)));
            ExitCode::from(1)
        }
    }
}

fn read_key_line() -> Result<String, String> {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).map_err(|e| format!("reading the key from stdin: {}", e))?;
    let k = line.trim_end_matches(['\n', '\r']).to_string();
    if k.trim().is_empty() {
        return Err("no key was provided on stdin".into());
    }
    Ok(k)
}

/// Provider, model-listing and model-selection commands. Output is one JSON line; a key is never printed.
fn manage(cmd: &str, sub: &str, args: &Args) -> Result<(), String> {
    let cfg = UserConfig::locate(args.get("config"))?;
    let python = nexdra_host::pyfind::find_python(args.get("python"));
    let repo = || args.get("repo-root").map(PathBuf::from).or_else(find_repo_root).ok_or("cannot locate the Nexdra installation (set NEXDRA_HOME or --repo-root)".to_string());
    match (cmd, sub) {
        ("provider", "add") => {
            let name = args.get("name").ok_or("--name is required")?;
            let kind = args.get("kind").ok_or("--kind is required (gemini, openrouter, openai, anthropic, groq, ollama-cloud, cloudflare, custom)")?;
            // Workers AI puts the account id in the URL; build it from --account-id (validated) unless a URL is given.
            let cf_url = match (kind, args.get("account-id"), args.get("base-url")) {
                ("cloudflare", Some(id), None) => Some(nexdra_host::userconfig::cloudflare_url(id)?),
                _ => None,
            };
            let key = if args.flag("key-stdin") { Some(read_key_line()?) } else { None };
            let e = cfg.add_provider(name, kind, cf_url.as_deref().or(args.get("base-url")), args.get("key-env"), key.as_deref())?;
            out(&Value::obj()
                .with("type", Value::str("provider_added"))
                .with("name", Value::str(&e.name))
                .with("kind", Value::str(&e.kind))
                .with("base_url", Value::str(&e.base_url))
                .with("key", Value::str(&cfg.key_status(&e))));
            Ok(())
        }
        ("provider", "list") => {
            let sel = cfg.selection()?;
            let items: Vec<Value> = cfg
                .providers()?
                .iter()
                .map(|p| {
                    Value::obj()
                        .with("name", Value::str(&p.name))
                        .with("kind", Value::str(&p.kind))
                        .with("base_url", Value::str(&p.base_url))
                        .with("key", Value::str(&cfg.key_status(p)))
                        .with("selected", Value::Bool(sel.as_ref().is_some_and(|s| s.provider == p.name)))
                })
                .collect();
            out(&Value::obj().with("type", Value::str("providers")).with("providers", Value::Arr(items)));
            Ok(())
        }
        ("provider", "remove") => {
            let name = args.get("name").ok_or("--name is required")?;
            let removed = cfg.remove_provider(name)?;
            out(&Value::obj().with("type", Value::str("provider_removed")).with("name", Value::str(name)).with("removed", Value::Bool(removed)));
            Ok(())
        }
        ("models", "cards" | "card" | "compare" | "refresh" | "local" | "benchmark" | "status") => {
            let g = |k: &str| args.get(k).map(String::from);
            let list = |k: &str| args.get(k).map(|v| v.split(',').filter(|x| !x.is_empty()).map(Value::str).collect::<Vec<_>>());
            let mut p = Value::obj()
                .with("width", Value::Num(args.get("width").and_then(|w| w.parse::<f64>().ok()).unwrap_or(60.0)))
                .with("color", Value::Bool(args.flag("color")))
                .with("unicode", Value::Bool(args.flag("unicode")));
            for k in ["id", "provider", "view", "manifest", "selected"] {
                if let Some(v) = g(k) {
                    p = p.with(k, Value::str(&v));
                }
            }
            if let Some(v) = g("ollama-url") {
                p = p.with("ollama_url", Value::str(&v));
            }
            for (flag, key) in [("ids", "ids"), ("categories", "categories"), ("paths", "paths"), ("capability", "capabilities")] {
                if let Some(l) = list(flag) {
                    p = p.with(key, Value::Arr(l));
                }
            }
            for (flag, key) in [("min-context", "min_context"), ("max-price", "max_price"), ("max-cost", "max_cost_usd")] {
                if let Some(n) = args.get(flag).and_then(|v| v.parse::<f64>().ok()) {
                    p = p.with(key, Value::Num(n));
                }
            }
            for (flag, key) in [("force", "force"), ("authorize", "authorize"), ("plan-only", "plan_only")] {
                if args.flag(flag) {
                    p = p.with(key, Value::Bool(true));
                }
            }
            let (method, timeout) = match sub {
                "cards" => ("models.cards", 30),
                "card" => ("models.card", 30),
                "compare" => ("models.compare", 30),
                "refresh" => ("models.refresh", 180),
                "status" => ("models.status", 20),
                "local" => ("models.local", 60),
                _ => ("models.benchmark", 900),
            };
            let v = models::intel_call(&cfg, repo()?, &python, method, p, timeout)?;
            out(&v.with("type", Value::str("model_intel")));
            Ok(())
        }
        ("models", _) => {
            let provider = args.get("provider").ok_or("--provider is required")?;
            let v = models::list_models(&cfg, repo()?, &python, provider, !args.flag("cached"))?;
            out(&v.with("type", Value::str("models")));
            Ok(())
        }
        ("model", "select") => {
            let sel = cfg.select(args.get("provider").ok_or("--provider is required")?, args.get("model").ok_or("--model is required")?, !args.flag("no-tools"))?;
            out(&Value::obj()
                .with("type", Value::str("model_selected"))
                .with("provider", Value::str(&sel.provider))
                .with("model", Value::str(&sel.model))
                .with("declare_tools", Value::Bool(sel.declare_tools)));
            Ok(())
        }
        ("model", "show") => {
            let v = match cfg.selection()? {
                Some(s) => Value::obj().with("provider", Value::str(&s.provider)).with("model", Value::str(&s.model)).with("declare_tools", Value::Bool(s.declare_tools)),
                None => Value::obj().with("provider", Value::Null).with("model", Value::Null),
            };
            let env = std::env::var("NEXDRA_PROVIDER").ok().filter(|v| !v.is_empty());
            out(&v.with("type", Value::str("model")).with("env_override", env.map(|e| Value::str(&e)).unwrap_or(Value::Null)));
            Ok(())
        }
        _ => Err(format!("usage: nexdra-host provider add|list|remove | models --provider NAME | model select|show (got '{} {}')", cmd, sub)),
    }
}
