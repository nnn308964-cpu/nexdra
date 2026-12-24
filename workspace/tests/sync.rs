//! Two devices, real files, real TCP on loopback: first sync, offline changes, text and binary conflicts, duplicate delivery,
//! interrupted content transfer, authentication and replay, deletes, and the status shown to the person.
use nexdra_kernel::json::Value;
use nexdra_workspace::net::*;
use nexdra_workspace::*;
use std::sync::Arc;

const WS: Scope = Scope::Workspace;
fn user() -> Actor {
    Actor::user("alice")
}
fn base(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-wsync-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
struct Pair {
    a: Arc<Workspace>,
    b: Workspace,
    secret: Vec<u8>,
    dir_a: std::path::PathBuf,
}
fn pair(tag: &str) -> Pair {
    let d = base(tag);
    let a = Workspace::create(&d.join("a"), "Main", "laptop", "linux").unwrap();
    let b = Workspace::create_replica(&d.join("b"), "Main", &a.id, "phone", "android").unwrap();
    let s = secret_create(&d.join("a")).unwrap();
    secret_import(&d.join("b"), &s).unwrap();
    let secret = secret_load(&d.join("a")).unwrap();
    assert_eq!(secret, secret_load(&d.join("b")).unwrap());
    Pair { a: Arc::new(a), b, secret, dir_a: d.join("a") }
}
fn proj(w: &Workspace, n: &str) -> String {
    w.create_project(NewProject { actor: &user(), name: n, purpose: "p", design: None, label: Label::UserConfirmed, op_key: None, allow_same_name: false }).unwrap().id
}
fn note(w: &Workspace, p: &str, t: &str) -> String {
    w.create_object(NewObject {
        actor: &user(),
        ty: "note",
        project_id: Some(p),
        fields: Value::obj().with("title", Value::str(t)).with("content", Value::str("v1")),
        tags: vec![],
        label: Label::UserConfirmed,
        source: "t",
        op_key: None,
    })
    .unwrap()
    .id
}
fn serve(p: &Pair) -> SyncServer {
    SyncServer::start(p.a.clone(), "127.0.0.1:0", p.secret.clone()).unwrap()
}
fn sync(p: &Pair, s: &SyncServer) -> SyncReport {
    sync_with(&p.b, &s.addr().to_string(), &p.secret).unwrap()
}
fn content(w: &Workspace, id: &str) -> String {
    w.get(id, &WS).unwrap().text("content").to_string()
}

#[test]
fn a_new_device_receives_everything_including_file_content_and_checksums_match() {
    let p = pair("first");
    let pr = proj(&p.a, "Alpha");
    let n = note(&p.a, &pr, "hello");
    let f = p.a.create_content(&user(), &pr, None, "data.bin", &vec![7u8; 400_000], None).unwrap().id;
    p.a.link(&user(), &n, "references", &f, &WS).unwrap();
    let srv = serve(&p);
    let r = sync(&p, &srv);
    assert_eq!(r.blobs_in, 1);
    assert_eq!(p.b.get(&n, &WS).unwrap().text("title"), "hello");
    assert_eq!(p.b.get(&pr, &WS).unwrap().text("name"), "Alpha");
    assert!(p.b.relations(&n, &WS).unwrap().iter().any(|e| e.rel == "references" && e.to == f), "relations travel too");
    assert_eq!(p.b.get(&f, &WS).unwrap().text("sha256"), p.a.get(&f, &WS).unwrap().text("sha256"));
    assert_eq!(p.b.read_content(&f, &WS).unwrap().len(), 400_000, "the received content is readable");
    assert!(p.b.check_asset(&f, &WS).unwrap().ok, "the received content verifies against its hash");
    assert!(p.b.missing_blobs().unwrap().is_empty());
    // a second sync with nothing new moves nothing
    let r2 = sync(&p, &srv);
    assert_eq!((r2.pulled.applied, r2.pushed.applied, r2.blobs_in, r2.blobs_out), (0, 0, 0, 0));
    assert!(p.b.verify_store().unwrap() && p.a.verify_store().unwrap());
    srv.stop();
}

#[test]
fn changes_made_offline_on_both_devices_merge_and_a_project_scope_stays_isolated() {
    let p = pair("offline");
    let pr = proj(&p.a, "Alpha");
    let n1 = note(&p.a, &pr, "from A");
    let srv = serve(&p);
    sync(&p, &srv);
    // both go offline and change different things
    let n2 = note(&p.b, &pr, "from B while offline");
    p.a.update_object(&user(), &n1, &Value::obj().with("content", Value::str("A edited")), None, None, &WS).unwrap();
    let other_b = proj(&p.b, "Beta");
    let r = sync(&p, &srv);
    assert!(r.pushed.conflicts.is_empty() && r.pulled.conflicts.is_empty(), "different objects never conflict");
    for w in [&*p.a, &p.b] {
        assert_eq!(content(w, &n1), "A edited");
        assert_eq!(w.get(&n2, &WS).unwrap().text("title"), "from B while offline");
        assert_eq!(w.get(&other_b, &WS).unwrap().text("name"), "Beta");
        assert!(matches!(w.get(&n2, &Scope::Project(other_b.clone())), Err(WsError::OutOfScope(_))));
    }
    srv.stop();
}

#[test]
fn a_concurrent_edit_of_the_same_note_keeps_both_versions_picks_the_same_winner_and_resolving_replicates() {
    let p = pair("conflict");
    let pr = proj(&p.a, "Alpha");
    let n = note(&p.a, &pr, "shared");
    let srv = serve(&p);
    sync(&p, &srv);
    p.a.update_object(&user(), &n, &Value::obj().with("content", Value::str("edit on A")), None, None, &WS).unwrap();
    p.b.update_object(&user(), &n, &Value::obj().with("content", Value::str("edit on B")), None, None, &WS).unwrap();
    let r = sync(&p, &srv);
    assert_eq!(r.pulled.conflicts.len() + r.pushed.conflicts.len() >= 1, true);
    let (wa, wb) = (content(&p.a, &n), content(&p.b, &n));
    assert_eq!(wa, wb, "both devices end with the same winner");
    assert!(wa == "edit on A" || wa == "edit on B");
    let loser = if wa == "edit on A" { "edit on B" } else { "edit on A" };
    for w in [&*p.a, &p.b] {
        let c = w.conflicts(true).unwrap();
        assert_eq!(c.len(), 1, "one conflict record on each device");
        assert!(c[0].text("loser_fields").contains(loser), "the losing content is kept: {}", c[0].text("loser_fields"));
    }
    assert_eq!(p.a.conflicts(true).unwrap()[0].id, p.b.conflicts(true).unwrap()[0].id, "same conflict id on both");
    assert!(p.a.health(&pr, nexdra_memory::util::now_ms()).unwrap().signals.iter().any(|s| s.code == "sync_conflicts"), "an open conflict shows up in the project health");
    // the person picks the other version on device B; the choice replicates to A and closes the conflict there
    let cid = p.b.conflicts(true).unwrap()[0].id.clone();
    assert!(matches!(p.b.resolve_conflict(&Actor::agent("claude"), &cid, "use_other"), Err(WsError::Refused(_))));
    p.b.resolve_conflict(&user(), &cid, "use_other").unwrap();
    sync(&p, &srv);
    assert_eq!(content(&p.a, &n), loser);
    assert_eq!(content(&p.b, &n), loser);
    assert!(p.a.conflicts(true).unwrap().is_empty() && p.b.conflicts(true).unwrap().is_empty());
    assert!(!p.a.health(&pr, nexdra_memory::util::now_ms()).unwrap().signals.iter().any(|s| s.code == "sync_conflicts"));
    srv.stop();
}

#[test]
fn a_binary_conflict_keeps_both_revisions_and_both_blobs_on_both_devices() {
    let p = pair("binary");
    let pr = proj(&p.a, "Alpha");
    let f = p.a.create_content(&user(), &pr, None, "image.bin", b"original", None).unwrap().id;
    let srv = serve(&p);
    sync(&p, &srv);
    p.a.replace_content(&user(), &f, b"version made on A", None, &WS).unwrap();
    p.b.replace_content(&user(), &f, b"version made on B", None, &WS).unwrap();
    sync(&p, &srv);
    sync(&p, &srv);
    let (sha_a, sha_b) = (p.a.get(&f, &WS).unwrap().text("sha256").to_string(), p.b.get(&f, &WS).unwrap().text("sha256").to_string());
    assert_eq!(sha_a, sha_b, "same winner");
    for w in [&*p.a, &p.b] {
        let revs = w.revisions(&f, &WS).unwrap();
        assert_eq!(revs.len(), 3, "original plus one revision from each device: {:?}", revs.iter().map(|r| (r.n, r.rid.clone())).collect::<Vec<_>>());
        assert!(w.missing_blobs().unwrap().is_empty(), "every revision's content is present");
        assert_eq!(w.conflicts(true).unwrap().len(), 1);
        for r in &revs {
            assert!(w.has_blob(&r.sha256));
        }
    }
    srv.stop();
}

#[test]
fn applying_the_same_changes_twice_or_out_of_order_changes_nothing_or_stops_at_the_gap() {
    let p = pair("dup");
    let pr = proj(&p.a, "Alpha");
    note(&p.a, &pr, "one");
    note(&p.a, &pr, "two");
    let (bundles, _) = p.a.changes_for(&Default::default(), 1000).unwrap();
    let first = p.b.apply_changes(&bundles).unwrap();
    assert!(first.applied > 0 && first.duplicates == 0);
    let again = p.b.apply_changes(&bundles).unwrap();
    assert_eq!((again.applied, again.duplicates), (0, bundles.len()));
    // a missing change: apply a later one without the earlier ones in a fresh replica
    let c = Workspace::create_replica(&base("dup2").join("c"), "Main", &p.a.id, "tablet", "linux").unwrap();
    let rep = c.apply_changes(&bundles[2..]).unwrap();
    assert!(rep.gap && rep.applied == 0, "nothing after a missing change is applied");
    assert!(c.apply_changes(&bundles).unwrap().applied > 0, "with the full list it applies");
}

#[test]
fn an_interrupted_content_transfer_resumes_and_the_result_is_hash_verified() {
    let p = pair("resume");
    let pr = proj(&p.a, "Alpha");
    let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    let f = p.a.create_content(&user(), &pr, None, "big.bin", &big, None).unwrap().id;
    let srv = SyncServer::start_with(p.a.clone(), "127.0.0.1:0", p.secret.clone(), Faults { cut_blob_request: Some(3) }).unwrap();
    let err = sync_with(&p.b, &srv.addr().to_string(), &p.secret).unwrap_err();
    assert!(err.to_string().contains("did not answer") || err.to_string().contains("cannot"), "{}", err);
    let hash = p.b.get(&f, &WS).unwrap().text("sha256").to_string();
    let part = p.b.blob_part_len(&hash);
    assert!(part > 0 && part < big.len() as u64, "part of the content arrived: {}", part);
    assert!(!p.b.has_blob(&hash), "an incomplete blob is never used");
    assert_eq!(p.b.check_asset(&f, &WS).unwrap().state, "missing");
    assert!(
        p.b.sync_status().unwrap().get("peers").and_then(|x| x.as_array()).unwrap().iter().any(|x| x.get("last_error").and_then(|e| e.as_str()).is_some()),
        "the failure is visible in the sync status"
    );
    let r = sync_with(&p.b, &srv.addr().to_string(), &p.secret).unwrap();
    assert_eq!(r.blobs_in, 1);
    assert_eq!(p.b.read_content(&f, &WS).unwrap(), big, "the resumed content is byte-identical");
    assert!(p.b.check_asset(&f, &WS).unwrap().ok);
    srv.stop();
}

#[test]
fn a_wrong_secret_a_replayed_request_a_foreign_workspace_and_bad_content_are_all_refused() {
    let p = pair("auth");
    let srv = serve(&p);
    let wrong = vec![9u8; 32];
    assert!(matches!(sync_with(&p.b, &srv.addr().to_string(), &wrong), Err(WsError::Refused(_))), "a different secret is refused");
    // a different workspace holding the right secret is refused by id
    let other = Workspace::create(&base("auth2").join("x"), "Other", "pc", "linux").unwrap();
    assert!(matches!(sync_with(&other, &srv.addr().to_string(), &p.secret), Err(WsError::Refused(m)) if m.contains("different workspace")));
    // replay: the same signed bytes sent twice
    use std::io::{Read, Write};
    let ts = nexdra_memory::util::now_ms();
    let nonce = "0123456789abcdef0123456789abcdef";
    let sign = |body: &[u8]| nexdra_kernel::checksum::hmac_sha256_hex(&p.secret, format!("POST\n/sync/hello\n{}\n{}\n{}", ts, nonce, nexdra_kernel::checksum::sha256_hex(body)).as_bytes());
    let head = |body: &[u8]| {
        format!(
            "POST /sync/hello HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nX-Nexdra-Ts: {}\r\nX-Nexdra-Nonce: {}\r\nX-Nexdra-Sig: {}\r\nConnection: close\r\n\r\n",
            body.len(),
            ts,
            nonce,
            sign(body)
        )
    };
    // a correctly SIGNED but PLAINTEXT message is refused: nothing is accepted unencrypted
    {
        let mut s = std::net::TcpStream::connect(srv.addr()).unwrap();
        let n2 = "fedcba9876543210fedcba9876543210";
        let sig2 = nexdra_kernel::checksum::hmac_sha256_hex(&p.secret, format!("POST\n/sync/hello\n{}\n{}\n{}", ts, n2, nexdra_kernel::checksum::sha256_hex(b"{}")).as_bytes());
        let mut m =
            format!("POST /sync/hello HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\nX-Nexdra-Ts: {}\r\nX-Nexdra-Nonce: {}\r\nX-Nexdra-Sig: {}\r\nConnection: close\r\n\r\n", ts, n2, sig2).into_bytes();
        m.extend_from_slice(b"{}");
        s.write_all(&m).unwrap();
        let mut o = Vec::new();
        s.read_to_end(&mut o).unwrap();
        let out = String::from_utf8_lossy(&o).to_string();
        assert!(out.starts_with("HTTP/1.1 400"), "plaintext is refused: {}", &out[..out.len().min(40)]);
    }
    let sealed = nexdra_workspace::net::test_seal_request(&p.secret, "/sync/hello", ts, nonce, b"{}");
    let mut raw = head(&sealed).into_bytes();
    raw.extend_from_slice(&sealed);
    let send = || {
        let mut s = std::net::TcpStream::connect(srv.addr()).unwrap();
        s.write_all(&raw).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        String::from_utf8_lossy(&out).to_string()
    };
    assert!(send().starts_with("HTTP/1.1 200"));
    assert!(send().starts_with("HTTP/1.1 401"), "the second identical request is a replay");
    // tampered content never becomes a blob
    let h = nexdra_kernel::checksum::sha256_hex(b"expected");
    p.b.blob_append(&h, 0, b"something else").unwrap();
    assert!(matches!(p.b.blob_commit(&h), Err(WsError::Unverified(_))));
    assert!(!p.b.has_blob(&h));
    assert!(p.b.blob_append(&h, 5, b"x").is_err() || p.b.blob_part_len(&h) == 0, "a discarded part starts over");
    let _ = p.dir_a;
    srv.stop();
}

#[test]
fn a_permanent_delete_and_an_unlink_replicate_and_the_audit_trail_travels() {
    let p = pair("delete");
    let pr = proj(&p.a, "Alpha");
    let n = note(&p.a, &pr, "n");
    let f = p.a.create_content(&user(), &pr, None, "gone.txt", b"bye", None).unwrap().id;
    p.a.link(&user(), &n, "references", &f, &WS).unwrap();
    let srv = serve(&p);
    sync(&p, &srv);
    assert!(p.b.get(&f, &WS).is_ok());
    p.a.trash_asset(&user(), &f, &WS).unwrap();
    p.a.purge_asset(&user(), &f, &f, &WS).unwrap();
    p.a.unlink(&user(), &n, "references", &f).ok();
    sync(&p, &srv);
    assert!(matches!(p.b.get(&f, &WS), Err(WsError::NotFound(_))), "the delete reached the other device");
    assert!(p.b.relations(&n, &WS).unwrap().is_empty());
    let ev = p.b.events(Some(&f), 20).unwrap();
    assert!(ev.iter().any(|e| e.get("operation").and_then(|x| x.as_str()) == Some("purge_file")), "the audit trail replicated");
    let st = p.b.sync_status().unwrap();
    assert!(st.get("transport").and_then(|x| x.as_str()).unwrap().contains("encrypted (ChaCha20-Poly1305)"));
    srv.stop();
}

// Covers: everything that crosses the wire during a real sync is encrypted. A recording relay sits between the two devices; the
// distinctive note text must appear in neither direction, while the other device still ends up with the note.
#[test]
fn nothing_readable_crosses_the_wire_during_a_sync() {
    use std::io::{Read, Write};
    use std::sync::Mutex;
    let p = pair("sniff");
    let srv = serve(&p);
    let marker = "ZEBRA-MARKER-731-quarterly-forecast";
    let pr = proj(&p.a, "Atlas");
    let id = note(&p.a, &pr, marker);
    // recording relay: client -> relay -> server
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let relay = l.local_addr().unwrap();
    let target = srv.addr();
    let seen: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(vec![]));
    let seen2 = seen.clone();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { break };
            let seen = seen2.clone();
            std::thread::spawn(move || {
                let mut s = std::net::TcpStream::connect(target).unwrap();
                let (mut c2, mut s2) = (c.try_clone().unwrap(), s.try_clone().unwrap());
                let seen_up = seen.clone();
                let up = std::thread::spawn(move || {
                    let mut b = [0u8; 8192];
                    while let Ok(n) = c2.read(&mut b) {
                        if n == 0 {
                            break;
                        }
                        seen_up.lock().unwrap().extend_from_slice(&b[..n]);
                        if s2.write_all(&b[..n]).is_err() {
                            break;
                        }
                    }
                    let _ = s2.shutdown(std::net::Shutdown::Write);
                });
                let mut b = [0u8; 8192];
                while let Ok(n) = s.read(&mut b) {
                    if n == 0 {
                        break;
                    }
                    seen.lock().unwrap().extend_from_slice(&b[..n]);
                    if c.write_all(&b[..n]).is_err() {
                        break;
                    }
                }
                let _ = up.join();
            });
        }
    });
    let rep = sync_with(&p.b, &relay.to_string(), &p.secret).unwrap();
    assert!(rep.pulled.applied > 0);
    assert_eq!(content(&p.b, &id), "v1", "the note arrived through the relay");
    assert_eq!(p.b.get(&id, &WS).unwrap().text("title"), marker);
    let wire = seen.lock().unwrap().clone();
    assert!(wire.len() > 500, "the relay recorded the exchange ({} bytes)", wire.len());
    let hay = String::from_utf8_lossy(&wire);
    assert!(!hay.contains("ZEBRA") && !hay.contains("forecast") && !hay.contains("Atlas") && !hay.contains("workspace_id"), "no readable content on the wire");
    srv.stop();
}

// Covers: a brand-new device joins knowing only an address and the secret: it learns the workspace id from the other device, builds a
// replica, and receives the notes. A folder that already holds a workspace is refused, and a wrong secret creates nothing.
#[test]
fn a_new_device_joins_with_only_an_address_and_the_secret_and_a_used_folder_is_refused() {
    let p = pair("join");
    let srv = serve(&p);
    let pr = proj(&p.a, "Atlas");
    let id = note(&p.a, &pr, "hello");
    let addr = srv.addr().to_string();
    let hex = std::fs::read_to_string(p.dir_a.join("sync.key")).unwrap();
    let fresh = base("join-new").join("c");
    let wrong = "ab".repeat(32);
    assert!(join(&fresh, &addr, &wrong, "tablet", "android").is_err());
    assert!(!fresh.join("engine").exists(), "a failed join leaves nothing behind");
    let (c, rep) = join(&fresh, &addr, &hex, "tablet", "android").unwrap();
    assert_eq!(c.id, p.a.id);
    assert!(rep.pulled.applied > 0);
    assert_eq!(content(&c, &id), "v1");
    assert!(join(&fresh, &addr, &hex, "tablet", "android").is_err(), "joining again over a used folder is refused");
    assert!(join(&p.dir_a, &addr, &hex, "x", "linux").is_err());
    srv.stop();
}
