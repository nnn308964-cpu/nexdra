//! The safe command engine on real files: preview without effect, approval bound to the previewed steps, agents cannot approve,
//! collisions are found before anything runs, partial failure is reported, undo reverses what can be reversed.
use nexdra_kernel::json::Value;
use nexdra_workspace::plan::*;
use nexdra_workspace::*;

const WS: Scope = Scope::Workspace;
fn user() -> Actor {
    Actor::user("alice")
}
fn env(tag: &str) -> (Workspace, String) {
    let d = std::env::temp_dir().join(format!("nexdra-wplan-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let w = Workspace::create(&d, "Main", "laptop", "linux").unwrap();
    let p = w.create_project(NewProject { actor: &user(), name: "P", purpose: "p", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).unwrap().id;
    (w, p)
}
fn file(w: &Workspace, p: &str, name: &str) -> String {
    w.create_content(&user(), p, None, name, name.as_bytes(), None).unwrap().id
}
fn state(w: &Workspace, id: &str) -> String {
    w.get(id, &WS).map(|o| o.text("state").to_string()).unwrap_or_else(|_| "gone".into())
}

#[test]
fn a_preview_changes_nothing_lists_collisions_and_blocks_approval_when_there_are_problems() {
    let (w, p) = env("preview");
    let a = file(&w, &p, "a.txt");
    let b = file(&w, &p, "b.txt");
    let plan = w.plan_create(&user(), Some(&p), vec![Step::Rename(a.clone(), "b.txt".into()), Step::Trash("fil_nope".into())]).unwrap();
    assert!(plan.problems.iter().any(|m| m.contains(&b)), "{:?}", plan.problems);
    assert!(plan.problems.iter().any(|m| m.contains("not found")));
    assert!(plan.warnings.iter().any(|m| m.contains("coverage may be incomplete")));
    assert_eq!(w.get(&a, &WS).unwrap().text("name"), "a.txt", "the preview wrote nothing");
    assert!(matches!(w.plan_approve(&user(), &plan.id, &plan.hash), Err(WsError::Refused(_))));
    assert!(matches!(w.plan_execute(&user(), &plan.id), Err(WsError::Refused(_))), "a plan with problems never runs");
}

#[test]
fn a_small_safe_plan_runs_verifies_and_can_be_undone() {
    let (w, p) = env("small");
    let a = file(&w, &p, "a.txt");
    let b = file(&w, &p, "b.txt");
    let plan = w.plan_create(&Actor::agent("claude"), Some(&p), vec![Step::Trash(a.clone()), Step::Rename(b.clone(), "c.txt".into())]).unwrap();
    assert!(!plan.needs_approval && plan.problems.is_empty());
    let done = w.plan_execute(&Actor::agent("claude"), &plan.id).unwrap();
    assert_eq!(done.status, "executed");
    assert_eq!((state(&w, &a), w.get(&b, &WS).unwrap().text("name").to_string()), ("trashed".into(), "c.txt".into()));
    let again = w.plan_execute(&Actor::agent("claude"), &plan.id).unwrap();
    assert_eq!(again.status, "executed", "a repeated request replays the record and runs nothing twice");
    let ops = w.events(Some(&a), 50).unwrap().iter().filter(|e| e.get("operation").and_then(|x| x.as_str()) == Some("trash_file")).count();
    assert_eq!(ops, 1);
    let u = w.plan_undo(&user(), &plan.id).unwrap();
    assert_eq!(u.status, "undone");
    assert_eq!((state(&w, &a), w.get(&b, &WS).unwrap().text("name").to_string()), ("active".into(), "b.txt".into()));
}

#[test]
fn permanent_delete_and_bulk_need_the_persons_approval_bound_to_the_previewed_steps() {
    let (w, p) = env("approve");
    let a = file(&w, &p, "a.txt");
    w.trash_asset(&user(), &a, &WS).unwrap();
    let plan = w.plan_create(&Actor::agent("claude"), Some(&p), vec![Step::Purge(a.clone())]).unwrap();
    assert!(plan.needs_approval);
    assert!(matches!(w.plan_execute(&Actor::agent("claude"), &plan.id), Err(WsError::Refused(_))), "not approved");
    assert!(matches!(w.plan_approve(&Actor::agent("claude"), &plan.id, &plan.hash), Err(WsError::Refused(_))), "an agent cannot approve");
    assert!(matches!(w.plan_approve(&user(), &plan.id, "0000"), Err(WsError::Conflict(_))), "approval of other steps is not approval");
    w.plan_approve(&user(), &plan.id, &plan.hash).unwrap();
    let r = w.plan_execute(&Actor::agent("claude"), &plan.id).unwrap();
    assert_eq!(r.status, "executed");
    assert_eq!(state(&w, &a), "gone");
    let u = w.plan_undo(&user(), &plan.id).unwrap();
    assert_eq!(u.results[0].get("status").and_then(|x| x.as_str()), Some("irreversible"));
    // bulk
    let ids: Vec<String> = (0..6).map(|i| file(&w, &p, &format!("f{}.txt", i))).collect();
    let bulk = w.plan_create(&user(), Some(&p), ids.iter().map(|i| Step::Trash(i.clone())).collect()).unwrap();
    assert!(bulk.needs_approval, "more than {} files is bulk", BULK_THRESHOLD);
    assert!(w.plan_execute(&user(), &bulk.id).is_err());
}

#[test]
fn a_change_after_the_preview_stops_the_plan_and_reports_what_ran_and_what_did_not() {
    let (w, p) = env("partial");
    let (a, b, c) = (file(&w, &p, "a.txt"), file(&w, &p, "b.txt"), file(&w, &p, "c.txt"));
    let plan = w.plan_create(&user(), Some(&p), vec![Step::Trash(a.clone()), Step::Trash(b.clone()), Step::Trash(c.clone())]).unwrap();
    w.trash_asset(&user(), &b, &WS).unwrap(); // someone else trashed b after the preview
    let r = w.plan_execute(&user(), &plan.id).unwrap();
    let st: Vec<&str> = r.results.iter().filter_map(|x| x.get("status").and_then(|s| s.as_str())).collect();
    assert_eq!(st, vec!["ok", "failed", "not_run"]);
    assert_eq!(r.status, "failed");
    assert_eq!((state(&w, &a), state(&w, &c)), ("trashed".into(), "active".into()));
    let u = w.plan_undo(&user(), &plan.id).unwrap();
    assert_eq!(state(&w, &a), "active", "the step that ran is reversed");
    assert_eq!(state(&w, &b), "trashed", "what the plan did not do is not touched");
    assert_eq!(u.status, "undone");
}

#[test]
fn project_scope_cannot_plan_on_another_projects_files_and_dependents_are_warned_about() {
    let (w, p) = env("scope");
    let other = w.create_project(NewProject { actor: &user(), name: "Other", purpose: "p", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).unwrap().id;
    let a = file(&w, &p, "a.txt");
    let plan = w.plan_create(&user(), Some(&other), vec![Step::Trash(a.clone())]).unwrap();
    assert!(plan.problems.iter().any(|m| m.contains("not found")), "foreign files answer like missing ones");
    let n = w
        .create_object(NewObject {
            actor: &user(),
            ty: "note",
            project_id: Some(&p),
            fields: Value::obj().with("title", Value::str("uses a")),
            tags: vec![],
            label: Label::UserConfirmed,
            source: "t",
            op_key: None,
        })
        .unwrap()
        .id;
    w.link(&user(), &n, "references", &a, &WS).unwrap();
    let plan = w.plan_create(&user(), Some(&p), vec![Step::Trash(a)]).unwrap();
    assert!(plan.warnings.iter().any(|m| m.contains("1 other item")), "{:?}", plan.warnings);
}
