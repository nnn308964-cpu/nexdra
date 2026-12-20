//! Context packages, health signals, attention and portfolio: deterministic rules, explained, honoring review intervals and status.
use nexdra_kernel::json::Value;
use nexdra_workspace::*;

const WS: Scope = Scope::Workspace;
const DAY: u64 = 86_400_000;
fn user() -> Actor {
    Actor::user("alice")
}
fn env(tag: &str) -> Workspace {
    let d = std::env::temp_dir().join(format!("nexdra-wins-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    Workspace::create(&d, "Main", "laptop", "linux").unwrap()
}
fn proj(w: &Workspace, n: &str) -> String {
    w.create_project(NewProject { actor: &user(), name: n, purpose: "ship it", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).unwrap().id
}
fn mk(w: &Workspace, p: &str, ty: &str, f: Value, label: Label) -> String {
    w.create_object(NewObject { actor: &user(), ty, project_id: Some(p), fields: f, tags: vec![], label, source: "t", op_key: None }).unwrap().id
}
fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}
fn codes(h: &nexdra_workspace::insight::Health) -> Vec<&'static str> {
    h.signals.iter().map(|s| s.code).collect()
}

#[test]
fn a_fresh_project_is_ok_and_staleness_follows_the_review_interval_and_status() {
    let w = env("stale");
    let p = proj(&w, "Fresh");
    assert_eq!(w.health(&p, now()).unwrap().level, "ok");
    let later = now() + 40 * DAY;
    let h = w.health(&p, later).unwrap();
    assert_eq!((h.level, codes(&h)), ("needs_attention", vec!["stale"]));
    assert!(h.signals[0].message.contains("review interval is 30 days"));
    w.update_object(&user(), &p, &Value::obj().with("review_interval_days", Value::Num(90.0)), None, None, &WS).unwrap();
    assert_eq!(w.health(&p, later).unwrap().level, "ok", "a longer review interval is respected");
    w.update_object(&user(), &p, &Value::obj().with("review_interval_days", Value::Num(7.0)).with("status", Value::str("on_hold")), None, None, &WS).unwrap();
    assert_eq!(w.health(&p, later).unwrap().level, "ok", "an on-hold project is not nagged about inactivity");
}

#[test]
fn dates_milestones_decisions_blocked_work_and_unavailable_files_each_raise_an_explained_signal() {
    let w = env("signals");
    let p = proj(&w, "Busy");
    w.update_object(&user(), &p, &Value::obj().with("target_date", Value::str("2020-01-31")), None, None, &WS).unwrap();
    let m = mk(&w, &p, "milestone", Value::obj().with("title", Value::str("Beta")).with("due", Value::str("2020-02-01")).with("status", Value::str("open")), Label::UserConfirmed);
    let d = mk(&w, &p, "decision", Value::obj().with("statement", Value::str("Use Rust")).with("status", Value::str("proposed")), Label::UserConfirmed);
    let t1 = mk(&w, &p, "task_ref", Value::obj().with("task_id", Value::str("1")).with("source_system", Value::str("dev")).with("status_snapshot", Value::str("open")), Label::Observed);
    let t2 = mk(&w, &p, "task_ref", Value::obj().with("task_id", Value::str("2")).with("source_system", Value::str("dev")).with("status_snapshot", Value::str("open")), Label::Observed);
    w.link(&user(), &t1, "depends_on", &t2, &WS).unwrap();
    let f = w.create_content(&user(), &p, None, "a.txt", b"x", None).unwrap().id;
    let hsh = w.get(&f, &WS).unwrap().text("sha256").to_string();
    std::fs::remove_file(w.dir().join("blobs").join(&hsh[..2]).join(&hsh)).unwrap();
    let h = w.health(&p, now() + 20 * DAY).unwrap();
    assert_eq!(h.level, "at_risk");
    let c = codes(&h);
    for want in ["past_target_date", "overdue_milestones", "unresolved_decisions", "blocked_items", "files_unavailable"] {
        assert!(c.contains(&want), "{} in {:?}", want, c);
    }
    assert_eq!(c[0..2].iter().filter(|x| ["past_target_date", "overdue_milestones"].contains(x)).count(), 2, "risks are listed first");
    assert!(h.signals.iter().find(|s| s.code == "overdue_milestones").unwrap().evidence.contains(&m));
    assert!(h.signals.iter().find(|s| s.code == "unresolved_decisions").unwrap().evidence.contains(&d));
    assert_eq!(h.signals.iter().find(|s| s.code == "blocked_items").unwrap().evidence, vec![t1.clone()]);
    // finishing the blocker clears the block
    w.update_object(&user(), &t2, &Value::obj().with("status_snapshot", Value::str("done")), None, None, &WS).unwrap();
    assert!(!codes(&w.health(&p, now()).unwrap()).contains(&"blocked_items"));
}

#[test]
fn context_package_is_sourced_marks_unconfirmed_and_outdated_and_flags_possible_contradictions() {
    let w = env("ctx");
    let p = proj(&w, "Ctx");
    let a = mk(&w, &p, "decision", Value::obj().with("statement", Value::str("Use SQLite")).with("status", Value::str("accepted")), Label::UserConfirmed);
    mk(&w, &p, "decision", Value::obj().with("statement", Value::str("Do not use SQLite")).with("status", Value::str("accepted")), Label::Inferred);
    mk(&w, &p, "note", Value::obj().with("title", Value::str("An inferred note")), Label::Inferred);
    let pkg = w.context_package(&p, now() + 45 * DAY).unwrap();
    let decs = pkg.get("accepted_decisions").and_then(|x| x.as_array()).unwrap();
    assert!(decs.iter().all(|d| d.get("source").is_some() && d.get("updated_at").is_some()), "every entry names its source and time");
    assert!(decs.iter().any(|d| d.get("source").and_then(|x| x.as_str()) == Some(a.as_str()) && d.get("outdated").is_some()));
    assert!(decs.iter().any(|d| d.get("unconfirmed").is_some()), "an inferred decision is marked unconfirmed");
    assert_eq!(pkg.get("possibly_conflicting_decisions").and_then(|x| x.as_array()).unwrap().len(), 1);
    assert!(pkg.get("note").and_then(|x| x.as_str()).unwrap().contains("unconfirmed"));
    let (_, text) = w.handover(&p, now()).unwrap();
    assert!(text.starts_with("# Handover: Ctx") && text.contains("(unconfirmed)") && text.contains(&a));
    let r = w.resume(&p, now() + 45 * DAY).unwrap();
    assert!(r.get("next_steps").and_then(|x| x.as_array()).unwrap().iter().all(|s| s.get("because").is_some()), "each next step says why");
}

#[test]
fn portfolio_attention_and_watch_tick_cover_all_projects_inbox_and_run_only_when_asked() {
    let w = env("port");
    let (a, b) = (proj(&w, "Alpha"), proj(&w, "Beta"));
    mk(&w, &b, "milestone", Value::obj().with("title", Value::str("Late")).with("due", Value::str("2020-01-01")).with("status", Value::str("open")), Label::UserConfirmed);
    w.inbox_capture(&user(), "something to sort", "t", None).unwrap();
    let rows = w.portfolio(now()).unwrap();
    assert_eq!(rows.len(), 2);
    let health_of = |id: &str| rows.iter().find(|r| r.get("id").and_then(|x| x.as_str()) == Some(id)).and_then(|r| r.get("health")).and_then(|x| x.as_str()).unwrap().to_string();
    assert_eq!((health_of(&a).as_str(), health_of(&b).as_str()), ("ok", "at_risk"));
    let att = w.attention(now(), 10).unwrap();
    assert_eq!(att[0].get("severity").and_then(|x| x.as_str()), Some("risk"), "most urgent first");
    assert!(att.iter().any(|x| x.get("code").and_then(|c| c.as_str()) == Some("inbox")));
    assert_eq!(w.attention(now(), 1).unwrap().len(), 1);
    w.update_object(&user(), &b, &Value::obj().with("status", Value::str("archived")), None, None, &WS).unwrap();
    assert_eq!(w.portfolio(now()).unwrap().len(), 1, "archived projects leave the portfolio");
    let t = w.watch_tick(&Actor::agent("claude"), now()).unwrap();
    assert!(t.get("runs").and_then(|x| x.as_str()).unwrap().contains("no background process"));
    assert!(w.events(None, 5).unwrap().iter().any(|e| e.get("operation").and_then(|x| x.as_str()) == Some("watch_tick")));
}
