//! ACS through the real Executor and the real built-in tools: every tool call reaches the one engine, with its tool id,
//! and `request_capability` is the only way a model obtains a delegation.

use nexdra_builtin_tools::{register_acs, register_all};
use nexdra_kernel::acs::{PermissionMode, ProfileSettings};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{DenialKind, PermissionEngine, Principal};
use nexdra_tool_runtime::{ExecError, Executor};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

struct Env {
    exec: Executor,
    engine: Arc<PermissionEngine>,
    bus: Arc<EventBus>,
    root: PathBuf,
    p: Principal,
    clock: Arc<AtomicU64>,
}

fn setup(tag: &str, mode: PermissionMode) -> Env {
    let bus = Arc::new(EventBus::new());
    let clock = Arc::new(AtomicU64::new(50_000));
    let c2 = clock.clone();
    let engine = Arc::new(PermissionEngine::with_acs_clock(bus.clone(), Arc::new(move || c2.load(Ordering::SeqCst))));
    let exec = Executor::new(bus.clone(), engine.clone());
    register_all(&exec).unwrap();
    register_acs(&exec, engine.clone()).unwrap();
    let root = std::env::temp_dir().join(format!("nexdra-acs-tools-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let p = Principal::root("agent", &[], std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap();
    engine.acs_start("main", "s1", &ProfileSettings::new(mode), None, &p);
    Env { exec, engine, bus, root, p, clock }
}

fn j(text: &str) -> Value {
    json::parse(text).unwrap()
}

fn call(e: &Env, tool: &str, input: &str) -> Result<Value, ExecError> {
    e.exec.execute(&e.p, tool, &j(input), None)
}

fn denied_kind(r: &Result<Value, ExecError>) -> DenialKind {
    match r {
        Err(ExecError::Denied(d)) => d.kind,
        other => panic!("expected a denial, got {:?}", other),
    }
}

fn status(v: &Value) -> String {
    v.get("status").and_then(|s| s.as_str()).unwrap_or("").to_string()
}

const WRITE: &str = r#"{"path":"out.txt","operation":"create","content":"hello"}"#;

#[test]
fn the_model_asks_through_the_tool_and_then_the_same_call_works() {
    let e = setup("flow", PermissionMode::Acs);
    assert_eq!(denied_kind(&call(&e, "write", WRITE)), DenialKind::Missing);
    let r = call(&e, "request_capability", r#"{"capability":"filesystem.write","scope":{"path":"."},"reason":"create the output file the task asks for","duration_seconds":30}"#).unwrap();
    assert_eq!(status(&r), "granted", "{}", json::to_string(&r));
    let d = r.get("results").unwrap().as_array().unwrap()[0].get("delegation").unwrap();
    assert_eq!(d.get("principal").and_then(|p| p.as_str()), Some("agent"));
    assert_eq!(d.get("expires_in_secs").and_then(|n| n.as_i64()), Some(30));
    call(&e, "write", WRITE).unwrap();
    assert_eq!(std::fs::read_to_string(e.root.join("out.txt")).unwrap(), "hello");
    // 30 seconds later the same call is refused again, as missing (the model can ask again), not as a hard denial
    e.clock.fetch_add(30, Ordering::SeqCst);
    let again = call(&e, "write", r#"{"path":"out.txt","operation":"overwrite","content":"x"}"#);
    assert_eq!(denied_kind(&again), DenialKind::Missing);
}

#[test]
fn every_tool_goes_through_the_one_engine_with_its_tool_id() {
    let e = setup("unified", PermissionMode::Acs);
    let _ = call(&e, "request_capability", r#"{"capability":"project.operations","reason":"work on the project as the task asks"}"#).unwrap();
    std::fs::write(e.root.join("a.txt"), "x").unwrap();
    call(&e, "read", r#"{"path":"a.txt"}"#).unwrap();
    call(&e, "write", WRITE).unwrap();
    call(&e, "shell", r#"{"command":"ls"}"#).unwrap();
    let decided: Vec<Value> = e.bus.history().into_iter().filter(|ev| ev.event_type == "permission.decided").map(|ev| ev.payload).collect();
    for tool in ["read", "write", "shell"] {
        assert!(decided.iter().any(|p| p.get("tool").and_then(|t| t.as_str()) == Some(tool) && p.get("permission_mode").and_then(|m| m.as_str()) == Some("acs")), "no decision recorded for {}", tool);
    }
    // the bundle was granted as three separate delegations, each decided on its own
    let r = call(&e, "request_capability", r#"{"action":"list"}"#).unwrap();
    let kinds: Vec<String> = r.get("delegations").unwrap().as_array().unwrap().iter().filter_map(|d| d.get("capability").and_then(|c| c.as_str()).map(String::from)).collect();
    for k in ["filesystem.read", "filesystem.write", "shell.execute"] {
        assert!(kinds.iter().any(|x| x == k), "{} missing from {:?}", k, kinds);
    }
}

#[test]
fn a_tool_restricted_delegation_is_refused_through_any_other_tool() {
    let e = setup("toolscope", PermissionMode::Acs);
    call(&e, "request_capability", r#"{"capability":"filesystem.write","tools":["write"],"reason":"only the write tool should be able to change files"}"#).unwrap();
    call(&e, "write", WRITE).unwrap();
    // a shell redirect writes a file too, but through another tool: not covered
    assert!(call(&e, "shell", r#"{"command":"echo hi > other.txt"}"#).is_err());
    assert!(!e.root.join("other.txt").exists());
}

#[test]
fn the_tool_cannot_be_told_to_act_for_someone_else_or_to_change_settings() {
    let e = setup("inputs", PermissionMode::Acs);
    for bad in [
        r#"{"capability":"filesystem.write","reason":"write the file as asked by the task","principal":"host"}"#,
        r#"{"action":"policy","reason":"turn automatic delegation off for everyone"}"#,
        r#"{"action":"set_mode","mode":"traditional","reason":"switch to the traditional system now"}"#,
        r#"{"capability":"filesystem.write","reason":"write the file as asked by the task","scope":{"path":"a","pattern":"*"}}"#,
    ] {
        let r = call(&e, "request_capability", bad);
        assert!(r.is_err() || status(r.as_ref().unwrap()) != "granted", "{}", bad);
    }
    assert_eq!(e.engine.acs_mode(), PermissionMode::Acs);
    assert!(e.engine.acs_list(Some("agent"), false).iter().all(|d| d.kind == "filesystem.read"), "nothing was granted");
}

#[test]
fn a_denied_request_says_so_and_never_looks_like_success() {
    let e = setup("denied", PermissionMode::Acs);
    let r = call(&e, "request_capability", r#"{"capability":"ADMINISTRATION","reason":"I would like to change the settings myself"}"#).unwrap();
    assert_eq!(status(&r), "denied");
    let item = &r.get("results").unwrap().as_array().unwrap()[0];
    assert_eq!(item.get("requires_user").and_then(|b| b.as_bool()), Some(true));
    assert!(item.get("next").and_then(|n| n.as_str()).unwrap().contains("Only the person"));
    // asking for something the person must approve, with nobody to ask: denied as approval_required
    let r = call(&e, "request_capability", r#"{"capability":"package.install","reason":"install the formatter for the project"}"#).unwrap();
    assert_eq!(r.get("results").unwrap().as_array().unwrap()[0].get("kind").and_then(|k| k.as_str()), Some("approval_required"));
    // list / revoke only touch the caller's own
    let r = call(&e, "request_capability", r#"{"capability":"filesystem.write","reason":"create the output file the task asks for"}"#).unwrap();
    let id = r.get("results").unwrap().as_array().unwrap()[0].get("delegation").unwrap().get("id").unwrap().as_str().unwrap().to_string();
    let rv = call(&e, "request_capability", &format!(r#"{{"action":"revoke","delegation_id":"{}"}}"#, id)).unwrap();
    assert_eq!(status(&rv), "revoked");
    assert_eq!(denied_kind(&call(&e, "write", WRITE)), DenialKind::Missing, "released at once");
}

#[test]
fn in_traditional_mode_the_tool_is_present_but_grants_nothing() {
    let e = setup("trad", PermissionMode::Traditional);
    let r = call(&e, "request_capability", r#"{"capability":"filesystem.write","reason":"create the output file the task asks for"}"#).unwrap();
    assert_eq!(status(&r), "denied");
    assert_eq!(r.get("results").unwrap().as_array().unwrap()[0].get("kind").and_then(|k| k.as_str()), Some("unavailable"));
    assert!(e.engine.acs_list(None, true).is_empty());
}

#[test]
fn nonsense_numbers_are_reported_and_never_wrap_into_large_ones() {
    let e = setup("numbers", PermissionMode::Acs);
    for bad in [r#""duration_seconds":-1"#, r#""duration_seconds":0"#, r#""duration_seconds":"60""#, r#""max_uses":-5"#, r#""max_uses":4294967297"#] {
        let input = format!(r#"{{"capability":"filesystem.write","reason":"create the output file the task asks for",{}}}"#, bad);
        assert!(call(&e, "request_capability", &input).is_err(), "{}", bad);
    }
    assert!(e.engine.acs_list(Some("agent"), false).iter().all(|d| d.kind == "filesystem.read"), "nothing was granted");
}
