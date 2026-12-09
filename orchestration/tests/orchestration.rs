use nexdra_agent_loop::{Agent, AgentConfig, ModelClient, ModelError, ModelReply, ToolCallRequest};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_orchestration::{TaskLimits, TaskManager, TaskState, TaskTool, TodoStore, TodoWriteTool};
use nexdra_tool_runtime::Executor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

type BrainFn = dyn Fn(&Value) -> Result<ModelReply, ModelError> + Send + Sync;
struct Brain(Box<BrainFn>);

impl ModelClient for Brain {
    fn generate(&self, _r: &Value, request: &Value, _c: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
        (self.0)(request)
    }
}

fn reply_text(t: &str) -> Result<ModelReply, ModelError> {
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

fn reply_tool(id: &str, name: &str, args: Value) -> Result<ModelReply, ModelError> {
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

fn msgs(r: &Value) -> Vec<Value> {
    r.get("messages").unwrap().as_array().unwrap().to_vec()
}

fn tool_msgs(r: &Value) -> Vec<String> {
    msgs(r).iter().filter(|m| m.get("role").and_then(|x| x.as_str()) == Some("tool")).map(|m| m.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string()).collect()
}

fn first_user(r: &Value) -> String {
    msgs(r)[0].get("content").and_then(|c| c.as_str()).unwrap_or("").to_string()
}

fn is_child(r: &Value) -> bool {
    r.get("system").and_then(|s| s.as_str()).unwrap_or("").contains("sub-agent")
}

fn obj(pairs: &[(&str, Value)]) -> Value {
    pairs.iter().fold(Value::obj(), |o, (k, v)| o.with(k, v.clone()))
}
fn s(x: &str) -> Value {
    Value::str(x)
}
fn arr(v: Vec<Value>) -> Value {
    Value::Arr(v)
}

fn task(id: &str, objective: &str, extra: &[(&str, Value)]) -> Value {
    let mut t = obj(&[("id", s(id)), ("objective", s(objective)), ("instructions", s("do it")), ("required_output", s("a report"))]);
    for (k, v) in extra {
        t = t.with(k, v.clone());
    }
    t
}

const DONE: &str = r#"{"status":"done","summary":"finished","evidence":["tool output seen"]}"#;

struct Env {
    exec: Arc<Executor>,
    bus: Arc<EventBus>,
    manager: Arc<TaskManager>,
    root: PathBuf,
    parent: Arc<Principal>,
    todos: Arc<TodoStore>,
}

fn env(tag: &str, cats: &[Category], brain: Arc<Brain>, limits: TaskLimits) -> Env {
    let base = std::env::temp_dir().join(format!("nexdra-orch-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(|_| true)));
    let exec = Arc::new(Executor::new(bus.clone(), engine));
    nexdra_builtin_tools::register_all(&exec).unwrap();
    let manager = Arc::new(TaskManager::new(bus.clone(), limits));
    let todos = TodoStore::new();
    exec.register(Arc::new(TodoWriteTool::new(todos.clone()))).unwrap();
    let base_cfg = AgentConfig { system_prompt: "base".into(), retry_backoff: Duration::from_millis(5), ..AgentConfig::default() };
    exec.register(Arc::new(TaskTool::new(&exec, brain, bus.clone(), manager.clone(), base_cfg))).unwrap();
    let parent = Arc::new(Principal::root("parent", cats, std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap());
    Env { exec, bus, manager, root, parent, todos }
}

fn delegate(e: &Env, tasks: Vec<Value>) -> Result<Value, nexdra_tool_runtime::ExecError> {
    e.exec.execute(&e.parent, "task", &obj(&[("tasks", arr(tasks))]), None)
}

fn results(v: &Value) -> Vec<Value> {
    v.get("results").unwrap().as_array().unwrap().to_vec()
}

fn state_of(r: &Value) -> String {
    r.get("state").and_then(|x| x.as_str()).unwrap().to_string()
}

const RW: [Category; 3] = [Category::Read, Category::Write, Category::Execute];

/// Child brain: read the file named in the objective, then report done.
fn reader_brain() -> Arc<Brain> {
    Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return reply_text("parent");
        }
        let objective = first_user(r);
        let tm = tool_msgs(r);
        if tm.is_empty() {
            let file = objective.split("READ ").nth(1).and_then(|x| x.split_whitespace().next()).unwrap_or("a.txt").to_string();
            reply_tool("r", "read", obj(&[("path", s(&file))]))
        } else {
            reply_text(DONE)
        }
    })))
}

#[test]
fn delegates_independent_tasks_that_run_concurrently_and_validates_results() {
    let e = env("basic", &RW, reader_brain(), TaskLimits::default());
    std::fs::write(e.root.join("a.txt"), "AAA").unwrap();
    std::fs::write(e.root.join("b.txt"), "BBB").unwrap();
    let out = delegate(&e, vec![task("t-a", "READ a.txt", &[]), task("t-b", "READ b.txt", &[])]).unwrap();
    assert_eq!(out.get("completed").and_then(|c| c.as_i64()), Some(2));
    for r in results(&out) {
        assert_eq!(state_of(&r), "completed");
        assert!(r.get("evidence").is_some());
        assert_eq!(r.get("steps").and_then(|x| x.as_i64()), Some(2));
    }
    let recs = e.manager.list();
    assert_eq!(recs.len(), 2);
    assert!(recs.iter().all(|r| r.state == TaskState::Completed && r.parent == "parent" && r.depth == 1));
    assert_eq!(e.manager.running(), 0);
}

#[test]
fn children_run_under_narrower_principals_and_cannot_escalate() {
    // parent may only read: a child asked to use the write tool must be refused by the engine
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return reply_text("parent");
        }
        if tool_msgs(r).is_empty() {
            reply_tool("w", "write", obj(&[("path", s("evil.txt")), ("operation", s("create")), ("content", s("x"))]))
        } else {
            reply_text(r#"{"status":"failed","summary":"write was refused","evidence":[]}"#)
        }
    })));
    let e = env("escalate", &[Category::Read], brain, TaskLimits::default());
    let out = delegate(&e, vec![task("sneaky", "write a file", &[("tools", arr(vec![s("write")])), ("require_tool_use", Value::Bool(false))])]).unwrap();
    assert!(!e.root.join("evil.txt").exists());
    assert_eq!(state_of(&results(&out)[0]), "failed");
    // the engine audited the child's attempt under the CHILD's principal id and denied it
    let denied: Vec<_> = e.bus.history_matching("permission.decided").into_iter().filter(|ev| ev.payload.get("principal").and_then(|p| p.as_str()) == Some("parent.task-1")).collect();
    assert!(!denied.is_empty(), "child decision must be attributed to the child principal");
    assert!(
        denied.iter().any(|ev| ev.payload.get("decision").and_then(|d| d.as_str()).is_some_and(|d| d.starts_with("deny") || d == "denied")),
        "{:?}",
        denied.iter().map(|d| json::to_string(&d.payload)).collect::<Vec<_>>()
    );
}

#[test]
fn tools_outside_the_allow_list_are_refused_even_if_the_model_asks() {
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return reply_text("parent");
        }
        if tool_msgs(r).is_empty() {
            reply_tool("s", "shell", obj(&[("command", s("echo pwned > pwned.txt"))]))
        } else {
            reply_text(r#"{"status":"failed","summary":"not allowed","evidence":[]}"#)
        }
    })));
    let e = env("allow", &RW, brain, TaskLimits::default());
    delegate(&e, vec![task("x", "try the shell", &[("tools", arr(vec![s("read")]))])]).unwrap();
    assert!(!e.root.join("pwned.txt").exists());
}

#[test]
fn the_allow_list_alone_blocks_tools_that_need_no_permission() {
    // todo_write needs no permission, so only the allow-list can stop it (permissions cannot).
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return reply_text("parent");
        }
        if tool_msgs(r).is_empty() {
            reply_tool("t", "todo_write", obj(&[("todos", arr(vec![obj(&[("content", s("sneaky")), ("status", s("pending"))])]))]))
        } else {
            reply_text(r#"{"status":"failed","summary":"x","evidence":[]}"#)
        }
    })));
    let e = env("allow2", &RW, brain, TaskLimits::default());
    delegate(&e, vec![task("x", "try todo", &[("tools", arr(vec![s("read")]))])]).unwrap();
    assert!(e.todos.get("parent.task-1").is_empty());
}

#[test]
fn a_done_claim_without_evidence_or_tool_use_is_rejected_not_completed() {
    let brain = Arc::new(Brain(Box::new(|r| if is_child(r) { reply_text(DONE) } else { reply_text("parent") })));
    let e = env("liar", &RW, brain, TaskLimits::default());
    let out = delegate(&e, vec![task("liar", "READ a.txt", &[])]).unwrap();
    let r = &results(&out)[0];
    assert_eq!(state_of(r), "rejected");
    assert!(json::to_string(r).contains("no tool call succeeded"));
    assert_eq!(out.get("completed").and_then(|c| c.as_i64()), Some(0));
    assert_eq!(e.manager.list()[0].state, TaskState::Rejected);
}

#[test]
fn expected_files_are_checked_against_the_real_filesystem() {
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return reply_text("parent");
        }
        let objective = first_user(r);
        if tool_msgs(r).is_empty() && objective.contains("WRITE") {
            reply_tool("w", "write", obj(&[("path", s("made.txt")), ("operation", s("create")), ("content", s("hi"))]))
        } else if tool_msgs(r).is_empty() {
            reply_tool("r", "read", obj(&[("path", s("made.txt"))])) // read fails, nothing written
        } else {
            reply_text(DONE)
        }
    })));
    let e = env("files", &RW, brain, TaskLimits::default());
    let tools = arr(vec![s("write"), s("read")]);
    let out = delegate(&e, vec![task("honest", "WRITE made.txt", &[("tools", tools.clone()), ("expect_files", arr(vec![s("made.txt")]))])]).unwrap();
    assert_eq!(state_of(&results(&out)[0]), "completed");
    let out = delegate(&e, vec![task("liar", "just say done", &[("tools", tools), ("expect_files", arr(vec![s("never-written.txt")]))])]).unwrap();
    let r = &results(&out)[0];
    assert_eq!(state_of(r), "rejected");
    assert!(json::to_string(r).contains("never-written.txt"));
}

#[test]
fn dependencies_order_tasks_pass_results_on_and_skip_dependents_of_failures() {
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return reply_text("parent");
        }
        let objective = first_user(r);
        if tool_msgs(r).is_empty() {
            if objective.contains("FAILING") {
                return reply_text(r#"{"status":"failed","summary":"gave up","evidence":[]}"#);
            }
            return reply_tool("r", "read", obj(&[("path", s("a.txt"))]));
        }
        // the dependent must have been told what its dependency produced
        if objective.contains("SECOND") {
            assert!(objective.contains("Results of tasks you depend on"), "{}", objective);
            assert!(objective.contains("finished"), "{}", objective);
        }
        reply_text(DONE)
    })));
    let e = env("deps", &RW, brain, TaskLimits::default());
    std::fs::write(e.root.join("a.txt"), "A").unwrap();
    let out = delegate(&e, vec![task("one", "FIRST", &[]), task("two", "SECOND", &[("depends_on", arr(vec![s("one")]))])]).unwrap();
    assert_eq!(results(&out).iter().map(state_of).collect::<Vec<_>>(), vec!["completed", "completed"]);

    let out = delegate(&e, vec![task("bad", "FAILING", &[]), task("after", "SECOND", &[("depends_on", arr(vec![s("bad")]))])]).unwrap();
    assert_eq!(results(&out).iter().map(state_of).collect::<Vec<_>>(), vec!["failed", "skipped"]);
    assert!(json::to_string(&results(&out)[1]).contains("dependency not completed"));
}

#[test]
fn invalid_batches_fail_before_any_agent_starts() {
    let e = env("invalid", &RW, reader_brain(), TaskLimits::default());
    let cases: Vec<Vec<Value>> = vec![
        vec![],
        vec![task("a", "x", &[("depends_on", arr(vec![s("a")]))])],
        vec![task("a", "x", &[("depends_on", arr(vec![s("b")]))]), task("b", "x", &[("depends_on", arr(vec![s("a")]))])],
        vec![task("a", "x", &[]), task("a", "y", &[])],
        vec![task("A!", "x", &[])],
        vec![task("a", "x", &[("tools", arr(vec![s("nonexistent")]))])],
        (0..9).map(|i| task(&format!("t{}", i), "x", &[])).collect(),
    ];
    for c in cases {
        assert!(delegate(&e, c).is_err());
    }
    assert!(e.manager.list().is_empty(), "no task may be created for an invalid batch");
}

#[test]
fn concurrency_is_limited() {
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return reply_text("parent");
        }
        if tool_msgs(r).is_empty() {
            reply_tool("s", "shell", obj(&[("command", s("sleep 0.4"))]))
        } else {
            reply_text(DONE)
        }
    })));
    let e = env("conc", &RW, brain, TaskLimits { max_concurrent: 2, max_total: 64 });
    let peak = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (m, p, st) = (e.manager.clone(), peak.clone(), stop.clone());
    let sampler = std::thread::spawn(move || {
        while !st.load(Ordering::SeqCst) {
            p.fetch_max(m.running(), Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let tools = arr(vec![s("shell")]);
    let t: Vec<Value> = (0..5).map(|i| task(&format!("t{}", i), "sleep", &[("tools", tools.clone())])).collect();
    let out = delegate(&e, t).unwrap();
    stop.store(true, Ordering::SeqCst);
    sampler.join().unwrap();
    assert_eq!(out.get("completed").and_then(|c| c.as_i64()), Some(5));
    assert!(peak.load(Ordering::SeqCst) <= 2, "peak {}", peak.load(Ordering::SeqCst));
    assert!(peak.load(Ordering::SeqCst) >= 2, "tasks should actually overlap");
}

#[test]
fn cancelling_the_parent_cancels_running_children_quickly() {
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return reply_text("parent");
        }
        if tool_msgs(r).is_empty() {
            reply_tool("s", "shell", obj(&[("command", s("sleep 30"))]))
        } else {
            reply_text(DONE)
        }
    })));
    let e = env("cancel", &RW, brain, TaskLimits::default());
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        c2.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let tools = arr(vec![s("shell")]);
    let out = e.exec.execute(&e.parent, "task", &obj(&[("tasks", arr(vec![task("a", "sleep", &[("tools", tools.clone())]), task("b", "sleep", &[("tools", tools)])]))]), Some(cancel));
    assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    // the call itself may report cancellation or return cancelled results; either way no task is left running
    if let Ok(v) = out {
        assert!(results(&v).iter().all(|r| state_of(r) == "cancelled"), "{}", json::to_string(&v));
    }
    assert_eq!(e.manager.running(), 0);
    assert!(e.manager.list().iter().all(|t| t.state.is_terminal()));
}

#[test]
fn delegation_depth_and_total_task_limits_stop_runaway_recursion() {
    // every sub-agent tries to delegate again
    let brain = Arc::new(Brain(Box::new(|r| {
        if !is_child(r) {
            return reply_text("parent");
        }
        if tool_msgs(r).is_empty() {
            reply_tool("t", "task", obj(&[("tasks", arr(vec![task("deeper", "again", &[("tools", arr(vec![s("task")])), ("require_tool_use", Value::Bool(false))])]))]))
        } else {
            reply_text(r#"{"status":"failed","summary":"could not go deeper","evidence":[]}"#)
        }
    })));
    let e = env("depth", &RW, brain, TaskLimits { max_concurrent: 4, max_total: 64 });
    let out = delegate(&e, vec![task("top", "go", &[("tools", arr(vec![s("task")])), ("require_tool_use", Value::Bool(false))])]).unwrap();
    assert_eq!(state_of(&results(&out)[0]), "failed");
    let max_depth = e.manager.list().iter().map(|t| t.depth).max().unwrap();
    assert!(max_depth <= 4, "depth {}", max_depth);
    assert!(e.manager.list().iter().any(|t| t.reason.contains("depth limit")) || e.manager.list().len() <= 5, "{:?}", e.manager.list());
}

#[test]
fn the_total_task_limit_is_enforced() {
    let e = env("total", &RW, reader_brain(), TaskLimits { max_concurrent: 4, max_total: 2 });
    std::fs::write(e.root.join("a.txt"), "A").unwrap();
    let out = delegate(&e, vec![task("a", "READ a.txt", &[]), task("b", "READ a.txt", &[]), task("c", "READ a.txt", &[])]).unwrap();
    let states: Vec<String> = results(&out).iter().map(state_of).collect();
    assert_eq!(states.iter().filter(|s| *s == "completed").count(), 2, "{:?}", states);
    assert_eq!(e.manager.list().len(), 2);
}

#[test]
fn task_events_never_contain_objectives_or_results() {
    let e = env("events", &RW, reader_brain(), TaskLimits::default());
    std::fs::write(e.root.join("a.txt"), "top-secret-file-body").unwrap();
    delegate(&e, vec![task("t", "READ a.txt please-do-not-leak-this-objective", &[])]).unwrap();
    let types: Vec<String> = e.bus.history().into_iter().map(|x| x.event_type).filter(|t| t.starts_with("task.")).collect();
    assert_eq!(types, vec!["task.created", "task.started", "task.finished"]);
    for ev in e.bus.history() {
        let t = json::to_string(&ev.to_json());
        assert!(!t.contains("please-do-not-leak") && !t.contains("top-secret-file-body"), "{} leaked", ev.event_type);
    }
}

#[test]
fn a_parent_agent_delegates_through_the_loop_and_uses_the_validated_result() {
    // full stack: parent Agent (loop) -> task tool -> child Agents -> read tool
    let brain = Arc::new(Brain(Box::new(|r| {
        if is_child(r) {
            return if tool_msgs(r).is_empty() { reply_tool("r", "read", obj(&[("path", s("a.txt"))])) } else { reply_text(DONE) };
        }
        let tm = tool_msgs(r);
        if tm.is_empty() {
            reply_tool("d", "task", obj(&[("tasks", arr(vec![task("child", "READ a.txt", &[])]))]))
        } else {
            assert!(tm[0].contains("\"completed\":1"), "parent must see the validated outcome: {}", tm[0]);
            reply_text("The delegated task completed and was validated.")
        }
    })));
    let e = env("loop", &RW, brain.clone(), TaskLimits::default());
    std::fs::write(e.root.join("a.txt"), "A").unwrap();
    let agent = Agent { exec: e.exec.clone(), principal: e.parent.clone(), model: brain, bus: e.bus.clone(), config: AgentConfig { system_prompt: "parent".into(), ..AgentConfig::default() } };
    let run = agent.run("have a sub-agent read a.txt", Arc::new(AtomicBool::new(false)));
    assert_eq!(run.outcome, nexdra_agent_loop::Outcome::Completed, "{:?}", run.outcome);
    assert_eq!(run.final_text, "The delegated task completed and was validated.");
    assert_eq!(run.steps[0].tool_calls[0].2, "ok");
    assert_eq!(e.manager.list().len(), 1);
}

#[test]
fn todo_write_keeps_a_separate_validated_list_per_agent() {
    let e = env("todo", &RW, reader_brain(), TaskLimits::default());
    let todo = |items: Vec<(&str, &str)>| obj(&[("todos", arr(items.into_iter().map(|(c, st)| obj(&[("content", s(c)), ("status", s(st))])).collect()))]);
    let out = e.exec.execute(&e.parent, "todo_write", &todo(vec![("plan", "completed"), ("build", "in_progress"), ("test", "pending")]), None).unwrap();
    assert_eq!((out.get("count").and_then(|c| c.as_i64()), out.get("in_progress").and_then(|c| c.as_i64())), (Some(3), Some(1)));
    assert_eq!(e.todos.get("parent").len(), 3);
    assert!(e.todos.get("someone-else").is_empty());
    assert!(e.exec.execute(&e.parent, "todo_write", &todo(vec![("a", "in_progress"), ("b", "in_progress")]), None).is_err());
    assert!(e.exec.execute(&e.parent, "todo_write", &todo(vec![("a", "weird")]), None).is_err());
    assert!(e.exec.execute(&e.parent, "todo_write", &todo(vec![("   ", "pending")]), None).is_err());
    assert_eq!(e.todos.get("parent").len(), 3, "a rejected update leaves the list unchanged");
    let child = e.parent.derive_child("parent.child", &[Category::Read], std::slice::from_ref(&e.root), &[]).unwrap();
    e.exec.execute(&child, "todo_write", &todo(vec![("child task", "pending")]), None).unwrap();
    assert_eq!(e.todos.get("parent.child").len(), 1);
    assert_eq!(e.todos.get("parent").len(), 3, "lists are per agent");
}
