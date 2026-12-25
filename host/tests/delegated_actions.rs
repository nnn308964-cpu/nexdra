//! A delegated child agent and the Approval Broker: what the person approved for the PARENT cannot be used by a child, a child's own
//! request asks the person again and is attributed to the child, and the parent's approval stays intact and usable once.
//! The model is a scripted stand-in (the loop, tools, permission engine, dispatcher and broker are the real ones).
use nexdra_agent_loop::{AgentConfig, ModelClient, ModelError, ModelReply, ToolCallRequest};
use nexdra_host::action_tool::{ExecuteActionTool, PrepareActionTool};
use nexdra_kernel::dispatch::Dispatcher;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::pending::Store;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_orchestration::{TaskLimits, TaskManager, TaskTool};
use nexdra_tool_runtime::Executor;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type BrainFn = Box<dyn Fn(&Value) -> Result<ModelReply, ModelError> + Send + Sync>;
struct Brain(BrainFn);
impl ModelClient for Brain {
    fn generate(&self, _r: &Value, request: &Value, _c: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
        (self.0)(request)
    }
}
fn reply(text: &str, calls: Vec<ToolCallRequest>) -> Result<ModelReply, ModelError> {
    Ok(ModelReply {
        text: text.into(),
        finish_reason: if calls.is_empty() { "stop" } else { "tool_calls" }.into(),
        tool_calls: calls,
        input_tokens: Some(5),
        output_tokens: Some(5),
        model: "brain".into(),
        model_changed: false,
        cached_tokens: None,
        reasoning_summary: None,
    })
}
fn call(id: &str, name: &str, args: Value) -> Vec<ToolCallRequest> {
    vec![ToolCallRequest { id: id.into(), name: name.into(), arguments: args, provider_meta: None }]
}
fn s(x: &str) -> Value {
    Value::str(x)
}
fn obj(p: &[(&str, Value)]) -> Value {
    let mut o = Value::obj();
    for (k, v) in p {
        o = o.with(k, v.clone());
    }
    o
}
fn tool_results(r: &Value) -> Vec<String> {
    r.get("messages").and_then(|m| m.as_array()).map(|m| m.iter().filter(|x| x.get("role").and_then(|r| r.as_str()) == Some("tool")).map(json::to_string).collect()).unwrap_or_default()
}
fn is_child(r: &Value) -> bool {
    json::to_string(r).contains("You are a sub-agent")
}

#[test]
fn a_child_agent_cannot_use_the_parents_approval_and_its_own_request_asks_the_person_again() {
    let dir = std::env::temp_dir().join(format!("nexdra-deleg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = std::fs::canonicalize(&dir).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    // The person: says yes to the first question only, and we record who each question was about.
    let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    let a2 = asked.clone();
    engine.set_approver(Some(Arc::new(move |req: &nexdra_kernel::permissions::ApprovalRequest| {
        let mut v = a2.lock().unwrap();
        v.push(req.principal_id.clone());
        v.len() == 1
    })));
    let exec = Arc::new(Executor::new(bus.clone(), engine.clone()));
    let ran = Arc::new(AtomicUsize::new(0));
    let e2 = engine.clone();
    let d = Arc::new(Dispatcher::new(Arc::new(Store::in_memory()), Box::new(move || e2.lockdown_on())));
    let r2 = ran.clone();
    d.register(
        "workspace.create_project",
        Box::new(move |_who, _p| {
            r2.fetch_add(1, Ordering::SeqCst);
            Ok(Value::obj().with("outcome", s("created")))
        }),
    )
    .unwrap();
    exec.register(Arc::new(PrepareActionTool::new(engine.clone(), d.clone(), &exec))).unwrap();
    exec.register(Arc::new(ExecuteActionTool::new(d.clone()))).unwrap();
    let params = obj(&[("name", s("Alpha")), ("explicit_new_project", Value::Bool(true))]);
    let prepared: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let (p2, par2) = (prepared.clone(), params.clone());
    // The CHILD is scripted to (1) try the parent's prepared id, then (2) ask for its own approval.
    let brain = Arc::new(Brain(Box::new(move |r| {
        if !is_child(r) {
            return reply("parent", vec![]);
        }
        match tool_results(r).len() {
            0 => reply("", call("c1", "execute_action", obj(&[("operation", s("workspace.create_project")), ("params", par2.clone()), ("prepared_id", s(&p2.lock().unwrap()))]))),
            1 => reply("", call("c2", "prepare_action", obj(&[("operation", s("workspace.create_project")), ("params", par2.clone()), ("reason", s("child wants it"))]))),
            _ => reply(r#"{"status":"done","summary":"tried","evidence":["tool output seen"]}"#, vec![]),
        }
    })));
    let manager = Arc::new(TaskManager::new(bus.clone(), TaskLimits::default()));
    let base_cfg = AgentConfig { system_prompt: "base".into(), retry_backoff: Duration::from_millis(5), ..AgentConfig::default() };
    exec.register(Arc::new(TaskTool::new(&exec, brain, bus.clone(), manager, base_cfg))).unwrap();
    let parent = Arc::new(Principal::root("parent", &[Category::Read, Category::Write], std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap());

    // The PARENT is asked and the person says yes.
    let out = exec.execute(&parent, "prepare_action", &obj(&[("operation", s("workspace.create_project")), ("params", params.clone()), ("reason", s("parent wants it"))]), None).unwrap();
    assert_eq!(out.get("status").and_then(|x| x.as_str()), Some("prepared"), "{}", json::to_string(&out));
    *prepared.lock().unwrap() = out.get("prepared_id").and_then(|x| x.as_str()).unwrap().to_string();

    // The parent delegates; the child tries the parent's approval, then asks for its own (the person says no this time).
    let task = obj(&[
        ("id", s("kid")),
        ("objective", s("create the project")),
        ("instructions", s("do it")),
        ("required_output", s("a report")),
        ("tools", Value::Arr(vec![s("prepare_action"), s("execute_action")])),
        ("require_tool_use", Value::Bool(true)),
    ]);
    let _ = exec.execute(&parent, "task", &obj(&[("tasks", Value::Arr(vec![task]))]), None);
    assert_eq!(ran.load(Ordering::SeqCst), 0, "the child never ran the operation with the parent's approval");
    let who = asked.lock().unwrap().clone();
    assert_eq!(who.len(), 2, "the person was asked again for the child's own request: {:?}", who);
    assert_eq!(who[0], "parent");
    assert!(who[1].starts_with("parent.") && who[1] != "parent", "the second question names the child principal: {:?}", who);

    // The parent's approval survived the child's attempt and works exactly once.
    let go =
        || exec.execute(&parent, "execute_action", &obj(&[("operation", s("workspace.create_project")), ("params", params.clone()), ("prepared_id", s(&prepared.lock().unwrap()))]), None).unwrap();
    assert_eq!(go().get("status").and_then(|x| x.as_str()), Some("done"));
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert_eq!(go().get("status").and_then(|x| x.as_str()), Some("refused"), "single use");
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}
