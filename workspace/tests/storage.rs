//! Unified storage on the real engine and real files: import, reference, revisions, trash/restore/purge, export, integrity, duplicates,
//! grants (traversal, symlink escape, revoke), blob GC.
use nexdra_kernel::json::Value;
use nexdra_workspace::storage::*;
use nexdra_workspace::*;
use std::path::{Path, PathBuf};

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-wst-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn user() -> Actor {
    Actor::user("alice")
}
struct Env {
    w: Workspace,
    p: String,
    ext: PathBuf,
}
fn env(tag: &str) -> Env {
    let base = tmp(tag);
    let w = Workspace::create(&base.join("ws"), "Main", "laptop", "linux").unwrap();
    let p = w.create_project(NewProject { actor: &user(), name: "Docs", purpose: "p", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).unwrap().id;
    let ext = base.join("ext");
    std::fs::create_dir_all(&ext).unwrap();
    Env { w, p, ext }
}
fn imp<'a>(e: &'a Env, a: &'a Actor, src: &'a Path) -> Import<'a> {
    Import { actor: a, project_id: &e.p, folder: None, source: src, op_key: None }
}
const WS: Scope = Scope::Workspace;

#[test]
fn import_copies_into_the_managed_store_and_verifies_hash_size_and_content() {
    let e = env("import");
    let f = e.ext.join("a.txt");
    std::fs::write(&f, b"hello world").unwrap();
    let a = user();
    assert!(matches!(e.w.import_file(imp(&e, &a, &f)), Err(WsError::Refused(m)) if m.contains("outside every granted folder")), "no grant, no read");
    e.w.grant_add(&a, &e.ext, false).unwrap();
    let id = e.w.import_file(imp(&e, &a, &f)).unwrap().id;
    let o = e.w.get(&id, &WS).unwrap();
    assert_eq!(o.text("sha256"), "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9");
    assert_eq!(o.fields.get("size").and_then(|x| x.as_i64()), Some(11));
    std::fs::write(&f, b"changed afterwards").unwrap();
    assert_eq!(e.w.read_content(&id, &WS).unwrap(), b"hello world", "the managed copy is independent of the original");
    assert!(e.w.check_asset(&id, &WS).unwrap().ok);
}

#[test]
fn grants_refuse_traversal_symlink_escape_and_root_and_revoking_makes_references_unavailable_not_deleted() {
    let e = env("grants");
    let a = user();
    let secret = e.ext.parent().unwrap().join("secret.txt");
    std::fs::write(&secret, b"s3cret").unwrap();
    let granted = e.ext.join("g");
    std::fs::create_dir_all(&granted).unwrap();
    let g = e.w.grant_add(&a, &granted, false).unwrap();
    assert!(matches!(e.w.grant_add(&a, Path::new("/"), false), Err(WsError::Refused(_))));
    let sneaky = granted.join("..").join("..").join("secret.txt");
    assert!(matches!(e.w.import_file(imp(&e, &a, &sneaky)), Err(WsError::Refused(m)) if m.contains("..")));
    let link = granted.join("link.txt");
    if nexdra_kernel::platform::create_symlink(&secret, &link).is_ok() {
        assert!(matches!(e.w.import_file(imp(&e, &a, &link)), Err(WsError::Refused(_))), "a symlink pointing outside the grant is refused");
    }
    let ok = granted.join("ok.txt");
    std::fs::write(&ok, b"fine").unwrap();
    let id = e.w.reference_file(imp(&e, &a, &ok)).unwrap().id;
    assert_eq!(e.w.check_asset(&id, &WS).unwrap().state, "available");
    e.w.grant_revoke(&a, &g.id).unwrap();
    let c = e.w.check_asset(&id, &WS).unwrap();
    assert!(!c.ok && c.state == "unavailable", "{:?}", c);
    assert!(e.w.get(&id, &WS).is_ok(), "the file object is kept");
    assert!(ok.exists(), "the original is untouched");
    assert!(e.w.read_content(&id, &WS).is_err());
}

#[test]
fn reference_detects_a_changed_or_missing_file_and_copies_no_bytes() {
    let e = env("ref");
    let a = user();
    e.w.grant_add(&a, &e.ext, true).unwrap();
    let f = e.ext.join("r.txt");
    std::fs::write(&f, b"one").unwrap();
    let id = e.w.reference_file(imp(&e, &a, &f)).unwrap().id;
    assert!(e.w.gc_blobs(false, 0).unwrap().is_empty() && !e.w.dir().join("blobs").exists(), "referencing stores no blob");
    std::fs::write(&f, b"two!").unwrap();
    assert_eq!(e.w.check_asset(&id, &WS).unwrap().state, "changed");
    std::fs::remove_file(&f).unwrap();
    assert_eq!(e.w.check_asset(&id, &WS).unwrap().state, "missing");
    assert!(matches!(e.w.replace_content(&a, &id, b"x", None, &WS), Err(WsError::Refused(_))), "references have no revisions here");
}

#[test]
fn revisions_replace_restore_and_never_rewrite_history_and_stale_writes_conflict() {
    let e = env("rev");
    let a = user();
    let d = e.w.create_content(&a, &e.p, None, "n.txt", b"v1", None).unwrap();
    let v2 = e.w.replace_content(&a, &d.id, b"v2", Some(d.ver), &WS).unwrap();
    assert!(matches!(e.w.replace_content(&a, &d.id, b"lost update", Some(d.ver), &WS), Err(WsError::Conflict(_))), "stale version is refused");
    assert_eq!(e.w.read_content(&d.id, &WS).unwrap(), b"v2");
    let r = e.w.restore_revision(&a, &d.id, 1, &WS).unwrap();
    assert!(r.ver > v2.ver);
    assert_eq!(e.w.read_content(&d.id, &WS).unwrap(), b"v1");
    let revs = e.w.revisions(&d.id, &WS).unwrap();
    assert_eq!(revs.iter().map(|r| r.n).collect::<Vec<_>>(), vec![1, 2, 3], "restoring adds a revision");
    assert_eq!(revs[0].sha256, revs[2].sha256);
}

#[test]
fn trash_restore_purge_and_gc_keep_data_until_a_deliberate_confirmed_delete() {
    let e = env("trash");
    let a = user();
    let id = e.w.create_content(&a, &e.p, None, "t.txt", b"to delete", None).unwrap().id;
    let hash = e.w.get(&id, &WS).unwrap().text("sha256").to_string();
    e.w.trash_asset(&a, &id, &WS).unwrap();
    assert!(matches!(e.w.purge_asset(&a, &id, "wrong", &WS), Err(WsError::Refused(_))));
    e.w.restore_asset(&a, &id, &WS).unwrap();
    assert!(matches!(e.w.purge_asset(&a, &id, &id, &WS), Err(WsError::Refused(m)) if m.contains("trash")), "an active file cannot be purged");
    e.w.trash_asset(&a, &id, &WS).unwrap();
    assert!(e.w.gc_blobs(false, 0).unwrap().is_empty(), "a trashed file still needs its blob");
    // a live file with the same name blocks the restore instead of being replaced
    let twin = e.w.create_content(&a, &e.p, None, "t.txt", b"other", None).unwrap().id;
    assert!(matches!(e.w.restore_asset(&a, &id, &WS), Err(WsError::Conflict(m)) if m.contains(&twin)));
    assert_eq!(e.w.purge_asset(&a, &id, &id, &WS).unwrap(), 1);
    assert!(matches!(e.w.get(&id, &WS), Err(WsError::NotFound(_))));
    assert_eq!(e.w.gc_blobs(false, 0).unwrap(), vec![hash.clone()]);
    assert_eq!(e.w.gc_blobs(false, 3600).unwrap().len(), 0, "young blobs are kept");
    e.w.gc_blobs(true, 0).unwrap();
    assert!(e.w.gc_blobs(false, 0).unwrap().is_empty());
    assert!(e.w.check_asset(&twin, &WS).unwrap().ok, "other files are untouched by gc");
    assert!(e.w.events(Some(&id), 20).unwrap().iter().any(|v| v.get("operation").and_then(|x| x.as_str()) == Some("purge_file")), "the delete is in the audit trail");
}

#[test]
fn managed_blob_damage_is_detected_and_blocks_copy_and_restore() {
    let e = env("corrupt");
    let a = user();
    let d = e.w.create_content(&a, &e.p, None, "c.bin", b"precious", None).unwrap();
    let h = e.w.get(&d.id, &WS).unwrap().text("sha256").to_string();
    let bp = e.w.dir().join("blobs").join(&h[..2]).join(&h);
    std::fs::write(&bp, b"bit rot!").unwrap();
    let c = e.w.check_asset(&d.id, &WS).unwrap();
    assert!(!c.ok && c.state == "corrupt");
    assert!(matches!(e.w.read_content(&d.id, &WS), Err(WsError::Unverified(_))));
    assert!(matches!(e.w.copy_asset(&a, &d.id, None, None, &WS), Err(WsError::Refused(_))));
    std::fs::remove_file(&bp).unwrap();
    assert_eq!(e.w.check_asset(&d.id, &WS).unwrap().state, "missing");
}

#[test]
fn rename_move_copy_validate_names_folders_and_share_blobs() {
    let e = env("ops");
    let a = user();
    let fld =
        e.w.create_object(NewObject {
            actor: &a,
            ty: "folder",
            project_id: Some(&e.p),
            fields: Value::obj().with("name", Value::str("Reports")),
            tags: vec![],
            label: Label::UserConfirmed,
            source: "t",
            op_key: None,
        })
        .unwrap()
        .id;
    let id = e.w.create_content(&a, &e.p, None, "x.md", b"# hi", None).unwrap().id;
    assert!(matches!(e.w.rename_asset(&a, &id, "a/b", &WS), Err(WsError::Invalid(_))));
    assert!(matches!(e.w.rename_asset(&a, &id, "..", &WS), Err(WsError::Invalid(_))));
    e.w.rename_asset(&a, &id, "y.md", &WS).unwrap();
    e.w.move_asset(&a, &id, Some(&fld), &WS).unwrap();
    assert_eq!(e.w.get(&id, &WS).unwrap().text("folder"), fld);
    assert!(matches!(e.w.move_asset(&a, &id, Some("fld_nope"), &WS), Err(WsError::Invalid(_))));
    let c = e.w.copy_asset(&a, &id, None, None, &WS).unwrap().id;
    assert_eq!(e.w.get(&c, &WS).unwrap().text("name"), "y copy.md");
    assert_eq!(e.w.get(&c, &WS).unwrap().text("sha256"), e.w.get(&id, &WS).unwrap().text("sha256"));
    let blobs = std::fs::read_dir(e.w.dir().join("blobs")).unwrap().flat_map(|s| std::fs::read_dir(s.unwrap().path()).unwrap()).count();
    assert_eq!(blobs, 1, "a copy shares the blob");
    // project scope hides files of other projects
    let other = e.w.create_project(NewProject { actor: &a, name: "Other", purpose: "p", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).unwrap().id;
    assert!(matches!(e.w.read_content(&id, &Scope::Project(other)), Err(WsError::OutOfScope(_))));
}

#[test]
fn export_needs_a_writable_grant_never_overwrites_and_verifies() {
    let e = env("export");
    let a = user();
    let id = e.w.create_content(&a, &e.p, None, "e.txt", b"export me", None).unwrap().id;
    let dest = e.ext.join("out.txt");
    assert!(matches!(e.w.export_asset(&a, &id, &dest, &WS), Err(WsError::Refused(_))), "no grant");
    e.w.grant_add(&a, &e.ext, false).unwrap();
    assert!(matches!(e.w.export_asset(&a, &id, &dest, &WS), Err(WsError::Refused(m)) if m.contains("read-only")));
    e.w.grant_add(&a, &e.ext, true).unwrap();
    let t = e.w.export_asset(&a, &id, &dest, &WS).unwrap();
    assert_eq!(std::fs::read(&t).unwrap(), b"export me");
    assert!(matches!(e.w.export_asset(&a, &id, &dest, &WS), Err(WsError::Conflict(_))), "never overwrites");
}

#[test]
fn duplicates_are_suggested_in_three_strengths_and_never_removed() {
    let e = env("dups");
    let a = user();
    let x = e.w.create_content(&a, &e.p, None, "report.txt", b"same", None).unwrap().id;
    let y = e.w.create_content(&a, &e.p, None, "copy of.txt", b"same", None).unwrap().id;
    let p1 = e.w.create_content(&a, &e.p, None, "plan.txt", b"aaaa", None).unwrap().id;
    let fld =
        e.w.create_object(NewObject {
            actor: &a,
            ty: "folder",
            project_id: Some(&e.p),
            fields: Value::obj().with("name", Value::str("Sub")),
            tags: vec![],
            label: Label::UserConfirmed,
            source: "t",
            op_key: None,
        })
        .unwrap()
        .id;
    let p2 = e.w.create_content(&a, &e.p, Some(&fld), "plan.txt", b"bbbb", None).unwrap().id;
    let s1 = e.w.create_content(&a, &e.p, None, "budget.txt", b"1", None).unwrap().id;
    let s2 = e.w.create_content(&a, &e.p, None, "Budget (1).txt", b"22", None).unwrap().id;
    let g = e.w.duplicates(Some(&e.p), &WS).unwrap();
    let find = |k: &str, id: &str| g.iter().any(|d| d.kind == k && d.ids.contains(&id.to_string()));
    assert!(find("identical", &x) && find("identical", &y));
    assert!(find("probable", &p1) && find("probable", &p2));
    assert!(find("similar_name", &s1) && find("similar_name", &s2));
    assert_eq!(e.w.assets(Some(&e.p), &WS).unwrap().len(), 6, "nothing was removed");
}

#[test]
fn import_is_idempotent_with_an_operation_key_and_a_tool_restart_keeps_everything() {
    let e = env("idem");
    let a = user();
    e.w.grant_add(&a, &e.ext, false).unwrap();
    let f = e.ext.join("i.txt");
    std::fs::write(&f, b"data").unwrap();
    let first = e.w.import_file(Import { actor: &a, project_id: &e.p, folder: None, source: &f, op_key: Some("k1") }).unwrap();
    let again = e.w.import_file(Import { actor: &a, project_id: &e.p, folder: None, source: &f, op_key: Some("k1") }).unwrap();
    assert!(again.replayed && again.id == first.id);
    assert_eq!(e.w.assets(None, &WS).unwrap().len(), 1);
    let dir = e.w.dir().to_path_buf();
    drop(e.w);
    let w2 = Workspace::open(&dir).unwrap();
    assert_eq!(w2.read_content(&first.id, &WS).unwrap(), b"data");
    assert_eq!(w2.grants().unwrap().len(), 1, "grants persist");
    assert!(w2.verify_store().unwrap());
}
