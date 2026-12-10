//! End-to-end tests of the real binaries: nexdra-host (Rust) -> intelligence module (Python) ->
//! SCRIPTED model (deterministic script, NOT a real LLM) -> tools -> real files.

use nexdra_kernel::json::{self, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");
const RECOVER: &str = env!("CARGO_BIN_EXE_nexdra-recover");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

struct Fix {
    base: PathBuf,
    ws: PathBuf,
    state: PathBuf,
    providers: PathBuf,
}

fn fix(tag: &str, script: &str) -> Fix {
    let base = std::env::temp_dir().join(format!("nexdra-host-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    let state = ws.join(".nexdra"); // deliberately INSIDE the workspace: tools must still not reach it
    std::fs::write(base.join("script.json"), script).unwrap();
    let providers = base.join("providers.json");
    std::fs::write(&providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, base.join("script.json").display())).unwrap();
    Fix { base, ws, state, providers }
}

struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    seen: Vec<Value>,
}

fn host(f: &Fix, args: &[&str], keep_stdin: bool) -> Proc {
    let mut c = Command::new(HOST);
    c.args(args)
        .args(["--state", f.state.to_str().unwrap()])
        .env("NEXDRA_HOME", repo())
        .env("NEXDRA_CONFIG_DIR", f.base.join("cfg"))
        .env("NEXDRA_AUTO_TITLE", "0")
        .env("NEXDRA_CORE_TOOLS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    c.stdin(if keep_stdin { Stdio::piped() } else { Stdio::null() });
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
    let stdin = child.stdin.take();
    Proc { child, stdin, rx, seen: vec![] }
}

fn run_args<'a>(f: &'a Fix, prompt: &'a str, allow: &'a str) -> Vec<&'a str> {
    vec![
        "run",
        "--prompt",
        prompt,
        "--workspace",
        f.ws.to_str().unwrap(),
        "--providers",
        f.providers.to_str().unwrap(),
        "--allow",
        allow,
        "--register",
        "scripted/m",
        "--allow-test-providers",
        "--session",
        "sess1",
        "--mode",
        "ask",
        // these tests are about the traditional system's approvals; ACS has its own end-to-end tests (acs_e2e.rs)
        "--permission-mode",
        "traditional",
        "--no-plan",
        "--all-tools",
    ] // these tests exercise approvals and persistence, not planning (discovery is covered in discovery_e2e.rs; plan and rules are covered in providers_e2e.rs)
}

fn typ(v: &Value) -> String {
    v.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string()
}

impl Proc {
    /// Reads lines until one of type `t`; everything read is kept in `seen`.
    fn until(&mut self, t: &str) -> Value {
        loop {
            let v = self.rx.recv_timeout(Duration::from_secs(60)).unwrap_or_else(|_| panic!("timeout waiting for '{}'; saw {} lines", t, self.seen.len()));
            self.seen.push(v.clone());
            if typ(&v) == t {
                return v;
            }
        }
    }
    /// Like `send`, but a closed pipe is fine (the host may already have finished).
    fn try_send(&mut self, line: &str) {
        if let Some(s) = self.stdin.as_mut() {
            let _ = writeln!(s, "{}", line);
            let _ = s.flush();
        }
    }

    fn send(&mut self, line: &str) {
        let s = self.stdin.as_mut().unwrap();
        writeln!(s, "{}", line).unwrap();
        s.flush().unwrap();
    }
    fn finish(mut self) -> (Vec<Value>, i32) {
        let status = self.child.wait().unwrap();
        while let Ok(v) = self.rx.recv_timeout(Duration::from_millis(500)) {
            self.seen.push(v);
        }
        (self.seen, status.code().unwrap_or(-1))
    }
}

fn cli(bin: &str, args: &[&str], env_clear: bool) -> (String, bool) {
    let mut c = Command::new(bin);
    c.args(args).env("NEXDRA_HOME", repo());
    if env_clear {
        c.env_clear();
    }
    let o = c.output().unwrap();
    (String::from_utf8_lossy(&o.stdout).to_string(), o.status.success())
}

const READ_WRITE_SCRIPT: &str = r#"[
  {"tool_calls":[{"id":"t1","name":"read","arguments":{"path":"data.txt"}}],"finish_reason":"tool_calls"},
  {"tool_calls":[{"id":"t2","name":"write","arguments":{"path":"answer.txt","operation":"create","content":"derived"}}],"finish_reason":"tool_calls"},
  {"text":"done: read data.txt, wrote answer.txt","finish_reason":"stop"}
]"#;

#[test]
fn a_session_runs_end_to_end_is_persisted_and_inspectable() {
    let f = fix("e2e", READ_WRITE_SCRIPT);
    std::fs::write(f.ws.join("data.txt"), "forty-two").unwrap();
    let p = host(&f, &run_args(&f, "read data.txt and write answer.txt", "READ,WRITE"), false);
    let (lines, code) = p.finish();
    assert_eq!(code, 0, "{:?}", lines.iter().map(typ).collect::<Vec<_>>());
    let result = lines.iter().find(|v| typ(v) == "result").expect("result line");
    assert_eq!(result.get("outcome").and_then(|o| o.as_str()), Some("completed"), "{}", json::to_string(result));
    assert_eq!(std::fs::read_to_string(f.ws.join("answer.txt")).unwrap(), "derived");
    // Progress was streamed as events, and every event is content-free metadata.
    let types: Vec<String> = lines.iter().filter(|v| typ(v) == "event").filter_map(|v| v.get("event_type").and_then(|t| t.as_str()).map(|s| s.to_string())).collect();
    for want in ["session.started", "agent.run.started", "session.finished"] {
        assert!(types.iter().any(|t| t == want), "missing {} in {:?}", want, types);
    }
    assert!(!lines.iter().any(|v| json::to_string(v).contains("forty-two") && typ(v) == "event"), "file content leaked into an event");

    let (s, ok) = cli(HOST, &["sessions", "--state", f.state.to_str().unwrap()], false);
    assert!(ok);
    let v = json::parse(s.trim()).unwrap();
    let sessions = v.get("sessions").unwrap().as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].get("state").and_then(|x| x.as_str()), Some("finished"));
    assert_eq!(sessions[0].get("outcome").and_then(|x| x.as_str()), Some("completed"));

    let (s, ok) = cli(HOST, &["inspect", "--session", "sess1", "--state", f.state.to_str().unwrap()], false);
    assert!(ok);
    let v = json::parse(s.trim()).unwrap();
    assert!(v.get("events").unwrap().as_array().unwrap().len() > 3);
    let snap = v.get("snapshot").unwrap();
    assert_eq!(snap.get("final_text").and_then(|t| t.as_str()), Some("done: read data.txt, wrote answer.txt"));
    assert!(snap.get("transcript").is_none(), "transcript only on request");
    let (s, _) = cli(HOST, &["inspect", "--session", "sess1", "--transcript", "--state", f.state.to_str().unwrap()], false);
    assert!(json::parse(s.trim()).unwrap().get("snapshot").unwrap().get("transcript").is_some());
    let (_, ok) = cli(HOST, &["inspect", "--session", "nope", "--state", f.state.to_str().unwrap()], false);
    assert!(!ok);
    // The state lock was released. Since 0.6.6 the file stays (it is never deleted to recover); what matters is
    // that nobody holds the OS lock on it any more.
    let lock = f.state.join("LOCK");
    if lock.exists() {
        let file = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
        assert!(file.try_lock().is_ok(), "the lock is still held after the host exited");
    }
}

const SHELL_SCRIPT: &str = r#"[
  {"tool_calls":[{"id":"t1","name":"shell","arguments":{"command":"python3 -c \"open('made.txt','w').write('x')\""}}],"finish_reason":"tool_calls"},
  {"text":"finished","finish_reason":"stop"}
]"#;

#[test]
fn risky_actions_wait_for_the_user_and_a_decline_means_nothing_runs() {
    let f = fix("approve", SHELL_SCRIPT);
    let mut p = host(&f, &run_args(&f, "make a file", "READ,EXECUTE"), true);
    let req = p.until("approval_request");
    assert_eq!(req.get("category").and_then(|c| c.as_str()), Some("EXECUTE"));
    assert_eq!(req.get("principal").and_then(|c| c.as_str()), Some("agent"));
    let id = req.get("id").and_then(|i| i.as_i64()).unwrap();
    p.send(&format!(r#"{{"type":"approval_response","id":{},"approve":false}}"#, id));
    let (lines, _) = p.finish();
    assert!(lines.iter().any(|v| typ(v) == "result"));
    assert!(!f.ws.join("made.txt").exists(), "a declined command must not run");

    // Same script, approved.
    let f2 = fix("approve2", SHELL_SCRIPT);
    let mut p = host(&f2, &run_args(&f2, "make a file", "READ,EXECUTE"), true);
    let req2 = p.until("approval_request");
    let id2 = req2.get("id").and_then(|i| i.as_i64()).unwrap();
    p.send(&format!(r#"{{"type":"approval_response","id":{},"approve":true}}"#, id2));
    let (_, code) = p.finish();
    assert_eq!(code, 0);
    assert!(f2.ws.join("made.txt").exists());
}

#[test]
fn an_answer_that_does_not_name_the_request_never_approves_it() {
    // No id, or the id of some other request: the approval is a one-time token bound to its own request.
    let f = fix("approve-bound", SHELL_SCRIPT);
    let mut args = run_args(&f, "make a file", "READ,EXECUTE");
    args.extend(["--approval-timeout", "2"]);
    let mut p = host(&f, &args, true);
    let req = p.until("approval_request");
    let id = req.get("id").and_then(|i| i.as_i64()).unwrap();
    p.send(r#"{"type":"approval_response","approve":true}"#);
    p.send(&format!(r#"{{"type":"approval_response","id":{},"approve":true}}"#, id + 7));
    let (lines, _) = p.finish();
    assert!(lines.iter().any(|v| typ(v) == "approval_expired"), "unbound answers are ignored and the request expires");
    assert!(!f.ws.join("made.txt").exists(), "nothing ran");
}

#[test]
fn a_request_that_is_not_answered_in_time_expires_and_cannot_be_approved_later() {
    let f = fix("approve-expire", SHELL_SCRIPT);
    let mut args = run_args(&f, "make a file", "READ,EXECUTE");
    args.extend(["--approval-timeout", "1"]);
    let mut p = host(&f, &args, true);
    let req = p.until("approval_request");
    let id = req.get("id").and_then(|i| i.as_i64()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2500));
    p.try_send(&format!(r#"{{"type":"approval_response","id":{},"approve":true}}"#, id));
    let (lines, _) = p.finish();
    assert!(lines.iter().any(|v| typ(v) == "approval_expired"));
    assert!(!f.ws.join("made.txt").exists(), "a late approval must not run the command");
}

#[test]
fn without_a_user_to_answer_approvals_are_declined() {
    let f = fix("noinput", SHELL_SCRIPT);
    let p = host(&f, &run_args(&f, "make a file", "READ,EXECUTE"), false); // stdin closed
    let (lines, _) = p.finish();
    assert!(lines.iter().any(|v| typ(v) == "approval_request"));
    assert!(lines.iter().any(|v| typ(v) == "result"));
    assert!(!f.ws.join("made.txt").exists());
}

#[test]
fn the_state_directory_is_unreachable_for_tools_even_inside_the_workspace() {
    let f = fix(
        "protect",
        r#"[
      {"tool_calls":[{"id":"t1","name":"read","arguments":{"path":".nexdra/event_log/000001.jsonl"}}],"finish_reason":"tool_calls"},
      {"tool_calls":[{"id":"t2","name":"write","arguments":{"path":".nexdra/planted.txt","operation":"create","content":"x"}}],"finish_reason":"tool_calls"},
      {"text":"tried","finish_reason":"stop"}]"#,
    );
    let p = host(&f, &run_args(&f, "poke around", "READ,WRITE"), false);
    let (lines, _) = p.finish();
    let denied =
        lines.iter().filter(|v| typ(v) == "event" && v.get("event_type").and_then(|t| t.as_str()) == Some("permission.decided") && json::to_string(v).contains("protected runtime storage")).count();
    assert!(denied >= 2, "expected two denials, got {}: {:?}", denied, lines.iter().filter(|v| json::to_string(v).contains("permission.decided")).map(json::to_string).collect::<Vec<_>>());
    assert!(!f.state.join("planted.txt").exists());
}

#[test]
fn a_second_host_on_the_same_state_is_refused_and_a_stale_lock_is_replaced() {
    let f = fix("lock", SHELL_SCRIPT);
    let mut p1 = host(&f, &run_args(&f, "make a file", "READ,EXECUTE"), true);
    p1.until("approval_request"); // p1 now holds the lock and waits
    let p2 = host(&f, &run_args(&f, "other", "READ"), false);
    let (lines, code) = p2.finish();
    assert_ne!(code, 0);
    assert!(lines.iter().any(|v| typ(v) == "error" && json::to_string(v).contains("in use")), "{:?}", lines.iter().map(json::to_string).collect::<Vec<_>>());
    // Kill p1 hard (no cleanup): the lock file stays behind, but its owner is gone.
    p1.child.kill().unwrap();
    let _ = p1.child.wait();
    assert!(f.state.join("LOCK").exists());

    // Recovery tools work without Python/Node and without the lock: the session shows as interrupted.
    let (s, ok) = cli(RECOVER, &["report", f.state.to_str().unwrap()], true);
    assert!(ok, "{}", s);
    let v = json::parse(s.trim()).unwrap();
    let interrupted = v.get("interrupted_sessions").unwrap().as_array().unwrap();
    assert_eq!(interrupted.len(), 1, "{}", s);
    assert_eq!(v.get("resume_supported").and_then(|b| b.as_bool()), Some(false));

    // A new run proceeds (stale lock replaced) and the old session stays visible as interrupted.
    std::fs::write(f.base.join("script.json"), READ_WRITE_SCRIPT).unwrap();
    std::fs::write(f.ws.join("data.txt"), "x").unwrap();
    let mut args = run_args(&f, "again", "READ,WRITE");
    let idx = args.iter().position(|a| *a == "sess1").unwrap();
    args[idx] = "sess2";
    let (lines, code) = host(&f, &args, false).finish();
    assert_eq!(code, 0, "{:?}", lines.iter().map(json::to_string).collect::<Vec<_>>());
    let (s, _) = cli(HOST, &["sessions", "--state", f.state.to_str().unwrap()], false);
    let states: Vec<String> =
        json::parse(s.trim()).unwrap().get("sessions").unwrap().as_array().unwrap().iter().filter_map(|x| x.get("state").and_then(|s| s.as_str()).map(|s| s.to_string())).collect();
    assert_eq!(states, vec!["interrupted", "finished"]);
}

#[test]
fn cancel_while_waiting_for_approval_declines_and_ends_the_session() {
    let f = fix("cancel", SHELL_SCRIPT);
    let mut p = host(&f, &run_args(&f, "make a file", "READ,EXECUTE"), true);
    p.until("approval_request");
    p.send(r#"{"type":"cancel"}"#);
    let (lines, code) = p.finish();
    assert_eq!(code, 0);
    assert!(lines.iter().any(|v| typ(v) == "result"));
    assert!(!f.ws.join("made.txt").exists());
}

#[test]
fn bad_input_gives_a_clear_error_line() {
    let f = fix("bad", "[]");
    let (lines, code) = host(&f, &["run", "--prompt", "x", "--allow", "ROOTISH"], false).finish();
    assert_ne!(code, 0);
    assert!(lines.iter().any(|v| typ(v) == "error"));
}

const DISCOVERY_SCRIPT: &str = r#"[
  {"tool_calls":[{"id":"d1","name":"discover_capabilities","arguments":{"action":"search","kind":"tool","limit":20}}],"finish_reason":"tool_calls"},
  {"tool_calls":[{"id":"d1b","name":"discover_capabilities","arguments":{"action":"search","kind":"tool","limit":20,"page":2}}],"finish_reason":"tool_calls"},
  {"tool_calls":[{"id":"d1c","name":"discover_capabilities","arguments":{"action":"search","kind":"tool","limit":20,"page":3}}],"finish_reason":"tool_calls"},
  {"tool_calls":[{"id":"d2","name":"discover_capabilities","arguments":{"action":"load","id":"read"}}],"finish_reason":"tool_calls"},
  {"tool_calls":[{"id":"t1","name":"read","arguments":{"path":"data.txt"}}],"finish_reason":"tool_calls"},
  {"tool_calls":[{"id":"t2","name":"shell","arguments":{"command":"echo not-loaded"}}],"finish_reason":"tool_calls"},
  {"text":"done","finish_reason":"stop"}
]"#;

/// The real host with every real tool registered and Harness-first discovery on (the default): every built-in tool
/// is discoverable with a valid skill, loading works through the real executor, and an unloaded tool does not run.
#[test]
fn the_real_host_offers_discovery_and_every_builtin_tool_has_a_valid_skill() {
    let f = fix("discovery", DISCOVERY_SCRIPT);
    std::fs::write(f.ws.join("data.txt"), "forty-two").unwrap();
    let args: Vec<&str> = run_args(&f, "read data.txt", "READ,EXECUTE").into_iter().filter(|a| *a != "--all-tools").collect();
    let (lines, code) = host(&f, &args, false).finish();
    assert_eq!(code, 0, "{:?}", lines.iter().map(typ).collect::<Vec<_>>());
    let (s, ok) = cli(HOST, &["inspect", "--session", "sess1", "--transcript", "--state", f.state.to_str().unwrap()], false);
    assert!(ok);
    let v = json::parse(s.trim()).unwrap();
    let transcript = json::to_string(v.get("snapshot").unwrap().get("transcript").unwrap());
    // 1. all seven built-in tools were found, each available (valid, compatible skill), none loaded by searching
    for tool in ["read", "write", "shell", "artifact", "todo_write", "task"] {
        assert!(transcript.contains(&format!("\\\"id\\\":\\\"{}\\\"", tool)), "{} not discoverable", tool);
    }
    assert!(!transcript.contains("invalid: "), "a built-in tool has an invalid skill: {}", &transcript[..transcript.len().min(800)]);
    assert!(!transcript.contains("incompatible: "), "unexpected incompatibility");
    // 2. loading delivered schema and skill together, and the loaded tool worked
    assert!(transcript.contains("# read (tool version 1.x)") && transcript.contains("input_schema"));
    assert!(transcript.contains("forty-two"));
    // 3. the shell tool was never loaded, so the call was refused and did not run
    assert!(transcript.contains("is not loaded"), "{}", &transcript[transcript.len().saturating_sub(600)..]);
    assert!(!transcript.contains("\\\"stdout\\\":\\\"not-loaded"));
}

#[test]
fn agents_exist_only_as_installed_cards_and_are_found_through_the_same_discovery() {
    let script = r#"[
      {"tool_calls":[{"id":"a1","name":"discover_capabilities","arguments":{"action":"search","kind":"agent","query":"review"}}],"finish_reason":"tool_calls"},
      {"text":"done","finish_reason":"stop"}
    ]"#;
    for with_card in [false, true] {
        let f = fix(if with_card { "cards-yes" } else { "cards-no" }, script);
        let agents = f.state.join("agents-dir");
        std::fs::create_dir_all(agents.join("reviewer")).unwrap();
        if with_card {
            std::fs::write(
                agents.join("reviewer/agent.json"),
                r#"{"id":"reviewer","name":"Reviewer","version":"1.0.0","summary":"Reviews diffs for defects.","strengths":["diffs"],"not_for":["writing code"]}"#,
            )
            .unwrap();
        }
        let mut args: Vec<&str> = run_args(&f, "look for an agent", "READ").into_iter().filter(|a| *a != "--all-tools").collect();
        let a = agents.to_str().unwrap().to_string();
        args.extend(["--agents", a.as_str()]);
        let (_lines, code) = host(&f, &args, false).finish();
        assert_eq!(code, 0);
        let (s, _) = cli(HOST, &["inspect", "--session", "sess1", "--transcript", "--state", f.state.to_str().unwrap()], false);
        let t = json::to_string(json::parse(s.trim()).unwrap().get("snapshot").unwrap().get("transcript").unwrap());
        assert_eq!(t.contains("reviewer"), with_card, "{}", &t[t.len().saturating_sub(500)..]);
    }
}

#[test]
fn the_real_host_delegates_to_an_installed_agent_card_under_discovery() {
    // parent: load `task`, delegate to the card; child (same scripted model, in order): load `read`, read, report; parent: answer
    let report = r#"{\"status\":\"done\",\"summary\":\"data.txt says hello\",\"evidence\":[\"read returned hello\"]}"#;
    let script = format!(
        r#"[
      {{"tool_calls":[{{"id":"p1","name":"discover_capabilities","arguments":{{"action":"load","id":"task"}}}}],"finish_reason":"tool_calls"}},
      {{"tool_calls":[{{"id":"p2","name":"task","arguments":{{"tasks":[{{"id":"rv","agent":"reviewer","objective":"read data.txt","instructions":"be brief","required_output":"summary","tools":["read"]}}]}}}}],"finish_reason":"tool_calls"}},
      {{"tool_calls":[{{"id":"c1","name":"discover_capabilities","arguments":{{"action":"load","id":"read"}}}}],"finish_reason":"tool_calls"}},
      {{"tool_calls":[{{"id":"c2","name":"read","arguments":{{"path":"data.txt"}}}}],"finish_reason":"tool_calls"}},
      {{"text":"{}","finish_reason":"stop"}},
      {{"text":"the reviewer says hello","finish_reason":"stop"}}
    ]"#,
        report
    );
    let f = fix("delegate", &script);
    std::fs::write(f.ws.join("data.txt"), "hello").unwrap();
    let agents = f.state.join("agents-dir");
    std::fs::create_dir_all(agents.join("reviewer")).unwrap();
    std::fs::write(
        agents.join("reviewer/agent.json"),
        r#"{"id":"reviewer","name":"Reviewer","version":"1.0.0","summary":"Reads and reports.","strengths":["reading"],"not_for":["writing"],"needs_tools":["read"],"may_speak_to_user":true}"#,
    )
    .unwrap();
    let mut args: Vec<&str> = run_args(&f, "have the reviewer read data.txt", "READ").into_iter().filter(|a| *a != "--all-tools").collect();
    let a = agents.to_str().unwrap().to_string();
    args.extend(["--agents", a.as_str()]);
    let (lines, code) = host(&f, &args, false).finish();
    assert_eq!(code, 0, "{}", lines.iter().rev().take(3).map(json::to_string).collect::<Vec<_>>().join("\n"));
    let ev = |t: &str| lines.iter().find(|l| l.get("event_type").and_then(|x| x.as_str()) == Some(t)).cloned();
    let started = ev("task.started").expect("a task started");
    assert_eq!(started.get("payload").unwrap().get("agent").and_then(|a| a.as_str()), Some("reviewer"));
    let said = ev("agent.message").expect("the card may speak, so its report is shown under its name");
    assert_eq!(said.get("payload").unwrap().get("speaker").and_then(|a| a.as_str()), Some("reviewer"));
    let fin = ev("task.finished").unwrap();
    assert_eq!(fin.get("payload").unwrap().get("state").and_then(|a| a.as_str()), Some("completed"));
}

fn feature_src(base: &std::path::Path) -> std::path::PathBuf {
    let d = base.join("feat-src");
    std::fs::create_dir_all(d.join("skills/hello-skill")).unwrap();
    std::fs::create_dir_all(d.join("workflows/ship-it")).unwrap();
    std::fs::create_dir_all(d.join("agents/greeter")).unwrap();
    std::fs::write(d.join("feature.json"), r#"{"id":"greeting","name":"Greeting","version":"1.0.0","summary":"Greets politely."}"#).unwrap();
    std::fs::write(d.join("skills/hello-skill/skill.json"), r#"{"name":"hello-skill","description":"How to greet people"}"#).unwrap();
    std::fs::write(d.join("skills/hello-skill/SKILL.md"), "GREET-GUIDANCE: say hello first.").unwrap();
    std::fs::write(d.join("workflows/ship-it/workflow.json"), r#"{"id":"ship-it","name":"Ship it","version":"1.0.0","summary":"Release steps","requires":["skill:hello-skill"],"steps":[{"title":"Greet","instruction":"Say hello","uses":"skill:hello-skill"}]}"#).unwrap();
    std::fs::write(d.join("agents/greeter/agent.json"), r#"{"id":"greeter","name":"Greeter","version":"1.0.0","summary":"Greets users politely.","strengths":["greeting"],"not_for":["code"]}"#)
        .unwrap();
    d
}

fn features_cmd(cfg: &std::path::Path, args: &[&str]) -> (String, bool) {
    let o = Command::new(HOST).arg("features").args(args).args(["--config", cfg.to_str().unwrap()]).env("NEXDRA_HOME", repo()).output().unwrap();
    (String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr), o.status.success())
}

#[test]
fn installed_and_enabled_features_are_discoverable_through_the_real_host_and_vanish_when_disabled() {
    let script = r#"[
      {"tool_calls":[{"id":"a1","name":"discover_capabilities","arguments":{"action":"search","kind":"skill","query":"greet"}}],"finish_reason":"tool_calls"},
      {"tool_calls":[{"id":"a2","name":"discover_capabilities","arguments":{"action":"load","kind":"skill","id":"hello-skill"}}],"finish_reason":"tool_calls"},
      {"tool_calls":[{"id":"a3","name":"discover_capabilities","arguments":{"action":"load","kind":"workflow","id":"ship-it"}}],"finish_reason":"tool_calls"},
      {"tool_calls":[{"id":"a4","name":"discover_capabilities","arguments":{"action":"search","kind":"agent","query":"greeting"}}],"finish_reason":"tool_calls"},
      {"tool_calls":[{"id":"a5","name":"discover_capabilities","arguments":{"action":"search","kind":"feature"}}],"finish_reason":"tool_calls"},
      {"text":"done","finish_reason":"stop"}
    ]"#;
    let transcript = |tag: &str, enable: bool| -> String {
        let f = fix(tag, script);
        let cfg = f.base.join("config");
        std::fs::create_dir_all(&cfg).unwrap();
        let src = feature_src(&f.base);
        let (out, ok) = features_cmd(&cfg, &["install", "--path", src.to_str().unwrap()]);
        assert!(ok, "{}", out);
        if enable {
            let (out, ok) = features_cmd(&cfg, &["enable", "--id", "greeting"]);
            assert!(ok, "{}", out);
        }
        let mut args: Vec<&str> = run_args(&f, "use the greeting feature", "READ").into_iter().filter(|a| *a != "--all-tools").collect();
        let c = cfg.to_str().unwrap().to_string();
        args.extend(["--config", c.as_str()]);
        let (_l, code) = host(&f, &args, false).finish();
        assert_eq!(code, 0);
        let (s, _) = cli(HOST, &["inspect", "--session", "sess1", "--transcript", "--state", f.state.to_str().unwrap()], false);
        json::to_string(json::parse(s.trim()).unwrap().get("snapshot").unwrap().get("transcript").unwrap())
    };
    let on = transcript("feat-on", true);
    assert!(on.contains("GREET-GUIDANCE"), "the feature's skill was loaded: {}", &on[on.len().saturating_sub(800)..]);
    assert!(on.contains("Say hello") && on.contains("ship-it"), "its workflow was loaded");
    assert!(on.contains("greeter"), "its agent card is discoverable");
    assert!(on.contains("feature-store") && on.contains("greeting"), "the feature itself is listed");
    let off = transcript("feat-off", false);
    assert!(!off.contains("GREET-GUIDANCE"), "a disabled feature contributes nothing");
    assert!(!off.contains("\"greeter\"") || off.contains("not loaded"), "and its agent is not offered");
    assert!(off.contains("disabled"), "but the feature is listed as installed-and-disabled with how it is enabled");
}

#[test]
fn feature_admin_commands_enforce_the_dependency_rules_and_write_an_audit_log() {
    let f = fix("feat-admin", "[]");
    let cfg = f.base.join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    let src = feature_src(&f.base);
    assert!(features_cmd(&cfg, &["validate", "--path", src.to_str().unwrap()]).1);
    assert!(features_cmd(&cfg, &["install", "--path", src.to_str().unwrap()]).1);
    let (out, ok) = features_cmd(&cfg, &["install", "--path", src.to_str().unwrap()]);
    assert!(!ok && out.contains("already installed"), "{}", out);
    assert!(features_cmd(&cfg, &["enable", "--id", "greeting"]).1);
    let (list, _) = features_cmd(&cfg, &["list"]);
    assert!(list.contains("\"enabled\":true") || list.contains("\"enabled\": true"), "{}", list);
    assert!(features_cmd(&cfg, &["remove", "--id", "greeting"]).1, "removing an enabled, undepended feature is allowed");
    let audit = std::fs::read_to_string(cfg.join("features/audit.log")).unwrap();
    assert!(audit.contains("\"action\":\"install\"") && audit.contains("refused: ") && audit.contains("\"action\":\"remove\""), "{}", audit);
    let (out, ok) = features_cmd(&cfg, &["frobnicate"]);
    assert!(!ok && out.contains("unknown features command"), "{}", out);
}

#[test]
fn hook_admin_commands_need_a_reason_check_the_id_and_are_audited() {
    let f = fix("hooks-admin", "[]");
    let cfg = f.base.join("config");
    let ext = f.base.join("ext");
    std::fs::create_dir_all(&cfg).unwrap();
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../capabilities/extensions/tests/fixtures/guard");
    std::fs::create_dir_all(ext.join("guard/skills")).unwrap();
    for n in ["extension.json", "main.py", "skills/veto.md"] {
        std::fs::copy(src.join(n), ext.join("guard").join(n)).unwrap();
    }
    let run = |args: &[&str]| -> (String, bool) {
        let o = Command::new(HOST).arg("hooks").args(args).args(["--config", cfg.to_str().unwrap(), "--extensions", ext.to_str().unwrap()]).env("NEXDRA_HOME", repo()).output().unwrap();
        (String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr), o.status.success())
    };
    let (out, ok) = run(&["list"]);
    assert!(ok && out.contains("guard:veto") && out.contains("run_order"), "{}", out);
    let (out, ok) = run(&["disable", "--id", "guard:veto"]);
    assert!(!ok && out.contains("--reason is required"), "{}", out);
    let (out, ok) = run(&["disable", "--id", "guard:nope", "--reason", "x"]);
    assert!(!ok && out.contains("no installed hook"), "{}", out);
    let (out, ok) = run(&["disable", "--id", "guard:veto", "--reason", "noisy in CI"]);
    assert!(ok, "{}", out);
    assert!(std::fs::read_to_string(cfg.join("hooks.json")).unwrap().contains("noisy in CI"));
    let (out, _) = run(&["list"]);
    assert!(out.contains("noisy in CI"), "list shows why it is disabled: {}", out);
    let (out, ok) = run(&["enable", "--id", "guard:veto"]);
    assert!(ok, "{}", out);
    let audit = std::fs::read_to_string(cfg.join("hooks-audit.log")).unwrap();
    assert!(audit.contains("\"action\":\"disable\"") && audit.contains("\"action\":\"enable\"") && audit.contains("noisy in CI"), "{}", audit);
    assert!(!run(&["enable", "--id", "guard:veto"]).1, "enabling something that is not disabled is reported");
}

#[test]
fn the_real_host_manages_registries_and_installs_verified_features_with_audit() {
    let f = fix("registry-cli", "[]");
    let cfg = f.base.join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    let reg = f.base.join("myreg");
    std::fs::create_dir_all(&reg).unwrap();
    std::fs::rename(feature_src(&f.base), reg.join("greeting-1.0.0")).unwrap();
    let r = reg.to_str().unwrap();
    assert!(features_cmd(&cfg, &["registry-index", "--path", r]).1);
    let (out, ok) = features_cmd(&cfg, &["registry-add", "--id", "main", "--path", r, "--allow-unsigned"]);
    assert!(ok, "{}", out);
    assert!(!features_cmd(&cfg, &["registry-add", "--id", "net", "--path", "https://example.com/r", "--allow-unsigned"]).1, "network registries are refused");
    let (out, _) = features_cmd(&cfg, &["search", "--query", "greeting"]);
    assert!(out.contains("greeting") && out.contains("main"), "{}", out);
    let (out, ok) = features_cmd(&cfg, &["get", "--id", "greeting", "--enable"]);
    assert!(ok && out.contains("sha256 verified"), "{}", out);
    let (out, _) = features_cmd(&cfg, &["list"]);
    assert!(out.contains("\"enabled\":true"), "{}", out);
    // tamper with the registry copy, then a second feature install of the same id is refused (already installed) and the
    // registry list still works
    let audit = std::fs::read_to_string(cfg.join("features/audit.log")).unwrap();
    assert!(audit.contains("get+enable") && audit.contains("registry-add"), "{}", audit);
    assert!(features_cmd(&cfg, &["registry-list"]).0.contains("1 packages"));
    assert!(features_cmd(&cfg, &["registry-remove", "--id", "main"]).1);
    assert!(features_cmd(&cfg, &["list"]).0.contains("greeting"), "removing a registry leaves installed features alone");
}

#[test]
fn the_builtin_session_close_hook_deletes_unpinned_artifacts_only_and_can_be_switched_off() {
    use nexdra_extensions::HookRegistry;
    use nexdra_host::builtin_hooks::{SessionCloseArtifacts, SESSION_CLOSE_ID};
    let base = std::env::temp_dir().join(format!("nexdra-builtin-hook-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let bus = std::sync::Arc::new(nexdra_kernel::event_bus::EventBus::new());
    let am = nexdra_kernel::artifacts::ArtifactManager::open(&base.join("artifacts"), bus, Default::default()).unwrap();
    let hooks = HookRegistry::new();
    hooks.add(std::sync::Arc::new(SessionCloseArtifacts { artifacts: am.clone() }));
    let cfg = base.join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    hooks.set_state_file(cfg.join("hooks.json"));
    let a = am.save("s1", "text/plain", b"scratch").unwrap();
    let keep = am.save("s1", "text/plain", b"keep me").unwrap();
    let other = am.save("s2", "text/plain", b"other session").unwrap();
    am.pin("s1", &keep.reference, true).unwrap();
    let out = hooks.run_session_close("s1");
    assert_eq!(out.len(), 1);
    assert!(out[0].1.contains("deleted 1"), "{:?}", out);
    assert!(am.info("s1", &a.reference).is_err(), "unpinned artifact is gone");
    assert!(am.info("s1", &keep.reference).is_ok(), "pinned artifact stays");
    assert!(am.info("s2", &other.reference).is_ok(), "other sessions are untouched");
    // the person switches it off (no extensions needed for a built-in id), with a reason, audited
    let r = nexdra_host::hooks_admin::hooks_command("disable", &cfg, None, Some(SESSION_CLOSE_ID), Some("keep outputs for debugging"));
    assert!(r.is_ok(), "{:?}", r);
    let out = hooks.run_session_close("s2");
    assert!(out[0].1.contains("skipped: disabled"), "{:?}", out);
    assert!(am.info("s2", &other.reference).is_ok());
    let listed = nexdra_kernel::json::to_string(&nexdra_host::hooks_admin::hooks_command("list", &cfg, None, None, None).unwrap());
    assert!(listed.contains(SESSION_CLOSE_ID) && listed.contains("keep outputs for debugging"), "{}", listed);
    // and it is discoverable like any hook, with its skill
    let cat = nexdra_tool_runtime::catalog::Catalog::new();
    cat.add_source(std::sync::Arc::new(nexdra_extensions::HookSource::new(hooks.clone())));
    let found = cat.search("session close artifacts", Some("hook"), &[], None, 1, 5);
    assert!(nexdra_kernel::json::to_string(&found).contains(SESSION_CLOSE_ID));
}

#[test]
fn model_assisted_ranking_is_on_by_default_through_the_real_host_and_can_be_turned_off() {
    // Step 1: the agent searches. With ranking ON the ranker makes the second scripted model call (its answer is a JSON
    // list); the agent's own next call then gets "done". With ranking OFF the list text is the agent's next reply.
    let script = r#"[
      {"tool_calls":[{"id":"a1","name":"discover_capabilities","arguments":{"action":"search","query":"greet"}}],"finish_reason":"tool_calls"},
      {"text":"[\"skill:hello-skill\",\"workflow:ship-it\"]","finish_reason":"stop"},
      {"text":"done","finish_reason":"stop"}
    ]"#;
    let outcome = |tag: &str, ranking: bool| -> String {
        let f = fix(tag, script);
        let cfg = f.base.join("config");
        std::fs::create_dir_all(&cfg).unwrap();
        let (out, ok) = features_cmd(&cfg, &["install", "--path", feature_src(&f.base).to_str().unwrap()]);
        assert!(ok, "{}", out);
        assert!(features_cmd(&cfg, &["enable", "--id", "greeting"]).1);
        let mut args: Vec<&str> = run_args(&f, "find a greeting capability", "READ").into_iter().filter(|a| *a != "--all-tools").collect();
        let c = cfg.to_str().unwrap().to_string();
        args.extend(["--config", c.as_str()]);
        if !ranking {
            // On by default since 0.16.0; this is the documented off switch.
            args.push("--no-model-ranking");
        }
        let (lines, code) = host(&f, &args, false).finish();
        assert_eq!(code, 0);
        lines.iter().filter(|l| l.get("type").and_then(|t| t.as_str()) == Some("result")).filter_map(|l| l.get("final_text").and_then(|t| t.as_str()).map(String::from)).next().unwrap_or_default()
    };
    assert_eq!(outcome("rank-on", true), "done", "by default the ranker used the second model call");
    assert!(outcome("rank-off", false).contains("skill:hello-skill"), "with --no-model-ranking no extra model call is made");
}

#[test]
fn a_sub_agent_question_is_answered_in_a_later_session_through_the_real_host() {
    let ask = r#"{\"status\":\"needs_input\",\"question\":\"Which region?\"}"#;
    let a = format!(
        r#"[
      {{"tool_calls":[{{"id":"t1","name":"task","arguments":{{"tasks":[{{"id":"q","objective":"check a.txt","instructions":"read it","required_output":"a report","tools":["read"]}}]}}}}],"finish_reason":"tool_calls"}},
      {{"text":"{}","finish_reason":"stop"}},
      {{"text":"the sub-agent is waiting for an answer","finish_reason":"stop"}}
    ]"#,
        ask
    );
    let f = fix("waiting-e2e", &a);
    std::fs::write(f.ws.join("a.txt"), "hello").unwrap();
    let cfg = f.base.join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    let c = cfg.to_str().unwrap().to_string();
    let run = |prompt: &str| {
        let mut args: Vec<&str> = run_args(&f, prompt, "READ");
        args.extend(["--config", c.as_str()]);
        let (lines, code) = host(&f, &args, false).finish();
        assert_eq!(code, 0, "{:?}", lines.iter().map(json::to_string).collect::<Vec<_>>());
        lines
    };
    run("have a sub-agent check a.txt");
    // the question is stored privately under the state directory
    let dir = f.state.join("tasks");
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
    assert_eq!(files.len(), 1, "one waiting sub-agent");
    let token = files[0].path().file_stem().unwrap().to_string_lossy().to_string();
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(files[0].path()).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // a later session: the person answers; the delegating agent resumes the child with the token
    let done = r#"{\"status\":\"done\",\"summary\":\"checked in eu-west\",\"evidence\":[\"read a.txt\"]}"#;
    let b = format!(
        r#"[
      {{"tool_calls":[{{"id":"t2","name":"task","arguments":{{"tasks":[{{"id":"q2","resume":"{}","reply":"eu-west"}}]}}}}],"finish_reason":"tool_calls"}},
      {{"tool_calls":[{{"id":"d1","name":"discover_capabilities","arguments":{{"action":"load","id":"read"}}}}],"finish_reason":"tool_calls"}},
      {{"tool_calls":[{{"id":"r1","name":"read","arguments":{{"path":"a.txt"}}}}],"finish_reason":"tool_calls"}},
      {{"text":"{}","finish_reason":"stop"}},
      {{"text":"the sub-agent finished","finish_reason":"stop"}}
    ]"#,
        token, done
    );
    std::fs::write(f.base.join("script.json"), b).unwrap();
    let lines = run("eu-west");
    let result = lines.iter().find(|l| l.get("type").and_then(|t| t.as_str()) == Some("result")).unwrap();
    assert_eq!(result.get("final_text").and_then(|t| t.as_str()), Some("the sub-agent finished"), "{}", json::to_string(result));
    let events = lines.iter().map(json::to_string).collect::<Vec<_>>().join("\n");
    assert!(events.contains("\"state\":\"completed\""), "the resumed child completed: {}", events);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "the stored conversation is removed once the child finished");
}

#[test]
fn signed_registries_are_authenticated_and_unsigned_ones_need_explicit_consent() {
    let f = fix("registry-signed", "[]");
    let cfg = f.base.join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    let reg = f.base.join("signed-reg");
    std::fs::create_dir_all(&reg).unwrap();
    std::fs::rename(feature_src(&f.base), reg.join("greeting-1.0.0")).unwrap();
    let (r, prefix) = (reg.to_str().unwrap(), f.base.join("pub-key"));
    let p = prefix.to_str().unwrap();
    let (out, ok) = features_cmd(&cfg, &["registry-keygen", "--path", p]);
    assert!(ok, "{}", out);
    let (key, publ) = (format!("{}.key.pem", p), format!("{}.pub.pem", p));
    assert!(features_cmd(&cfg, &["registry-index", "--path", r, "--sign-key", &key]).1);
    assert!(reg.join("index.sig").exists());
    // no key and no consent: refused, and audited
    let (out, ok) = features_cmd(&cfg, &["registry-add", "--id", "main", "--path", r]);
    assert!(!ok && out.contains("--allow-unsigned"), "{}", out);
    // a public key is required, a private key is refused
    assert!(!features_cmd(&cfg, &["registry-add", "--id", "main", "--path", r, "--key", &key]).1, "a private key is not accepted as a trust anchor");
    let (out, ok) = features_cmd(&cfg, &["registry-add", "--id", "main", "--path", r, "--key", &publ]);
    assert!(ok && out.contains("signature verified") && out.contains("fingerprint"), "{}", out);
    assert!(features_cmd(&cfg, &["registry-list"]).0.contains("signed"));
    let (out, ok) = features_cmd(&cfg, &["get", "--id", "greeting"]);
    assert!(ok && out.contains("index signature verified"), "{}", out);
    // the index is edited after signing (for example to point at another digest): the registry is refused outright
    let idx = std::fs::read_to_string(reg.join("index.json")).unwrap();
    std::fs::write(reg.join("index.json"), idx.replace("greeting-1.0.0", "greeting-1.0.0 ")).unwrap();
    let (out, ok) = features_cmd(&cfg, &["search", "--query", "greeting"]);
    assert!(!ok && out.contains("signature is invalid"), "{}", out);
    assert!(features_cmd(&cfg, &["registry-list"]).0.contains("unusable"));
    // a stripped signature is refused too (a trusted registry must be signed)
    std::fs::write(reg.join("index.json"), idx).unwrap();
    std::fs::remove_file(reg.join("index.sig")).unwrap();
    assert!(features_cmd(&cfg, &["search", "--query", "greeting"]).0.contains("index.sig is missing"));
    // another key cannot be used to re-sign it silently: removing the registry removes its trust key
    assert!(features_cmd(&cfg, &["registry-remove", "--id", "main"]).1);
    assert!(!cfg.join("features/keys/main.pub.pem").exists());
    let audit = std::fs::read_to_string(cfg.join("features/audit.log")).unwrap();
    assert!(audit.contains("refused"), "{}", audit);
}

#[test]
fn the_builtin_secret_hook_blocks_a_credential_in_tool_arguments_through_the_real_host_without_printing_it() {
    // A unique variable name; its value is only ever in this process's environment and the scripted call below.
    let secret = format!("zq{}x9Lm2Qw7Rt4Yp", std::process::id());
    unsafe { std::env::set_var("NEXDRA_TEST_ONLY_API_KEY", &secret) };
    let script = format!(
        r#"[
      {{"tool_calls":[{{"id":"t1","name":"write","arguments":{{"path":"leak.txt","operation":"create","content":"key={}"}}}}],"finish_reason":"tool_calls"}},
      {{"tool_calls":[{{"id":"t2","name":"write","arguments":{{"path":"fine.txt","operation":"create","content":"nothing secret"}}}}],"finish_reason":"tool_calls"}},
      {{"text":"done","finish_reason":"stop"}}]"#,
        secret
    );
    let f = fix("secret-hook", &script);
    let p = host(&f, &run_args(&f, "write the files", "READ,WRITE"), false);
    let (lines, _) = p.finish();
    unsafe { std::env::remove_var("NEXDRA_TEST_ONLY_API_KEY") };
    assert!(!f.ws.join("leak.txt").exists(), "the call carrying the credential must not run");
    assert_eq!(std::fs::read_to_string(f.ws.join("fine.txt")).unwrap(), "nothing secret", "other calls are unaffected");
    let all: String = lines.iter().map(json::to_string).collect::<Vec<_>>().join("\n");
    // The refusal text goes to the model (the saved transcript), where it names the variable and not the value.
    let (tr, ok) = cli(HOST, &["inspect", "--session", "sess1", "--transcript", "--state", f.state.to_str().unwrap()], false);
    assert!(ok);
    assert!(tr.contains("NEXDRA_TEST_ONLY_API_KEY"), "the refusal names the variable: {}", tr.chars().take(800).collect::<String>());
    assert!(!all.contains(&secret), "the credential value must never appear in the output or events");
    assert!(f.state.join("event_log").is_dir());
    let mut log = String::new();
    // The saved transcript keeps the model's own tool call as the model wrote it (known limit, see docs/FEATURES.md); the durable
    // EVENT log is content-free and must never hold it.
    let mut stack = vec![f.state.join("event_log")];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(t) = std::fs::read_to_string(&p) {
                log.push_str(&t);
            }
        }
    }
    assert!(!log.contains(&secret), "the credential value must not be in the durable event log");
}

#[test]
fn the_secret_hook_unit_checks_nested_arguments_is_listed_and_can_be_switched_off() {
    use nexdra_extensions::{Hook, HookInfo, HookVerdict};
    use nexdra_host::builtin_hooks::{SecretInArguments, SECRET_ARGS_ID};
    let secret = format!("{}-{}", "unit-value", 123456789012u64);
    let secret = secret.as_str();
    unsafe { std::env::set_var("NEXDRA_UNIT_ONLY_TOKEN", secret) };
    unsafe { std::env::set_var("NEXDRA_UNIT_SHORT_TOKEN", "short") };
    let h = SecretInArguments;
    let nested = Value::obj().with("a", Value::Arr(vec![Value::obj().with("b", Value::str(&format!("curl -H 'x: {}'", secret)))]));
    let info = |v: &Value| HookVerdict::clone(&h.run(&HookInfo { tool: "shell", principal: "p", input: v, result: None }));
    match info(&nested) {
        HookVerdict::Block(m) => assert!(m.contains("NEXDRA_UNIT_ONLY_TOKEN") && !m.contains(secret), "{}", m),
        v => panic!("expected a block, got {:?}", v),
    }
    assert_eq!(info(&Value::obj().with("a", Value::str("short"))), HookVerdict::Allow, "values under 12 characters are not treated as credentials");
    assert_eq!(info(&Value::obj().with("a", Value::str("ordinary text"))), HookVerdict::Allow);
    unsafe { std::env::remove_var("NEXDRA_UNIT_ONLY_TOKEN") };
    unsafe { std::env::remove_var("NEXDRA_UNIT_SHORT_TOKEN") };
    let cfg = std::env::temp_dir().join(format!("nexdra-secret-hook-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cfg);
    std::fs::create_dir_all(&cfg).unwrap();
    let listed = nexdra_kernel::json::to_string(&nexdra_host::hooks_admin::hooks_command("list", &cfg, None, None, None).unwrap());
    assert!(listed.contains(SECRET_ARGS_ID) && listed.contains("pre_tool_use"), "{}", listed);
    assert!(nexdra_host::hooks_admin::hooks_command("disable", &cfg, None, Some(SECRET_ARGS_ID), None).is_err(), "a reason is required");
    assert!(nexdra_host::hooks_admin::hooks_command("disable", &cfg, None, Some(SECRET_ARGS_ID), Some("testing")).is_ok());
    assert!(h.skill().is_some() && h.id() == SECRET_ARGS_ID);
}

const ASK_SCRIPT: &str = r#"[
  {"tool_calls":[{"id":"q1","name":"ask_user","arguments":{"question":"Which database?","options":["sqlite","postgres"]}}],"finish_reason":"tool_calls"},
  {"text":"done","finish_reason":"stop"}
]"#;

/// The model's question reaches the person as a `question_request`; only an answer naming that id is accepted, and the
/// tool result carries the answer back to the model.
#[test]
fn ask_user_reaches_the_person_and_the_answer_returns_to_the_model() {
    let f = fix("askuser", ASK_SCRIPT);
    let args = run_args(&f, "pick a database", "READ");
    let mut p = host(&f, &args, true);
    let q = p.until("question_request");
    assert_eq!(q.get("question").and_then(|c| c.as_str()), Some("Which database?"));
    assert_eq!(q.get("options").and_then(|o| o.as_array()).map(|o| o.len()), Some(2));
    let id = q.get("id").and_then(|i| i.as_i64()).unwrap();
    p.send(&format!(r#"{{"type":"question_response","id":{},"answers":["mysql"]}}"#, id + 5)); // wrong id: ignored
    p.send(&format!(r#"{{"type":"question_response","id":{},"answers":["postgres"]}}"#, id));
    let (lines, code) = p.finish();
    assert_eq!(code, 0, "{:?}", lines.iter().map(typ).collect::<Vec<_>>());
    let all = lines.iter().map(json::to_string).collect::<Vec<_>>().join("\n");
    assert!(all.contains("postgres") && !all.contains("mysql"), "{}", &all[..all.len().min(1500)]);
}
