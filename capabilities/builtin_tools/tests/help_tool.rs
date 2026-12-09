//! `nexdra_help` through the real executor: the index, one page, an unknown topic, and a topic that tries to name a path.
//! Own test binary: the pages folder is process-wide.

use nexdra_builtin_tools::{help, register_help};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::sync::Arc;

#[test]
fn the_agent_can_read_the_index_and_one_page_and_nothing_else() {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-help-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let pages = base.join("explain");
    std::fs::create_dir_all(&pages).unwrap();
    std::fs::write(pages.join("INDEX.md"), "# Explain files\n| sandbox |").unwrap();
    std::fs::write(pages.join("sandbox.md"), "# sandbox\nSummary: x\nCommands: nexdra sandbox\n\nbody").unwrap();
    std::fs::write(base.join("secret.md"), "NOT-A-PAGE").unwrap();
    help::set_dir(Some(pages));
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    let exec = Executor::new(bus, engine);
    register_help(&exec).unwrap();
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    // no category at all: the tool needs no permission, it only reads the installed pages
    let p = Principal::root("agent", &[Category::Read], std::slice::from_ref(&ws), std::slice::from_ref(&ws)).unwrap();
    let call = |input: Value| exec.execute(&p, "nexdra_help", &input, None).unwrap();
    let s = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();

    let v = call(Value::obj());
    assert_eq!(s(&v, "status"), "ok");
    assert!(s(&v, "index").contains("sandbox") && v.get("topics").and_then(|t| t.as_array()).unwrap().len() == 1, "{:?}", v);
    let v = call(Value::obj().with("topic", Value::str("sandbox")));
    assert!(s(&v, "page").contains("Commands: nexdra sandbox"), "{:?}", v);
    let v = call(Value::obj().with("topic", Value::str("nope")));
    assert_eq!(s(&v, "status"), "unknown_topic");
    for sneaky in ["../secret", "INDEX", "sandbox.md", "SANDBOX"] {
        let v = call(Value::obj().with("topic", Value::str(sneaky)));
        assert_eq!(s(&v, "status"), "unknown_topic", "{} must not be served: {:?}", sneaky, v);
        assert!(!s(&v, "page").contains("NOT-A-PAGE"));
    }
    help::set_dir(None);
    assert_eq!(s(&call(Value::obj()), "status"), "unavailable");
    let _ = std::fs::remove_dir_all(&base);
}
