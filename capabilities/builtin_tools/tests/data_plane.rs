//! Data-plane scenarios through the real executor: large shell output is stored as an artifact and
//! only a bounded summary plus a reference travels on the control plane.

use nexdra_builtin_tools::output::ArtifactTarget;
use nexdra_builtin_tools::register_all_with_artifacts;
use nexdra_kernel::artifacts::{ArtifactLimits, ArtifactManager};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::{ExecError, Executor};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct Env {
    exec: Executor,
    bus: Arc<EventBus>,
    mgr: Arc<ArtifactManager>,
    root: PathBuf,
    store: PathBuf,
    principal: Principal,
}

fn setup(tag: &str, limits: ArtifactLimits) -> Env {
    let base = std::env::temp_dir().join(format!("nexdra-dp-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("workspace");
    let store = root.join(".nexdra").join("artifacts");
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let bus = Arc::new(EventBus::new());
    let mgr = ArtifactManager::open(&store, bus.clone(), limits).unwrap();
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.protect_path(mgr.root()).unwrap();
    engine.set_approver(Some(Arc::new(|_| true))); // approvals are covered elsewhere; here every non-denied command runs
    let exec = Executor::new(bus.clone(), engine.clone());
    register_all_with_artifacts(&exec, ArtifactTarget { manager: mgr.clone(), session: "s1".into() }).unwrap();
    let principal = Principal::root("agent", &[Category::Read, Category::Write, Category::Execute], std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap();
    let store = mgr.root().to_path_buf();
    Env { exec, bus, mgr, root, store, principal }
}

fn obj(pairs: &[(&str, Value)]) -> Value {
    pairs.iter().fold(Value::obj(), |o, (k, v)| o.with(k, v.clone()))
}
fn s(x: &str) -> Value {
    Value::str(x)
}
fn n(x: i64) -> Value {
    Value::Num(x as f64)
}
fn f<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k).unwrap_or_else(|| panic!("missing {} in {}", k, json::to_string(v)))
}
fn shell(env: &Env, cmd: &str) -> Result<Value, ExecError> {
    env.exec.execute(&env.principal, "shell", &obj(&[("command", s(cmd))]), None)
}
fn art(env: &Env, input: &[(&str, Value)]) -> Result<Value, ExecError> {
    env.exec.execute(&env.principal, "artifact", &obj(input), None)
}

#[test]
fn killer_ten_thousand_lines_become_a_reference_and_a_small_summary() {
    let env = setup("killer", ArtifactLimits::default());
    let r = shell(&env, "seq 1 10000").unwrap();
    let text = json::to_string(&r);
    assert!(text.len() < 8 * 1024, "control-plane result must stay small, was {} bytes", text.len());
    assert_eq!(f(&r, "stdout_lines").as_i64(), Some(10_000));
    assert_eq!(f(&r, "stdout_bytes").as_i64(), Some(48_894));
    assert_eq!(f(&r, "exit_code").as_i64(), Some(0));
    let reference = f(&r, "stdout_ref").as_str().unwrap().to_string();
    assert!(reference.starts_with("artifact://s1/art_"));
    assert!(f(&r, "stdout").as_str().unwrap().ends_with("10000\n"), "preview is the tail");

    // the full content is still reachable, piece by piece
    let mid = art(&env, &[("ref", s(&reference)), ("operation", s("lines")), ("start", n(5000)), ("count", n(3))]).unwrap();
    let lines: Vec<&str> = f(&mid, "lines").as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(lines, vec!["5000", "5001", "5002"]);
    let tail = art(&env, &[("ref", s(&reference)), ("operation", s("tail")), ("count", n(2))]).unwrap();
    assert_eq!(f(&tail, "lines").as_array().unwrap().len(), 2);
    let hit = art(&env, &[("ref", s(&reference)), ("operation", s("search")), ("patterns", Value::Arr(vec![s("7777")]))]).unwrap();
    let first = &f(&hit, "hits").as_array().unwrap()[0];
    assert_eq!(f(first, "line").as_i64(), Some(7777));
    let info = art(&env, &[("ref", s(&reference)), ("operation", s("info"))]).unwrap();
    assert_eq!(f(f(&info, "info"), "lines").as_i64(), Some(10_000));

    // no event ever carried the output
    for e in env.bus.history() {
        let t = json::to_string(&e.to_json());
        assert!(t.len() < 4096, "event {} is {} bytes", e.event_type, t.len());
        assert!(!t.contains("5001"), "event {} leaked output", e.event_type);
    }
}

#[test]
fn small_output_stays_inline_and_creates_no_artifact() {
    let env = setup("small", ArtifactLimits::default());
    let r = shell(&env, "echo hello").unwrap();
    assert_eq!(f(&r, "stdout").as_str(), Some("hello\n"));
    assert!(r.get("stdout_ref").is_none());
    assert_eq!(env.mgr.usage(), (0, 0));
}

#[test]
fn stderr_is_spilled_independently_and_errors_are_highlighted() {
    let env = setup("stderr", ArtifactLimits::default());
    let r = shell(&env, "i=0; while [ $i -lt 3000 ]; do echo \"note $i\" >&2; i=$((i+1)); done; echo 'error: build failed' >&2; echo done").unwrap();
    assert_eq!(f(&r, "stdout").as_str(), Some("done\n"));
    assert!(r.get("stdout_ref").is_none());
    assert!(f(&r, "stderr_ref").as_str().is_some());
    let hl = f(&r, "stderr_highlights").as_array().unwrap();
    assert!(hl.iter().any(|h| h.as_str().unwrap().contains("build failed")));
}

#[test]
fn the_store_is_unreachable_by_path_even_inside_the_workspace() {
    let env = setup("protect", ArtifactLimits::default());
    let r = shell(&env, "seq 1 10000").unwrap();
    let reference = f(&r, "stdout_ref").as_str().unwrap().to_string();
    let id = reference.rsplit('/').next().unwrap();
    let file = env.store.join("s1").join(format!("{}.bin", id));
    assert!(file.exists());
    let rel = file.strip_prefix(&env.root).unwrap().to_string_lossy().into_owned();
    for (tool, input) in [("read", obj(&[("path", s(&rel))])), ("write", obj(&[("path", s(&rel)), ("operation", s("overwrite")), ("content", s("x"))]))] {
        let r = env.exec.execute(&env.principal, tool, &input, None);
        assert!(matches!(r, Err(ExecError::Denied(_))), "{} -> {:?}", tool, r);
    }
    let r = shell(&env, &format!("cat {}", rel));
    assert!(matches!(r, Err(ExecError::Denied(_))), "{:?}", r);
    assert_eq!(std::fs::read(&file).unwrap().len(), 48_894, "content untouched");
}

#[test]
fn artifact_tool_rejects_malformed_and_foreign_references() {
    let env = setup("refs", ArtifactLimits::default());
    for bad in ["../../etc/passwd", "/etc/passwd", "artifact://s1/../x", "file:///etc/passwd"] {
        let r = art(&env, &[("ref", s(bad)), ("operation", s("info"))]);
        assert!(matches!(r, Err(ExecError::Denied(_))), "{} -> {:?}", bad, r);
    }
    let other = env.mgr.save("other-session", "text/plain", b"secret").unwrap();
    let r = art(&env, &[("ref", s(&other.reference)), ("operation", s("info"))]);
    assert!(matches!(r, Err(ExecError::Failed(m)) if m.contains("another session")), "foreign session");
}

#[test]
fn cancel_keeps_partial_output_by_reference() {
    let env = setup("cancel", ArtifactLimits::default());
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        c2.store(true, Ordering::SeqCst);
    });
    let r = env.exec.execute(&env.principal, "shell", &obj(&[("command", s("seq 1 20000; sleep 30"))]), Some(cancel));
    t.join().unwrap();
    match r {
        Err(ExecError::Interrupted { reason, partial }) => {
            assert_eq!(reason, "cancelled");
            assert_eq!(f(&partial, "stdout_lines").as_i64(), Some(20_000));
            assert!(f(&partial, "stdout_ref").as_str().is_some());
        }
        other => panic!("expected Interrupted, got {:?}", other),
    }
}

#[test]
fn storage_limit_is_reported_not_silent() {
    let limits = ArtifactLimits { max_artifact_bytes: 30_000, ..ArtifactLimits::default() };
    let env = setup("limit", limits);
    let r = shell(&env, "seq 1 10000").unwrap();
    assert_eq!(f(&r, "stdout_truncated").as_bool(), Some(true));
    assert!(f(&r, "stdout_store_error").as_str().unwrap().contains("exceed"));
    assert_eq!(f(&r, "stdout_bytes").as_i64(), Some(48_894), "full size is still reported");
    let reference = f(&r, "stdout_ref").as_str().unwrap();
    assert!(env.mgr.info("s1", reference).unwrap().size <= 30_000);
}

#[test]
fn a_shell_command_inherits_only_the_allowlisted_variables() {
    let env = setup("envlist", ArtifactLimits::default());
    // SAFETY: tests in this file do not read these variables concurrently.
    unsafe {
        std::env::set_var("HOME", "/nexdra-test-home");
        std::env::set_var("NEXDRA_API_KEY", "must-not-leak");
        std::env::set_var("OPENROUTER_API_KEY", "must-not-leak");
    }
    let r = shell(&env, "printenv").unwrap();
    let out = nexdra_kernel::json::to_string(&r);
    assert!(out.contains("HOME=/nexdra-test-home"), "{}", out);
    assert!(!out.contains("must-not-leak") && !out.contains("API_KEY"), "credentials must not reach commands: {}", out);
}
