//! Cross-language protocol tests: the Rust host drives real Python and TypeScript module
//! processes, and all three decoders are checked against the shared conformance vectors.
//! Missing interpreters fail the tests loudly; nothing is silently skipped.

use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_kernel::process::{CallError, ModuleProcess, SpawnSpec};
use nexdra_kernel::protocol;
use nexdra_kernel::registry::Manifest;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::Once;
use std::time::{Duration, Instant};

const STARTUP: Duration = Duration::from_secs(10);
const CALL: Duration = Duration::from_secs(10);

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn fixture(dir: &str, file: &str) -> String {
    root().join("tests/contracts/fixtures").join(dir).join(file).to_string_lossy().into_owned()
}

fn init_env() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| std::env::set_var("NEXDRA_TEST_SECRET", "must-not-leak"));
}

fn python_program() -> String {
    for p in ["python3", "python"] {
        if Command::new(p).arg("--version").output().is_ok() {
            return p.to_string();
        }
    }
    panic!("no Python interpreter found (tried python3, python)");
}

#[derive(Clone, Copy, Debug)]
enum Lang {
    Python,
    TypeScript,
}

const LANGS: [Lang; 2] = [Lang::Python, Lang::TypeScript];

fn spec(lang: Lang) -> SpawnSpec {
    init_env();
    match lang {
        Lang::Python => SpawnSpec { program: python_program(), args: vec!["-I".into(), fixture("python_module", "main.py")], cwd: None, env: vec![("NEXDRA_TEST_EXPLICIT".into(), "1".into())] },
        Lang::TypeScript => SpawnSpec { program: "node".into(), args: vec![fixture("typescript_module", "main.ts")], cwd: None, env: vec![("NEXDRA_TEST_EXPLICIT".into(), "1".into())] },
    }
}

fn module_id(lang: Lang) -> &'static str {
    match lang {
        Lang::Python => "fixture-python",
        Lang::TypeScript => "fixture-typescript",
    }
}

fn started(lang: Lang) -> ModuleProcess {
    let mut p = ModuleProcess::spawn_unchecked(&spec(lang)).expect("spawn");
    p.handshake(Some(module_id(lang)), STARTUP).unwrap_or_else(|e| panic!("{:?} handshake failed: {} / stderr: {}", lang, e, p.stderr_tail()));
    p
}

fn params(pairs: &[(&str, Value)]) -> Value {
    pairs.iter().fold(Value::obj(), |o, (k, v)| o.with(k, v.clone()))
}

#[test]
fn handshake_reports_module_identity_and_methods() {
    for lang in LANGS {
        let mut p = ModuleProcess::spawn_unchecked(&spec(lang)).unwrap();
        let info = p.handshake(Some(module_id(lang)), STARTUP).unwrap();
        assert_eq!(info.module_id, module_id(lang));
        for m in ["echo", "hello", "shutdown"] {
            assert!(info.methods.contains(&m.to_string()), "{:?} missing method {}", lang, m);
        }
    }
}

#[test]
fn echo_roundtrips_structured_data() {
    for lang in LANGS {
        let mut p = started(lang);
        let payload = params(&[("text", Value::str("héllo 😀\nline2")), ("n", Value::Num(42.0)), ("list", Value::Arr(vec![Value::Bool(true), Value::Null, Value::Num(2.5)]))]);
        assert_eq!(p.request("echo", payload.clone(), CALL), Ok(payload), "{:?}", lang);
    }
}

#[test]
fn handshake_rejects_wrong_module_id_and_kills_process() {
    for lang in LANGS {
        let mut p = ModuleProcess::spawn_unchecked(&spec(lang)).unwrap();
        let err = p.handshake(Some("someone-else"), STARTUP).unwrap_err();
        assert!(matches!(err, CallError::Protocol(_)), "{:?}: {:?}", lang, err);
        assert!(!p.is_alive());
    }
}

#[test]
fn module_errors_are_reported_without_killing_the_module() {
    for lang in LANGS {
        let mut p = started(lang);
        match p.request("no_such_method", Value::obj(), CALL) {
            Err(CallError::Remote { code, .. }) => assert_eq!(code, "method_not_found"),
            other => panic!("{:?}: {:?}", lang, other),
        }
        match p.request("fail", Value::obj(), CALL) {
            Err(CallError::Remote { code, message }) => {
                assert_eq!(code, "handler_error");
                assert!(message.contains("deliberate failure"), "{}", message);
            }
            other => panic!("{:?}: {:?}", lang, other),
        }
        assert!(p.is_alive());
        assert!(p.request("echo", Value::obj(), CALL).is_ok(), "{:?} still usable", lang);
    }
}

#[test]
fn notifications_are_collected_before_the_response() {
    for lang in LANGS {
        let mut p = started(lang);
        let r = p.request("notify_then_reply", Value::obj(), CALL).unwrap();
        assert_eq!(r.get("done").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(p.notifications.len(), 2, "{:?}", lang);
        assert_eq!(p.notifications[0].0, "progress");
    }
}

#[test]
fn timeout_kills_the_module() {
    for lang in LANGS {
        let mut p = started(lang);
        let t = Instant::now();
        let r = p.request("sleep", params(&[("seconds", Value::Num(30.0))]), Duration::from_millis(300));
        assert_eq!(r, Err(CallError::Timeout), "{:?}", lang);
        assert!(t.elapsed() < Duration::from_secs(5), "{:?} took {:?}", lang, t.elapsed());
        assert!(!p.is_alive());
        assert_eq!(p.request("echo", Value::obj(), CALL), Err(CallError::Exited));
    }
}

#[test]
fn non_json_output_is_a_protocol_violation() {
    for lang in LANGS {
        let mut p = started(lang);
        let r = p.request("garbage", Value::obj(), CALL);
        assert!(matches!(r, Err(CallError::Protocol(_))), "{:?}: {:?}", lang, r);
        assert!(!p.is_alive());
    }
}

#[test]
fn mismatched_response_id_is_a_protocol_violation() {
    for lang in LANGS {
        let mut p = started(lang);
        let r = p.request("wrong_id", Value::obj(), CALL);
        assert!(matches!(r, Err(CallError::Protocol(_))), "{:?}: {:?}", lang, r);
        assert!(!p.is_alive());
    }
}

#[test]
fn oversized_response_is_rejected() {
    for lang in LANGS {
        let mut p = started(lang);
        let r = p.request("huge", Value::obj(), CALL);
        assert!(matches!(r, Err(CallError::Protocol(_))), "{:?}: {:?}", lang, r);
        assert!(!p.is_alive());
    }
}

#[test]
fn crash_is_reported_as_exit() {
    for lang in LANGS {
        let mut p = started(lang);
        assert_eq!(p.request("crash", Value::obj(), CALL), Err(CallError::Exited), "{:?}", lang);
        assert!(!p.is_alive());
    }
}

#[test]
fn child_environment_is_cleared_except_allowlist_and_explicit_vars() {
    for lang in LANGS {
        let mut p = started(lang);
        let names = Value::Arr(vec![Value::str("NEXDRA_TEST_SECRET"), Value::str("NEXDRA_TEST_EXPLICIT"), Value::str("PATH")]);
        let r = p.request("env", params(&[("names", names)]), CALL).unwrap();
        assert_eq!(r.get("NEXDRA_TEST_SECRET").and_then(|v| v.as_bool()), Some(false), "{:?} leaked env", lang);
        assert_eq!(r.get("NEXDRA_TEST_EXPLICIT").and_then(|v| v.as_bool()), Some(true), "{:?}", lang);
        assert_eq!(r.get("PATH").and_then(|v| v.as_bool()), Some(true), "{:?}", lang);
    }
}

#[test]
fn graceful_shutdown_is_prompt() {
    for lang in LANGS {
        let p = started(lang);
        let t = Instant::now();
        p.shutdown();
        assert!(t.elapsed() < Duration::from_secs(3), "{:?} shutdown took {:?}", lang, t.elapsed());
    }
}

#[test]
fn spawning_a_missing_program_fails_cleanly() {
    let s = SpawnSpec { program: "/definitely/not/a/program".into(), args: vec![], cwd: None, env: vec![] };
    assert!(matches!(ModuleProcess::spawn_unchecked(&s), Err(CallError::Spawn(_))));
}

#[test]
fn a_process_that_exits_immediately_fails_the_handshake() {
    let s = SpawnSpec { program: python_program(), args: vec!["-I".into(), "-c".into(), "pass".into()], cwd: None, env: vec![] };
    let mut p = ModuleProcess::spawn_unchecked(&s).unwrap();
    let r = p.handshake(None, STARTUP);
    assert!(matches!(r, Err(CallError::Exited) | Err(CallError::Io(_))), "{:?}", r);
}

#[test]
fn fixture_manifests_pass_registry_validation() {
    for dir in ["python_module", "typescript_module"] {
        let text = std::fs::read_to_string(fixture(dir, "manifest.json")).unwrap();
        let m = Manifest::from_json(&json::parse(&text).unwrap()).unwrap_or_else(|e| panic!("{}: {}", dir, e));
        assert!(!m.module_id.is_empty());
    }
}

#[derive(Debug)]
struct Vector {
    name: String,
    valid: bool,
    raw: String,
}

fn vectors() -> Vec<Vector> {
    let text = std::fs::read_to_string(root().join("protocols/conformance/messages.v1.jsonl")).unwrap();
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let v = json::parse(l).unwrap();
            Vector {
                name: v.get("name").and_then(|x| x.as_str()).unwrap().to_string(),
                valid: v.get("valid").and_then(|x| x.as_bool()).unwrap(),
                raw: v.get("raw").and_then(|x| x.as_str()).unwrap().to_string(),
            }
        })
        .collect()
}

#[test]
fn rust_decoder_matches_conformance_vectors() {
    let vs = vectors();
    assert!(vs.len() >= 40);
    for v in vs {
        assert_eq!(protocol::decode(&v.raw).is_ok(), v.valid, "vector '{}'", v.name);
    }
}

#[test]
fn python_decoder_matches_conformance_vectors() {
    let out = Command::new(python_program()).args(["-I", &root().join("tests/contracts/run_conformance.py").to_string_lossy()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn typescript_decoder_matches_conformance_vectors() {
    let out = Command::new("node").arg(root().join("tests/contracts/run_conformance.ts")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}

// ------------------------------------------------ gated spawning (Phase 3)

fn gate(cats: &[Category]) -> (PermissionEngine, Principal, Arc<EventBus>) {
    let root = std::env::temp_dir().join(format!("nexdra-spawn-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = PermissionEngine::new(bus.clone());
    let principal = Principal::root("host", cats, &[root], &[]).unwrap();
    (engine, principal, bus)
}

#[test]
fn spawning_a_module_requires_execute_and_approval() {
    for lang in LANGS {
        // no EXECUTE category: hard deny
        let (engine, none, _) = gate(&[]);
        let r = ModuleProcess::spawn_authorized(&engine, &none, &spec(lang), None);
        assert!(matches!(r, Err(CallError::Denied(_))), "{:?}", lang);
        // EXECUTE but no approver: interpreters are unknown programs, so approval is required and absent
        let (engine, p, bus) = gate(&[Category::Execute]);
        let r = ModuleProcess::spawn_authorized(&engine, &p, &spec(lang), None);
        assert!(matches!(r, Err(CallError::Denied(ref m)) if m.contains("approver")), "{:?}: {:?}", lang, r.err());
        // approver declines
        engine.set_approver(Some(Arc::new(|_| false)));
        assert!(matches!(ModuleProcess::spawn_authorized(&engine, &p, &spec(lang), None), Err(CallError::Denied(_))));
        // approver accepts: the module really starts and answers
        engine.set_approver(Some(Arc::new(|_| true)));
        let mut m = ModuleProcess::spawn_authorized(&engine, &p, &spec(lang), Some("mod-start")).unwrap();
        m.handshake(Some(module_id(lang)), STARTUP).unwrap();
        assert!(m.is_alive());
        // every attempt was recorded
        let decisions = bus.history_matching("permission.decided");
        assert_eq!(decisions.len(), 3, "{:?}", lang);
        assert_eq!(decisions[2].correlation_id.as_deref(), Some("mod-start"));
    }
}

#[test]
fn dangerous_module_commands_are_never_started() {
    let (engine, p, _) = gate(&[Category::Execute]);
    engine.set_approver(Some(Arc::new(|_| true)));
    let s = SpawnSpec { program: "sudo".into(), args: vec!["python3".into(), "x.py".into()], cwd: None, env: vec![] };
    assert!(matches!(ModuleProcess::spawn_authorized(&engine, &p, &s, None), Err(CallError::Denied(_))));
}

#[test]
fn module_working_directory_must_stay_inside_the_roots() {
    let (engine, p, _) = gate(&[Category::Execute]);
    engine.set_approver(Some(Arc::new(|_| true)));
    let mut s = spec(Lang::Python);
    s.cwd = Some(PathBuf::from("/"));
    assert!(matches!(ModuleProcess::spawn_authorized(&engine, &p, &s, None), Err(CallError::Denied(_))));
}
