//! `manage_behavior` through the real executor: a change is stored only after the person's yes, a no or nobody-to-ask stores nothing, an
//! invalid rule is refused without bothering the person, and what is reported is what was saved.

use nexdra_builtin_tools::behavior::Store;
use nexdra_builtin_tools::register_behavior;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[test]
fn the_agent_stores_a_rule_only_with_the_persons_yes_and_reports_what_was_saved() {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-bt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (cfg, ws) = (base.join("cfg"), base.join("ws"));
    std::fs::create_dir_all(&ws).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    let asked = Arc::new(AtomicUsize::new(0));
    let answer = Arc::new(std::sync::Mutex::new(Some(true)));
    {
        let (asked, answer) = (asked.clone(), answer.clone());
        engine.set_approver(Some(Arc::new(move |req| {
            asked.fetch_add(1, Ordering::SeqCst);
            assert!(req.target.contains("behavioral rule"), "the person is shown the exact change: {}", req.target);
            answer.lock().unwrap().unwrap_or(false)
        })));
    }
    let exec = Executor::new(bus, engine.clone());
    register_behavior(&exec, engine.clone(), cfg.clone(), "proj-1".into()).unwrap();
    let p = Principal::root("agent", &[Category::Read], std::slice::from_ref(&ws), std::slice::from_ref(&ws)).unwrap();
    let call = |input: Value| exec.execute(&p, "manage_behavior", &input, None).unwrap();
    let s = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let add = |text: &str| Value::obj().with("action", Value::str("add")).with("text", Value::str(text)).with("scope", Value::str("project")).with("reason", Value::str("the person said so"));

    // yes: stored, reported with the saved rule, and it is on disk for the next conversation
    let v = call(add("Check the files and dependencies first, then change as few files as possible"));
    assert_eq!(s(&v, "status"), "applied", "{:?}", v);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    let on_disk = Store::load(&cfg);
    assert_eq!(on_disk.rules.len(), 1);
    assert_eq!((on_disk.rules[0].scope.as_str(), on_disk.rules[0].project_id.as_str(), on_disk.rules[0].source.as_str()), ("project", "proj-1", "natural_language"));
    assert_eq!(on_disk.applicable("proj-1").len(), 1);
    assert_eq!(on_disk.applicable("other-project").len(), 0);

    // an invalid rule is refused without asking anyone
    let v = call(add("my key is sk-abcdefghijklmnopqrstuvwx keep it")); // audit-allow: deliberate fake key
    assert_eq!(s(&v, "status"), "refused");
    assert_eq!(asked.load(Ordering::SeqCst), 1, "the person was not bothered");
    assert_eq!(Store::load(&cfg).rules.len(), 1);

    // no: nothing changes
    *answer.lock().unwrap() = Some(false);
    let v = call(Value::obj().with("action", Value::str("delete")).with("id", Value::str("b1")));
    assert_eq!(s(&v, "status"), "declined");
    assert_eq!(Store::load(&cfg).rules.len(), 1, "a declined change is not applied");

    // list is free and says which rules apply here
    let asked_before = asked.load(Ordering::SeqCst);
    let v = call(Value::obj().with("action", Value::str("list")));
    assert_eq!(asked.load(Ordering::SeqCst), asked_before);
    assert_eq!(v.get("rules").and_then(|r| r.as_array()).unwrap().len(), 1);

    // yes to a delete, then the person's own undo (store level) brings it back
    *answer.lock().unwrap() = Some(true);
    assert_eq!(s(&call(Value::obj().with("action", Value::str("delete")).with("id", Value::str("b1"))), "status"), "applied");
    assert!(Store::load(&cfg).rules.is_empty());
    let mut st = Store::load(&cfg);
    st.undo().unwrap();
    st.save(&cfg).unwrap();
    assert_eq!(Store::load(&cfg).rules.len(), 1);

    // nobody to ask: nothing is stored
    engine.set_approver(None);
    let v = call(add("A second rule that nobody approved"));
    assert_eq!(s(&v, "status"), "not_asked");
    assert_eq!(Store::load(&cfg).rules.len(), 1);
}
