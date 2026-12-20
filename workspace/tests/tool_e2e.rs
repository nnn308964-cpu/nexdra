//! The `workspace` tool through the real Executor and permission engine: the model can only act through validated calls, reuse comes
//! before create, a focused session cannot see other projects, and the model cannot label its own work as the person's confirmed fact.
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::{ExecError, Executor};
use nexdra_workspace::tool::register;
use nexdra_workspace::Workspace;
use std::sync::Arc;

struct Env {
    exec: Executor,
    p: Principal,
    base: std::path::PathBuf,
}

fn setup(tag: &str, allow_write_root: bool) -> Env {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-wost-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join("wos");
    let w = Workspace::create(&dir, "Main", "laptop", "linux").unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(|_| false)));
    let exec = Executor::new(bus, engine);
    register(&exec, w).unwrap();
    let other = base.join("elsewhere");
    std::fs::create_dir_all(&other).unwrap();
    let roots = if allow_write_root { vec![base.clone()] } else { vec![other] };
    let p = Principal::root("agent", &[Category::Read, Category::Write], &roots, &roots).unwrap();
    Env { exec, p, base }
}
fn call(e: &Env, input: &str) -> Result<Value, ExecError> {
    e.exec.execute(&e.p, "workspace", &json::parse(input).unwrap(), None)
}
fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn must(e: &Env, input: &str) -> Value {
    call(e, input).unwrap_or_else(|x| panic!("{} -> {}", input, x))
}

#[test]
fn reuse_before_create_flows_through_the_tool_and_a_new_feature_is_not_a_new_project() {
    let e = setup("reuse", true);
    let d = r#"{"complexity":"medium","rationale":"a browser needs source, tests and design material","folders":[{"name":"Source"},{"name":"Design"},{"name":"Tests","parent":"Source"}]}"#;
    let made = must(&e, &format!(r#"{{"action":"create_project","name":"Nexdra Browser","purpose":"build a browser","explicit_new_project":true,"design":{}}}"#, d));
    assert_eq!(s(&made, "outcome"), "created");
    assert_eq!(made.get("objects_created").and_then(|x| x.as_i64()), Some(3));
    let pid = s(&made, "project_id");
    must(&e, &format!(r#"{{"action":"focus","id":"{}"}}"#, pid));
    // "I want to add a login system": the word new/feature does not create a project, even if the model tries
    let r = must(&e, r#"{"action":"create_project","name":"login system"}"#);
    assert_eq!(s(&r, "outcome"), "not_created");
    assert_eq!(s(r.get("resolution").unwrap(), "decision"), "use_existing_project");
    // even with the flag, an existing name is not duplicated
    let r = must(&e, r#"{"action":"create_project","name":"nexdra browser","explicit_new_project":true}"#);
    assert_eq!(s(&r, "outcome"), "not_created");
    assert_eq!(s(r.get("resolution").unwrap(), "decision"), "ask_the_user");
    let all = must(&e, r#"{"action":"list","type":"project","cross_project":true}"#);
    assert_eq!(all.get("count").and_then(|x| x.as_i64()), Some(1), "no second project appeared");
    // "Add a folder for tests" -> resolver says: inside the focused project
    let r = must(&e, r#"{"action":"resolve","verb":"add","noun":"folder","name":"tests"}"#);
    assert_eq!(s(&r, "decision"), "create_object");
    assert_eq!(s(&r, "project"), pid);
    let f = must(&e, r#"{"action":"create_object","type":"folder","fields":{"name":"Benchmarks"}}"#);
    assert_eq!(f.get("verified").and_then(|x| x.as_bool()), Some(true));
    assert_eq!(s(&f, "project_id"), pid);
    // "Save this idea" with nothing in focus-free context goes to the Inbox
    must(&e, r#"{"action":"focus"}"#);
    assert_eq!(s(&must(&e, r#"{"action":"resolve","verb":"save","noun":"idea"}"#), "decision"), "inbox");
}

#[test]
fn a_focused_session_cannot_read_or_link_another_project_unless_it_says_so() {
    let e = setup("iso", true);
    let a = s(&must(&e, r#"{"action":"create_project","name":"Alpha","explicit_new_project":true}"#), "project_id");
    let b = s(&must(&e, r#"{"action":"create_project","name":"Beta","explicit_new_project":true}"#), "project_id");
    let nb = s(&must(&e, &format!(r#"{{"action":"create_object","type":"note","project":"{}","fields":{{"title":"Beta secret plan"}}}}"#, b)), "id");
    must(&e, &format!(r#"{{"action":"focus","id":"{}"}}"#, a));
    assert!(call(&e, &format!(r#"{{"action":"get","id":"{}"}}"#, nb)).is_err(), "Beta's note is invisible from Alpha");
    let listed = must(&e, r#"{"action":"list","type":"note"}"#);
    assert_eq!(listed.get("count").and_then(|x| x.as_i64()), Some(0));
    assert!(call(&e, r#"{"action":"events"}"#).is_err(), "the workspace-wide audit view needs an explicit cross-project request");
    let wide = must(&e, &format!(r#"{{"action":"get","id":"{}","cross_project":true}}"#, nb));
    assert_eq!(s(wide.get("fields").unwrap(), "title"), "Beta secret plan");
    assert!(must(&e, r#"{"action":"events","cross_project":true}"#).get("events").and_then(|x| x.as_array()).map(|a| a.len() > 2).unwrap_or(false));
}

#[test]
fn the_model_cannot_label_its_work_as_confirmed_and_bad_input_writes_nothing() {
    let e = setup("label", true);
    let a = s(&must(&e, r#"{"action":"create_project","name":"Alpha","explicit_new_project":true}"#), "project_id");
    // the schema itself refuses the label
    assert!(call(&e, &format!(r#"{{"action":"create_object","type":"decision","project":"{}","label":"user_confirmed","fields":{{"statement":"s","status":"accepted"}}}}"#, a)).is_err());
    let d = must(&e, &format!(r#"{{"action":"create_object","type":"decision","project":"{}","fields":{{"statement":"use Rust","status":"proposed"}}}}"#, a));
    let got = must(&e, &format!(r#"{{"action":"get","id":"{}","cross_project":true}}"#, s(&d, "id")));
    assert_eq!(s(got.get("provenance").unwrap(), "label"), "proposed");
    // invalid design: too big for "simple"
    let before = must(&e, r#"{"action":"list","cross_project":true,"limit":100}"#).get("count").and_then(|x| x.as_i64()).unwrap();
    let big = r#"{"complexity":"simple","rationale":"r","folders":[{"name":"a"},{"name":"b"},{"name":"c"},{"name":"d"},{"name":"e"}]}"#;
    let err = call(&e, &format!(r#"{{"action":"create_project","name":"Tiny","explicit_new_project":true,"design":{}}}"#, big)).unwrap_err().to_string();
    assert!(err.contains("adaptive complexity"), "{}", err);
    let after = must(&e, r#"{"action":"list","cross_project":true,"limit":100}"#).get("count").and_then(|x| x.as_i64()).unwrap();
    assert_eq!(before, after, "nothing was registered");
    // an unknown action and wrong field values are refused
    assert!(call(&e, r#"{"action":"delete_everything"}"#).is_err());
    assert!(call(&e, &format!(r#"{{"action":"create_object","type":"note","project":"{}","fields":{{"title":5}}}}"#, a)).is_err());
}

#[test]
fn without_write_permission_for_the_workspace_folder_changes_are_denied_and_reads_still_work() {
    let e = setup("deny", false);
    assert!(call(&e, r#"{"action":"create_project","name":"Alpha","explicit_new_project":true}"#).is_err(), "a write outside the granted roots is denied");
    assert_eq!(must(&e, r#"{"action":"list","type":"project","cross_project":true}"#).get("count").and_then(|x| x.as_i64()), Some(0));
    assert_eq!(must(&e, r#"{"action":"status"}"#).get("store_verified").and_then(|x| x.as_bool()), Some(true));
    let _ = &e.base;
}

#[test]
fn types_relations_and_dependents_work_through_the_tool() {
    let e = setup("rel", true);
    let a = s(&must(&e, r#"{"action":"create_project","name":"Alpha","explicit_new_project":true}"#), "project_id");
    must(&e, &format!(r#"{{"action":"focus","id":"{}"}}"#, a));
    must(&e, r#"{"action":"define_type","schema":{"name":"experiment","version":1,"fields":[{"name":"hypothesis","type":"text","required":true}]}}"#);
    let x = s(&must(&e, r#"{"action":"create_object","type":"experiment","fields":{"hypothesis":"H"}}"#), "id");
    let t1 = s(&must(&e, r#"{"action":"create_object","type":"task_ref","fields":{"task_id":"1","source_system":"nexdra"}}"#), "id");
    let l = must(&e, &format!(r#"{{"action":"link","from":"{}","relation":"depends_on","to":"{}"}}"#, t1, x));
    assert_eq!(l.get("blocking").and_then(|v| v.as_bool()), Some(true));
    assert!(call(&e, &format!(r#"{{"action":"link","from":"{}","relation":"depends_on","to":"{}"}}"#, x, t1)).is_err(), "cycle refused");
    let deps = must(&e, &format!(r#"{{"action":"dependents","id":"{}"}}"#, x));
    assert_eq!(deps.get("edges").and_then(|v| v.as_array()).map(|a| a.len()), Some(1));
    let types = must(&e, r#"{"action":"types"}"#);
    assert!(types.get("types").and_then(|v| v.as_array()).unwrap().iter().any(|t| s(t, "name") == "experiment"));
}
