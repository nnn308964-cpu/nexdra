//! The local, model-free commands through the real host binary: `redact-saved`, `storage`, `access`, `doctor`, `sandbox`.
//! They exist to be run by a person, so what matters is that the command line itself works (flags such as `--apply` and `--write`
//! must be accepted), not only the library code behind it.

use nexdra_kernel::json::{self, Value};
use std::path::PathBuf;
use std::process::Command;

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-localcmd-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(&d).unwrap()
}

fn run(args: &[&str]) -> (bool, Value) {
    let o = Command::new(HOST).args(args).env_remove("NEXDRA_SANDBOX").output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout);
    let line = text.lines().find(|l| l.trim_start().starts_with('{')).unwrap_or("{}");
    (o.status.success(), json::parse(line).unwrap_or_else(|e| panic!("not JSON ({}): {} / stderr: {}", e, text, String::from_utf8_lossy(&o.stderr))))
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

#[test]
fn redact_saved_and_storage_prune_accept_apply_and_do_what_they_say() {
    let state = temp("apply");
    let st = state.to_str().unwrap();
    let key = format!("ghp_{}", "Zx9Y".repeat(10));
    std::fs::create_dir_all(state.join("checkpoints")).unwrap();
    std::fs::write(state.join("checkpoints").join("c.json"), format!("{{\"goal\":\"use {}\"}}", key)).unwrap();
    let (ok, dry) = run(&["redact-saved", "--state", st]);
    assert!(ok && dry.get("applied").and_then(|b| b.as_bool()) == Some(false) && dry.get("files_with_secrets").and_then(|n| n.as_i64()) == Some(1));
    assert!(std::fs::read_to_string(state.join("checkpoints").join("c.json")).unwrap().contains(&key), "a dry run writes nothing");
    let (ok, done) = run(&["redact-saved", "--apply", "--state", st]);
    assert!(ok && done.get("applied").and_then(|b| b.as_bool()) == Some(true), "--apply must be accepted: {:?}", done);
    assert!(!std::fs::read_to_string(state.join("checkpoints").join("c.json")).unwrap().contains(&key));
    let (ok, p) = run(&["storage", "prune", "--apply", "--state", st]);
    assert!(ok && p.get("applied").and_then(|b| b.as_bool()) == Some(true), "{:?}", p);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn access_grants_are_made_listed_and_revoked_by_the_person_and_dangerous_paths_are_refused() {
    let state = temp("access-s");
    let cfg = temp("access-c");
    let folder = temp("access-pics");
    let (st, cf, fo) = (state.to_str().unwrap(), cfg.to_str().unwrap(), folder.to_str().unwrap());
    let (ok, v) = run(&["access", "grant", "--path", fo, "--write", "--for", "2h", "--reason", "edit my photos", "--state", st, "--config", cf]);
    assert!(ok, "{:?}", v);
    let grants = v.get("grants").and_then(|g| g.as_array()).unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!((s(&grants[0], "mode"), s(&grants[0], "by"), s(&grants[0], "reason")), ("write", "person", "edit my photos"));
    assert!(grants[0].get("expires").and_then(|e| e.as_i64()).is_some(), "a grant ends");
    // read-only is the default
    let other = temp("access-docs");
    let (_, v) = run(&["access", "grant", "--path", other.to_str().unwrap(), "--state", st, "--config", cf]);
    assert!(v.get("grants").and_then(|g| g.as_array()).unwrap().iter().any(|g| s(g, "mode") == "read"));
    // the state and configuration folders, and a missing path, are refused
    for bad in [st, cf, state.join("missing").to_str().unwrap()] {
        let (ok, v) = run(&["access", "grant", "--path", bad, "--state", st, "--config", cf]);
        assert!(!ok && s(&v, "type") == "error", "{} must be refused: {:?}", bad, v);
    }
    let (_, list) = run(&["access", "list", "--state", st]);
    assert_eq!(list.get("grants").and_then(|g| g.as_array()).unwrap().len(), 2);
    let (ok, rv) = run(&["access", "revoke", "--path", fo, "--state", st]);
    assert!(ok && rv.get("revoked").and_then(|b| b.as_bool()) == Some(true));
    let (_, cl) = run(&["access", "clear", "--state", st]);
    assert_eq!(cl.get("revoked").and_then(|n| n.as_i64()), Some(1));
    assert!(std::fs::read_to_string(state.join("access-audit.jsonl")).unwrap().contains("\"revoke\""), "every change is audited");
    for d in [state, cfg, folder, other] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn doctor_and_sandbox_report_without_changing_anything() {
    let state = temp("doc-s");
    let cfg = temp("doc-c");
    let (ok, d) = run(&["doctor", "--state", state.to_str().unwrap(), "--config", cfg.to_str().unwrap()]);
    assert!(ok && s(&d, "type") == "doctor" && d.get("checks").and_then(|c| c.as_array()).is_some_and(|c| !c.is_empty()));
    let (ok, sb) = run(&["sandbox"]);
    assert!(ok && s(&sb, "type") == "sandbox" && s(&sb, "mode") == "off" && !s(&sb, "os").is_empty());
    let _ = std::fs::remove_dir_all(state);
    let _ = std::fs::remove_dir_all(cfg);
}

#[test]
fn trust_lists_the_official_repository_and_trusts_only_what_the_person_adds() {
    let root = temp("trust-root");
    let cfg = temp("trust-cfg");
    std::fs::write(root.join("release.conf"), "product=X\nrepository=Me/Nexdra\n").unwrap();
    let (r, c) = (root.to_str().unwrap(), cfg.to_str().unwrap());
    let (ok, v) = run(&["trust", "list", "--repo-root", r, "--config", c]);
    assert!(ok);
    let rows = v.get("sources").and_then(|s| s.as_array()).unwrap();
    assert_eq!((rows.len(), s(&rows[0], "repo"), s(&rows[0], "trust")), (1, "me/nexdra", "official"));
    assert_eq!(s(&run(&["trust", "check", "--repo", "friend/tool", "--repo-root", r, "--config", c]).1, "trust"), "untrusted");
    let (ok, v) = run(&["trust", "add", "--repo", "https://github.com/Friend/Tool.git", "--note", "a friend", "--repo-root", r, "--config", c]);
    assert!(ok && v.get("sources").and_then(|s| s.as_array()).unwrap().len() == 2, "{:?}", v);
    assert_eq!(s(&run(&["trust", "check", "--repo", "friend/tool", "--repo-root", r, "--config", c]).1, "trust"), "trusted");
    for bad in ["https://gitlab.com/a/b", "me/nexdra"] {
        let (ok, v) = run(&["trust", "add", "--repo", bad, "--repo-root", r, "--config", c]);
        assert!(!ok && s(&v, "type") == "error", "{} must be refused: {:?}", bad, v);
    }
    let (ok, v) = run(&["trust", "remove", "--repo", "friend/tool", "--repo-root", r, "--config", c]);
    assert!(ok && v.get("removed").and_then(|b| b.as_bool()) == Some(true));
    assert_eq!(s(&run(&["trust", "check", "--repo", "friend/tool", "--repo-root", r, "--config", c]).1, "trust"), "untrusted");
    let (ok, _) = run(&["trust", "remove", "--repo", "me/nexdra", "--repo-root", r, "--config", c]);
    assert!(!ok, "the official repository cannot be removed");
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(cfg);
}

#[test]
fn preset_is_set_shown_and_cleared_for_the_project_folder() {
    let state = temp("preset-s");
    let cfg = temp("preset-c");
    let ws = temp("preset-ws");
    let (st, cf, w) = (state.to_str().unwrap(), cfg.to_str().unwrap(), ws.to_str().unwrap());
    let base = ["--state", st, "--config", cf, "--workspace", w];
    let go = |sub: &str, extra: &[&str]| {
        let mut a = vec!["preset", sub];
        a.extend_from_slice(extra);
        a.extend_from_slice(&base);
        run(&a)
    };
    let (ok, v) = go("show", &[]);
    assert!(ok && v.get("preset").is_some_and(|p| matches!(p, Value::Null)), "{:?}", v);
    let (ok, v) = go("set", &["--mode", "hybrid"]);
    assert!(ok && s(&v, "preset") == "hybrid", "{:?}", v);
    let (ok, v) = go("set", &["--mode", "yolo"]);
    assert!(!ok && s(&v, "type") == "error", "an unknown mode is refused: {:?}", v);
    assert_eq!(s(&go("show", &[]).1, "preset"), "hybrid");
    let (ok, v) = go("clear", &[]);
    assert!(ok && v.get("cleared").and_then(|b| b.as_bool()) == Some(true) && matches!(v.get("preset"), Some(Value::Null)));
    for d in [state, cfg, ws] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn pending_requests_are_decided_one_by_one_by_the_person_and_there_is_no_approve_all() {
    use nexdra_builtin_tools::pending;
    let state = temp("pend-s");
    let cfg = temp("pend-c");
    let (a, b) = (temp("pend-a"), temp("pend-b"));
    let (st, cf) = (state.to_str().unwrap(), cfg.to_str().unwrap());
    let now = nexdra_builtin_tools::access::now_secs();
    let pf = state.join(pending::FILE);
    let qa = pending::queue(&pf, a.clone(), false, 3600, "photos", now).unwrap();
    let qb = pending::queue(&pf, b.clone(), true, 3600, "edit notes", now).unwrap();
    let (ok, v) = run(&["pending", "list", "--state", st, "--config", cf]);
    assert!(ok && v.get("count").and_then(|n| n.as_i64()) == Some(2), "{:?}", v);
    assert!(run(&["access", "list", "--state", st]).1.get("grants").and_then(|g| g.as_array()).unwrap().is_empty(), "queued means not granted");
    let (ok, v) = run(&["pending", "approve", "--id", &qa.id, "--state", st, "--config", cf]);
    assert!(ok && s(v.get("approved").unwrap(), "mode") == "read" && v.get("count").and_then(|n| n.as_i64()) == Some(1), "{:?}", v);
    assert_eq!(run(&["access", "list", "--state", st]).1.get("grants").and_then(|g| g.as_array()).unwrap().len(), 1);
    let (ok, v) = run(&["pending", "approve", "--id", &qa.id, "--state", st, "--config", cf]);
    assert!(!ok && s(&v, "type") == "error", "an approved request cannot be approved twice: {:?}", v);
    let (ok, v) = run(&["pending", "approve-all", "--state", st, "--config", cf]);
    assert!(!ok && s(&v, "message").contains("no approve-all"), "there is no bulk approval: {:?}", v);
    let (ok, v) = run(&["pending", "reject", "--id", &qb.id, "--state", st, "--config", cf]);
    assert!(ok && v.get("rejected").and_then(|b| b.as_bool()) == Some(true) && v.get("count").and_then(|n| n.as_i64()) == Some(0));
    assert_eq!(run(&["access", "list", "--state", st]).1.get("grants").and_then(|g| g.as_array()).unwrap().len(), 1, "rejecting grants nothing");
    for d in [state, cfg, a, b] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn install_github_inspects_first_then_installs_the_inspected_commit_disabled_and_only_from_a_trusted_source() {
    if !Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("skipped: git is not installed");
        return;
    }
    let (state, cfg, root, hub) = (temp("gh-s"), temp("gh-c"), temp("gh-r"), temp("gh-h"));
    std::fs::write(root.join("release.conf"), "product=X\nrepository=me/nexdra\n").unwrap();
    // a local stand-in for GitHub: <hub>/friend/pack.git
    let repo = hub.join("friend").join("pack.git");
    std::fs::create_dir_all(repo.join("skills").join("hello")).unwrap();
    std::fs::write(repo.join("feature.json"), r#"{"id":"pack","name":"Pack","version":"1.0.0","summary":"A pack"}"#).unwrap();
    std::fs::write(repo.join("skills").join("hello").join("skill.json"), r#"{"name":"hello-skill","description":"Says hello","version":"1.0.0"}"#).unwrap();
    std::fs::write(repo.join("skills").join("hello").join("SKILL.md"), "# hello").unwrap();
    let git = |args: &[&str]| {
        let o = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).current_dir(&repo).output().unwrap();
        assert!(o.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    git(&["init", "--quiet"]);
    git(&["add", "-A"]);
    git(&["commit", "--quiet", "-m", "c"]);
    let sha = git(&["rev-parse", "HEAD"]);
    let hub_str = hub.display().to_string();
    let hub_url = format!("file:///{}", hub_str.strip_prefix(r"\\?\").unwrap_or(&hub_str).replace('\\', "/").trim_start_matches('/'));
    let (st, cf, rt) = (state.to_str().unwrap(), cfg.to_str().unwrap(), root.to_str().unwrap());
    let go = |extra: &[&str]| {
        let mut a = vec!["install-github", "--state", st, "--config", cf, "--repo-root", rt];
        a.extend_from_slice(extra);
        let o = Command::new(HOST).args(&a).env("NEXDRA_GITHUB_BASE", &hub_url).env_remove("NEXDRA_SANDBOX").output().unwrap();
        let text = String::from_utf8_lossy(&o.stdout).into_owned();
        let line = text.lines().find(|l| l.trim_start().starts_with('{')).unwrap_or("{}").to_string();
        (o.status.success(), json::parse(&line).unwrap_or_else(|e| panic!("not JSON ({}): {} / {}", e, text, String::from_utf8_lossy(&o.stderr))))
    };
    // not trusted: refused, nothing fetched
    let (ok, v) = go(&["--repo", "friend/pack"]);
    assert!(!ok && s(&v, "message").contains("not a trusted source"), "{:?}", v);
    assert!(run(&["trust", "add", "--repo", "friend/pack", "--repo-root", rt, "--config", cf]).0);
    // inspect only
    let (ok, v) = go(&["--repo", "friend/pack"]);
    assert!(ok && v.get("installed").and_then(|b| b.as_bool()) == Some(false) && s(&v, "commit") == sha && s(&v, "feature_id") == "pack", "{:?}", v);
    let (ok, v) = go(&["--repo", "friend/pack", "--confirm"]);
    assert!(!ok && s(&v, "message").contains("--commit"), "confirm without the inspected commit is refused: {:?}", v);
    // install exactly that commit
    let (ok, v) = go(&["--repo", "friend/pack", "--commit", &sha, "--confirm"]);
    assert!(ok && v.get("installed").and_then(|b| b.as_bool()) == Some(true), "{:?}", v);
    let (_, list) = run(&["features", "list", "--config", cf]);
    assert!(json::to_string(&list).contains("pack"), "{:?}", list);
    assert!(std::fs::read_to_string(cfg.join("features-sources.json")).unwrap().contains(&sha));
    for d in [state, cfg, root, hub] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn create_scaffolds_a_valid_draft_checks_it_and_leaves_installing_to_the_person() {
    let base = temp("create");
    let (draft, cfg) = (base.join("draft"), temp("create-cfg"));
    let (d, cf) = (draft.to_str().unwrap(), cfg.to_str().unwrap());
    let (ok, v) = run(&["create", "scaffold", "--dir", d, "--id", "release-notes", "--description", "Write release notes"]);
    assert!(ok && s(&v, "type") == "create_scaffold", "{:?}", v);
    let (ok, v) = run(&["create", "check", "--path", d]);
    assert!(ok && v.get("valid").and_then(|b| b.as_bool()) == Some(true) && s(&v, "id") == "release-notes", "{:?}", v);
    let (_, list) = run(&["features", "list", "--config", cf]);
    assert!(!json::to_string(&list).contains("release-notes"), "checking installs nothing");
    let (ok, v) = run(&["create", "scaffold", "--dir", d, "--id", "again"]);
    assert!(!ok && s(&v, "message").contains("not empty"), "an existing draft is never overwritten: {:?}", v);
    std::fs::write(draft.join("run.sh"), "#!/bin/sh\n").unwrap();
    let (ok, v) = run(&["create", "check", "--path", d]);
    assert!(ok && v.get("valid").and_then(|b| b.as_bool()) == Some(false), "a draft with a script is not a valid data package: {:?}", v);
    // the person's own command installs a valid draft, disabled
    std::fs::remove_file(draft.join("run.sh")).unwrap();
    let (ok, _) = run(&["features", "install", "--path", d, "--config", cf]);
    assert!(ok);
    let (_, list) = run(&["features", "list", "--config", cf]);
    assert!(json::to_string(&list).contains("release-notes"));
    for p in [base, cfg] {
        let _ = std::fs::remove_dir_all(p);
    }
}
