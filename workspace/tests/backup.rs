//! Backup, verify, restore (same device and as a new device), snapshot retention, and damage detection.
use nexdra_kernel::json::Value;
use nexdra_workspace::*;

const WS: Scope = Scope::Workspace;
fn user() -> Actor {
    Actor::user("alice")
}
fn base(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-wbk-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn filled(b: &std::path::Path) -> (Workspace, String, String, String) {
    let w = Workspace::create(&b.join("ws"), "Main", "laptop", "linux").unwrap();
    let p = w.create_project(NewProject { actor: &user(), name: "Alpha", purpose: "p", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).unwrap().id;
    let n = w
        .create_object(NewObject {
            actor: &user(),
            ty: "note",
            project_id: Some(&p),
            fields: Value::obj().with("title", Value::str("kept")),
            tags: vec!["t".into()],
            label: Label::UserConfirmed,
            source: "t",
            op_key: None,
        })
        .unwrap()
        .id;
    let f = w.create_content(&user(), &p, None, "a.txt", b"v1", None).unwrap().id;
    w.replace_content(&user(), &f, b"v2", None, &WS).unwrap();
    w.link(&user(), &n, "references", &f, &WS).unwrap();
    (w, p, n, f)
}

#[test]
fn backup_restores_everything_including_revisions_relations_and_audit_and_verifies() {
    let b = base("restore");
    let (w, p, n, f) = filled(&b);
    let ext = b.join("ext");
    std::fs::create_dir_all(&ext).unwrap();
    std::fs::write(ext.join("ref.txt"), b"only referenced").unwrap();
    w.grant_add(&user(), &ext, false).unwrap();
    w.reference_file(storage::Import { actor: &user(), project_id: &p, folder: None, source: &ext.join("ref.txt"), op_key: None }).unwrap();
    let info = w.backup_create(&b.join("backups")).unwrap();
    assert_eq!((info.blobs, info.references_not_included), (2, 1), "both revisions' content, and the reference is reported as not included");
    let v = Workspace::backup_verify(&info.path).unwrap();
    assert!(v.ok, "{:?}", v.problems);
    let r = Workspace::backup_restore(&info.path, &b.join("restored"), true).unwrap();
    assert_eq!((r.id.as_str(), r.device_id.as_str()), (w.id.as_str(), w.device_id.as_str()), "same workspace, same device");
    assert_eq!(r.get(&n, &WS).unwrap().tags, vec!["t".to_string()]);
    assert_eq!(r.read_content(&f, &WS).unwrap(), b"v2");
    assert_eq!(r.revisions(&f, &WS).unwrap().len(), 2);
    assert!(r.relations(&n, &WS).unwrap().iter().any(|e| e.rel == "references" && e.to == f));
    assert!(r.events(Some(&f), 20).unwrap().len() >= 2, "the audit trail is restored");
    assert!(r.grants().unwrap().is_empty(), "grants are per device and not restored");
    assert!(r.check_all(None, &WS).unwrap().iter().filter(|c| !c.ok).count() == 1, "only the reference is unavailable: its grant was not restored");
    // the restored device continues its own change numbering
    let before = r.change_cursor(&r.device_id).unwrap();
    r.update_object(&user(), &n, &Value::obj().with("title", Value::str("kept 2")), None, None, &WS).unwrap();
    assert!(r.change_cursor(&r.device_id).unwrap() > before);
    assert!(r.verify_store().unwrap());
}

#[test]
fn restoring_as_a_new_device_keeps_the_old_devices_history_as_another_devices() {
    let b = base("newdev");
    let (w, _p, n, _f) = filled(&b);
    let at_backup = w.change_cursor(&w.device_id).unwrap();
    let info = w.backup_create(&b.join("backups")).unwrap();
    let r = Workspace::backup_restore(&info.path, &b.join("copy"), false).unwrap();
    assert_eq!(r.id, w.id);
    assert_ne!(r.device_id, w.device_id);
    assert_eq!(r.get(&n, &WS).unwrap().text("title"), "kept");
    assert_eq!(r.cursors().unwrap().get(&w.device_id).copied(), Some(at_backup), "the old device's changes are known, so they are not asked for again");
    let (relay, _) = r.changes_for(&Default::default(), 10_000).unwrap();
    assert!(relay.iter().any(|c| c.get("device").and_then(|x| x.as_str()) == Some(w.device_id.as_str())), "they can still be relayed to others");
}

#[test]
fn damage_to_a_backup_is_found_by_verify_and_refused_by_restore() {
    let b = base("damage");
    let (w, _p, _n, f) = filled(&b);
    let info = w.backup_create(&b.join("backups")).unwrap();
    let h = w.get(&f, &WS).unwrap().text("sha256").to_string();
    std::fs::write(info.path.join("blobs").join(&h), b"tampered").unwrap();
    let v = Workspace::backup_verify(&info.path).unwrap();
    assert!(!v.ok && v.problems.iter().any(|m| m.contains("does not match")), "{:?}", v.problems);
    assert!(matches!(Workspace::backup_restore(&info.path, &b.join("x"), true), Err(WsError::Refused(_))));
    assert!(!b.join("x").exists(), "a refused restore leaves nothing behind");
}

#[test]
fn a_backup_is_refused_when_the_store_is_damaged_and_snapshots_keep_only_the_newest() {
    let b = base("snap");
    let (w, _p, _n, f) = filled(&b);
    let root = b.join("snaps");
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        w.backup_snapshot(&root, 2).unwrap();
    }
    let n = std::fs::read_dir(&root).unwrap().count();
    assert_eq!(n, 2, "retention keeps the newest 2");
    std::fs::write(root.join("notes.txt"), "not a backup").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    w.backup_snapshot(&root, 2).unwrap();
    assert!(root.join("notes.txt").exists(), "retention never touches other files");
    let h = w.get(&f, &WS).unwrap().text("sha256").to_string();
    let _ = h;
    let first = w.revisions(&f, &WS).unwrap()[0].sha256.clone();
    std::fs::write(w.dir().join("blobs").join(&first[..2]).join(&first), b"rot").unwrap();
    assert!(matches!(w.backup_create(&root), Err(WsError::Unverified(_))), "a backup of damaged content is refused, not silently made");
}
