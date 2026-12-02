//! StreamingToolExecutor with the real built-in tools, permission engine and filesystem.

use nexdra_builtin_tools::register_all;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::{CallStatus, ExecError, Executor, Outcome, StreamingToolExecutor, ToolCall};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn setup(tag: &str, cats: &[Category]) -> (StreamingToolExecutor, PathBuf) {
    let base = std::env::temp_dir().join(format!("nexdra-st-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(|_| true)));
    let exec = Arc::new(Executor::new(bus, engine));
    register_all(&exec).unwrap();
    let p = Principal::root("agent", cats, std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap();
    (StreamingToolExecutor::new(exec, Arc::new(p)), root)
}

fn obj(pairs: &[(&str, &str)]) -> Value {
    pairs.iter().fold(Value::obj(), |o, (k, v)| o.with(k, Value::str(v)))
}

fn call(id: &str, tool: &str, pairs: &[(&str, &str)]) -> ToolCall {
    ToolCall { id: id.into(), tool_id: tool.into(), input: obj(pairs) }
}

fn ok(o: &Outcome) -> &Value {
    match o {
        Outcome::Finished(Ok(v)) => v,
        other => panic!("expected success, got {:?}", other),
    }
}

const ALL: [Category; 3] = [Category::Read, Category::Write, Category::Execute];

#[test]
fn worked_example_runs_in_order_and_reads_see_earlier_writes() {
    let (st, root) = setup("example", &ALL);
    std::fs::write(root.join("a.txt"), "A").unwrap();
    std::fs::write(root.join("b.txt"), "B").unwrap();
    let calls = vec![
        call("read-a", "read", &[("path", "a.txt")]),
        call("read-b", "read", &[("path", "b.txt")]),
        call("write-c", "write", &[("path", "c.txt"), ("operation", "create"), ("content", "C")]),
        call("read-c", "read", &[("path", "c.txt")]),
        call("build", "shell", &[("command", "echo built")]),
    ];
    let stream = st.start(calls);
    let results = stream.collect_all();
    let ids: Vec<&str> = results.iter().map(|(i, _)| i.as_str()).collect();
    assert_eq!(ids, vec!["read-a", "read-b", "write-c", "read-c", "build"], "FIFO order");
    assert_eq!(ok(&results[0].1).get("content").and_then(|v| v.as_str()), Some("A"));
    assert_eq!(ok(&results[3].1).get("content").and_then(|v| v.as_str()), Some("C"), "read after write sees it");
    assert_eq!(ok(&results[4].1).get("stdout").and_then(|v| v.as_str()), Some("built\n"));
    assert!(stream.status().iter().all(|(_, s)| *s == CallStatus::Yielded));
}

#[test]
fn a_failing_write_aborts_everything_queued_behind_it() {
    let (st, root) = setup("abort", &ALL);
    std::fs::write(root.join("a.txt"), "A").unwrap();
    let calls = vec![
        call("bad", "write", &[("path", "a.txt"), ("operation", "create"), ("content", "x")]), // exists -> fails
        call("later-read", "read", &[("path", "a.txt")]),
        call("later-shell", "shell", &[("command", "echo no")]),
    ];
    let results = st.start(calls).collect_all();
    assert!(matches!(results[0].1, Outcome::Finished(Err(ExecError::Failed(_)))), "{:?}", results[0].1);
    for r in &results[1..] {
        assert!(matches!(&r.1, Outcome::Skipped(m) if m.contains("bad")), "{:?}", r);
    }
}

#[test]
fn a_denied_read_does_not_abort_independent_calls() {
    let (st, root) = setup("denied", &ALL);
    std::fs::write(root.join("a.txt"), "A").unwrap();
    let calls = vec![call("evil", "read", &[("path", "../../etc/passwd")]), call("good", "read", &[("path", "a.txt")])];
    let results = st.start(calls).collect_all();
    assert!(matches!(results[0].1, Outcome::Finished(Err(ExecError::Denied(_)))));
    assert_eq!(ok(&results[1].1).get("content").and_then(|v| v.as_str()), Some("A"));
}

#[test]
fn cancel_stops_a_running_command_and_skips_the_queue_quickly() {
    let (st, _root) = setup("cancel", &ALL);
    let calls = vec![call("slow", "shell", &[("command", "sleep 30")]), call("next", "shell", &[("command", "echo no")])];
    let started = Instant::now();
    let stream = st.start(calls);
    std::thread::sleep(Duration::from_millis(400));
    let st1 = stream.status();
    assert_eq!(st1[0].1, CallStatus::Executing);
    assert_eq!(st1[1].1, CallStatus::Queued);
    stream.cancel();
    let results = stream.collect_all();
    assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    assert!(matches!(results[0].1, Outcome::Finished(Err(ExecError::Cancelled))), "{:?}", results[0].1);
    assert!(matches!(results[1].1, Outcome::Skipped(_)));
}

#[test]
fn the_first_result_is_available_before_later_calls_finish() {
    let (st, root) = setup("early", &ALL);
    std::fs::write(root.join("a.txt"), "A").unwrap();
    let calls = vec![call("fast", "read", &[("path", "a.txt")]), call("slow", "shell", &[("command", "sleep 1")])];
    let stream = st.start(calls);
    let t = Instant::now();
    let (id, _) = stream.next_result().unwrap();
    assert_eq!(id, "fast");
    assert!(t.elapsed() < Duration::from_millis(800), "first result waited for the slow call");
    stream.collect_all();
}

#[test]
fn unknown_tools_are_reported_per_call() {
    let (st, _) = setup("unknown", &ALL);
    let results = st.start(vec![call("x", "nope", &[])]).collect_all();
    assert!(matches!(results[0].1, Outcome::Finished(Err(ExecError::UnknownTool(_)))));
}
