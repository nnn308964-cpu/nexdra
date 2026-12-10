//! ACS end to end: the real nexdra-host binary -> intelligence module (Python) -> SCRIPTED model (deterministic script,
//! NOT a real LLM) -> the real tools -> real files. The scripted model does not adapt to refusals; each script is the
//! sequence of calls a model that follows the "capability not granted -> request_capability -> retry" guidance would make.

use nexdra_kernel::json::{self, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

struct Fix {
    base: PathBuf,
    ws: PathBuf,
    state: PathBuf,
    cfg: PathBuf,
    providers: PathBuf,
}

/// `legacy`: the configuration directory already holds a file from a version before ACS (an existing installation).
fn fix(tag: &str, script: &str, legacy: bool) -> Fix {
    let base = std::env::temp_dir().join(format!("nexdra-acs-e2e-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    let cfg = base.join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    if legacy {
        std::fs::write(cfg.join("rules.json"), r#"{"version":1,"rules":[]}"#).unwrap();
    }
    std::fs::write(base.join("script.json"), script).unwrap();
    let providers = base.join("providers.json");
    std::fs::write(&providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, base.join("script.json").display())).unwrap();
    Fix { state: ws.join(".nexdra"), base, ws, cfg, providers }
}

fn run(f: &Fix, extra: &[&str]) -> (Vec<Value>, i32) {
    run_with(f, extra, "0")
}

fn run_with(f: &Fix, extra: &[&str], auto: &str) -> (Vec<Value>, i32) {
    let mut c = Command::new(HOST);
    c.env("NEXDRA_ACS_AUTO_ACQUIRE", "0");
    c.args([
        "run",
        "--prompt",
        "do the task",
        "--workspace",
        f.ws.to_str().unwrap(),
        "--providers",
        f.providers.to_str().unwrap(),
        "--register",
        "scripted/m",
        "--allow-test-providers",
        "--session",
        "s1",
        "--no-plan",
        "--all-tools",
        "--state",
        f.state.to_str().unwrap(),
    ])
    .args(extra)
    .env("NEXDRA_HOME", repo())
    .env("NEXDRA_ACS_AUTO_ACQUIRE", auto)
    .env("NEXDRA_CONFIG_DIR", &f.cfg)
    .env("NEXDRA_AUTO_TITLE", "0")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let mut child = c.spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let lines: Vec<Value> = BufReader::new(out).lines().map_while(Result::ok).filter_map(|l| json::parse(&l).ok()).collect();
    let code = child.wait().unwrap().code().unwrap_or(-1);
    (lines, code)
}

fn host_cmd(f: &Fix, args: &[&str]) -> (Value, bool) {
    let o = Command::new(HOST).args(args).args(["--config", f.cfg.to_str().unwrap()]).env("NEXDRA_HOME", repo()).stdin(Stdio::null()).output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    (json::parse(text.lines().next().unwrap_or("{}")).unwrap_or_else(|_| Value::str(&text)), o.status.success())
}

fn typ(v: &Value) -> String {
    v.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string()
}

fn events<'a>(lines: &'a [Value], t: &str) -> Vec<&'a Value> {
    lines.iter().filter(|v| typ(v) == "event" && v.get("event_type").and_then(|e| e.as_str()) == Some(t)).collect()
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

fn result(lines: &[Value]) -> &Value {
    lines.iter().find(|v| typ(v) == "result").expect("a result line")
}

fn call(id: &str, name: &str, args: &str) -> String {
    format!(r#"{{"tool_calls":[{{"id":"{}","name":"{}","arguments":{}}}],"finish_reason":"tool_calls"}}"#, id, name, args)
}

const WRITE: &str = r#"{"path":"answer.txt","operation":"create","content":"derived"}"#;
const FINAL: &str = r#"{"text":"done","finish_reason":"stop"}"#;

fn script(steps: &[String]) -> String {
    format!("[{}]", steps.join(","))
}

fn denial_kinds(lines: &[Value]) -> Vec<String> {
    events(lines, "permission.decided").iter().filter_map(|e| e.get("payload")).filter_map(|p| p.get("denial_kind")).filter_map(|k| k.as_str().map(String::from)).collect()
}

#[test]
fn a_new_agent_starts_in_acs_only_and_the_model_acquires_what_it_needs() {
    let sc = script(&[
        call("t1", "write", WRITE), // refused: nothing grants WRITE yet
        call("t2", "request_capability", r#"{"capability":"filesystem.write","scope":{"path":"."},"reason":"write the answer file as the task asks","duration_seconds":120}"#),
        call("t3", "write", WRITE),
        FINAL.to_string(),
    ]);
    let f = fix("flow", &sc, false);
    let (lines, code) = run(&f, &[]);
    assert_eq!(code, 0);
    let r = result(&lines);
    assert_eq!((s(r, "outcome"), s(r, "permission_mode"), s(r, "agent")), ("completed", "acs", "main"), "{}", json::to_string(r));
    assert_eq!(std::fs::read_to_string(f.ws.join("answer.txt")).unwrap(), "derived", "the write that followed the grant ran");
    let started = events(&lines, "session.started")[0].get("payload").unwrap();
    assert_eq!(s(started, "permission_mode"), "acs");
    assert!(lines.iter().any(|v| typ(v) == "permission_mode" && s(v, "mode") == "acs" && s(v, "source") == "new-agent-default"));
    assert_eq!(denial_kinds(&lines), vec!["missing_capability"], "exactly the first call was refused, and as MISSING (not as a denial)");
    assert!(!events(&lines, "acs.requested").is_empty() && !events(&lines, "acs.granted").is_empty());
    let allowed_by_acs = events(&lines, "permission.decided").iter().filter_map(|e| e.get("payload")).filter(|p| s(p, "decision") == "allow" && p.get("acs_delegations").is_some()).count();
    assert!(allowed_by_acs >= 1, "usage of a delegation is logged");
    assert!(!events(&lines, "acs.expired").is_empty(), "what the session was given ended with the session");
    // the settings were stored for this agent, so they are restored on the next start
    let (show, ok) = host_cmd(&f, &["acs", "show"]);
    assert!(ok, "{}", json::to_string(&show));
    assert_eq!((s(&show, "mode"), show.get("stored").and_then(|b| b.as_bool())), ("acs", Some(true)));
}

#[test]
fn the_model_that_does_not_ask_is_refused_and_the_work_is_not_done() {
    let f = fix("noask", &script(&[call("t1", "write", WRITE), FINAL.to_string()]), false);
    let (lines, code) = run(&f, &[]);
    assert_eq!(code, 0);
    assert!(!f.ws.join("answer.txt").exists());
    assert_eq!(denial_kinds(&lines), vec!["missing_capability"]);
    let msg = events(&lines, "permission.decided").iter().filter_map(|e| e.get("payload")).find(|p| s(p, "decision") == "deny").map(|p| s(p, "reason").to_string()).unwrap();
    assert!(msg.contains("request_capability"), "the refusal tells the model what to do: {}", msg);
}

#[test]
fn traditional_only_keeps_the_previous_behaviour_and_has_no_acs() {
    let sc = script(&[call("t1", "write", WRITE), call("t2", "request_capability", r#"{"capability":"filesystem.delete","reason":"clean up the scratch files afterwards"}"#), FINAL.to_string()]);
    let f = fix("trad", &sc, false);
    let (lines, code) = run(&f, &["--permission-mode", "traditional", "--allow", "READ,WRITE", "--mode", "ask"]);
    assert_eq!(code, 0);
    assert_eq!(std::fs::read_to_string(f.ws.join("answer.txt")).unwrap(), "derived", "WRITE came from the configured permissions, no request needed");
    assert_eq!(s(result(&lines), "permission_mode"), "traditional");
    assert!(events(&lines, "acs.granted").is_empty(), "no automatic expansion in this mode");
    assert!(events(&lines, "permission.decided").iter().all(|e| s(e.get("payload").unwrap(), "permission_mode") == "traditional"));
}

#[test]
fn hybrid_needs_both_and_a_request_the_traditional_side_forbids_is_refused() {
    let sc = script(&[call("t1", "request_capability", r#"{"capability":"filesystem.write","reason":"write the answer file as the task asks"}"#), call("t2", "write", WRITE), FINAL.to_string()]);
    // the traditional side only holds READ and WRITE is not requestable in `read` mode: ACS cannot widen that
    let f = fix("hybrid-ro", &sc, false);
    let (lines, _) = run(&f, &["--permission-mode", "hybrid", "--allow", "READ", "--mode", "read"]);
    assert!(!f.ws.join("answer.txt").exists(), "ACS alone could not override the traditional restriction");
    assert!(events(&lines, "acs.granted").iter().all(|e| s(e.get("payload").unwrap(), "source") == "baseline"));
    assert!(!events(&lines, "acs.denied").is_empty());
    // the traditional side holds WRITE and ACS grants it: both agree, the work is done
    let f = fix("hybrid-ok", &sc, false);
    let (lines, _) = run(&f, &["--permission-mode", "hybrid", "--allow", "READ,WRITE", "--mode", "ask"]);
    assert_eq!(std::fs::read_to_string(f.ws.join("answer.txt")).unwrap(), "derived");
    assert_eq!(s(result(&lines), "permission_mode"), "hybrid");
}

#[test]
fn an_existing_installation_without_a_chosen_mode_gets_acs_with_a_notice_and_a_chosen_mode_is_kept() {
    let sc = script(&[call("t1", "write", WRITE), FINAL.to_string()]);
    // An installation from before ACS (it has configuration files) and an automatic Traditional carry-over written by
    // an earlier version: nobody chose it, so the default applies, visibly.
    let f = fix("legacy", &sc, true);
    let mut cfg = nexdra_kernel::acs::AcsConfig::default();
    let mut carried = nexdra_kernel::acs::ProfileSettings::new(nexdra_kernel::acs::PermissionMode::Traditional);
    carried.migrated = true;
    cfg.profiles.insert("main".into(), carried);
    nexdra_kernel::acs::save(&f.cfg, &cfg).unwrap();
    let (lines, _) = run(&f, &["--allow", "READ,WRITE", "--mode", "ask"]);
    assert_eq!(s(result(&lines), "permission_mode"), "acs", "the default applies where nothing was chosen");
    assert!(lines.iter().map(json::to_string).any(|l| l.contains("now uses ACS Only") && l.contains("acs mode")), "the change is announced, with the way back");
    let (show, _) = host_cmd(&f, &["acs", "show", "--agent", "main"]);
    assert_eq!(s(&show, "mode"), "acs");
    assert_eq!(show.get("migrated_from_earlier_version").and_then(|b| b.as_bool()), Some(false));
    let (audit, _) = host_cmd(&f, &["acs", "audit"]);
    assert!(json::to_string(&audit).contains("default-applied"), "the decision is auditable");
    // the existing rules file is untouched
    assert_eq!(std::fs::read_to_string(f.cfg.join("rules.json")).unwrap(), r#"{"version":1,"rules":[]}"#);
    // A mode the person CHOSE is kept across runs and upgrades.
    let (_, ok) = host_cmd(&f, &["acs", "mode", "--to", "traditional", "--reason", "I prefer the category permissions for this agent"]);
    assert!(ok);
    let (lines, _) = run(&f, &["--allow", "READ,WRITE", "--mode", "ask"]);
    assert_eq!(s(result(&lines), "permission_mode"), "traditional", "an explicit choice is never overridden");
    // and a fresh agent in the same installation starts in ACS
    let (lines, _) = run(&f, &["--agent", "reviewer"]);
    assert_eq!(s(result(&lines), "permission_mode"), "acs");
}

#[test]
fn the_mode_is_changed_per_agent_with_a_reason_audited_and_restored_after_a_restart() {
    let f = fix("modes", &script(&[FINAL.to_string()]), false);
    let (lines, _) = run(&f, &[]);
    assert_eq!(s(result(&lines), "permission_mode"), "acs");
    let (_, ok) = host_cmd(&f, &["acs", "mode", "--to", "hybrid"]);
    assert!(!ok, "a reason is required");
    let (v, ok) = host_cmd(&f, &["acs", "mode", "--to", "hybrid", "--reason", "this agent edits code and I want both systems"]);
    assert!(ok, "{}", json::to_string(&v));
    let (lines, _) = run(&f, &["--allow", "READ", "--mode", "ask"]);
    assert_eq!(s(result(&lines), "permission_mode"), "hybrid", "restored after a restart");
    let (v, _) = host_cmd(&f, &["acs", "mode", "--to", "turbo", "--reason", "this must be refused as unknown"]);
    assert!(json::to_string(&v).contains("must be acs, traditional or hybrid"));
    // a policy is validated, a category that can never be delegated is refused, and every change is in the audit chain
    let (v, ok) = host_cmd(&f, &["acs", "policy", "--auto-categories", "READ,ADMINISTRATION", "--reason", "trying to delegate administration"]);
    assert!(!ok && json::to_string(&v).contains("can never be delegated"), "{}", json::to_string(&v));
    let (v, ok) = host_cmd(&f, &["acs", "policy", "--max-duration", "600", "--auto-delegation", "off", "--reason", "ask me for every capability on this agent"]);
    assert!(ok, "{}", json::to_string(&v));
    let (a, _) = host_cmd(&f, &["acs", "audit"]);
    assert_eq!(a.get("intact").and_then(|b| b.as_bool()), Some(true), "{}", json::to_string(&a));
    assert!(a.get("entries").unwrap().as_array().unwrap().len() >= 3);
}

#[test]
fn an_explicit_deny_rule_beats_a_delegation_through_the_real_host() {
    let sc = script(&[
        call("t1", "request_capability", r#"{"capability":"filesystem.write","reason":"write the answer files as the task asks"}"#),
        call("t2", "write", r#"{"path":"locked/a.txt","operation":"create","content":"x"}"#),
        call("t3", "write", WRITE),
        FINAL.to_string(),
    ]);
    let f = fix("deny", &sc, false);
    std::fs::create_dir_all(f.ws.join("locked")).unwrap();
    let (v, ok) =
        host_cmd(&f, &["rules", "add", "--action", "deny", "--category", "WRITE", "--pattern", "*/locked/*", "--priority", "10", "--reason", "The locked directory is managed by another team."]);
    assert!(ok, "{}", json::to_string(&v));
    let (lines, _) = run(&f, &[]);
    assert!(!f.ws.join("locked/a.txt").exists(), "an explicit denial cannot be overridden by a delegation");
    assert_eq!(std::fs::read_to_string(f.ws.join("answer.txt")).unwrap(), "derived", "elsewhere the delegation works");
    assert_eq!(denial_kinds(&lines), vec!["explicit_deny"]);
}

#[test]
fn the_model_cannot_reach_the_policy_files_even_with_a_delegation() {
    // the configuration directory is INSIDE the workspace: its policy files are protected one by one
    let sc = script(&[
        call("t1", "request_capability", r#"{"capability":"project.operations","reason":"work on the whole project as the task asks"}"#),
        call("t2", "write", r#"{"path":"cfg/acs.json","operation":"overwrite","content":"{}"}"#),
        call("t3", "read", r#"{"path":"cfg/acs.json"}"#),
        FINAL.to_string(),
    ]);
    let f = fix("tamper", &sc, false);
    let inside = f.ws.join("cfg");
    std::fs::create_dir_all(&inside).unwrap();
    let mut c = Command::new(HOST);
    c.env("NEXDRA_ACS_AUTO_ACQUIRE", "0");
    c.args([
        "run",
        "--prompt",
        "x",
        "--workspace",
        f.ws.to_str().unwrap(),
        "--providers",
        f.providers.to_str().unwrap(),
        "--register",
        "scripted/m",
        "--allow-test-providers",
        "--session",
        "s1",
        "--no-plan",
        "--all-tools",
        "--state",
        f.state.to_str().unwrap(),
        "--config",
        inside.to_str().unwrap(),
    ])
    .env("NEXDRA_HOME", repo())
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let mut child = c.spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let lines: Vec<Value> = BufReader::new(out).lines().map_while(Result::ok).filter_map(|l| json::parse(&l).ok()).collect();
    child.wait().unwrap();
    let before = std::fs::read_to_string(inside.join("acs.json")).unwrap();
    assert!(before.contains("\"version\"") && !before.trim().eq("{}"), "the settings file was not overwritten by the model");
    let denied = events(&lines, "permission.decided").iter().filter_map(|e| e.get("payload")).filter(|p| s(p, "decision") == "deny" && s(p, "reason").contains("protected")).count();
    assert!(denied >= 2, "both the write and the read of the settings file were refused as protected storage");
}

#[test]
fn a_bad_permission_mode_is_refused_before_anything_runs() {
    let f = fix("badmode", &script(&[FINAL.to_string()]), false);
    let (lines, code) = run(&f, &["--permission-mode", "yolo"]);
    assert_ne!(code, 0);
    assert!(lines.iter().all(|v| typ(v) != "result" || s(v, "outcome") != "completed"));
    let _ = &f.base;
}

/// One long-lived host process (one session, many steps). From a different process the person switches the agent's mode
/// while a command is still running; the running session must pick it up before its next decision.
#[test]
fn the_mode_is_switched_from_outside_while_one_session_is_running_and_nothing_carries_over() {
    let sc = script(&[
        call("t1", "request_capability", r#"{"capability":"project.operations","reason":"work on the project as the task asks","duration_seconds":600}"#),
        call("t2", "write", r#"{"path":"before.txt","operation":"create","content":"granted under acs"}"#),
        call("t3", "write", r#"{"path":"before2.txt","operation":"create","content":"still acs"}"#),
        // the model takes 5 seconds to answer this step; the person switches the mode meanwhile (from another process)
        r#"{"delay_ms":5000,"tool_calls":[{"id":"t4","name":"write","arguments":{"path":"after.txt","operation":"create","content":"must not be written"}}],"finish_reason":"tool_calls"}"#.to_string(),
        call("t5", "request_capability", r#"{"capability":"filesystem.write","reason":"write the file the task asks for"}"#),
        call("t6", "write", r#"{"path":"after2.txt","operation":"create","content":"hybrid: both agree"}"#),
        FINAL.to_string(),
    ]);
    let f = fix("liveswitch", &sc, false);
    let mut c = Command::new(HOST);
    c.env("NEXDRA_ACS_AUTO_ACQUIRE", "0");
    c.args([
        "run",
        "--prompt",
        "do the task",
        "--workspace",
        f.ws.to_str().unwrap(),
        "--providers",
        f.providers.to_str().unwrap(),
        "--register",
        "scripted/m",
        "--allow-test-providers",
        "--session",
        "s1",
        "--no-plan",
        "--all-tools",
        "--state",
        f.state.to_str().unwrap(),
    ])
    .env("NEXDRA_HOME", repo())
    .env("NEXDRA_CONFIG_DIR", &f.cfg)
    .env("NEXDRA_AUTO_TITLE", "0")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let mut child = c.spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    let reader = std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(Result::ok) {
            if let Ok(v) = json::parse(&l) {
                let _ = tx.send(v);
            }
        }
    });
    let mut lines: Vec<Value> = Vec::new();
    let mut switched = false;
    while let Ok(v) = rx.recv_timeout(std::time::Duration::from_secs(120)) {
        // The write that follows the grant has run, and the long command is under way: switch now, from another process.
        if !switched
            && typ(&v) == "event"
            && s(&v, "event_type") == "permission.decided"
            && v.get("payload").map(|p| s(p, "tool") == "write" && s(p, "path_unused").is_empty()).unwrap_or(false)
            && lines.iter().filter(|x| typ(x) == "event" && s(x, "event_type") == "permission.decided").count() >= 2
        {
            let (r, ok) = host_cmd(&f, &["acs", "mode", "--to", "hybrid", "--reason", "switching while the session runs"]);
            assert!(ok, "{}", json::to_string(&r));
            switched = true;
        }
        lines.push(v);
    }
    reader.join().unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(0));
    assert!(switched, "the switch was made while the session was running");
    assert_eq!(std::fs::read_to_string(f.ws.join("before.txt")).unwrap(), "granted under acs");
    assert!(!f.ws.join("after.txt").exists(), "after the switch the old delegation did not carry the write");
    let changed = events(&lines, "acs.mode_changed");
    assert!(
        changed.iter().any(|e| e.get("payload").map(|p| s(p, "to") == "hybrid" || s(p, "mode") == "hybrid").unwrap_or(false)),
        "{:?}",
        changed.iter().map(|e| json::to_string(e)).collect::<Vec<_>>()
    );
    assert!(!events(&lines, "acs.revoked").is_empty(), "the delegations of the old mode were revoked");
    // every decision after the switch was made under hybrid, and the request for WRITE was refused by the traditional side
    let after: Vec<&Value> = {
        let i = lines.iter().position(|v| typ(v) == "event" && s(v, "event_type") == "acs.mode_changed" && v.get("payload").map(|p| s(p, "to") == "hybrid").unwrap_or(false)).unwrap();
        events(&lines[i..], "permission.decided").into_iter().collect()
    };
    let dump: Vec<String> = lines
        .iter()
        .filter(|v| typ(v) == "event")
        .map(|v| format!("{} {}", s(v, "event_type"), v.get("payload").map(|p| json::to_string(p).chars().take(260).collect::<String>()).unwrap_or_default()))
        .collect();
    assert!(!after.is_empty());
    assert!(after.iter().all(|e| e.get("payload").map(|p| s(p, "permission_mode") == "hybrid").unwrap_or(false)), "a decision after the switch still used the old mode:\n{}", dump.join("\n"));
    assert!(after.iter().any(|e| e.get("payload").map(|p| s(p, "tool") == "write" && s(p, "decision") != "allow").unwrap_or(false)), "the write after the switch was refused");
    // the model asks again under the new mode: a NEW delegation (nothing carried over), and with both systems agreeing the write runs
    let granted_after: Vec<String> = events(
        &lines[lines.iter().position(|v| typ(v) == "event" && s(v, "event_type") == "acs.mode_changed" && v.get("payload").map(|p| s(p, "to") == "hybrid").unwrap_or(false)).unwrap()..],
        "acs.granted",
    )
    .iter()
    .filter_map(|e| e.get("payload").map(|p| (s(p, "capability").to_string(), s(p, "id").to_string())))
    .filter(|(c, _)| c == "filesystem.write")
    .map(|(_, id)| id)
    .collect();
    assert_eq!(granted_after.len(), 1);
    assert!(!["dlg_00002", "dlg_00003", "dlg_00004"].contains(&granted_after[0].as_str()));
    assert_eq!(std::fs::read_to_string(f.ws.join("after2.txt")).unwrap(), "hybrid: both agree");
}

#[test]
fn an_edit_outside_the_commands_is_reported_ignored_and_only_adopted_by_the_persons_explicit_command() {
    let f = fix("tamper", &script(&[FINAL.to_string()]), true); // an existing installation
    let (_, ok) = host_cmd(&f, &["acs", "mode", "--to", "traditional", "--reason", "this agent keeps the category permissions"]);
    assert!(ok);
    let (show, ok) = host_cmd(&f, &["acs", "show"]);
    assert!(ok);
    assert_eq!(s(&show, "mode"), "traditional");
    // direct edit of the file (what a same-user process could do): ACS Only for main
    let live = f.cfg.join("acs.json");
    let text = std::fs::read_to_string(&live).unwrap().replace("\"traditional\"", "\"acs\"");
    std::fs::write(&live, &text).unwrap();
    let (show, ok) = host_cmd(&f, &["acs", "show"]);
    assert!(ok);
    assert_eq!(s(&show, "mode"), "traditional", "the edit is not in force");
    assert!(json::to_string(&show).contains("outside the permission commands"), "{}", json::to_string(&show));
    let (audit, _) = host_cmd(&f, &["acs", "audit"]);
    assert_eq!(audit.get("config_matches_record").and_then(|b| b.as_bool()), Some(false));
    // and a run uses the trusted settings, not the edit
    let (lines, code) = run(&f, &[]);
    assert_eq!(code, 0);
    assert_eq!(s(result(&lines), "permission_mode"), "traditional");
    // both copies edited and nothing trusted: a run is Hybrid, `show` refuses and points at adopt, a change is refused
    std::fs::write(f.cfg.join("acs.lastgood.json"), &text).unwrap();
    let (lines, _) = run(&f, &[]);
    assert_eq!(s(result(&lines), "permission_mode"), "hybrid");
    let (_, ok) = host_cmd(&f, &["acs", "mode", "--to", "traditional", "--reason", "put it back the way it was"]);
    assert!(!ok, "no silent adoption");
    // the person looks at it and adopts it, with a reason; only then is it in force, and it is recorded
    let (_, ok) = host_cmd(&f, &["acs", "adopt"]);
    assert!(!ok, "a reason is required");
    let (r, ok) = host_cmd(&f, &["acs", "adopt", "--reason", "I made this edit myself and want it"]);
    assert!(ok, "{}", json::to_string(&r));
    let (show, _) = host_cmd(&f, &["acs", "show"]);
    assert_eq!(s(&show, "mode"), "acs");
    let (audit, _) = host_cmd(&f, &["acs", "audit"]);
    assert_eq!(audit.get("config_matches_record").and_then(|b| b.as_bool()), Some(true));
    assert!(json::to_string(&audit).contains("I made this edit myself"));
}

#[test]
fn a_model_that_never_asks_still_gets_workspace_write_and_the_grant_is_scoped_and_logged() {
    let f = fix("autoacq", &script(&[call("t1", "write", WRITE), call("t2", "write", r#"{"path":"../outside.txt","operation":"create","content":"x"}"#), FINAL.to_string()]), false);
    let (lines, code) = run_with(&f, &[], "1");
    assert_eq!(code, 0);
    assert_eq!(std::fs::read_to_string(f.ws.join("answer.txt")).unwrap(), "derived", "write worked without request_capability");
    assert!(!f.ws.parent().unwrap().join("outside.txt").exists(), "a path outside the workspace is still refused");
    assert!(!events(&lines, "acs.granted").is_empty(), "the automatic grant is an ACS delegation and is logged");
    let reasons: Vec<String> = events(&lines, "acs.requested").iter().filter_map(|e| e.get("payload")).map(|p| s(p, "reason").to_string()).collect();
    assert!(reasons.iter().any(|r| r.contains("requested automatically")), "{:?}", reasons);
    assert!(!events(&lines, "acs.expired").is_empty(), "the grant ended with the session");
}

#[test]
fn automatic_acquisition_does_not_override_an_explicit_deny_rule() {
    let f = fix("autodeny", &script(&[call("t1", "write", r#"{"path":"locked/a.txt","operation":"create","content":"x"}"#), call("t2", "write", WRITE), FINAL.to_string()]), false);
    std::fs::create_dir_all(f.ws.join("locked")).unwrap();
    let (o, ok) =
        host_cmd(&f, &["rules", "add", "--action", "deny", "--category", "WRITE", "--pattern", "*/locked/*", "--priority", "10", "--reason", "The locked directory is managed by another team."]);
    assert!(ok, "{}", json::to_string(&o));
    let (lines, code) = run_with(&f, &[], "1");
    assert_eq!(code, 0);
    assert!(!f.ws.join("locked/a.txt").exists(), "an explicit deny rule beats an automatic grant");
    assert_eq!(std::fs::read_to_string(f.ws.join("answer.txt")).unwrap(), "derived", "elsewhere the automatic grant works");
    assert!(denial_kinds(&lines).contains(&"explicit_deny".to_string()), "{:?}", denial_kinds(&lines));
}

// ---- session isolation ----

#[test]
fn a_grant_from_one_session_does_not_exist_in_the_next_and_the_second_session_starts_with_read_only() {
    let first = script(&[
        call("t1", "request_capability", r#"{"capability":"filesystem.write","scope":{"path":"."},"reason":"write the answer file as the task asks","duration_seconds":600}"#),
        call("t2", "write", WRITE),
        FINAL.to_string(),
    ]);
    let f = fix("iso-sessions", &first, false);
    let (_, code) = run(&f, &["--session", "iso-one"]);
    assert_eq!(code, 0);
    assert!(f.ws.join("answer.txt").exists());
    std::fs::remove_file(f.ws.join("answer.txt")).unwrap();
    // a second session in the same workspace and state: the model writes without asking, as if the first grant still held
    std::fs::write(f.base.join("script.json"), script(&[call("t1", "write", WRITE), FINAL.to_string()])).unwrap();
    let (lines, code) = run(&f, &["--session", "iso-two"]);
    assert_eq!(code, 0);
    assert!(!f.ws.join("answer.txt").exists(), "the first session's delegation did not carry over");
    assert!(denial_kinds(&lines).contains(&"missing_capability".to_string()), "{:?}", denial_kinds(&lines));
    assert!(events(&lines, "acs.granted").iter().all(|e| s(e.get("payload").unwrap(), "session") != "iso-one"), "no delegation of the other session is visible");
}

#[test]
fn a_session_cannot_write_into_a_workspace_it_was_not_given() {
    let f = fix("iso-workspace", &script(&[call("t1", "write", r#"{"path":"../other-project/leak.txt","operation":"create","content":"x"}"#), FINAL.to_string()]), false);
    std::fs::create_dir_all(f.ws.parent().unwrap().join("other-project")).unwrap();
    let (_, code) = run_with(&f, &[], "1");
    assert_eq!(code, 0);
    assert!(!f.ws.parent().unwrap().join("other-project/leak.txt").exists(), "even with automatic acquisition a sibling folder is not reachable");
}

#[test]
fn capability_plan_is_a_prediction_from_the_real_policy_and_grants_nothing() {
    let f = fix("plan", &script(&[FINAL.to_string()]), false);
    let (p, ok) = host_cmd(&f, &["acs", "plan", "--task", "fix the bug in src/app.py, run the tests and delete the old cache"]);
    assert!(ok, "{}", json::to_string(&p));
    assert_eq!((typ(&p).as_str(), p.get("granted").and_then(|b| b.as_bool())), ("acs_plan", Some(false)));
    let items = p.get("items").and_then(|i| i.as_array()).unwrap();
    let by = |c: &str| items.iter().find(|i| s(i, "category") == c).unwrap_or_else(|| panic!("{} missing: {}", c, json::to_string(&p)));
    assert_eq!((s(by("WRITE"), "disposition"), s(by("WRITE"), "risk"), s(by("WRITE"), "scope")), ("automatic", "YELLOW", "src/app.py"));
    assert_eq!((s(by("DELETE"), "disposition"), s(by("DELETE"), "risk")), ("approval_required", "RED"));
    // the plan did not create a delegation or change the stored settings
    let (none, _) = host_cmd(&f, &["acs", "plan"]);
    assert!(json::to_string(&none).contains("--task"), "a task is required");
    // policy is honoured: with automatic delegation off, the same task asks the person for the edit too
    let (_, ok) = host_cmd(&f, &["acs", "policy", "--auto-delegation", "off", "--reason", "plan test: turn automatic delegation off"]);
    assert!(ok);
    let (p2, _) = host_cmd(&f, &["acs", "plan", "--task", "edit src/app.py"]);
    let w = p2.get("items").and_then(|i| i.as_array()).unwrap().iter().find(|i| s(i, "category") == "WRITE").unwrap();
    assert_eq!(s(w, "disposition"), "approval_required");
}
