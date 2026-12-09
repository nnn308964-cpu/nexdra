//! Harness-first discovery in the real agent loop: the model starts with the meta-tool only, a tool must be loaded
//! (schema + skill together) before it can be called, and loading never bypasses authorization.

use nexdra_agent_loop::{Agent, AgentConfig, ModelClient, ModelError, ModelReply, Outcome, ToolCallRequest};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::catalog::{Catalog, DiscoverTool, ToolSource};
use nexdra_tool_runtime::Executor;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Scripted {
    replies: Mutex<VecDeque<Result<ModelReply, ModelError>>>,
    requests: Mutex<Vec<Value>>,
}

impl ModelClient for Scripted {
    fn generate(&self, _req: &Value, request: &Value, _c: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
        self.requests.lock().unwrap().push(request.clone());
        self.replies.lock().unwrap().pop_front().unwrap_or_else(|| Err(ModelError { message: "script exhausted".into(), retryable: false }))
    }
}

fn reply(calls: &[(&str, &str, Value)], text: &str) -> Result<ModelReply, ModelError> {
    Ok(ModelReply {
        text: text.into(),
        tool_calls: calls.iter().map(|(id, n, a)| ToolCallRequest { id: id.to_string(), name: n.to_string(), arguments: a.clone(), provider_meta: None }).collect(),
        finish_reason: if calls.is_empty() { "stop" } else { "tool_calls" }.into(),
        input_tokens: Some(10),
        output_tokens: Some(5),
        model: "scripted/m".into(),
        model_changed: false,
        cached_tokens: None,
        reasoning_summary: None,
    })
}

fn o(pairs: &[(&str, &str)]) -> Value {
    pairs.iter().fold(Value::obj(), |v, (k, x)| v.with(k, Value::str(x)))
}

struct Env {
    agent: Agent,
    model: Arc<Scripted>,
    root: PathBuf,
    cat: Arc<Catalog>,
}

fn env(tag: &str, cats: &[Category], replies: Vec<Result<ModelReply, ModelError>>) -> Env {
    let base = std::env::temp_dir().join(format!("nexdra-disc-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("ws");
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(|_| true)));
    let exec = Arc::new(Executor::new(bus.clone(), engine));
    nexdra_builtin_tools::register_all(&exec).unwrap();
    let cat = Catalog::new();
    cat.add_source(Arc::new(ToolSource::new(exec.clone(), "builtin")));
    exec.register(Arc::new(DiscoverTool::new(cat.clone()))).unwrap();
    let principal = Arc::new(Principal::root("agent", cats, std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap());
    let model = Arc::new(Scripted { replies: Mutex::new(replies.into()), requests: Mutex::new(vec![]) });
    let config = AgentConfig { retry_backoff: Duration::from_millis(5), system_prompt: "test".into(), catalog: Some(cat.clone()), ..AgentConfig::default() };
    Env { agent: Agent { exec, principal, model: model.clone(), bus, config }, model, root, cat }
}

fn run(e: &Env, req: &str) -> nexdra_agent_loop::AgentRun {
    e.agent.run(req, Arc::new(AtomicBool::new(false)))
}

fn tool_names(request: &Value) -> Vec<String> {
    request.get("tools").and_then(|t| t.as_array()).unwrap().iter().map(|t| t.get("name").unwrap().as_str().unwrap().to_string()).collect()
}

fn tool_messages(request: &Value) -> Vec<String> {
    request
        .get("messages")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("tool"))
        .map(|m| m.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string())
        .collect()
}

const RW: [Category; 2] = [Category::Read, Category::Write];

#[test]
fn a_fresh_run_offers_only_the_discovery_tool() {
    let e = env("fresh", &RW, vec![reply(&[], "hello")]);
    let r = run(&e, "hi");
    assert_eq!(r.outcome, Outcome::Completed);
    assert_eq!(tool_names(&e.model.requests.lock().unwrap()[0]), vec!["discover_capabilities"], "no ordinary tool schema in the first context");
}

#[test]
fn an_unloaded_tool_is_refused_without_running_and_the_result_says_how_to_load_it() {
    let e = env(
        "refuse",
        &RW,
        vec![reply(&[("c1", "write", Value::obj().with("path", Value::str("x.txt")).with("operation", Value::str("create")).with("content", Value::str("hi")))], ""), reply(&[], "ok")],
    );
    run(&e, "make a file");
    assert!(!e.root.join("x.txt").exists(), "an unloaded tool must not run");
    let second = tool_messages(&e.model.requests.lock().unwrap()[1]);
    assert!(second[0].contains("is not loaded") && second[0].contains("discover_capabilities"), "{:?}", second);
}

#[test]
fn search_then_load_then_call_works_and_the_schema_and_skill_arrive_together() {
    std::fs::create_dir_all(std::env::temp_dir()).ok();
    let e = env(
        "flow",
        &RW,
        vec![
            reply(&[("d1", "discover_capabilities", o(&[("action", "search"), ("query", "read a file")]))], ""),
            reply(&[("d2", "discover_capabilities", o(&[("action", "load"), ("id", "read")]))], ""),
            reply(&[("r1", "read", o(&[("path", "notes.txt")]))], ""),
            reply(&[], "it says hello"),
        ],
    );
    std::fs::write(e.root.join("notes.txt"), "hello-contents").unwrap();
    let r = run(&e, "what is in notes.txt?");
    assert_eq!(r.outcome, Outcome::Completed, "{:?}", r.outcome);
    let reqs = e.model.requests.lock().unwrap();
    assert_eq!(tool_names(&reqs[1]), vec!["discover_capabilities"], "searching loaded nothing");
    assert_eq!(tool_names(&reqs[2]), vec!["discover_capabilities", "read"], "only the selected tool joined");
    let load_result = &tool_messages(&reqs[2])[1];
    assert!(load_result.contains("input_schema") && load_result.contains("# read (tool version 1.x)"), "schema and skill in ONE result: {}", load_result);
    assert!(tool_messages(&reqs[3])[2].contains("hello-contents"));
    assert_eq!(e.cat.loaded(), vec!["read"]);
}

#[test]
fn loading_a_tool_does_not_authorize_it() {
    // The principal holds READ only: write can be found and loaded, but the call is still denied by the engine.
    let e = env(
        "authz",
        &[Category::Read],
        vec![
            reply(&[("d", "discover_capabilities", o(&[("action", "load"), ("id", "write")]))], ""),
            reply(&[("w", "write", Value::obj().with("path", Value::str("y.txt")).with("operation", Value::str("create")).with("content", Value::str("x")))], ""),
            reply(&[], "done"),
        ],
    );
    run(&e, "write y");
    assert!(!e.root.join("y.txt").exists(), "a loaded tool is still subject to the permission engine");
    let last = tool_messages(&e.model.requests.lock().unwrap()[2]);
    assert!(last[1].to_lowercase().contains("denied") || last[1].to_lowercase().contains("not permitted") || last[1].to_lowercase().contains("permission"), "{:?}", last);
}

#[test]
fn reloading_does_not_repeat_the_schema_or_skill_in_context() {
    let load = || reply(&[("d", "discover_capabilities", o(&[("action", "load"), ("id", "read")]))], "");
    let e = env("dedup", &RW, vec![load(), load(), reply(&[], "ok")]);
    run(&e, "x");
    let reqs = e.model.requests.lock().unwrap();
    let msgs = tool_messages(&reqs[2]);
    assert!(msgs[0].contains("input_schema"));
    assert!(msgs[1].contains("already_loaded") && !msgs[1].contains("input_schema"), "{}", msgs[1]);
}

#[test]
fn a_discovery_result_cannot_widen_what_the_run_may_use() {
    // allowed_tools still bounds the run even in discovery mode.
    let mut e = env("allow", &RW, vec![reply(&[("d", "discover_capabilities", o(&[("action", "load"), ("id", "write")]))], ""), reply(&[], "ok")]);
    e.agent.config.allowed_tools = Some(vec!["discover_capabilities".into(), "read".into()]);
    run(&e, "x");
    let reqs = e.model.requests.lock().unwrap();
    assert_eq!(tool_names(&reqs[1]), vec!["discover_capabilities"], "write is loaded but not allowed, so it is not offered");
}
