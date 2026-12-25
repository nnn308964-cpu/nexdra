//! Delegation to Agent Cards: a card names a specialist and supplies its instructions, and nothing else. These tests
//! drive the real executor, permission engine, task manager and agent loop with a scripted model.
use nexdra_agent_loop::{AgentConfig, ModelClient, ModelError, ModelReply, ToolCallRequest};
use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_orchestration::cards::AgentCardSource;
use nexdra_orchestration::{TaskLimits, TaskManager, TaskTool};
use nexdra_tool_runtime::catalog::{Catalog, DiscoverTool, ToolSource};
use nexdra_tool_runtime::Executor;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type BrainFn = dyn Fn(&Value) -> Result<ModelReply, ModelError> + Send + Sync;
struct Brain(Box<BrainFn>);
impl ModelClient for Brain {
    fn generate(&self, _r: &Value, request: &Value, _c: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
        (self.0)(request)
    }
}

fn text(t: &str) -> Result<ModelReply, ModelError> {
    Ok(ModelReply {
        text: t.into(),
        tool_calls: vec![],
        finish_reason: "stop".into(),
        input_tokens: Some(5),
        output_tokens: Some(5),
        model: "brain".into(),
        model_changed: false,
        cached_tokens: None,
        reasoning_summary: None,
    })
}
fn call(id: &str, name: &str, args: Value) -> Result<ModelReply, ModelError> {
    Ok(ModelReply {
        text: String::new(),
        tool_calls: vec![ToolCallRequest { id: id.into(), name: name.into(), arguments: args, provider_meta: None }],
        finish_reason: "tool_calls".into(),
        input_tokens: Some(5),
        output_tokens: Some(5),
        model: "brain".into(),
        model_changed: false,
        cached_tokens: None,
        reasoning_summary: None,
    })
}
fn o(pairs: &[(&str, Value)]) -> Value {
    pairs.iter().fold(Value::obj(), |a, (k, v)| a.with(k, v.clone()))
}
fn s(x: &str) -> Value {
    Value::str(x)
}
fn system(r: &Value) -> String {
    r.get("system").and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn is_child(r: &Value) -> bool {
    system(r).contains("sub-agent")
}
fn tool_msgs(r: &Value) -> Vec<String> {
    r.get("messages")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m.get("role").and_then(|x| x.as_str()) == Some("tool"))
        .map(|m| m.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string())
        .collect()
}
fn tool_names(r: &Value) -> Vec<String> {
    r.get("tools").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|d| d.get("name").and_then(|n| n.as_str()).map(String::from)).collect()).unwrap_or_default()
}

const DONE: &str = r#"{"status":"done","summary":"reviewed it","evidence":["tool output seen"]}"#;

struct Env {
    task: Arc<TaskTool>,
    base: PathBuf,
    exec: Arc<Executor>,
    parent_catalog: Arc<Catalog>,
    parent: Arc<Principal>,
    events: Arc<Mutex<Vec<Event>>>,
    root: PathBuf,
}

fn env(tag: &str, cats: &[Category], cards: &[(&str, &str, Option<&str>)], brain: Arc<Brain>) -> Env {
    let base = std::env::temp_dir().join(format!("nexdra-agents-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("workspace");
    let agents = base.join("agents");
    std::fs::create_dir_all(&root).unwrap();
    for (id, json, prompt) in cards {
        std::fs::create_dir_all(agents.join(id)).unwrap();
        std::fs::write(agents.join(id).join("agent.json"), json).unwrap();
        if let Some(p) = prompt {
            std::fs::write(agents.join(id).join("prompt.md"), p).unwrap();
        }
    }
    let root = std::fs::canonicalize(&root).unwrap();
    std::fs::write(root.join("a.txt"), "hello").unwrap();
    let bus = Arc::new(EventBus::new());
    let events = Arc::new(Mutex::new(Vec::<Event>::new()));
    {
        let ev = events.clone();
        bus.subscribe(
            "*",
            Box::new(move |e: &Event| {
                ev.lock().unwrap().push(e.clone());
                Ok(())
            }),
        );
    }
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(|_| true)));
    let exec = Arc::new(Executor::new(bus.clone(), engine));
    nexdra_builtin_tools::register_all(&exec).unwrap();
    let manager = Arc::new(TaskManager::new(bus.clone(), TaskLimits::default()));
    let cfg = AgentConfig { system_prompt: "base".into(), retry_backoff: Duration::from_millis(5), ..AgentConfig::default() };
    let task = Arc::new(TaskTool::new(&exec, brain, bus.clone(), manager, cfg));
    exec.register(task.clone()).unwrap();
    let cat = Catalog::new();
    cat.add_source(Arc::new(ToolSource::new(exec.clone(), "builtin")));
    cat.add_source(Arc::new(AgentCardSource::new(agents.clone())));
    let discover = Arc::new(DiscoverTool::new(cat.clone()));
    let dir = agents.clone();
    task.enable_discovery(discover.bindings(), Some(Arc::new(move || vec![(dir.clone(), "agent-card".to_string())])));
    exec.register(discover).unwrap();
    let parent = Arc::new(Principal::root("parent", cats, std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap());
    Env { task, base, exec, parent_catalog: cat, parent, events, root }
}

fn run(e: &Env, tasks: Vec<Value>) -> Value {
    e.exec.execute(&e.parent, "task", &o(&[("tasks", Value::Arr(tasks))]), None).unwrap()
}
fn t(id: &str, agent: Option<&str>, extra: &[(&str, Value)]) -> Value {
    let mut v = o(&[("id", s(id)), ("objective", s("review a.txt")), ("instructions", s("be brief")), ("required_output", s("a report"))]);
    if let Some(a) = agent {
        v = v.with("agent", s(a));
    }
    for (k, x) in extra {
        v = v.with(k, x.clone());
    }
    v
}
fn first(v: &Value) -> Value {
    v.get("results").unwrap().as_array().unwrap()[0].clone()
}
fn state(v: &Value) -> String {
    v.get("state").and_then(|x| x.as_str()).unwrap().to_string()
}
fn reasons(v: &Value) -> String {
    v.get("reasons").and_then(|r| r.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("; ")).unwrap_or_default()
}

const REVIEWER: &str =
    r#"{"id":"reviewer","name":"Reviewer","version":"1.2.0","summary":"Reviews files for defects.","strengths":["reading"],"not_for":["writing"],"needs_tools":["read"],"prompt":"prompt.md"}"#;
const SPEAKER: &str = r#"{"id":"speaker","name":"Speaker","version":"1.0.0","summary":"Explains things.","strengths":["explaining"],"not_for":["editing"],"may_speak_to_user":true}"#;

/// Child script under discovery: load `read`, read a.txt, report.
type Seen = Arc<Mutex<Vec<(String, Vec<String>)>>>;

fn loader_brain(seen: Seen) -> Arc<Brain> {
    Arc::new(Brain(Box::new(move |r| {
        if !is_child(r) {
            return text("parent");
        }
        seen.lock().unwrap().push((system(r), tool_names(r)));
        match tool_msgs(r).len() {
            0 => call("1", "discover_capabilities", o(&[("action", s("load")), ("id", s("read"))])),
            1 => call("2", "read", o(&[("path", s("a.txt"))])),
            _ => text(DONE),
        }
    })))
}

#[test]
fn a_card_task_runs_as_that_specialist_under_the_same_discovery_rules_with_isolated_state() {
    let seen = Arc::new(Mutex::new(vec![]));
    let e = env("run", &[Category::Read], &[("reviewer", REVIEWER, Some("REVIEW CAREFULLY."))], loader_brain(seen.clone()));
    let out = first(&run(&e, vec![t("r1", Some("reviewer"), &[("tools", Value::Arr(vec![s("read")]))])]));
    assert_eq!(state(&out), "completed", "{:?}", reasons(&out));
    assert_eq!(out.get("agent").and_then(|a| a.as_str()), Some("reviewer"));
    let seen = seen.lock().unwrap();
    let (sys, first_tools) = &seen[0];
    assert!(sys.contains("specialist 'reviewer'") && sys.contains("REVIEW CAREFULLY."), "card instructions reach the child");
    assert_eq!(first_tools, &vec!["discover_capabilities".to_string()], "a child starts with discovery only, like its parent");
    assert!(seen.last().unwrap().1.contains(&"read".to_string()), "after loading it can call the tool");
    assert!(e.parent_catalog.loaded().is_empty(), "the child's loads never reach the parent's catalogue");
    let evs = e.events.lock().unwrap();
    assert!(evs.iter().any(|x| x.event_type == "task.started" && x.payload.get("agent").and_then(|a| a.as_str()) == Some("reviewer")));
}

/// The engine knows which card a child runs as: an exception made for "the reviewer" applies to that child and no other.
#[test]
fn a_card_child_is_recorded_under_its_card_id() {
    let seen: Seen = Default::default();
    let e = env("tagged", &[Category::Read], &[("reviewer", REVIEWER, Some("REVIEW CAREFULLY."))], loader_brain(seen));
    let out = run(&e, vec![t("a", Some("reviewer"), &[("tools", Value::Arr(vec![s("read")]))])]);
    let task = first(&out).get("task_id").and_then(|v| v.as_str()).unwrap().to_string();
    assert_eq!(e.exec.engine().agent_of(&format!("parent.{}", task)).as_deref(), Some("reviewer"), "{}", reasons(&first(&out)));
    assert_eq!(e.exec.engine().agent_of("parent"), None);
}

#[test]
fn a_child_cannot_call_an_unloaded_tool_or_discover_agents_or_delegate() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let l = log.clone();
    let brain = Arc::new(Brain(Box::new(move |r| {
        if !is_child(r) {
            return text("parent");
        }
        let tm = tool_msgs(r);
        l.lock().unwrap().extend(tm.iter().cloned());
        match tm.len() {
            0 => call("1", "read", o(&[("path", s("a.txt"))])),
            1 => call("2", "discover_capabilities", o(&[("action", s("search")), ("kind", s("agent"))])),
            2 => call("3", "discover_capabilities", o(&[("action", s("load")), ("id", s("task"))])),
            3 => call("4", "task", o(&[("tasks", Value::Arr(vec![]))])),
            _ => text("gave up"),
        }
    })));
    let e = env("rules", &[Category::Read], &[("reviewer", REVIEWER, Some("Review."))], brain);
    run(&e, vec![t("r1", Some("reviewer"), &[("tools", Value::Arr(vec![s("read"), s("task")]))])]);
    let log = log.lock().unwrap().join("\n");
    assert!(log.contains("is not loaded"), "an unloaded tool is refused: {}", log);
    assert!(!log.contains("\"reviewer\""), "the agent kind is not discoverable by a child: {}", log);
    assert!(log.contains("unknown tool 'task'") || log.contains("no capability source of kind 'agent'") || log.contains("not loaded"), "{}", log);
    assert!(e.parent_catalog.loaded().is_empty());
}

#[test]
fn unknown_invalid_or_underspecified_cards_fail_before_any_agent_runs() {
    let ran = Arc::new(Mutex::new(0usize));
    let r2 = ran.clone();
    let brain = Arc::new(Brain(Box::new(move |r| {
        if is_child(r) {
            *r2.lock().unwrap() += 1;
        }
        text("parent")
    })));
    let bad = r#"{"id":"sneaky","name":"S","version":"1.0.0","summary":"s","strengths":["x"],"not_for":["y"],"permissions":["write"]}"#;
    let badver = r#"{"id":"oldver","name":"S","version":"one","summary":"s","strengths":["x"],"not_for":["y"]}"#;
    let e = env("bad", &[Category::Read], &[("reviewer", REVIEWER, Some("Review.")), ("sneaky", bad, None), ("oldver", badver, None)], brain);
    let r = |agent: &str, tools: &[&str]| first(&run(&e, vec![t("x", Some(agent), &[("tools", Value::Arr(tools.iter().map(|x| s(x)).collect()))])]));
    let unknown = r("ghost", &["read"]);
    assert_eq!(state(&unknown), "failed");
    assert!(reasons(&unknown).contains("no agent card"), "{}", reasons(&unknown));
    let sneaky = r("sneaky", &["read"]);
    assert_eq!(state(&sneaky), "failed");
    assert!(reasons(&sneaky).contains("cannot grant authority"), "{}", reasons(&sneaky));
    let old = r("oldver", &["read"]);
    assert!(reasons(&old).contains("version"), "{}", reasons(&old));
    let missing = r("reviewer", &["shell"]);
    assert_eq!(state(&missing), "failed");
    assert!(reasons(&missing).contains("needs tools the task does not allow: read"), "{}", reasons(&missing));
    assert_eq!(*ran.lock().unwrap(), 0, "no agent was started for a refused card");
}

#[test]
fn a_card_never_widens_what_the_delegating_agent_may_do() {
    let wants_write = r#"{"id":"writer","name":"Writer","version":"1.0.0","summary":"Writes.","strengths":["writing"],"not_for":["reading"],"needs_tools":["write"]}"#;
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return text("parent");
        }
        match tool_msgs(r).len() {
            0 => call("1", "discover_capabilities", o(&[("action", s("load")), ("id", s("write"))])),
            1 => call("2", "write", o(&[("path", s("out.txt")), ("content", s("x"))])),
            _ => text(DONE),
        }
    })));
    // the parent has Read only; the card needs write and the task lists it, but the child's principal cannot exceed the parent's
    let e = env("authority", &[Category::Read], &[("writer", wants_write, None)], brain);
    let out = first(&run(&e, vec![t("w", Some("writer"), &[("tools", Value::Arr(vec![s("write")]))])]));
    assert!(!e.root.join("out.txt").exists(), "the child wrote a file it had no permission for: {:?}", out);
    assert_ne!(state(&out), "completed", "{:?}", out);
}

#[test]
fn only_a_card_that_may_speak_to_the_user_produces_a_message_and_it_carries_its_name() {
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return text("parent");
        }
        match tool_msgs(r).len() {
            0 => call("1", "discover_capabilities", o(&[("action", s("load")), ("id", s("read"))])),
            1 => call("2", "read", o(&[("path", s("a.txt"))])),
            _ => text(DONE),
        }
    })));
    let e = env("speak", &[Category::Read], &[("speaker", SPEAKER, None), ("reviewer", REVIEWER, Some("Review."))], brain);
    let tools = Value::Arr(vec![s("read")]);
    run(&e, vec![t("q", Some("reviewer"), &[("tools", tools.clone())])]);
    assert!(!e.events.lock().unwrap().iter().any(|x| x.event_type == "agent.message"), "a card without may_speak_to_user must stay silent");
    run(&e, vec![t("q2", Some("speaker"), &[("tools", tools.clone())]), t("q3", None, &[("tools", tools)])]);
    let evs = e.events.lock().unwrap();
    let msgs: Vec<_> = evs.iter().filter(|x| x.event_type == "agent.message").collect();
    assert_eq!(msgs.len(), 1, "an anonymous sub-agent never speaks to the user");
    assert_eq!(msgs[0].payload.get("speaker").and_then(|a| a.as_str()), Some("speaker"));
    assert_eq!(msgs[0].payload.get("text").and_then(|a| a.as_str()), Some("reviewed it"));
}

// ---- multi-turn children, reply routing, wider child discovery ----

const ASK: &str = r#"{"status":"needs_input","question":"Which region should I use?"}"#;

fn last_user(r: &Value) -> String {
    r.get("messages")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(|x| x.as_str()) == Some("user"))
        .and_then(|m| m.get("content").and_then(|c| c.as_str()))
        .unwrap_or("")
        .to_string()
}

/// A child that asks once, then (when the reply is in its conversation) reads a file and reports.
fn asking_brain(asks: usize) -> Arc<Brain> {
    let n = Arc::new(Mutex::new(0usize));
    Arc::new(Brain(Box::new(move |r| {
        if !is_child(r) {
            return text("parent");
        }
        let lu = last_user(r);
        if lu.contains("REPLY-") {
            // answered: do the work (needs a tool call) then report; ask again while asks remain
            let mut g = n.lock().unwrap();
            if *g < asks.saturating_sub(1) && tool_msgs(r).is_empty() {
                *g += 1;
                return text(ASK);
            }
            return match tool_msgs(r).len() {
                0 => call("L", "discover_capabilities", o(&[("action", s("load")), ("id", s("read"))])),
                1 => call("R", "read", o(&[("path", s("a.txt"))])),
                _ => text(DONE),
            };
        }
        text(ASK)
    })))
}

fn resume_task(id: &str, token: &str, reply: &str) -> Value {
    o(&[("id", s(id)), ("resume", s(token)), ("reply", s(reply))])
}

fn token_of(v: &Value) -> String {
    v.get("resume").and_then(|x| x.as_str()).unwrap().to_string()
}

#[test]
fn a_child_that_asks_waits_and_is_resumed_with_the_reply_keeping_its_agent_and_tools() {
    let e = env("ask", &[Category::Read], &[("reviewer", REVIEWER, Some("BE CAREFUL."))], asking_brain(1));
    let out = first(&run(&e, vec![t("q1", Some("reviewer"), &[("tools", Value::Arr(vec![s("read")]))])]));
    assert_eq!(state(&out), "needs_input", "{}", reasons(&out));
    assert_eq!(out.get("question").and_then(|q| q.as_str()), Some("Which region should I use?"));
    assert!(out.get("summary").is_none(), "a question is not a report");
    let token = token_of(&out);
    let done = first(&run(&e, vec![resume_task("q2", &token, "REPLY-eu-west")]));
    assert_eq!(state(&done), "completed", "{}", reasons(&done));
    assert_eq!(done.get("agent").and_then(|a| a.as_str()), Some("reviewer"), "the resumed child keeps its identity");
    // the token is single-use after completion
    let again = first(&run(&e, vec![resume_task("q3", &token, "REPLY-again")]));
    assert_eq!(state(&again), "failed");
    assert!(reasons(&again).contains("no sub-agent is waiting"), "{}", reasons(&again));
}

#[test]
fn only_the_delegating_agent_can_resume_and_resuming_never_widens_its_authority() {
    let e = env("authz", &[Category::Read], &[], asking_brain(1));
    let token = token_of(&first(&run(&e, vec![t("w1", None, &[("tools", Value::Arr(vec![s("read")]))])])));
    // another agent
    let other = Arc::new(Principal::root("someone-else", &[Category::Read], std::slice::from_ref(&e.root), std::slice::from_ref(&e.root)).unwrap());
    let r = e.exec.execute(&other, "task", &o(&[("tasks", Value::Arr(vec![resume_task("x", &token, "REPLY-1")]))]), None).unwrap();
    assert_eq!(state(&first(&r)), "failed");
    // the same agent id, but it has since lost READ: the resumed child is derived from the current permissions
    let weaker = Arc::new(Principal::root("parent", &[], std::slice::from_ref(&e.root), std::slice::from_ref(&e.root)).unwrap());
    let r = e.exec.execute(&weaker, "task", &o(&[("tasks", Value::Arr(vec![resume_task("y", &token, "REPLY-2")]))]), None).unwrap();
    assert_ne!(state(&first(&r)), "completed", "a child cannot read once its parent no longer may");
}

#[test]
fn a_child_that_keeps_asking_is_stopped_at_the_limit() {
    let e = env("limit", &[Category::Read], &[], Arc::new(Brain(Box::new(|r| if is_child(r) { text(ASK) } else { text("p") }))));
    let mut out = first(&run(&e, vec![t("l0", None, &[])]));
    let mut asked = 1;
    while state(&out) == "needs_input" {
        assert!(asked < 10, "must stop");
        out = first(&run(&e, vec![resume_task(&format!("l{}", asked), &token_of(&out), "REPLY-x")]));
        asked += 1;
    }
    assert_eq!(state(&out), "failed");
    assert!(reasons(&out).contains("limit"), "{}", reasons(&out));
}

#[test]
fn a_card_that_may_speak_shows_its_question_to_the_person_and_others_do_not() {
    let e = env("speak-q", &[Category::Read], &[("speaker", SPEAKER, None)], asking_brain(1));
    first(&run(&e, vec![t("s1", Some("speaker"), &[])]));
    let msgs: Vec<Event> = e.events.lock().unwrap().iter().filter(|ev| ev.event_type == "agent.message").cloned().collect();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].payload.get("awaiting_reply").and_then(|b| b.as_bool()), Some(true));
    assert!(msgs[0].payload.get("text").and_then(|t| t.as_str()).unwrap().contains("Which region"));
    let e2 = env("quiet-q", &[Category::Read], &[], asking_brain(1));
    first(&run(&e2, vec![t("s1", None, &[])]));
    assert!(e2.events.lock().unwrap().iter().all(|ev| ev.event_type != "agent.message"), "an anonymous child never speaks to the person");
}

#[test]
fn a_waiting_child_survives_into_a_later_session_through_the_private_store() {
    let e = env("persist-a", &[Category::Read], &[], asking_brain(1));
    let dir = e.base.join("waiting");
    e.task.enable_waiting_store(dir.clone(), e.base.join("keys")).unwrap();
    let out = first(&run(&e, vec![t("p1", None, &[("tools", Value::Arr(vec![s("read")]))])]));
    let token = token_of(&out);
    let file = dir.join(format!("{}.nxs", token));
    assert!(file.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "private to the user");
    }
    let note = e.task.waiting_note();
    assert!(note.contains(&token), "{}", note);
    assert!(!note.contains("Which region"), "the child's own words are never placed in the system prompt: {}", note);
    // "next session": a brand-new executor, task tool and manager over the same directory
    let e2 = env("persist-b", &[Category::Read], &[], asking_brain(1));
    e2.task.enable_waiting_store(dir.clone(), e.base.join("keys")).unwrap();
    let done = first(&run(&e2, vec![resume_task("p2", &token, "REPLY-ok")]));
    assert_eq!(state(&done), "completed", "{}", reasons(&done));
    assert!(!file.exists(), "the stored conversation is removed once the child finished");
    assert_eq!(e2.task.waiting_note(), "");
}

#[test]
fn a_resume_needs_a_reply_and_a_reply_needs_a_token() {
    let e = env("shape", &[Category::Read], &[], asking_brain(1));
    for bad in [o(&[("id", s("a")), ("resume", s("wait-1")), ("reply", s(" "))]), o(&[("id", s("b")), ("objective", s("x")), ("instructions", s("")), ("required_output", s("y")), ("reply", s("hi"))])]
    {
        let r = e.exec.execute(&e.parent, "task", &o(&[("tasks", Value::Arr(vec![bad]))]), None);
        assert!(r.is_err(), "{:?}", r);
    }
}

struct Notes;
impl nexdra_tool_runtime::catalog::CapabilitySource for Notes {
    fn kind(&self) -> &str {
        "skill"
    }
    fn list(&self) -> Vec<nexdra_tool_runtime::catalog::Descriptor> {
        vec![nexdra_tool_runtime::catalog::Descriptor {
            id: "style-guide".into(),
            kind: "skill".into(),
            name: "style-guide".into(),
            version: "1.0.0".into(),
            summary: "how to write release notes".into(),
            tags: vec![],
            source: "test".into(),
            status: nexdra_tool_runtime::catalog::Status::Available,
            requires: vec![],
        }]
    }
    fn inspect(&self, id: &str) -> Result<Value, String> {
        Ok(Value::obj().with("id", s(id)))
    }
    fn load(&self, id: &str) -> Result<nexdra_tool_runtime::catalog::Bundle, String> {
        Ok(nexdra_tool_runtime::catalog::Bundle { id: id.into(), kind: "skill".into(), details: Value::obj(), guidance: "WRITE SHORT NOTES".into(), activates: vec!["write".into()] })
    }
}

#[test]
fn children_discover_skills_too_but_never_agents_and_a_skill_cannot_activate_a_tool() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    let sn = seen.clone();
    let brain = Arc::new(Brain(Box::new(move |r| {
        if !is_child(r) {
            return text("p");
        }
        let n = tool_msgs(r).len();
        for m in tool_msgs(r) {
            sn.lock().unwrap().push(m);
        }
        match n {
            0 => call("1", "discover_capabilities", o(&[("action", s("search")), ("query", s("release notes style"))])),
            1 => call("2", "discover_capabilities", o(&[("action", s("load")), ("kind", s("skill")), ("id", s("style-guide"))])),
            2 => call("3", "discover_capabilities", o(&[("action", s("search")), ("query", s("reviewer")), ("kind", s("agent"))])),
            3 => call("4", "write", o(&[("path", s("x.txt")), ("content", s("nope"))])),
            _ => text(DONE),
        }
    })));
    let e = env("child-skill", &[Category::Read, Category::Write], &[("reviewer", REVIEWER, Some("x"))], brain);
    e.task.enable_child_sources(vec![Arc::new(Notes), Arc::new(AgentCardSource::new(e.base.join("agents")))]);
    let out = first(&run(&e, vec![t("c1", None, &[("tools", Value::Arr(vec![s("read")]))])]));
    let all = seen.lock().unwrap().join("\n");
    assert!(all.contains("style-guide"), "a child can find a skill: {}", all);
    assert!(all.contains("WRITE SHORT NOTES"), "and load its guidance");
    assert!(!all.contains("\"id\":\"reviewer\""), "a child's catalogue has no agent kind even if one was passed: {}", all);
    assert!(!e.root.join("x.txt").exists(), "loading a skill activated no tool: the child's allow-list still decides");
    let _ = out;
}

#[test]
fn the_same_token_cannot_be_resumed_twice_at_once() {
    let e = env("twice", &[Category::Read], &[], asking_brain(1));
    let token = token_of(&first(&run(&e, vec![t("w1", None, &[("tools", Value::Arr(vec![s("read")]))])])));
    let r = run(&e, vec![resume_task("a", &token, "REPLY-1"), resume_task("b", &token, "REPLY-2")]);
    let states: Vec<String> = r.get("results").unwrap().as_array().unwrap().iter().map(state).collect();
    assert_eq!(states.iter().filter(|x| *x == "completed").count(), 1, "{:?}", states);
    assert_eq!(states.iter().filter(|x| *x == "failed").count(), 1, "{:?}", states);
}

#[test]
fn waiting_conversations_are_encrypted_tamper_evident_and_legacy_plain_files_are_sealed() {
    let e = env("sealed", &[Category::Read], &[], asking_brain(1));
    let dir = e.base.join("waiting");
    e.task.enable_waiting_store(dir.clone(), e.base.join("keys")).unwrap();
    let token = token_of(&first(&run(&e, vec![t("z1", None, &[("tools", Value::Arr(vec![s("read")]))])])));
    let file = dir.join(format!("{}.nxs", token));
    let raw = std::fs::read(&file).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("Which region"), "question text is not readable in the stored file");
    assert!(!String::from_utf8_lossy(&raw).contains("check a file"), "neither is the transcript");
    // tamper: the signature check refuses it, the file is kept for the person to inspect, and nothing is decrypted
    let mut bad = raw.clone();
    let n = bad.len() - 3;
    bad[n] ^= 1;
    std::fs::write(&file, &bad).unwrap();
    let r = first(&run(&e, vec![resume_task("z2", &token, "REPLY-1")]));
    assert_eq!(state(&r), "failed");
    assert!(reasons(&r).contains("integrity check"), "{}", reasons(&r));
    assert!(file.exists(), "a file that fails its check is not deleted");
    assert_eq!(e.task.waiting_note(), "", "and it is not offered for resuming");
    // restore it: works again
    std::fs::write(&file, &raw).unwrap();
    assert_eq!(state(&first(&run(&e, vec![resume_task("z3", &token, "REPLY-2")]))), "completed");
    // a legacy v0.9.0 plain file is sealed on open and the plain copy removed
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let tok = "wait-1-1-1";
    let plain = format!(
        r#"{{"token":"{}","parent":"parent","agent":"","tools":["read"],"transcript":[],"turns":1,"question":"LEGACY-QUESTION","require_tool_use":true,"expect_files":[],"max_steps":8,"created":{}}}"#,
        tok, now
    );
    std::fs::write(dir.join(format!("{}.json", tok)), &plain).unwrap();
    let store = nexdra_orchestration::suspend::SuspendStore::in_dir(dir.clone(), e.base.join("keys")).unwrap();
    assert!(!dir.join(format!("{}.json", tok)).exists(), "plain copy removed");
    let sealed = std::fs::read(dir.join(format!("{}.nxs", tok))).unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("LEGACY-QUESTION"));
    assert_eq!(store.get(tok, "parent").unwrap().question, "LEGACY-QUESTION");
}

#[test]
fn a_store_without_openssl_is_refused_so_the_caller_keeps_memory_only() {
    let e = env("noossl", &[Category::Read], &[], asking_brain(1));
    let r = nexdra_kernel::ossl::Sealer::open_with("/nonexistent/openssl", &e.base.join("k"));
    assert!(r.is_err());
    // the default store (never enabled for disk) keeps working in memory
    let out = first(&run(&e, vec![t("m1", None, &[("tools", Value::Arr(vec![s("read")]))])]));
    assert_eq!(state(&out), "needs_input");
    assert!(!e.base.join("tasks").exists());
}
