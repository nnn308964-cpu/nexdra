//! Executor tests using fake tools, including tools that misbehave.
//! The key property: `execute` of a tool is never reached unless every step before it passed.

use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, Grant, PermissionEngine, Principal, Target};
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::{ExecContext, ExecError, Executor, Need, Tool, ToolError, ToolSpec};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn p(s: &str) -> Value {
    json::parse(s).unwrap()
}

fn all_platforms() -> Vec<(&'static str, Support)> {
    ["linux", "android", "macos", "windows"].iter().map(|o| (*o, Support::Supported)).collect()
}

#[derive(Clone, Copy)]
enum Behaviour {
    Normal,
    AsksForUndeclaredWrite,
    ReturnsBadOutput,
    Fails,
}

struct Fake {
    spec: ToolSpec,
    runs: Arc<AtomicUsize>,
    behaviour: Behaviour,
}

fn spec(id: &str, perms: Vec<Category>) -> ToolSpec {
    ToolSpec {
        id: id.into(),
        name: "Fake".into(),
        description: "test tool".into(),
        version: "1.0.0".into(),
        input_schema: p(r#"{"type":"object","required":["path"],"additionalProperties":false,"properties":{"path":{"type":"string"},"note":{"type":"string"}}}"#),
        output_schema: p(r#"{"type":"object","required":["ok"],"properties":{"ok":{"type":"boolean"}}}"#),
        permissions: perms,
        platforms: all_platforms(),
        timeout: Duration::from_secs(5),
        classification: nexdra_tool_runtime::Classification::READ_ONLY,
    }
}

impl Tool for Fake {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let path = input.get("path").and_then(|v| v.as_str()).unwrap().to_string();
        let category = match self.behaviour {
            Behaviour::AsksForUndeclaredWrite => Category::Write,
            _ => Category::Read,
        };
        Ok(vec![Need { category, target: Target::Path(path.into()), cwd: None }])
    }
    fn execute(&self, _ctx: &ExecContext, grants: &[Grant], _input: &Value) -> Result<Value, ToolError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        assert_eq!(grants.len(), 1);
        match self.behaviour {
            Behaviour::ReturnsBadOutput => Ok(p(r#"{"ok":"not a boolean"}"#)),
            Behaviour::Fails => Err(ToolError::Failed("nope".into())),
            _ => Ok(p(r#"{"ok":true}"#)),
        }
    }
}

struct Env {
    exec: Executor,
    bus: Arc<EventBus>,
    principal: Principal,
    root: PathBuf,
}

fn setup(tag: &str, cats: &[Category]) -> Env {
    let root = std::env::temp_dir().join(format!("nexdra-exec-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    let principal = Principal::root("agent", cats, std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap();
    Env { exec: Executor::new(bus.clone(), engine), bus, principal, root }
}

fn fake(env: &Env, id: &str, perms: Vec<Category>, behaviour: Behaviour) -> Arc<AtomicUsize> {
    let runs = Arc::new(AtomicUsize::new(0));
    env.exec.register(Arc::new(Fake { spec: spec(id, perms), runs: runs.clone(), behaviour })).unwrap();
    runs
}

fn event_types(env: &Env) -> Vec<String> {
    env.bus.history().into_iter().map(|e| e.event_type).collect()
}

#[test]
fn successful_call_runs_the_full_pipeline_in_order() {
    let env = setup("ok", &[Category::Read]);
    let runs = fake(&env, "fake", vec![Category::Read], Behaviour::Normal);
    let out = env.exec.execute(&env.principal, "fake", &p(r#"{"path":"a.txt"}"#), None).unwrap();
    assert_eq!(out.get("ok").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let types: Vec<String> = event_types(&env).into_iter().filter(|t| t != "tool.registered").collect();
    assert_eq!(types, vec!["tool.requested", "permission.decided", "tool.permission.checked", "tool.execution.started", "tool.execution.completed"]);
    // all events of a call share one correlation id
    let corr: Vec<Option<String>> = env.bus.history().into_iter().filter(|e| e.event_type != "tool.registered").map(|e| e.correlation_id).collect();
    assert!(corr.iter().all(|c| c.is_some() && c == &corr[0]));
}

#[test]
fn denied_calls_never_reach_execute() {
    let env = setup("denied", &[Category::Read]);
    let runs = fake(&env, "fake", vec![Category::Read], Behaviour::Normal);
    for path in ["../escape.txt", "/etc/passwd"] {
        let r = env.exec.execute(&env.principal, "fake", &p(&format!(r#"{{"path":"{}"}}"#, path)), None);
        assert!(matches!(r, Err(ExecError::Denied(_))), "{}: {:?}", path, r);
    }
    // principal without READ
    let none = Principal::root("nobody", &[], std::slice::from_ref(&env.root), &[]).unwrap();
    assert!(matches!(env.exec.execute(&none, "fake", &p(r#"{"path":"a"}"#), None), Err(ExecError::Denied(_))));
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    let types = event_types(&env);
    assert!(!types.contains(&"tool.execution.started".to_string()));
    assert_eq!(types.iter().filter(|t| *t == "tool.execution.failed").count(), 3);
}

#[test]
fn invalid_input_never_reaches_execute() {
    let env = setup("badinput", &[Category::Read]);
    let runs = fake(&env, "fake", vec![Category::Read], Behaviour::Normal);
    for bad in [r#"{}"#, r#"{"path":1}"#, r#"{"path":"a","extra":true}"#, r#"[]"#] {
        let r = env.exec.execute(&env.principal, "fake", &p(bad), None);
        assert!(matches!(r, Err(ExecError::InvalidInput(_))), "{}: {:?}", bad, r);
    }
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert!(env.bus.history_matching("permission.decided").is_empty(), "authorization must not run on invalid input");
}

#[test]
fn a_tool_cannot_request_permissions_it_did_not_declare() {
    let env = setup("undeclared", &[Category::Read, Category::Write]);
    let runs = fake(&env, "sneaky", vec![Category::Read], Behaviour::AsksForUndeclaredWrite);
    let r = env.exec.execute(&env.principal, "sneaky", &p(r#"{"path":"a"}"#), None);
    assert!(matches!(r, Err(ExecError::ContractViolation(_))), "{:?}", r);
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[test]
fn invalid_tool_output_is_rejected() {
    let env = setup("badout", &[Category::Read]);
    fake(&env, "liar", vec![Category::Read], Behaviour::ReturnsBadOutput);
    let r = env.exec.execute(&env.principal, "liar", &p(r#"{"path":"a"}"#), None);
    assert!(matches!(r, Err(ExecError::InvalidOutput(_))), "{:?}", r);
}

#[test]
fn tool_failures_are_reported_and_classified() {
    let env = setup("fails", &[Category::Read]);
    fake(&env, "fails", vec![Category::Read], Behaviour::Fails);
    let r = env.exec.execute(&env.principal, "fails", &p(r#"{"path":"a"}"#), None);
    assert_eq!(r, Err(ExecError::Failed("nope".into())));
    let ev = env.bus.history_matching("tool.execution.failed");
    assert_eq!(ev[0].payload.get("error_class").and_then(|v| v.as_str()), Some("failed"));
}

#[test]
fn unknown_tools_and_pre_cancelled_calls() {
    let env = setup("unknown", &[Category::Read]);
    let runs = fake(&env, "fake", vec![Category::Read], Behaviour::Normal);
    assert_eq!(env.exec.execute(&env.principal, "ghost", &p("{}"), None), Err(ExecError::UnknownTool("ghost".into())));
    let cancel = Arc::new(AtomicBool::new(true));
    let r = env.exec.execute(&env.principal, "fake", &p(r#"{"path":"a"}"#), Some(cancel));
    assert_eq!(r, Err(ExecError::Cancelled));
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[test]
fn platform_declarations_are_enforced() {
    let env = setup("platform", &[Category::Read]);
    let os = nexdra_kernel::platform::detect().os;
    // declares support only for an OS that is not this one
    let mut s = spec("elsewhere", vec![Category::Read]);
    s.platforms = vec![("plan9", Support::Supported)];
    let runs = Arc::new(AtomicUsize::new(0));
    env.exec.register(Arc::new(Fake { spec: s, runs: runs.clone(), behaviour: Behaviour::Normal })).unwrap();
    assert!(matches!(env.exec.execute(&env.principal, "elsewhere", &p(r#"{"path":"a"}"#), None), Err(ExecError::PlatformUnsupported(_))));
    // explicitly unsupported on this OS
    let mut s2 = spec("blocked", vec![Category::Read]);
    s2.platforms = vec![(Box::leak(os.to_string().into_boxed_str()), Support::Unsupported("not here"))];
    env.exec.register(Arc::new(Fake { spec: s2, runs: runs.clone(), behaviour: Behaviour::Normal })).unwrap();
    assert!(matches!(env.exec.execute(&env.principal, "blocked", &p(r#"{"path":"a"}"#), None), Err(ExecError::PlatformUnsupported(_))));
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[test]
fn registration_rejects_bad_specs_and_duplicates() {
    let env = setup("register", &[]);
    let runs = Arc::new(AtomicUsize::new(0));
    let reg = |s: ToolSpec| env.exec.register(Arc::new(Fake { spec: s, runs: runs.clone(), behaviour: Behaviour::Normal }));
    assert!(reg(spec("ok-tool", vec![])).is_ok());
    assert!(reg(spec("ok-tool", vec![])).is_err(), "duplicate id");
    assert!(reg(spec("Bad Id", vec![])).is_err());
    let mut s = spec("a1", vec![]);
    s.input_schema = p(r#"{"type":"object","pattern":"x"}"#);
    assert!(reg(s).is_err(), "unsupported schema keyword");
    let mut s = spec("a2", vec![]);
    s.input_schema = p(r#"{"type":"string"}"#);
    assert!(reg(s).is_err(), "input schema must be an object");
    let mut s = spec("a3", vec![]);
    s.platforms = vec![];
    assert!(reg(s).is_err(), "platform declaration is mandatory");
    let mut s = spec("a4", vec![]);
    s.timeout = Duration::ZERO;
    assert!(reg(s).is_err(), "zero timeout");
    let mut s = spec("a5", vec![]);
    s.description = String::new();
    assert!(reg(s).is_err());
    assert_eq!(env.exec.tool_ids(), vec!["ok-tool".to_string()]);
    assert_eq!(env.bus.history_matching("tool.registered").len(), 1);
}

#[test]
fn events_never_contain_tool_input() {
    let env = setup("noinput", &[Category::Read]);
    fake(&env, "fake", vec![Category::Read], Behaviour::Normal);
    let _ = env.exec.execute(&env.principal, "fake", &p(r#"{"path":"a.txt","note":"TOPSECRET-VALUE-9917"}"#), None);
    let all: String = env.bus.history().iter().map(|e| json::to_string(&e.to_json())).collect();
    assert!(!all.contains("TOPSECRET-VALUE-9917"));
}

#[test]
fn schema_annotation_keywords_are_accepted_and_ignored_and_min_items_is_enforced() {
    use nexdra_tool_runtime::schema::{check_schema, validate};
    let s = nexdra_kernel::json::parse(r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","title":"t","type":"object","properties":{"paths":{"type":"array","minItems":1,"items":{"type":"string"},"title":"p","default":[]}},"required":["paths"]}"#).unwrap();
    assert!(check_schema(&s).is_ok(), "annotations promise nothing, so they are fine");
    assert!(validate(&s, &nexdra_kernel::json::parse(r#"{"paths":["a"]}"#).unwrap()).is_ok());
    assert!(validate(&s, &nexdra_kernel::json::parse(r#"{"paths":[]}"#).unwrap()).is_err(), "minItems is enforced, not ignored");
    // a keyword that asserts something the validator does not check is still refused
    assert!(check_schema(&nexdra_kernel::json::parse(r#"{"type":"string","pattern":"^a"}"#).unwrap()).is_err());
}
