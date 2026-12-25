//! `nexdra-host serve` (protocol V2): several requests on one connection, each with its own id, queue position,
//! approvals and cancellation, against the real binary and a SCRIPTED model (deterministic, not a real LLM).

use nexdra_kernel::json::{self, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

struct Serve {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    seen: Vec<Value>,
    ws: PathBuf,
    base: PathBuf,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

impl Serve {
    fn start(tag: &str, script: &str, extra: &[&str]) -> Serve {
        Serve::start_at(tag, script, extra, true)
    }
    fn start_at(tag: &str, script: &str, extra: &[&str], fresh: bool) -> Serve {
        let base = std::env::temp_dir().join(format!("nexdra-serve-{}-{}", tag, std::process::id()));
        if fresh {
            let _ = std::fs::remove_dir_all(&base);
        }
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let ws = std::fs::canonicalize(&ws).unwrap();
        std::fs::write(base.join("script.json"), script).unwrap();
        std::fs::write(base.join("providers.json"), format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, base.join("script.json").display())).unwrap();
        let mut c = Command::new(HOST);
        c.arg("serve")
            .args(["--state", ws.join(".nexdra").to_str().unwrap()])
            .args(extra)
            .env("NEXDRA_HOME", repo())
            .env("NEXDRA_CONFIG_DIR", base.join("cfg"))
            .env("NEXDRA_AUTO_TITLE", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = c.spawn().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if let Ok(v) = json::parse(&l) {
                    let _ = tx.send(v);
                }
            }
        });
        let stdin = child.stdin.take().unwrap();
        Serve { child, stdin, rx, seen: vec![], ws, base }
    }
    fn args(&self, prompt: &str) -> String {
        let providers = self.base.join("providers.json");
        let a = [
            "--prompt",
            prompt,
            "--workspace",
            self.ws.to_str().unwrap(),
            "--providers",
            providers.to_str().unwrap(),
            "--allow",
            "READ,EXECUTE",
            "--register",
            "scripted/m",
            "--allow-test-providers",
            "--mode",
            "ask",
            "--permission-mode",
            "traditional",
            "--no-plan",
            "--all-tools",
        ];
        json::to_string(&Value::Arr(a.iter().map(|x| Value::str(x)).collect()))
    }
    fn send(&mut self, line: &str) {
        writeln!(self.stdin, "{}", line).unwrap();
        self.stdin.flush().unwrap();
    }
    fn request(&mut self, id: &str, prompt: &str) {
        let a = self.args(prompt);
        self.send(&format!(r#"{{"v":2,"type":"request","id":"{}","args":{}}}"#, id, a));
    }
    /// Reads until a line of type `t` for request `id` (when given).
    fn until(&mut self, t: &str, id: Option<&str>) -> Value {
        loop {
            let v = self
                .rx
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("timeout waiting for {t} {id:?}; saw {:?}", self.seen.iter().map(|x| (s(x, "type"), s(x, "request_id"))).collect::<Vec<_>>()));
            self.seen.push(v.clone());
            if s(&v, "type") == t && id.is_none_or(|i| s(&v, "request_id") == i) {
                return v;
            }
        }
    }
    fn finish(mut self) -> Vec<Value> {
        drop(self.stdin);
        let _ = self.child.wait();
        while let Ok(v) = self.rx.recv_timeout(Duration::from_millis(500)) {
            self.seen.push(v);
        }
        self.seen
    }
}

const TEXT: &str = r#"[{"text":"ok","finish_reason":"stop"}]"#;
const SHELL: &str = r#"[
  {"tool_calls":[{"id":"t1","name":"shell","arguments":{"command":"python3 -c \"open('made.txt','w').write('x')\""}}],"finish_reason":"tool_calls"},
  {"text":"finished","finish_reason":"stop"}
]"#;

#[test]
fn two_requests_on_one_connection_queue_and_finish_each_under_its_own_id() {
    let mut h = Serve::start("two", TEXT, &[]);
    h.request("ureq_0001", "first");
    h.request("ureq_0002", "second");
    assert_eq!(s(&h.until("accepted", Some("ureq_0001")), "type"), "accepted");
    h.until("accepted", Some("ureq_0002"));
    h.until("request_done", Some("ureq_0001"));
    h.until("request_done", Some("ureq_0002"));
    let seen = h.finish();
    for id in ["ureq_0001", "ureq_0002"] {
        assert_eq!(seen.iter().filter(|v| s(v, "type") == "result" && s(v, "request_id") == id).count(), 1, "{id} has exactly one result");
    }
    assert!(seen.iter().all(|v| v.get("request_id").is_some() || s(v, "type") == "error"), "every line is tagged with its request");
    let done1 = seen.iter().position(|v| s(v, "type") == "request_done" && s(v, "request_id") == "ureq_0001").unwrap();
    let start2 = seen.iter().position(|v| s(v, "type") == "event" && s(v, "request_id") == "ureq_0002").unwrap();
    assert!(done1 < start2, "the second request waited in the queue until the first finished (one running session per state directory)");
}

#[test]
fn a_queued_request_is_cancelled_by_id_and_never_runs() {
    let mut h = Serve::start("cancelq", SHELL, &[]);
    h.request("ureq_0001", "needs approval");
    h.request("ureq_0002", "queued behind it");
    let ask = h.until("approval_request", Some("ureq_0001")); // the first is running and waiting for the user
    h.send(r#"{"v":2,"type":"cancel","target_id":"ureq_0002"}"#);
    let ack = h.until("cancel_ack", Some("ureq_0002"));
    assert_eq!(s(&ack, "status"), "cancelled_queued");
    let res = h.until("result", Some("ureq_0002"));
    assert_eq!(s(&res, "outcome"), "cancelled");
    // the first one is unaffected: approve it and it finishes
    let aid = ask.get("id").and_then(|x| x.as_i64()).unwrap();
    h.send(&format!(r#"{{"v":2,"type":"approval_response","request_id":"ureq_0001","id":{},"approve":true}}"#, aid));
    let r1 = h.until("result", Some("ureq_0001"));
    assert_eq!(s(&r1, "outcome"), "completed");
    let seen = h.finish();
    assert!(!seen.iter().any(|v| s(v, "request_id") == "ureq_0002" && s(v, "type") == "event"), "the cancelled request never started");
}

#[test]
fn approvals_are_bound_to_their_request_and_stale_answers_are_dropped() {
    let mut h = Serve::start("approve", SHELL, &["--approval-timeout", "3"]);
    h.request("ureq_0001", "needs approval");
    let ask = h.until("approval_request", Some("ureq_0001"));
    let aid = ask.get("id").and_then(|x| x.as_i64()).unwrap();
    // an approval naming another request is dropped as stale and approves nothing
    h.send(&format!(r#"{{"v":2,"type":"approval_response","request_id":"ureq_0099","id":{},"approve":true}}"#, aid));
    let st = h.until("stale", Some("ureq_0099"));
    assert!(s(&st, "note").contains("dropped"));
    // so does an answer carrying a different approval id
    h.send(r#"{"v":2,"type":"approval_response","request_id":"ureq_0001","id":999,"approve":true}"#);
    h.until("approval_expired", Some("ureq_0001"));
    h.until("request_done", Some("ureq_0001"));
    let ws = h.ws.clone();
    h.finish();
    assert!(!ws.join("made.txt").exists(), "nothing ran without a matching approval");
}

#[test]
fn a_running_request_is_cancelled_by_id() {
    let mut h = Serve::start("cancelrun", SHELL, &[]);
    h.request("ureq_0001", "needs approval");
    h.until("approval_request", Some("ureq_0001"));
    h.send(r#"{"v":2,"type":"cancel","target_id":"ureq_0001"}"#);
    assert_eq!(s(&h.until("cancel_ack", Some("ureq_0001")), "status"), "cancelling");
    h.until("request_done", Some("ureq_0001"));
    h.send(r#"{"v":2,"type":"cancel","target_id":"ureq_0001"}"#);
    assert_eq!(s(&h.until("cancel_ack", Some("ureq_0001")), "status"), "stale", "cancelling a finished request does nothing");
    let ws = h.ws.clone();
    h.finish();
    assert!(!ws.join("made.txt").exists());
}

#[test]
fn bad_input_is_answered_not_crashed_on_duplicates_and_overload_are_rejected() {
    let mut h = Serve::start("bad", SHELL, &["--window", "2"]);
    h.send("this is not json");
    assert_eq!(s(&h.until("error", None), "type"), "error");
    h.send(r#"{"v":1,"type":"shutdown"}"#);
    h.until("error", None);
    h.send(r#"{"v":2,"type":"request","id":"ureq_0001","args":["--prompt"]}"#);
    assert_eq!(s(&h.until("rejected", Some("ureq_0001")), "reason"), "invalid");
    h.request("ureq_0002", "a");
    h.until("accepted", Some("ureq_0002"));
    h.request("ureq_0002", "a again");
    assert_eq!(s(&h.until("rejected", Some("ureq_0002")), "reason"), "duplicate");
    h.request("ureq_0003", "b");
    h.until("accepted", Some("ureq_0003"));
    h.request("ureq_0004", "c");
    assert_eq!(s(&h.until("rejected", Some("ureq_0004")), "reason"), "busy", "backpressure: the window of 2 is full");
    h.send(r#"{"v":2,"type":"shutdown"}"#);
    h.finish();
}

#[test]
fn acceptance_is_durable_a_killed_host_recovers_and_a_running_request_is_never_rerun() {
    let mut h = Serve::start("crash", SHELL, &[]);
    h.request("ureq_aaa1", "needs approval");
    h.request("ureq_aaa2", "queued");
    h.until("approval_request", Some("ureq_aaa1")); // aaa1 is running, aaa2 accepted and waiting
    let journal = h.ws.join(".nexdra").join("requests.journal");
    assert!(journal.exists(), "the acknowledgement was given only after the record was written");
    h.child.kill().unwrap(); // the host dies with one request running and one queued
    let _ = h.child.wait();
    let (base, ws) = (h.base.clone(), h.ws.clone());
    drop(h);
    let tag = base.file_name().unwrap().to_string_lossy().replace("nexdra-serve-", "").replace(&format!("-{}", std::process::id()), "");
    let mut h2 = Serve::start_at(&tag, SHELL, &[], false);
    let r1 = h2.until("recovered", Some("ureq_aaa1"));
    assert_eq!((s(&r1, "state"), s(&r1, "action")), ("reconciliation".into(), "needs_reconciliation".into()), "a request that was running is not run again");
    let r2 = h2.until("recovered", Some("ureq_aaa2"));
    assert_eq!(s(&r2, "action"), "not_started_cancelled");
    // the same ids cannot be accepted again (a retry after a lost acknowledgement finds them)
    h2.request("ureq_aaa1", "again");
    assert_eq!(s(&h2.until("rejected", Some("ureq_aaa1")), "reason"), "duplicate");
    h2.send(r#"{"v":2,"type":"shutdown"}"#);
    h2.finish();
    assert!(!ws.join("made.txt").exists(), "nothing was executed after the crash");
}

const ASK: &str = r#"[
  {"tool_calls":[{"id":"q1","name":"ask_user","arguments":{"question":"Which database?","options":["sqlite","postgres"]}}],"finish_reason":"tool_calls"},
  {"tool_calls":[{"id":"n1","name":"push_notification","arguments":{"title":"Asked","body":"waiting"}}],"finish_reason":"tool_calls"},
  {"text":"done","finish_reason":"stop"}
]"#;

#[test]
fn a_question_is_routed_to_its_request_and_a_notification_carries_the_request_id() {
    let mut h = Serve::start("ask", ASK, &["--approval-timeout", "5"]);
    h.request("ureq_0001", "pick a database");
    let q = h.until("question_request", Some("ureq_0001"));
    assert_eq!(s(&q, "question"), "Which database?");
    let qid = q.get("id").and_then(|x| x.as_i64()).unwrap();
    // An answer naming another request is dropped as stale; one with another question id is ignored.
    h.send(&format!(r#"{{"v":2,"type":"question_response","request_id":"ureq_0099","id":{},"answers":["mysql"]}}"#, qid));
    h.until("stale", Some("ureq_0099"));
    h.send(&format!(r#"{{"v":2,"type":"question_response","request_id":"ureq_0001","id":{},"answers":["mysql"]}}"#, qid + 7));
    h.send(&format!(r#"{{"v":2,"type":"question_response","request_id":"ureq_0001","id":{},"answers":["postgres"]}}"#, qid));
    let n = h.until("notification", Some("ureq_0001"));
    assert_eq!(s(&n, "title"), "Asked");
    h.until("request_done", Some("ureq_0001"));
    let all = h.finish().iter().map(json::to_string).collect::<Vec<_>>().join("\n");
    assert!(all.contains("postgres") && !all.contains("mysql"), "only the matching answer reaches the model");
}

/// The incident: a deletion waits for approval and the person asks for another language. The message is answered, the
/// request stays waiting and unchanged, nothing runs, and it can still be approved afterwards.
#[test]
fn a_language_request_during_an_approval_is_answered_and_the_approval_stays_open() {
    // The scripted provider answers calls in order: agent, question wording, answer reader, message reader, answer reader, agent.
    let script = r#"[
      {"tool_calls":[{"id":"t1","name":"shell","arguments":{"command":"python3 -c \"open('made.txt','w').write('x')\""}}],"finish_reason":"tool_calls"},
      {"text":"{\"question\":\"Run this command?\"}","finish_reason":"stop"},
      {"text":"UNCLEAR","finish_reason":"stop"},
      {"text":"{\"intent\":\"chat\",\"reply\":\"حسنًا، الطلب ما زال ينتظر موافقتك.\",\"approval_id\":null}","finish_reason":"stop"},
      {"text":"YES","finish_reason":"stop"},
      {"text":"finished","finish_reason":"stop"}
    ]"#;
    let mut h = Serve::start("speak", script, &["--approval-timeout", "60"]);
    h.request("ureq_0001", "tidy up");
    let ask = h.until("approval_request", Some("ureq_0001"));
    assert!(s(&ask, "question").starts_with("Run this command?"), "{}", s(&ask, "question"));
    h.send(r#"{"v":2,"type":"approval_reply","request_id":"ureq_0001","text":"Speak Arabic."}"#);
    let said = h.until("approval_notice", Some("ureq_0001"));
    assert_eq!(s(&said, "kind"), "reply");
    assert!(s(&said, "message").contains("حسنًا"));
    assert!(!h.ws.join("made.txt").exists(), "a conversation never approves");
    h.send(r#"{"v":2,"type":"approval_reply","request_id":"ureq_0001","text":"yes"}"#);
    h.until("request_done", Some("ureq_0001"));
    let ws = h.ws.clone();
    h.finish();
    assert!(ws.join("made.txt").exists(), "the same request was still approvable");
}

/// A restriction is never lifted by a session delegation: the person is asked, whatever was delegated.
#[test]
fn delegated_writes_do_not_answer_for_lifting_a_restriction() {
    let script = r#"[
      {"tool_calls":[{"id":"t1","name":"prepare_action","arguments":{"operation":"policy.lift","params":{"restriction":"chat-1","path":"/tmp/x"},"reason":"unlock"}}],"finish_reason":"tool_calls"},
      {"text":"{}","finish_reason":"stop"},
      {"text":"finished","finish_reason":"stop"}
    ]"#;
    let mut h = Serve::start("lift-delegated", script, &["--approval-timeout", "60"]);
    let mut args = h.args("unlock it");
    args.insert_str(args.len() - 1, r#","--delegate","READ,WRITE""#);
    h.send(&format!(r#"{{"v":2,"type":"request","id":"ureq_0001","args":{}}}"#, args));
    let ask = h.until("approval_request", Some("ureq_0001"));
    assert!(s(&ask, "reason").starts_with("[asks every time] "), "{}", s(&ask, "reason"));
    h.send(r#"{"v":2,"type":"approval_response","request_id":"ureq_0001","id":1,"approve":false}"#);
    h.until("request_done", Some("ureq_0001"));
    h.finish();
}
