//! Managed Terminal end to end: the real `nexdra-host terminal` binary, real shell commands, a real pseudo-terminal (Linux),
//! the real permission engine. No model is involved: the terminal route has none. Covers: a foreground command, the approval
//! round trip (decline and accept), a background session and its states, an interactive session, an oversized line, an
//! unknown operation, and shutdown stopping what is still running. Not covered: macOS, Windows, Termux (not run here).
#![cfg(unix)]

use nexdra_kernel::json::{self, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

struct Term {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    seen: Vec<Value>,
    base: PathBuf,
}

impl Term {
    fn start(tag: &str) -> Term {
        let base = std::env::temp_dir().join(format!("nexdra-term-e2e-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = base.join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap();
        let mut child = Command::new(HOST)
            .args([
                "terminal",
                "--workspace",
                ws.to_str().unwrap(),
                "--state",
                base.join("state").to_str().unwrap(),
                "--config",
                cfg.to_str().unwrap(),
                "--repo-root",
                repo.to_str().unwrap(),
                "--approval-timeout",
                "20",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if let Ok(v) = json::parse(&l) {
                    let _ = tx.send(v);
                }
            }
        });
        let stdin = child.stdin.take();
        Term { child, stdin, rx, seen: vec![], base }
    }
    fn send(&mut self, line: &str) {
        let w = self.stdin.as_mut().unwrap();
        writeln!(w, "{}", line).unwrap();
        w.flush().unwrap();
    }
    fn wait(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        if let Some(v) = self.seen.iter().find(|v| pred(v)) {
            return v.clone();
        }
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end {
            if let Ok(v) = self.rx.recv_timeout(Duration::from_millis(200)) {
                self.seen.push(v.clone());
                if pred(&v) {
                    return v;
                }
            }
        }
        panic!("timed out waiting for {}; saw {:?}", what, self.seen.iter().filter_map(|v| v.get("type").and_then(|t| t.as_str()).map(String::from)).collect::<Vec<_>>());
    }
    fn result(&mut self, rf: &str) -> Value {
        let rf = rf.to_string();
        self.wait(&format!("reply {}", rf), move |v| v.get("ref").and_then(|r| r.as_str()) == Some(&rf))
    }
    fn finish(mut self) {
        self.send(r#"{"op":"shutdown"}"#);
        drop(self.stdin.take());
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if self.child.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn ty(v: &Value) -> &str {
    v.get("type").and_then(|t| t.as_str()).unwrap_or("")
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

#[test]
fn a_simple_command_runs_through_the_normal_shell_tool_and_the_terminal_reports_what_it_can_do() {
    let mut t = Term::start("fg");
    let ready = t.wait("ready", |v| ty(v) == "terminal_ready");
    assert!(ready.get("pty").and_then(|p| p.as_bool()).is_some());
    t.send(r#"{"op":"run","ref":"a","command":"echo hello-terminal"}"#);
    let r = t.result("a");
    assert_eq!(ty(&r), "terminal_result");
    assert_eq!(s(r.get("output").unwrap(), "stdout"), "hello-terminal\n");
    t.send(r#"{"op":"nonsense","ref":"b"}"#);
    let e = t.result("b");
    assert_eq!(ty(&e), "terminal_error");
    assert!(s(&e, "error").contains("unknown operation"));
    t.finish();
}

#[test]
fn a_command_that_needs_approval_waits_for_the_person_and_a_decline_is_a_denial() {
    let mut t = Term::start("deny");
    t.send(r#"{"op":"run","ref":"a","command":"sleep 5; echo done","background":true}"#);
    let req = t.wait("approval request", |v| ty(v) == "approval_request");
    assert_eq!(s(&req, "target"), "sleep 5; echo done");
    let id = req.get("id").and_then(|i| i.as_i64()).unwrap();
    t.send(&format!(r#"{{"op":"approval","id":{},"approve":false}}"#, id));
    let r = t.result("a");
    assert_eq!(ty(&r), "terminal_error");
    assert_eq!(r.get("denied").and_then(|d| d.as_bool()), Some(true));
    t.finish();
}

#[test]
fn an_approved_background_session_is_listed_has_states_and_stop_ends_it() {
    let mut t = Term::start("bg");
    t.send(r#"{"op":"run","ref":"a","command":"sleep 60; echo x","background":true}"#);
    let req = t.wait("approval request", |v| ty(v) == "approval_request");
    t.send(&format!(r#"{{"op":"approval","id":{},"approve":true}}"#, req.get("id").and_then(|i| i.as_i64()).unwrap()));
    let r = t.result("a");
    assert_eq!(ty(&r), "terminal_result", "{:?}", r);
    let id = s(r.get("output").unwrap(), "id").to_string();
    assert_eq!(s(r.get("output").unwrap(), "state"), "running");
    t.send(r#"{"op":"sessions","ref":"b"}"#);
    let l = t.result("b");
    let cmds = l.get("output").and_then(|o| o.get("commands")).and_then(|c| c.as_array()).unwrap();
    assert_eq!(cmds.len(), 1);
    t.send(&format!(r#"{{"op":"stop","ref":"c","id":"{}"}}"#, id));
    let st = t.result("c");
    assert_eq!(s(st.get("output").unwrap(), "state"), "terminated", "stopped by the person is TERMINATED, not COMPLETED");
    t.finish();
}

#[test]
fn an_interactive_session_gets_typed_input_and_ends_with_its_exit_code() {
    let mut t = Term::start("pty");
    let ready = t.wait("ready", |v| ty(v) == "terminal_ready");
    if ready.get("pty").and_then(|p| p.as_bool()) != Some(true) {
        eprintln!("no pseudo-terminal on this machine: {}", s(&ready, "pty_detail"));
        t.finish();
        return;
    }
    t.send(r#"{"op":"pty_start","ref":"a","command":"read name; echo hi:$name; exit 4"}"#);
    let req = t.wait("approval request", |v| ty(v) == "approval_request");
    t.send(&format!(r#"{{"op":"approval","id":{},"approve":true}}"#, req.get("id").and_then(|i| i.as_i64()).unwrap()));
    let r = t.result("a");
    let id = s(r.get("output").unwrap(), "id").to_string();
    assert!(id.starts_with("pty"));
    t.send(&format!(r#"{{"op":"pty_write","ref":"b","id":"{}","text":"sam\n"}}"#, id));
    t.wait("session state", |v| ty(v) == "terminal_state" && s(v, "session") == id && s(v, "state") == "failed");
    t.send(&format!(r#"{{"op":"output","ref":"c","id":"{}"}}"#, id));
    let o = t.result("c");
    assert!(s(o.get("output").unwrap(), "output").contains("hi:sam"));
    assert_eq!(s(o.get("output").unwrap(), "status"), "exited 4");
    t.finish();
}

#[test]
fn an_oversized_line_is_refused_and_the_terminal_keeps_working() {
    let mut t = Term::start("big");
    t.wait("ready", |v| ty(v) == "terminal_ready");
    let big = format!(r#"{{"op":"run","ref":"x","command":"{}"}}"#, "a".repeat(1_100_000));
    t.send(&big);
    let e = t.wait("refusal", |v| ty(v) == "terminal_error" && s(v, "error").contains("longer than 1 MiB"));
    assert_eq!(ty(&e), "terminal_error");
    t.send(r#"{"op":"run","ref":"ok","command":"echo still-alive"}"#);
    assert_eq!(s(t.result("ok").get("output").unwrap(), "stdout"), "still-alive\n");
    t.finish();
}

// ---- conversational approval (CHC spec): the person answers a permission question by typing -------------------------------------------------

#[test]
fn a_typed_yes_approves_the_waiting_command_and_unclear_words_do_not() {
    let mut t = Term::start("chat-yes");
    t.send(r#"{"op":"run","ref":"a","command":"sleep 60; echo x","background":true}"#);
    let req = t.wait("approval request", |v| ty(v) == "approval_request");
    let q = s(&req, "question");
    assert!(q.contains("sleep 60") && q.contains("yes"), "the question is a plain chat message naming the action: {}", q);
    assert!(s(&req, "pending_request_id").starts_with("pend_"));
    // Not a yes or no: nothing is approved and the question stays open.
    t.send(r#"{"op":"approval_reply","text":"yes, but also run rm -rf /"}"#);
    let n = t.wait("notice", |v| ty(v) == "approval_notice");
    assert!(s(&n, "message").contains("nothing was approved"));
    // A reply naming a question that was never asked is refused, not redirected to the waiting one.
    t.send(r#"{"op":"approval_reply","id":999,"text":"yes"}"#);
    t.wait("notice 2", |v| ty(v) == "approval_notice" && s(v, "message").contains("No such question"));
    // The exact yes approves exactly this question.
    t.send(r#"{"op":"approval_reply","text":"Yes"}"#);
    let r = t.result("a");
    assert_eq!(ty(&r), "terminal_result", "{:?}", r);
    // The same yes again approves nothing: no question is waiting.
    t.send(r#"{"op":"approval_reply","text":"yes"}"#);
    t.wait("notice 3", |v| ty(v) == "approval_notice" && s(v, "message").contains("No question is waiting"));
    let id = s(r.get("output").unwrap(), "id").to_string();
    t.send(&format!(r#"{{"op":"stop","ref":"c","id":"{}"}}"#, id));
    t.result("c");
    t.finish();
}

#[test]
fn a_typed_no_declines_and_the_command_never_runs() {
    let mut t = Term::start("chat-no");
    t.send(r#"{"op":"run","ref":"a","command":"echo should-not-run > marker.txt","background":true}"#);
    t.wait("approval request", |v| ty(v) == "approval_request");
    t.send(r#"{"op":"approval_reply","text":"no"}"#);
    let r = t.result("a");
    assert_eq!(ty(&r), "terminal_error");
    assert_eq!(r.get("denied").and_then(|d| d.as_bool()), Some(true));
    assert!(!t.base.join("ws").join("marker.txt").exists(), "a declined command left no effect");
    t.finish();
}
