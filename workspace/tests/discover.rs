//! Search, collections, Inbox triage and rules on the real engine.
use nexdra_kernel::json::Value;
use nexdra_workspace::discover::*;
use nexdra_workspace::*;

const WS: Scope = Scope::Workspace;
fn user() -> Actor {
    Actor::user("alice")
}
fn env(tag: &str) -> Workspace {
    let d = std::env::temp_dir().join(format!("nexdra-wdisc-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    Workspace::create(&d, "Main", "laptop", "linux").unwrap()
}
fn proj(w: &Workspace, n: &str) -> String {
    w.create_project(NewProject { actor: &user(), name: n, purpose: "p", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).unwrap().id
}
fn note(w: &Workspace, p: &str, title: &str, content: &str, tags: &[&str]) -> String {
    w.create_object(NewObject {
        actor: &user(),
        ty: "note",
        project_id: Some(p),
        fields: Value::obj().with("title", Value::str(title)).with("content", Value::str(content)),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        label: Label::UserConfirmed,
        source: "t",
        op_key: None,
    })
    .unwrap()
    .id
}
fn q(text: &str) -> Query {
    Query { text: Some(text.into()), ..Default::default() }
}

#[test]
fn search_ranks_by_where_it_matched_explains_why_and_respects_filters_scope_and_paging() {
    let w = env("search");
    let (a, b) = (proj(&w, "Alpha"), proj(&w, "Beta"));
    let n1 = note(&w, &a, "Budget plan", "numbers", &["q3"]);
    let n2 = note(&w, &a, "Meeting", "we discussed the budget", &[]);
    let _n3 = note(&w, &b, "Budget in beta", "x", &[]);
    let r = w.search(&q("budget"), &WS, 0, 10).unwrap();
    assert_eq!(r.total, 3);
    assert_eq!(r.hits[0].why, vec!["name contains 'budget'".to_string()]);
    assert!(r.hits.iter().any(|h| h.object.id == n2 && h.why[0].contains("field 'content'")));
    let scoped = w.search(&q("budget"), &Scope::Project(a.clone()), 0, 10).unwrap();
    assert_eq!(scoped.total, 2, "a project scope never returns another project's objects");
    assert_eq!(w.search(&Query { tag: Some("q3".into()), ..Default::default() }, &WS, 0, 10).unwrap().hits[0].object.id, n1);
    assert_eq!(w.search(&Query { ty: Some("project".into()), text: Some("alp".into()), ..Default::default() }, &WS, 0, 10).unwrap().total, 1);
    assert_eq!(w.search(&Query { fields: vec![("status".into(), "active".into())], ty: Some("project".into()), ..Default::default() }, &WS, 0, 10).unwrap().total, 2);
    let p1 = w.search(&q("budget"), &WS, 0, 2).unwrap();
    let p2 = w.search(&q("budget"), &WS, 2, 2).unwrap();
    assert_eq!((p1.hits.len(), p2.hits.len(), p1.total), (2, 1, 3));
    assert!(!p2.hits.iter().any(|h| p1.hits.iter().any(|x| x.object.id == h.object.id)));
    // relationship-aware: a linked object that does not match itself is shown after, with the link as the reason
    let c = note(&w, &a, "Unrelated title", "zzz", &[]);
    w.link(&user(), &c, "references", &n1, &WS).unwrap();
    let r = w.search(&q("budget plan"), &Scope::Project(a), 0, 10).unwrap();
    let rel = r.hits.iter().find(|h| h.object.id == c).expect("related item found");
    assert!(rel.why[0].contains("related to 'Budget plan' (references)"));
}

#[test]
fn search_finds_text_inside_files_only_when_asked_and_hides_the_trash() {
    let w = env("content");
    let p = proj(&w, "Docs");
    let f = w.create_content(&user(), &p, None, "log.txt", b"the quick brown fox", None).unwrap().id;
    w.create_content(&user(), &p, None, "pic.png", b"fox but binary", None).unwrap();
    assert_eq!(w.search(&q("fox"), &WS, 0, 10).unwrap().total, 0, "content is not searched unless asked");
    let r = w.search(&Query { text: Some("fox".into()), content: true, ..Default::default() }, &WS, 0, 10).unwrap();
    assert_eq!(r.total, 1);
    assert!(r.hits[0].why[0].contains("file content"));
    w.trash_asset(&user(), &f, &WS).unwrap();
    assert_eq!(w.search(&Query { text: Some("fox".into()), content: true, ..Default::default() }, &WS, 0, 10).unwrap().total, 0);
    assert_eq!(w.search(&Query { text: Some("log".into()), include_trashed: true, ..Default::default() }, &WS, 0, 10).unwrap().total, 1);
}

#[test]
fn collections_group_without_moving_and_saved_searches_follow_the_data_and_unavailable_members_are_flagged() {
    let w = env("coll");
    let p = proj(&w, "P");
    let n = note(&w, &p, "Roadmap", "x", &["now"]);
    let f = w.create_content(&user(), &p, None, "spec.txt", b"s", None).unwrap().id;
    let c = w.create_collection(&user(), "Reading list", None).unwrap();
    w.collection_add(&user(), &c, &n).unwrap();
    w.collection_add(&user(), &c, &f).unwrap();
    assert_eq!(w.get(&n, &WS).unwrap().project_id.as_deref(), Some(p.as_str()), "the original stays in its project");
    let m = w.collection_members(&c, &WS).unwrap();
    assert_eq!(m.len(), 2);
    assert!(m.iter().all(|(_, warn)| warn.is_none()));
    // a managed blob goes missing: the collection warns, it does not drop the member
    let h = w.get(&f, &WS).unwrap().text("sha256").to_string();
    std::fs::remove_file(w.dir().join("blobs").join(&h[..2]).join(&h)).unwrap();
    let m = w.collection_members(&c, &WS).unwrap();
    assert!(m.iter().any(|(o, warn)| o.id == f && warn.as_deref().unwrap_or("").contains("missing")));
    w.collection_remove(&user(), &c, &f).unwrap();
    assert_eq!(w.collection_members(&c, &WS).unwrap().len(), 1);
    // saved search
    let sc = w.create_collection(&user(), "Now", Some(&Query { tag: Some("now".into()), ..Default::default() })).unwrap();
    assert_eq!(w.collection_members(&sc, &WS).unwrap().len(), 1);
    note(&w, &p, "Another", "y", &["now"]);
    assert_eq!(w.collection_members(&sc, &WS).unwrap().len(), 2, "a saved search follows the data");
    assert!(w.collection_add(&user(), &n, &n).is_err(), "only collections have members");
}

#[test]
fn inbox_captures_without_deciding_suggests_with_reasons_and_files_only_on_instruction_keeping_the_item() {
    let w = env("inbox");
    let p = proj(&w, "Nexdra Browser");
    let id = w.inbox_capture(&user(), "Nexdra Browser needs a dark mode toggle", "quick capture", None).unwrap();
    assert_eq!(w.get(&id, &WS).unwrap().project_id, None, "capture decides nothing");
    let s = w.inbox_suggest(&Actor::agent("claude"), &id).unwrap();
    assert_eq!(s.text("suggested_project"), p);
    assert!(s.text("reason").contains("mentions the project 'Nexdra Browser'"));
    assert_eq!(
        s.fields.get("confidence").and_then(|x| match x {
            Value::Num(n) => Some(*n),
            _ => None,
        }),
        Some(0.8)
    );
    assert_eq!(w.search(&Query { ty: Some("note".into()), ..Default::default() }, &WS, 0, 10).unwrap().total, 0, "suggesting created nothing");
    let n = w.inbox_file(&user(), &id, &p, "note", "triage").unwrap();
    let it = w.get(&id, &WS).unwrap();
    assert_eq!((it.text("state"), it.text("filed_as")), ("triaged", n.as_str()), "the item is kept and points at what it became");
    assert!(w.relations(&n, &WS).unwrap().iter().any(|e| e.rel == "derived_from" && e.to == id));
    assert!(matches!(w.inbox_file(&user(), &id, &p, "note", "triage"), Err(WsError::Conflict(_))), "no double filing");
    assert!(w.inbox_file(&user(), &id, &p, "decision", "t").is_err());
    assert_eq!(w.inbox_list(true, None, 10).unwrap().len(), 0);
    assert_eq!(w.inbox_list(false, None, 10).unwrap().len(), 1);
}

#[test]
fn rules_act_only_when_enabled_by_the_person_and_agents_cannot_enable_them() {
    let w = env("rules");
    let p = proj(&w, "Ops");
    let rid = w.rule_create(&Actor::agent("claude"), "invoices", "invoice", &p, "note").unwrap();
    let it = w.inbox_capture(&user(), "Invoice 42 from ACME", "mail", None).unwrap();
    assert!(w.inbox_apply_rules(&user()).unwrap().is_empty(), "an agent-proposed rule is disabled");
    assert!(matches!(w.rule_enable(&Actor::agent("claude"), &rid, true), Err(WsError::Refused(_))));
    w.rule_enable(&user(), &rid, true).unwrap();
    let done = w.inbox_apply_rules(&user()).unwrap();
    assert_eq!(done.len(), 1);
    let n = w.get(&done[0].1, &WS).unwrap();
    assert_eq!((n.label.as_str(), n.source.as_str()), ("inferred", format!("rule:{}", rid).as_str()), "a rule's work is labelled inferred, never user_confirmed");
    assert_eq!(w.get(&it, &WS).unwrap().text("state"), "triaged");
    assert!(w.inbox_apply_rules(&user()).unwrap().is_empty(), "nothing is filed twice");
    assert!(w.rule_create(&user(), "x", "ab", &p, "note").is_err());
}
