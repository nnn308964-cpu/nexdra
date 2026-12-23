//! Workspace OS domain, end to end on the real engine (no mocks): identity and persistence, schemas, atomic mutations, idempotency,
//! provenance, project isolation, relationship rules, design limits, and the Intent and Context Resolver.
use nexdra_kernel::json::{self, Value};
use nexdra_workspace::resolver::*;
use nexdra_workspace::schema::*;
use nexdra_workspace::*;

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-wos-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}
fn ws(tag: &str) -> (Workspace, std::path::PathBuf) {
    let d = tmp(tag);
    (Workspace::create(&d, "Main", "test laptop", "linux").unwrap(), d)
}
fn user() -> Actor {
    Actor::user("alice")
}
fn project(w: &Workspace, name: &str) -> String {
    w.create_project(NewProject { actor: &user(), name, purpose: "p", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).unwrap().id
}
fn obj(w: &Workspace, ty: &str, p: Option<&str>, fields: &str) -> Result<Done, WsError> {
    w.create_object(NewObject { actor: &user(), ty, project_id: p, fields: json::parse(fields).unwrap(), tags: vec![], label: Label::UserConfirmed, source: "test", op_key: None })
}
fn design(c: Complexity, folders: &[(&str, Option<&str>)], notes: usize) -> Design {
    Design {
        complexity: c,
        rationale: "because the goal needs it".into(),
        folders: folders.iter().map(|(n, p)| FolderSpec { name: n.to_string(), parent: p.map(String::from) }).collect(),
        notes: (0..notes).map(|i| (format!("n{}", i), "x".into())).collect(),
        types_used: vec![],
    }
}

#[test]
fn identity_and_data_survive_a_restart_and_a_second_workspace_is_refused_in_the_same_place() {
    let (w, d) = ws("persist");
    let (wid, dev) = (w.id.clone(), w.device_id.clone());
    assert!(wid.starts_with("ws_") && dev.starts_with("dev_"));
    let p = project(&w, "Nexdra Browser");
    let n = obj(&w, "note", Some(&p), r#"{"title":"first note","content":"hello"}"#).unwrap().id;
    drop(w);
    let w2 = Workspace::open(&d).unwrap();
    assert_eq!((w2.id.as_str(), w2.device_id.as_str()), (wid.as_str(), dev.as_str()), "ids do not change when reopened");
    assert_eq!(w2.get(&n, &Scope::Project(p.clone())).unwrap().text("title"), "first note");
    assert_eq!(w2.get(&p, &Scope::Workspace).unwrap().text("name"), "Nexdra Browser");
    assert!(matches!(Workspace::create(&d, "Again", "x", "linux"), Err(WsError::Conflict(_))));
    assert!(w2.verify_store().unwrap());
}

#[test]
fn validation_reports_every_problem_and_nothing_is_written_when_it_fails() {
    let (w, _) = ws("valid");
    let p = project(&w, "A");
    let before = w.list(&Filter::default(), &Scope::Workspace, None, 1000).unwrap().len();
    let e = obj(&w, "decision", Some(&p), r#"{"rationale":5,"status":"maybe","unknown":1,"superseded_by":"dec_nope"}"#).unwrap_err();
    let WsError::Invalid(v) = e else { panic!() };
    let all = v.join(" | ");
    for want in ["statement is required", "rationale: wrong kind", "status: 'maybe' is not one of", "'unknown' is not a field", "superseded_by"] {
        assert!(all.contains(want), "missing '{}' in {}", want, all);
    }
    assert!(matches!(obj(&w, "nosuchtype", Some(&p), "{}"), Err(WsError::NotFound(_))));
    assert!(matches!(obj(&w, "note", Some("prj_missing"), r#"{"title":"t"}"#), Err(WsError::NotFound(_))));
    assert!(obj(&w, "milestone", Some(&p), r#"{"title":"m","status":"open","due":"2026-13-40"}"#).is_err(), "an impossible date is refused");
    assert_eq!(w.list(&Filter::default(), &Scope::Workspace, None, 1000).unwrap().len(), before, "failed requests left no objects");
    assert!(w.events(None, 100).unwrap().iter().all(|e| e.get("result").and_then(|r| r.as_str()) == Some("committed")), "only real changes are recorded as committed");
}

#[test]
fn custom_types_use_the_same_machinery_and_versions_may_only_extend() {
    let (w, _) = ws("types");
    let a = user();
    let exp = Schema {
        name: "experiment".into(),
        version: 1,
        builtin: false,
        fields: vec![
            Field { name: "hypothesis".into(), ty: FieldType::Text, required: true },
            Field { name: "state".into(), ty: FieldType::Select(vec!["planned".into(), "running".into()]), required: true },
        ],
    };
    w.define_type(&a, exp.clone()).unwrap();
    let p = project(&w, "Energy");
    let ok = obj(&w, "experiment", Some(&p), r#"{"hypothesis":"H1","state":"planned"}"#).unwrap();
    assert!(ok.id.starts_with("obj_"));
    assert!(obj(&w, "experiment", Some(&p), r#"{"hypothesis":"H1","state":"finished"}"#).is_err());
    // built-ins cannot be redefined; bad names and bad definitions are refused
    assert!(matches!(w.define_type(&a, Schema { name: "project".into(), ..exp.clone() }), Err(WsError::Refused(_))));
    assert!(w.define_type(&a, Schema { name: "Bad Name".into(), ..exp.clone() }).is_err());
    // v2: a new optional field and a new option are allowed
    let mut v2 = exp.clone();
    v2.version = 2;
    v2.fields.push(Field { name: "result".into(), ty: FieldType::Text, required: false });
    if let FieldType::Select(o) = &mut v2.fields[1].ty {
        o.push("done".into());
    }
    w.define_type(&a, v2.clone()).unwrap();
    assert_eq!(w.schema("experiment").unwrap().version, 2);
    // but removing a field, retyping, a new required field or skipping a version would orphan stored data
    let mut removed = v2.clone();
    removed.version = 3;
    removed.fields.remove(0);
    assert!(matches!(w.define_type(&a, removed), Err(WsError::Refused(_))));
    let mut req = v2.clone();
    req.version = 3;
    req.fields.push(Field { name: "budget".into(), ty: FieldType::Number, required: true });
    assert!(matches!(w.define_type(&a, req), Err(WsError::Refused(_))));
    let mut skip = v2.clone();
    skip.version = 9;
    assert!(matches!(w.define_type(&a, skip), Err(WsError::Refused(_))));
    assert_eq!(w.schema("experiment").unwrap().version, 2);
    assert!(w.get(&ok.id, &Scope::Workspace).is_ok(), "stored objects stay valid across versions");
}

#[test]
fn an_agent_cannot_claim_the_person_confirmed_something_and_every_change_leaves_an_event() {
    let (w, _) = ws("prov");
    let p = project(&w, "A");
    let agent = Actor::agent("planner");
    let bad = w.create_object(NewObject {
        actor: &agent,
        ty: "decision",
        project_id: Some(&p),
        fields: json::parse(r#"{"statement":"use Rust","status":"accepted"}"#).unwrap(),
        tags: vec![],
        label: Label::UserConfirmed,
        source: "model",
        op_key: None,
    });
    assert!(matches!(bad, Err(WsError::Refused(_))));
    let id = w
        .create_object(NewObject {
            actor: &agent,
            ty: "decision",
            project_id: Some(&p),
            fields: json::parse(r#"{"statement":"use Rust","status":"proposed"}"#).unwrap(),
            tags: vec!["lang".into()],
            label: Label::Proposed,
            source: "model",
            op_key: None,
        })
        .unwrap()
        .id;
    let o = w.get(&id, &Scope::Workspace).unwrap();
    assert_eq!((o.label.as_str(), o.created_by.as_str()), ("proposed", "planner"));
    w.update_object(&user(), &id, &json::parse(r#"{"status":"accepted","decided_on":"2026-12-17"}"#).unwrap(), None, None, &Scope::Workspace).unwrap();
    let o = w.get(&id, &Scope::Workspace).unwrap();
    assert_eq!((o.label.as_str(), o.text("status"), o.ver), ("user_confirmed", "accepted", 2));
    let evs = w.events(Some(&id), 10).unwrap();
    let ops: Vec<_> = evs.iter().map(|e| e.get("operation").and_then(|x| x.as_str()).unwrap().to_string()).collect();
    assert_eq!(ops.len(), 2);
    assert!(ops.contains(&"create_object".to_string()) && ops.contains(&"update_object".to_string()));
    assert!(evs.iter().any(|e| e.get("actor").and_then(|a| a.get("id")).and_then(|x| x.as_str()) == Some("planner")));
}

#[test]
fn a_retry_with_the_same_key_changes_nothing_and_a_stale_update_is_a_conflict() {
    let (w, _) = ws("idem");
    let p = project(&w, "A");
    let mk = || {
        w.create_object(NewObject {
            actor: &user(),
            ty: "note",
            project_id: Some(&p),
            fields: json::parse(r#"{"title":"once"}"#).unwrap(),
            tags: vec![],
            label: Label::UserConfirmed,
            source: "t",
            op_key: Some("req-1"),
        })
    };
    let a = mk().unwrap();
    let b = mk().unwrap();
    assert!(!a.replayed && b.replayed && a.id == b.id);
    assert_eq!(w.list(&Filter { ty: Some("note".into()), ..Default::default() }, &Scope::Workspace, None, 100).unwrap().len(), 1, "no duplicate was created");
    let n = w.get(&a.id, &Scope::Workspace).unwrap();
    w.update_object(&user(), &a.id, &json::parse(r#"{"content":"first"}"#).unwrap(), None, Some(n.ver), &Scope::Workspace).unwrap();
    let stale = w.update_object(&user(), &a.id, &json::parse(r#"{"content":"second"}"#).unwrap(), None, Some(n.ver), &Scope::Workspace);
    assert!(matches!(stale, Err(WsError::Conflict(_))), "{:?}", stale);
    assert_eq!(w.get(&a.id, &Scope::Workspace).unwrap().text("content"), "first");
}

#[test]
fn a_project_scope_never_reveals_or_links_another_project() {
    let (w, _) = ws("iso");
    let a = project(&w, "Alpha");
    let b = project(&w, "Beta");
    let na = obj(&w, "note", Some(&a), r#"{"title":"Design notes","content":"alpha private"}"#).unwrap().id;
    let nb = obj(&w, "note", Some(&b), r#"{"title":"Design notes","content":"beta private"}"#).unwrap().id;
    let sa = Scope::Project(a.clone());
    assert!(w.get(&na, &sa).is_ok());
    assert!(matches!(w.get(&nb, &sa), Err(WsError::OutOfScope(_))), "a foreign id is refused");
    let seen: Vec<_> = w.list(&Filter { ty: Some("note".into()), ..Default::default() }, &sa, None, 100).unwrap().iter().map(|o| o.id.clone()).collect();
    assert_eq!(seen, vec![na.clone()], "two notes with the same title: only this project's appears");
    assert!(matches!(w.link(&user(), &na, "related_to", &nb, &sa), Err(WsError::OutOfScope(_))));
    assert!(matches!(w.link(&user(), &na, "related_to", &nb, &Scope::Workspace), Ok(_)), "an explicit workspace-wide request may connect them");
    assert!(w.relations(&na, &sa).unwrap().is_empty(), "the project view does not show the edge leading to another project");
    assert_eq!(w.relations(&na, &Scope::Workspace).unwrap().len(), 1);
}

#[test]
fn relationships_are_validated_typed_acyclic_and_queryable() {
    let (w, _) = ws("rel");
    let u = user();
    let p = project(&w, "P");
    let f1 = obj(&w, "folder", Some(&p), r#"{"name":"A"}"#).unwrap().id;
    let f2 = obj(&w, "folder", Some(&p), r#"{"name":"B"}"#).unwrap().id;
    let f3 = obj(&w, "folder", Some(&p), r#"{"name":"C"}"#).unwrap().id;
    let s = Scope::Workspace;
    assert!(matches!(w.link(&u, &f1, "friends_with", &f2, &s), Err(WsError::Invalid(_))), "unknown relation");
    assert!(w.link(&u, &f1, "x_inspired_by", &f2, &s).is_ok(), "user-defined relations are allowed with the x_ prefix");
    assert!(matches!(w.link(&u, &f1, "contains", &f1, &s), Err(WsError::Invalid(_))), "self link");
    assert!(matches!(w.link(&u, &f1, "contains", "fld_missing", &s), Err(WsError::NotFound(_))), "endpoint must exist");
    w.link(&u, &f1, "contains", &f2, &s).unwrap();
    w.link(&u, &f2, "contains", &f3, &s).unwrap();
    assert!(matches!(w.link(&u, &f3, "contains", &f1, &s), Err(WsError::Refused(_))), "containment cycle");
    assert!(matches!(w.link(&u, &f1, "contains", &f3, &s), Err(WsError::Conflict(_))), "a second parent");
    // blocking versus informational
    let t1 = obj(&w, "task_ref", Some(&p), r#"{"task_id":"7","source_system":"nexdra"}"#).unwrap().id;
    let t2 = obj(&w, "task_ref", Some(&p), r#"{"task_id":"8","source_system":"nexdra"}"#).unwrap().id;
    w.link(&u, &t1, "depends_on", &t2, &s).unwrap();
    w.link(&u, &t1, "related_to", &f1, &s).unwrap();
    assert!(matches!(w.link(&u, &t2, "depends_on", &t1, &s), Err(WsError::Refused(_))), "dependency cycle");
    let edges = w.relations(&t1, &s).unwrap();
    assert!(edges.iter().any(|e| e.rel == "depends_on" && e.blocking) && edges.iter().any(|e| e.rel == "related_to" && !e.blocking));
    let deps = w.dependents(&t2, &s).unwrap();
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0].from, t1, "what depends on t2");
    w.unlink(&u, &t1, "depends_on", &t2).unwrap();
    assert!(w.dependents(&t2, &s).unwrap().is_empty());
    assert!(matches!(w.unlink(&u, &t1, "depends_on", &t2), Err(WsError::NotFound(_))));
    assert!(w.verify_store().unwrap());
}

#[test]
fn a_project_with_a_design_is_created_whole_or_not_at_all_and_complexity_is_capped() {
    let (w, _) = ws("design");
    let u = user();
    let np =
        |name: &'static str, d: Option<Design>, key: Option<&'static str>| NewProject { actor: &u, name, purpose: "goal", design: d, label: Label::UserConfirmed, op_key: key, allow_same_name: false };
    // a rich-but-valid medium design
    let d = design(Complexity::Medium, &[("Sources", None), ("Notes", None), ("Papers", Some("Sources"))], 2);
    let id = w.create_project(np("Energy storage", Some(d), Some("k1"))).unwrap();
    let inside = w.list(&Filter { project_id: Some(id.id.clone()), ..Default::default() }, &Scope::Workspace, None, 100).unwrap();
    assert_eq!(inside.len(), 5, "3 folders + 2 notes");
    assert!(w.stored_design(&id.id).unwrap().is_some(), "the design is persisted as project data");
    let rel = w.relations(&id.id, &Scope::Workspace).unwrap();
    assert_eq!(rel.iter().filter(|e| e.rel == "contains" && e.from == id.id).count(), 2, "top-level folders are contained by the project");
    // retry with the same key: no second project
    let again = w.create_project(np("Energy storage", Some(design(Complexity::Medium, &[("Sources", None), ("Notes", None), ("Papers", Some("Sources"))], 2)), Some("k1"))).unwrap();
    assert!(again.replayed && again.id == id.id);
    // clutter is refused: a simple request cannot get a large structure
    let before = w.list(&Filter::default(), &Scope::Workspace, None, 10_000).unwrap().len();
    let big = design(Complexity::Simple, &[("a", None), ("b", None), ("c", None), ("d", None)], 0);
    assert!(matches!(w.create_project(np("Tiny", Some(big), None)), Err(WsError::Invalid(v)) if v[0].contains("adaptive complexity")));
    // invalid designs: cycle, unknown parent, duplicate, missing rationale, unknown type
    for (label, d) in [
        ("cycle", design(Complexity::Medium, &[("a", Some("b")), ("b", Some("a"))], 0)),
        ("unknown parent", design(Complexity::Medium, &[("a", Some("zzz"))], 0)),
        ("duplicate", design(Complexity::Medium, &[("a", None), ("A", None)], 0)),
        ("no rationale", Design { rationale: " ".into(), ..design(Complexity::Medium, &[("a", None)], 0) }),
        ("unknown type", Design { types_used: vec!["ghost".into()], ..design(Complexity::Medium, &[("a", None)], 0) }),
    ] {
        assert!(w.create_project(np("Broken", Some(d), None)).is_err(), "{}", label);
    }
    assert_eq!(w.list(&Filter::default(), &Scope::Workspace, None, 10_000).unwrap().len(), before, "failed constructions left nothing registered");
    assert!(w.projects_named("Broken").unwrap().is_empty() && w.projects_named("Tiny").unwrap().is_empty());
    // reuse before create: the same name is a conflict unless explicitly allowed
    assert!(matches!(w.create_project(np("energy STORAGE", None, None)), Err(WsError::Conflict(_))));
    let allowed = w.create_project(NewProject { allow_same_name: true, ..np("energy storage", None, None) });
    assert!(allowed.is_ok());
    // an agent's design is labelled as the agent's proposal, never as user-confirmed
    let agent = Actor::agent("architect");
    let ap = w
        .create_project(NewProject {
            actor: &agent,
            name: "Agent made",
            purpose: "p",
            design: Some(design(Complexity::Simple, &[("Docs", None)], 0)),
            label: Label::Proposed,
            op_key: None,
            allow_same_name: false,
        })
        .unwrap();
    let kids = w.list(&Filter { project_id: Some(ap.id.clone()), ..Default::default() }, &Scope::Workspace, None, 10).unwrap();
    assert_eq!(kids[0].label, "proposed");
    assert!(w.verify_store().unwrap());
}

#[test]
fn archiving_changes_status_only_and_an_archived_project_takes_nothing_new() {
    let (w, _) = ws("arch");
    let p = project(&w, "Old");
    let n = obj(&w, "note", Some(&p), r#"{"title":"keep me"}"#).unwrap().id;
    w.update_object(&user(), &p, &json::parse(r#"{"status":"archived"}"#).unwrap(), None, None, &Scope::Workspace).unwrap();
    assert_eq!(w.get(&n, &Scope::Workspace).unwrap().text("title"), "keep me", "archiving did not touch the contents");
    assert!(matches!(obj(&w, "note", Some(&p), r#"{"title":"late"}"#), Err(WsError::Refused(_))));
    w.update_object(&user(), &p, &json::parse(r#"{"status":"active"}"#).unwrap(), None, None, &Scope::Workspace).unwrap();
    assert!(obj(&w, "note", Some(&p), r#"{"title":"restored"}"#).is_ok());
    // an archived name does not block a new project of the same name
    w.update_object(&user(), &p, &json::parse(r#"{"status":"archived"}"#).unwrap(), None, None, &Scope::Workspace).unwrap();
    assert!(w.create_project(NewProject { actor: &user(), name: "Old", purpose: "again", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).is_ok());
}

// ---- Intent and Context Resolver: the table from the specification --------------------------------------------------------------------

fn intent(verb: Verb, noun: Noun) -> Intent {
    Intent { verb, noun, name: None, project_hint: None, workspace_level: false, explicit_new_project: false, destination_folder: None }
}

#[test]
fn the_resolver_reuses_context_and_never_creates_a_project_nobody_asked_for() {
    let (w, _) = ws("res");
    let browser = project(&w, "Nexdra Browser");
    let core = project(&w, "Nexdra Core");
    let none = Context::default();
    let in_browser = Context { current_project: Some(browser.clone()) };
    // "Add a folder for tests" while working in Nexdra Browser -> a folder INSIDE it, not a new project
    let mut i = intent(Verb::Add, Noun::Folder);
    i.name = Some("tests".into());
    assert_eq!(resolve(&w, &i, &in_browser).unwrap(), Resolution::CreateObject { ty: "folder".into(), project: Some(browser.clone()) });
    // "I want to add a login system" (a new feature, said with the word 'new') -> still no project
    let mut feat = intent(Verb::Create, Noun::Project);
    feat.name = Some("login system".into());
    assert_eq!(resolve(&w, &feat, &in_browser).unwrap(), Resolution::UseExistingProject { id: browser.clone() });
    // "Add this idea to my project" with a named project
    let mut idea = intent(Verb::Add, Noun::Idea);
    idea.project_hint = Some("Nexdra Core".into());
    assert_eq!(resolve(&w, &idea, &none).unwrap(), Resolution::CreateObject { ty: "idea".into(), project: Some(core.clone()) });
    // "Save this idea" with no context -> Inbox, never a guess
    assert_eq!(resolve(&w, &intent(Verb::Save, Noun::Idea), &none).unwrap(), Resolution::Inbox);
    // "Save this image" with no destination -> Inbox as well
    assert_eq!(resolve(&w, &intent(Verb::Save, Noun::File), &none).unwrap(), Resolution::Inbox);
    // "Create a Research folder" (general) -> workspace-level folder only
    let mut gen = intent(Verb::Create, Noun::Folder);
    gen.name = Some("Research".into());
    gen.workspace_level = true;
    assert_eq!(resolve(&w, &gen, &none).unwrap(), Resolution::CreateObject { ty: "folder".into(), project: None });
    // a folder with no context and not marked general -> ask
    let mut loose = intent(Verb::Create, Noun::Folder);
    loose.name = Some("Research".into());
    assert!(matches!(resolve(&w, &loose, &none).unwrap(), Resolution::Ask { candidates, .. } if candidates.len() == 2));
    // "Change the project design" -> modify the current project
    assert_eq!(resolve(&w, &intent(Verb::Modify, Noun::Project), &in_browser).unwrap(), Resolution::ModifyProject { id: browser.clone() });
    assert!(matches!(resolve(&w, &intent(Verb::Modify, Noun::Project), &none).unwrap(), Resolution::Ask { .. }));
    // "Create a new project" (explicit) -> creates; without a name it asks; with an existing name it asks instead of duplicating
    let mut newp = intent(Verb::Create, Noun::Project);
    newp.explicit_new_project = true;
    assert!(matches!(resolve(&w, &newp, &none).unwrap(), Resolution::Ask { .. }));
    newp.name = Some("Energy Research".into());
    assert_eq!(resolve(&w, &newp, &in_browser).unwrap(), Resolution::CreateProject { name: "Energy Research".into() });
    newp.name = Some("nexdra core".into());
    assert!(matches!(resolve(&w, &newp, &none).unwrap(), Resolution::Ask { candidates, .. } if candidates[0].0 == core), "reuse before create");
    // an unknown project name asks and offers near matches rather than creating
    let mut ghost = intent(Verb::Add, Noun::Note);
    ghost.project_hint = Some("Nexdra".into());
    assert!(matches!(resolve(&w, &ghost, &none).unwrap(), Resolution::Ask { candidates, .. } if candidates.len() == 2));
    // a custom noun must have a defined type
    assert!(matches!(resolve(&w, &intent(Verb::Add, Noun::Custom("experiment".into())), &in_browser).unwrap(), Resolution::Refuse { .. }));
}

#[test]
fn two_projects_with_a_design_folder_make_a_move_ambiguous_until_the_context_or_name_decides() {
    let (w, _) = ws("move");
    let a = project(&w, "Alpha");
    let b = project(&w, "Beta");
    let fa = obj(&w, "folder", Some(&a), r#"{"name":"Design"}"#).unwrap().id;
    let fb = obj(&w, "folder", Some(&b), r#"{"name":"Design"}"#).unwrap().id;
    let mut mv = intent(Verb::Move, Noun::File);
    mv.destination_folder = Some("Design".into());
    // no context: ask which one
    match resolve(&w, &mv, &Context::default()).unwrap() {
        Resolution::Ask { candidates, .. } => assert_eq!(candidates.len(), 2),
        o => panic!("{:?}", o),
    }
    // the current project decides
    assert_eq!(resolve(&w, &mv, &Context { current_project: Some(a.clone()) }).unwrap(), Resolution::MoveInto { folder: fa });
    // a named project decides, even against the current context
    mv.project_hint = Some("Beta".into());
    assert_eq!(resolve(&w, &mv, &Context { current_project: Some(a.clone()) }).unwrap(), Resolution::MoveInto { folder: fb });
    // no folder of that name: ask, do not create one silently
    mv.destination_folder = Some("Nope".into());
    assert!(matches!(resolve(&w, &mv, &Context::default()).unwrap(), Resolution::Ask { .. }));
}

#[test]
fn two_projects_with_the_same_name_make_a_named_target_ambiguous() {
    let (w, _) = ws("dup");
    let a = project(&w, "Alpha");
    let a2 = w.create_project(NewProject { actor: &user(), name: "Alpha", purpose: "second", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: true }).unwrap().id;
    let mut i = intent(Verb::Add, Noun::Note);
    i.project_hint = Some("Alpha".into());
    match resolve(&w, &i, &Context::default()).unwrap() {
        Resolution::Ask { candidates, .. } => {
            let ids: Vec<_> = candidates.iter().map(|c| c.0.clone()).collect();
            assert!(ids.contains(&a) && ids.contains(&a2));
        }
        o => panic!("{:?}", o),
    }
    // an exact id is never ambiguous
    i.project_hint = Some(a2.clone());
    assert_eq!(resolve(&w, &i, &Context::default()).unwrap(), Resolution::CreateObject { ty: "note".into(), project: Some(a2) });
}

#[test]
fn listing_is_filtered_paged_and_stable_for_a_thousand_projects() {
    let (w, _) = ws("scale");
    let u = user();
    let mut batch_ids = vec![];
    for i in 0..1000 {
        let id =
            w.create_project(NewProject { actor: &u, name: &format!("Project {:04}", i), purpose: "bulk", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: true }).unwrap().id;
        batch_ids.push(id);
    }
    let f = Filter { ty: Some("project".into()), ..Default::default() };
    let mut after: Option<String> = None;
    let mut total = 0;
    let mut seen = std::collections::BTreeSet::new();
    loop {
        let page = w.list(&f, &Scope::Workspace, after.as_deref(), 100).unwrap();
        if page.is_empty() {
            break;
        }
        after = page.last().map(|o| o.id.clone());
        for o in &page {
            assert!(seen.insert(o.id.clone()), "no object appears on two pages");
        }
        total += page.len();
    }
    assert_eq!(total, 1000);
    let hit = w.list(&Filter { ty: Some("project".into()), name_contains: Some("0500".into()), ..Default::default() }, &Scope::Workspace, None, 10).unwrap();
    assert_eq!(hit.len(), 1);
    assert_eq!(hit[0].text("name"), "Project 0500");
    assert!(w.verify_store().unwrap());
}

#[test]
fn the_object_json_view_carries_provenance_and_no_secrets_fields() {
    let (w, _) = ws("view");
    let r = obj(&w, "resource", None, r#"{"label":"Prod DB","kind":"database","endpoint":"https://db.example.com","secret_ref":"vault:prod-db"}"#).unwrap();
    let v = w.get(&r.id, &Scope::Workspace).unwrap().to_value();
    assert_eq!(v.get("provenance").and_then(|p| p.get("label")).and_then(|x| x.as_str()), Some("user_confirmed"));
    assert_eq!(v.get("fields").and_then(|f| f.get("secret_ref")).and_then(|x| x.as_str()), Some("vault:prod-db"));
    assert!(obj(&w, "resource", None, r#"{"label":"x","kind":"k","endpoint":"ftp://nope"}"#).is_err(), "only http(s) endpoints");
    let _ = Value::Null;
}
