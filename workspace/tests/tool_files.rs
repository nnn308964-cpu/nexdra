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
    engine: Arc<PermissionEngine>,
    dir: std::path::PathBuf,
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
    let exec = Executor::new(bus, engine.clone());
    let tool = register(&exec, w).unwrap();
    let roots = vec![dir.clone(), ext.clone()];
    let weak = Principal::root("agent", &[Category::Read, Category::Write], &roots, &roots).unwrap();
    let strong = Principal::root("agent", &[Category::Read, Category::Write, Category::Delete], &roots, &roots).unwrap();
    Env { exec, weak, strong, ext, engine, dir, outside, tool }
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

fn blob_files(dir: &std::path::Path) -> usize {
    let mut n = 0;
    if let Ok(shards) = std::fs::read_dir(dir.join("blobs")) {
        for sh in shards.flatten() {
            n += std::fs::read_dir(sh.path()).map(|r| r.flatten().count()).unwrap_or(0);
        }
    }
    n
}

// Covers: workspace.delete end to end. The model plans; only the person's plan_approve approves; the model's plan_execute then needs the
// guard (lockdown check + single-use prepared action) and the matching hash. Every refusal (no guard, not approved, wrong hash, Emergency
// Lockdown) deletes nothing and leaves the approval intact. The approved run removes the file's records AND its own stored bytes, keeps a
// blob another file still uses, and a repeat call runs nothing again.
#[test]
fn an_approved_permanent_delete_removes_the_records_and_that_files_blobs_and_every_refusal_leaves_the_approval_intact() {
    let e = setup("plan", true);
    let p = project(&e);
    let mk = |name: &str, text: &str| {
        let f = s(&ok(&e, &format!(r#"{{"action":"create_content","project":"{}","name":"{}","content":"{}"}}"#, p, name, text)), "id");
        ok(&e, &format!(r#"{{"action":"trash_file","id":"{}"}}"#, f));
        f
    };
    let doomed = mk("old.txt", "only in the doomed file");
    let twin_a = mk("a.txt", "shared bytes");
    let _twin_b = mk("b.txt", "shared bytes");
    let blobs_before = blob_files(&e.dir);
    assert_eq!(blobs_before, 2, "one blob for the doomed file and one shared by the twins");
    let plan = ok(&e, &format!(r#"{{"action":"plan_create","project":"{}","steps":[{{"op":"purge","id":"{}"}}]}}"#, p, doomed));
    let (pid, hash) = (s(&plan, "id"), s(&plan, "hash"));
    let prep = std::cell::RefCell::new(String::new());
    let exec = |hash: &str| call(&e, &e.strong, &format!(r#"{{"action":"plan_execute","id":"{}","hash":"{}","prepared_id":"{}"}}"#, pid, hash, prep.borrow()));
    let intact = |why: &str| {
        assert!(call(&e, &e.weak, &format!(r#"{{"action":"get","id":"{}"}}"#, doomed)).is_ok(), "{}: the file must still exist", why);
        assert_eq!(blob_files(&e.dir), blobs_before, "{}: no blob may be removed", why);
    };
    // without DELETE the engine refuses outright
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"plan_execute","id":"{}","hash":"{}"}}"#, pid, hash)).is_err());
    // no guard configured on the tool: refused
    assert!(exec(&hash).is_err());
    intact("no guard");
    let locked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let l2 = locked.clone();
    e.tool.set_guard(Box::new(move || l2.load(std::sync::atomic::Ordering::SeqCst)));
    // not approved by the person yet (the model cannot approve it itself)
    assert!(exec(&hash).is_err());
    assert!(call(&e, &e.strong, &format!(r#"{{"action":"plan_approve","id":"{}","hash":"{}"}}"#, pid, hash)).is_err(), "plan_approve is the person's");
    intact("not approved");
    let approved = e.tool.run_as_person(&json::parse(&format!(r#"{{"action":"plan_approve","id":"{}","hash":"{}"}}"#, pid, hash)).unwrap()).unwrap();
    assert_eq!(s(&approved, "status"), "approved");
    let prepared = s(&approved, "prepared_id").to_string();
    assert!(!prepared.is_empty(), "the person's approval returns the id of the prepared action");
    // the approval is stored in the workspace folder: a different opener (another process) sees it authorized, bound to this plan and hash
    let other = nexdra_kernel::pending::Store::open(e.dir.join("prepared-actions.json")).unwrap();
    assert_eq!(other.get(&prepared).unwrap().state, nexdra_kernel::pending::PState::Authorized);
    // the hash is right but no prepared id is named, or a made-up one: refused, nothing deleted, approval intact
    assert!(exec(&hash).unwrap_err().to_string().contains("prepared_id"));
    *prep.borrow_mut() = "pend_nonexistent".into();
    assert!(exec(&hash).is_err());
    intact("missing or unknown prepared id");
    assert_eq!(other.get(&prepared).unwrap().state, nexdra_kernel::pending::PState::Authorized, "refusals did not use it up");
    *prep.borrow_mut() = prepared.clone();
    // a wrong hash is refused and the approval stays
    assert!(exec("deadbeef").is_err());
    intact("wrong hash");
    assert_eq!(s(&ok(&e, &format!(r#"{{"action":"plan_get","id":"{}"}}"#, pid)), "status"), "approved", "a refused attempt leaves the approval intact");
    // the tool's own lockdown flag
    locked.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(exec(&hash).unwrap_err().to_string().contains("Lockdown"));
    intact("lockdown flag");
    // the permission engine's Emergency Lockdown refuses DELETE before the tool even runs
    locked.store(false, std::sync::atomic::Ordering::SeqCst);
    e.engine.set_lockdown(true);
    assert!(exec(&hash).is_err());
    intact("engine lockdown");
    assert_eq!(s(&ok(&e, &format!(r#"{{"action":"plan_get","id":"{}"}}"#, pid)), "status"), "approved");
    e.engine.set_lockdown(false);
    // the approved run
    let r = exec(&hash).unwrap();
    assert_eq!(s(&r, "status"), "executed");
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"get","id":"{}"}}"#, doomed)).is_err(), "the file object is gone");
    assert_eq!(blob_files(&e.dir), blobs_before - 1, "its own bytes are gone; the blob the twins share is kept");
    assert!(call(&e, &e.weak, &format!(r#"{{"action":"get","id":"{}"}}"#, twin_a)).is_ok(), "other files are untouched");
    assert_eq!(other.get(&prepared).unwrap().state, nexdra_kernel::pending::PState::Verified, "the prepared action is used up and closed");
    // the used id cannot be redeemed again for the same parameters, from any opener
    let params = json::parse(&format!(r#"{{"plan_id":"{}","hash":"{}"}}"#, pid, hash)).unwrap();
    assert!(other.redeem(&prepared, "workspace.delete", &params).is_err(), "single use");
    // a repeat returns the recorded outcome and runs nothing again
    assert_eq!(s(&exec(&hash).unwrap(), "status"), "executed");
    assert_eq!(blob_files(&e.dir), blobs_before - 1);
    // the general blob delete stays the person's
    assert!(call(&e, &e.strong, r#"{"action":"gc_delete"}"#).is_err());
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
    let none = Principal::root("agent", &[Category::Read], std::slice::from_ref(&e.outside), std::slice::from_ref(&e.outside)).unwrap();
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

// Covers: person-only means person-only. The actions the registry marks person-only (backup_snapshot, gc_delete, purge_file, backup_restore,
// plan_approve, sync_now, mode_set) are refused when the model calls them, whatever its permissions; gc_blobs (reached only through gc_delete) is
// therefore never model-callable; the person can still run backup_snapshot.
#[test]
fn person_only_actions_are_refused_to_the_model_including_backup_and_the_blob_delete() {
    let e = setup("persononly", false);
    for a in ["backup_snapshot", "gc_delete", "purge_file", "backup_restore", "plan_approve", "sync_now", "mode_set", "backup_verify"] {
        let input = format!(r#"{{"action":"{}","path":"x","id":"x","confirm":"x","dest":"x"}}"#, a);
        assert!(call(&e, &e.strong, &input).is_err(), "the model must not be able to call {}", a);
        assert!(call(&e, &e.weak, &input).is_err(), "nor with weaker grants: {}", a);
    }
    // the registry says the same thing
    let reg = |id: &str| nexdra_kernel::operations::lookup(id).unwrap();
    assert!(reg("workspace.backup").note.contains("person only") && reg("workspace.backup").auth == nexdra_kernel::operations::AuthMode::FreshEachTime);
    // and the person can back up
    let dir = std::env::temp_dir().join(format!("nx-bk-{}-{}", std::process::id(), line!()));
    let r = e.tool.run_as_person(&json::parse(&format!(r#"{{"action":"backup_snapshot","path":"{}"}}"#, dir.display())).unwrap());
    assert!(r.is_ok(), "{:?}", r.err());
    let _ = std::fs::remove_dir_all(&dir);
}
