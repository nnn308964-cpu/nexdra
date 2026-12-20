//! File, plan, search and insight actions of the `workspace` tool through the real Executor and permission engine.
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::{ExecError, Executor};
use nexdra_workspace::tool::register;
use nexdra_workspace::Workspace;
use std::sync::Arc;

struct Env {
    exec: Executor,
    weak: Principal,
    strong: Principal,
    ext: std::path::PathBuf,
    outside: std::path::PathBuf,
    tool: Arc<nexdra_workspace::tool::WorkspaceTool>,
}
fn setup(tag: &str, approve: bool) -> Env {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-wtf-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (dir, ext, outside) = (base.join("wos"), base.join("ext"), base.join("outside"));
    std::fs::create_dir_all(&ext).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let w = Workspace::create(&dir, "Main", "laptop", "linux").unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(move |_| approve)));
    let exec = Executor::new(bus, engine);
    let tool = register(&exec, w).unwrap();
    let roots = vec![dir.clone(), ext.clone()];
    let weak = Principal::root("agent", &[Category::Read, Category::Write], &roots, &roots).unwrap();
    let strong = Principal::root("agent", &[Category::Read, Category::Write, Category::Delete], &roots, &roots).unwrap();
    Env { exec, weak, strong, ext, outside, tool }
}
fn call(e: &Env, p: &Principal, input: &str) -> Result<Value, ExecError> {
    e.exec.execute(p, "workspace", &json::parse(input).unwrap(), None)
}
fn ok(e: &Env, input: &str) -> Value {
    call(e, &e.weak, input).unwrap_or_else(|x| panic!("{} -> {}", input, x))
}
fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn project(e: &Env) -> String {
    s(&ok(e, r#"{"action":"create_project","name":"Docs","purpose":"files","explicit_new_project":true}"#), "project_id")
}

#[test]
fn files_import_search_revisions_and_trash_work_through_the_tool_and_paths_outside_the_permission_roots_are_refused() {
    let e = setup("files", false);
    let p = project(&e);
    std::fs::write(e.ext.join("plan.txt"), b"launch the browser in spring").unwrap();
    std::fs::write(e.outside.join("secret.txt"), b"nope").unwrap();
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"grant_add","path":"{}"}}"#, e.outside.display())).is_err(), "granting a folder outside the principal's roots is denied by the permission engine");
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"import_file","project":"{}","path":"{}"}}"#, p, e.outside.join("secret.txt").display())).is_err());
    ok(&e, &format!(r#"{{"action":"grant_add","path":"{}"}}"#, e.ext.display()));
    let imp = ok(&e, &format!(r#"{{"action":"import_file","project":"{}","path":"{}"}}"#, p, e.ext.join("plan.txt").display()));
    assert_eq!(s(&imp, "outcome"), "imported");
    let id = s(&imp, "id");
    let r = ok(&e, r#"{"action":"search","text":"browser","query":{"content":true}}"#);
    assert_eq!(r.get("total").and_then(|x| x.as_i64()), Some(1));
    assert!(json::to_string(&r).contains("file content contains"));
    ok(&e, &format!(r#"{{"action":"replace_content","id":"{}","content":"launch in summer"}}"#, id));
    assert_eq!(ok(&e, &format!(r#"{{"action":"revisions","id":"{}"}}"#, id)).get("revisions").and_then(|x| x.as_array()).map(|a| a.len()), Some(2));
    assert_eq!(s(&ok(&e, &format!(r#"{{"action":"read_content","id":"{}"}}"#, id)), "text"), "launch in summer");
    ok(&e, &format!(r#"{{"action":"trash_file","id":"{}"}}"#, id));
    assert_eq!(ok(&e, &format!(r#"{{"action":"check_file","id":"{}"}}"#, id)).get("files").and_then(|f| f.as_array()).unwrap()[0].get("state").and_then(|x| x.as_str()), Some("trashed"));
    let h = ok(&e, &format!(r#"{{"action":"health","project":"{}"}}"#, p));
    assert_eq!(s(&h, "level"), "ok");
    assert!(ok(&e, r#"{"action":"portfolio"}"#).get("projects").and_then(|x| x.as_array()).unwrap().len() == 1);
    assert!(s(&ok(&e, &format!(r#"{{"action":"handover","project":"{}"}}"#, p)), "text").starts_with("# Handover: Docs"));
}

#[test]
fn a_permanent_delete_plan_needs_the_delete_permission_and_the_previewed_hash() {
    let e = setup("plan", true);
    let p = project(&e);
    let f = s(&ok(&e, &format!(r#"{{"action":"create_content","project":"{}","name":"old.txt","content":"x"}}"#, p)), "id");
    ok(&e, &format!(r#"{{"action":"trash_file","id":"{}"}}"#, f));
    let plan = ok(&e, &format!(r#"{{"action":"plan_create","project":"{}","steps":[{{"op":"purge","id":"{}"}}]}}"#, p, f));
    assert_eq!(plan.get("needs_approval").and_then(|x| x.as_bool()), Some(true));
    let (pid, hash) = (s(&plan, "id"), s(&plan, "hash"));
    // without the DELETE category the permission engine refuses the call outright
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"plan_execute","id":"{}","hash":"{}"}}"#, pid, hash)).is_err());
    // with it, a wrong hash is still refused by the tool
    assert!(call(&e, &e.strong, &format!(r#"{{"action":"plan_execute","id":"{}","hash":"deadbeef"}}"#, pid)).is_err());
    let r = call(&e, &e.strong, &format!(r#"{{"action":"plan_execute","id":"{}","hash":"{}"}}"#, pid, hash)).unwrap();
    assert_eq!(s(&r, "status"), "executed");
    assert!(s(&r, "approved_by").contains("permission prompt"), "{}", s(&r, "approved_by"));
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"get","id":"{}"}}"#, f)).is_err(), "the file is gone");
    let undo = ok(&e, &format!(r#"{{"action":"plan_undo","id":"{}"}}"#, pid));
    assert!(json::to_string(&undo).contains("irreversible"));
}

#[test]
fn the_model_cannot_enable_rules_or_resolve_conflicts_and_inbox_items_are_only_suggested() {
    let e = setup("inbox", false);
    let p = project(&e);
    let i = s(&ok(&e, r#"{"action":"inbox_capture","text":"Docs needs a changelog"}"#), "id");
    let sug = ok(&e, &format!(r#"{{"action":"inbox_suggest","id":"{}"}}"#, i));
    assert_eq!(sug.get("fields").and_then(|f| f.get("suggested_project")).and_then(|x| x.as_str()), Some(p.as_str()));
    assert_eq!(ok(&e, r#"{"action":"inbox_list"}"#).get("items").and_then(|x| x.as_array()).unwrap().len(), 1, "still waiting");
    let rule = ok(&e, &format!(r#"{{"action":"rule_create","project":"{}","name":"r","contains":"changelog"}}"#, p));
    assert_eq!(s(&rule, "outcome"), "created_disabled");
    assert_eq!(ok(&e, r#"{"action":"watch"}"#).get("inbox_filed_by_rules").and_then(|x| x.as_i64()), Some(0), "a disabled rule files nothing");
    assert!(call(&e, &e.weak, r#"{"action":"resolve_conflict","id":"x"}"#).is_err(), "there is no such action for the model");
    let st = ok(&e, r#"{"action":"sync_status"}"#);
    assert_eq!(st.get("open_conflicts").and_then(|x| x.as_i64()), Some(0));
}

// Covers: the autonomy mode. Default is ask; only the person changes it (the model has no such action); in suggest the model can read,
// search, simulate and propose but every change is refused with a reason; a simulation stores nothing and cannot be run.
#[test]
fn autonomy_mode_is_the_persons_to_set_and_suggest_blocks_changes_while_simulation_stores_nothing() {
    let e = setup("mode", false);
    let me = |i: &str| e.tool.run_as_person(&json::parse(i).unwrap());
    assert_eq!(s(&ok(&e, r#"{"action":"mode_get"}"#), "mode"), "ask");
    // the model cannot set it (no such action in its schema)
    assert!(call(&e, &e.strong, r#"{"action":"mode_set","mode":"auto_safe"}"#).is_err());
    assert_eq!(s(&ok(&e, r#"{"action":"mode_get"}"#), "mode"), "ask");
    // the person can, with a valid value only
    assert!(me(r#"{"action":"mode_set","mode":"reckless"}"#).is_err());
    assert_eq!(s(&me(r#"{"action":"mode_set","mode":"suggest"}"#).unwrap(), "outcome"), "set");
    // suggest: reads, search, plans and simulation work; changes do not
    let p = project_via_person(&e);
    assert!(call(&e, &e.weak, r#"{"action":"create_project","name":"Nope","purpose":"x","explicit_new_project":true}"#).is_err(), "no changes in suggest");
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"update","id":"{}","fields":{{"purpose":"y"}}}}"#, p)).is_err());
    assert!(call(&e, &e.weak, r#"{"action":"create_content","name":"a.txt","content":"x"}"#).is_err());
    let err = call(&e, &e.weak, r#"{"action":"create_project","name":"Nope","purpose":"x","explicit_new_project":true}"#).unwrap_err().to_string();
    assert!(err.contains("suggest"), "the refusal says why: {}", err);
    assert!(call(&e, &e.weak, r#"{"action":"search","text":"Docs"}"#).is_ok());
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"health","project":"{}"}}"#, p)).is_ok());
    // simulation: a preview, nothing stored, cannot be fetched or executed
    let sim = ok(&e, &format!(r#"{{"action":"simulate","project":"{}","steps":[{{"op":"trash","id":"fil:missing"}}]}}"#, p));
    assert_eq!(sim.get("stored").and_then(|x| x.as_bool()), Some(false));
    assert_eq!(s(&sim, "status"), "simulated");
    assert!(!sim.get("problems").and_then(|x| x.as_array()).map(|a| a.is_empty()).unwrap_or(true), "the simulation reports that the file does not exist");
    assert!(call(&e, &e.weak, r#"{"action":"plan_get","id":"simulation"}"#).is_err());
    assert!(call(&e, &e.weak, r#"{"action":"plan_execute","id":"simulation"}"#).is_err());
    // the person is never limited by the mode
    assert!(me(r#"{"action":"create_project","name":"Mine","purpose":"x","explicit_new_project":true}"#).is_ok());
    // back to ask: the model can create again
    me(r#"{"action":"mode_set","mode":"ask"}"#).unwrap();
    assert!(call(&e, &e.weak, r#"{"action":"create_project","name":"Back","purpose":"x","explicit_new_project":true}"#).is_ok());
}
fn project_via_person(e: &Env) -> String {
    s(&e.tool.run_as_person(&json::parse(r#"{"action":"create_project","name":"Docs","purpose":"files","explicit_new_project":true}"#).unwrap()).unwrap(), "project_id")
}

// Covers: auto_safe changes only whether ordinary in-workspace edits are prompted. A model whose permissions do NOT cover the workspace
// folder is stopped by the (denying) prompt in `ask` and lets through in `auto_safe`; folder access and deletion stay person-only.
#[test]
fn auto_safe_skips_the_prompt_for_ordinary_edits_only() {
    let e = setup("autosafe", false);
    e.tool.run_as_person(&json::parse(r#"{"action":"mode_set","mode":"auto_safe"}"#).unwrap()).unwrap();
    assert_eq!(s(&ok(&e, r#"{"action":"mode_get"}"#), "mode"), "auto_safe");
    let none = Principal::root("agent", &[Category::Read], &[e.outside.clone()], &[e.outside.clone()]).unwrap();
    let mk = r#"{"action":"create_project","name":"Auto","purpose":"x","explicit_new_project":true}"#;
    assert!(call(&e, &none, mk).is_ok(), "auto_safe: no prompt for an ordinary edit");
    e.tool.run_as_person(&json::parse(r#"{"action":"mode_set","mode":"ask"}"#).unwrap()).unwrap();
    assert!(call(&e, &none, r#"{"action":"create_project","name":"Auto2","purpose":"x","explicit_new_project":true}"#).is_err(), "ask: the prompt is shown and denied");
    e.tool.run_as_person(&json::parse(r#"{"action":"mode_set","mode":"auto_safe"}"#).unwrap()).unwrap();
    // a folder outside the roots is still refused, and a permanent delete still needs the person
    let out = e.outside.to_string_lossy().to_string();
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"grant_add","path":"{}"}}"#, out)).is_err(), "folder access is never automatic");
    let r = e.tool.run_as_person(&json::parse(r#"{"action":"purge_file","id":"fil:none","confirm":"fil:none"}"#).unwrap());
    assert!(r.is_err(), "nothing to purge");
    assert!(call(&e, &e.weak, r#"{"action":"purge_file","id":"fil:none","confirm":"fil:none"}"#).is_err(), "the model has no purge");
}

// Covers: restore from the person's entry point goes to a NEW folder, verifies, never overwrites the live workspace, and the model cannot do it.
#[test]
fn restoring_a_backup_goes_to_a_new_folder_and_only_the_person_can_do_it() {
    let e = setup("restore", false);
    let me = |i: String| e.tool.run_as_person(&json::parse(&i).unwrap());
    let pid = project_via_person(&e);
    let dest_dir = e.outside.join("bk");
    std::fs::create_dir_all(&dest_dir).unwrap();
    let b = me(format!(r#"{{"action":"backup_snapshot","path":"{}"}}"#, dest_dir.display())).unwrap();
    let path = s(&b, "path");
    assert!(me(format!(r#"{{"action":"backup_verify","path":"{}"}}"#, path)).unwrap().get("ok").and_then(|x| x.as_bool()).unwrap());
    assert!(call(&e, &e.strong, &format!(r#"{{"action":"backup_restore","path":"{}","dest":"{}"}}"#, path, e.outside.join("r1").display())).is_err(), "no such action for the model");
    let dest = e.outside.join("restored");
    let r = me(format!(r#"{{"action":"backup_restore","path":"{}","dest":"{}"}}"#, path, dest.display())).unwrap();
    assert_eq!(s(&r, "outcome"), "restored");
    assert_eq!(r.get("verified").and_then(|x| x.as_bool()), Some(true));
    let opened = Workspace::open(&dest).unwrap();
    assert!(opened.get(&pid, &nexdra_workspace::Scope::Workspace).is_ok(), "the project is in the restored copy");
    assert!(me(format!(r#"{{"action":"backup_restore","path":"{}","dest":"{}"}}"#, path, dest.display())).is_err(), "an existing folder is never overwritten");
    assert!(me(format!(r#"{{"action":"backup_restore","path":"{}"}}"#, path)).is_err(), "dest is required");
}
