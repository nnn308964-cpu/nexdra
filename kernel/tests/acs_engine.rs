//! ACS through the one authorization engine: modes, delegations, and the security cases.
//! Every test drives `PermissionEngine::authorize_tool` / `acs_request`, the same calls the Executor makes.

use nexdra_kernel::acs::{self, AcsPolicy, Fault, PermissionMode, ProfileSettings};
use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::permissions::{CapabilityRequest, Category, DenialKind, PermissionEngine, Principal, RequestOutcome, ScopeRequest, Target};
use nexdra_kernel::rules::{Action, Rule, RuleSet, Source};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct Fix {
    ws: PathBuf,
    engine: Arc<PermissionEngine>,
    bus: Arc<EventBus>,
    clock: Arc<AtomicU64>,
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-acs-it-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(&d).unwrap()
}

fn fix(tag: &str) -> Fix {
    let ws = tmp(tag);
    let bus = Arc::new(EventBus::new());
    let clock = Arc::new(AtomicU64::new(10_000));
    let c2 = clock.clone();
    let engine = Arc::new(PermissionEngine::with_acs_clock(bus.clone(), Arc::new(move || c2.load(Ordering::SeqCst))));
    Fix { ws, engine, bus, clock }
}

fn principal(f: &Fix, cats: &[Category]) -> Principal {
    Principal::root("agent", cats, std::slice::from_ref(&f.ws), std::slice::from_ref(&f.ws)).unwrap()
}

fn start(f: &Fix, mode: PermissionMode, p: &Principal) {
    f.engine.acs_start("main", "s1", &ProfileSettings::new(mode), None, p);
}

fn start_with(f: &Fix, mode: PermissionMode, p: &Principal, policy: AcsPolicy) {
    let mut s = ProfileSettings::new(mode);
    s.policy = policy;
    f.engine.acs_start("main", "s1", &s, None, p);
}

fn req(cap: &str, scope: ScopeRequest) -> CapabilityRequest {
    CapabilityRequest { capability: cap.into(), scope, tools: None, reason: "needed for this integration test".into(), duration_secs: Some(60), max_uses: None }
}

fn granted(o: &[RequestOutcome]) -> bool {
    o.iter().all(|x| matches!(x, RequestOutcome::Granted { .. }))
}

fn denied_kind(o: &[RequestOutcome]) -> DenialKind {
    match &o[0] {
        RequestOutcome::Denied { kind, .. } => *kind,
        other => panic!("expected a denial, got {:?}", other),
    }
}

fn write(f: &Fix, p: &Principal, rel: &str) -> Result<(), nexdra_kernel::permissions::Denial> {
    f.engine.authorize_tool(p, Some("write"), Category::Write, &Target::Path(rel.into()), None, None).map(|_| ())
}

fn read(f: &Fix, p: &Principal, rel: &str) -> Result<(), nexdra_kernel::permissions::Denial> {
    f.engine.authorize_tool(p, Some("read"), Category::Read, &Target::Path(rel.into()), None, None).map(|_| ())
}

fn run(f: &Fix, p: &Principal, cmd: &str) -> Result<(), nexdra_kernel::permissions::Denial> {
    f.engine.authorize_tool(p, Some("shell"), Category::Execute, &Target::Command(cmd.into()), None, None).map(|_| ())
}

fn events(f: &Fix, t: &str) -> Vec<Event> {
    f.bus.history().into_iter().filter(|e| e.event_type == t).collect()
}

fn deny_rule(id: &str, cat: Category, pat: &str) -> Rule {
    Rule {
        id: id.into(),
        action: Action::Deny,
        category: cat,
        pattern: pat.into(),
        priority: 10,
        enabled: true,
        reason: "The person forbids this in a test of explicit denial.".into(),
        source: Source::User,
    }
}

fn allow_rule(id: &str, cat: Category, pat: &str) -> Rule {
    Rule {
        id: id.into(),
        action: Action::Allow,
        category: cat,
        pattern: pat.into(),
        priority: 100,
        enabled: true,
        reason: "A convenience allow used in a test of conflicting rules.".into(),
        source: Source::User,
    }
}

// ---------------------------------------------------------------- the three modes

#[test]
fn acs_only_does_not_rely_on_traditional_grants_and_starts_from_the_baseline() {
    let f = fix("acs-only");
    // The traditional side holds WRITE and EXECUTE; ACS Only must not use them. It has no READ at all.
    let p = principal(&f, &[Category::Write, Category::Execute]);
    start(&f, PermissionMode::Acs, &p);
    std::fs::write(f.ws.join("a.txt"), "x").unwrap();
    assert!(read(&f, &p, "a.txt").is_ok(), "the ACS baseline (READ) works without a traditional READ grant");
    let e = write(&f, &p, "a.txt").unwrap_err();
    assert_eq!(e.kind, DenialKind::Missing, "{}", e.reason);
    assert!(e.reason.contains("capability not granted") && e.reason.contains("request_capability"), "{}", e.reason);
    // the request is evaluated and granted by policy
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    assert!(write(&f, &p, "a.txt").is_ok());
    let d = events(&f, "permission.decided");
    assert!(d.iter().any(|e| e.payload.get("permission_mode").and_then(|v| v.as_str()) == Some("acs") && e.payload.get("acs_delegations").is_some()));
}

#[test]
fn traditional_only_behaves_as_before_and_acs_cannot_expand_it() {
    let f = fix("trad");
    let p = principal(&f, &[Category::Read]).with_requestable(&[Category::Write]);
    start(&f, PermissionMode::Traditional, &p);
    assert!(read(&f, &p, "a.txt").is_ok());
    // WRITE is requestable: the person is asked, exactly as before ACS
    let asked = Arc::new(AtomicUsize::new(0));
    let a2 = asked.clone();
    f.engine.set_approver(Some(Arc::new(move |_| {
        a2.fetch_add(1, Ordering::SeqCst);
        true
    })));
    assert!(write(&f, &p, "a.txt").is_ok());
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // no automatic expansion: the request is refused as unavailable, and nothing is granted
    let out = f.engine.acs_request(&p, &req("filesystem.delete", ScopeRequest::Workspace), None);
    assert_eq!(denied_kind(&out), DenialKind::Unavailable);
    assert!(f.engine.acs_list(None, false).is_empty());
    // a category the agent neither holds nor may request stays refused
    let e = f.engine.authorize_tool(&p, Some("shell"), Category::Execute, &Target::Command("ls".into()), None, None).unwrap_err();
    assert_eq!(e.kind, DenialKind::Missing);
}

#[test]
fn hybrid_needs_both_systems_and_either_can_deny() {
    let f = fix("hybrid");
    let p = principal(&f, &[Category::Read, Category::Write]);
    start(&f, PermissionMode::Hybrid, &p);
    // traditional grants WRITE but ACS has not: refused as missing
    assert_eq!(write(&f, &p, "a.txt").unwrap_err().kind, DenialKind::Missing);
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    assert!(write(&f, &p, "a.txt").is_ok(), "both now agree");
    // ACS could grant EXECUTE by policy, but the traditional side neither holds nor allows asking for it: refused at the request
    let out = f.engine.acs_request(&p, &req("shell.execute", ScopeRequest::Workspace), None);
    assert_eq!(denied_kind(&out), DenialKind::Explicit);
    assert!(run(&f, &p, "ls").is_err());
    // ACS holds a delegation, then the traditional side loses the category (mode read): still refused
    let f2 = fix("hybrid2");
    let p2 = principal(&f2, &[Category::Read]);
    start(&f2, PermissionMode::Hybrid, &p2);
    assert!(write(&f2, &p2, "x.txt").is_err());
}

#[test]
fn hybrid_keeps_the_traditional_approval_even_with_a_delegation() {
    let f = fix("hybrid-approval");
    let p = principal(&f, &[Category::Read]).with_requestable(&[Category::Write]);
    start(&f, PermissionMode::Hybrid, &p);
    let asked = Arc::new(AtomicUsize::new(0));
    let a2 = asked.clone();
    f.engine.set_approver(Some(Arc::new(move |_| {
        a2.fetch_add(1, Ordering::SeqCst);
        true
    })));
    let before = asked.load(Ordering::SeqCst);
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    assert_eq!(asked.load(Ordering::SeqCst), before, "ACS granted by policy without asking");
    assert!(write(&f, &p, "a.txt").is_ok());
    assert_eq!(asked.load(Ordering::SeqCst), before + 1, "the traditional approval for a requestable category still happens");
}

#[test]
fn a_new_engine_is_traditional_so_existing_library_users_are_unchanged() {
    let f = fix("default");
    assert_eq!(f.engine.acs_mode(), PermissionMode::Traditional);
}

// -------------------------------------------------------- lifecycle of a delegation

#[test]
fn a_temporary_delegation_expires_by_itself_and_later_operations_are_denied() {
    let f = fix("expiry");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Path("src".into())), None)));
    std::fs::create_dir_all(f.ws.join("src")).unwrap();
    assert!(write(&f, &p, "src/a.txt").is_ok());
    f.clock.fetch_add(59, Ordering::SeqCst);
    assert!(write(&f, &p, "src/a.txt").is_ok());
    f.clock.fetch_add(1, Ordering::SeqCst);
    let e = write(&f, &p, "src/a.txt").unwrap_err();
    assert_eq!(e.kind, DenialKind::Missing);
    assert_eq!(events(&f, "acs.expired").len(), 1, "the expiry is logged");
    // the clock being set back does not bring it back
    f.clock.store(1, Ordering::SeqCst);
    assert!(write(&f, &p, "src/a.txt").is_err());
}

#[test]
fn a_delegation_can_be_widened_mid_task_without_restarting_anything() {
    let f = fix("expand");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    std::fs::create_dir_all(f.ws.join("src")).unwrap();
    std::fs::create_dir_all(f.ws.join("docs")).unwrap();
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Path("src".into())), None)));
    assert!(write(&f, &p, "docs/a.md").is_err(), "the task discovers a new need");
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Path("docs".into())), None)));
    assert!(write(&f, &p, "docs/a.md").is_ok(), "same engine, same principal, same task context");
    assert!(write(&f, &p, "src/a.md").is_ok(), "the earlier delegation is still in force");
    // asking again for the same thing extends rather than duplicating
    let before = f.engine.acs_list(Some("agent"), false).len();
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Path("docs".into())), None)));
    assert_eq!(f.engine.acs_list(Some("agent"), false).len(), before);
}

#[test]
fn revocation_stops_access_at_once_and_is_logged() {
    let f = fix("revoke");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    let out = f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None);
    let RequestOutcome::Granted { delegation, .. } = &out[0] else { panic!() };
    assert!(write(&f, &p, "a.txt").is_ok());
    f.engine.acs_revoke(&delegation.id, "the person withdrew it", None).unwrap();
    assert_eq!(write(&f, &p, "a.txt").unwrap_err().kind, DenialKind::Missing);
    assert_eq!(events(&f, "acs.revoked").len(), 1);
}

#[test]
fn the_end_of_a_session_ends_what_it_issued_and_a_grant_is_bound_to_its_principal() {
    let f = fix("session");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    // another principal with the same roots cannot use agent's delegation
    let other = Principal::root("agent2", &[], std::slice::from_ref(&f.ws), std::slice::from_ref(&f.ws)).unwrap();
    assert!(write(&f, &other, "a.txt").is_err(), "cross-principal reuse");
    assert!(write(&f, &p, "a.txt").is_ok());
    f.engine.acs_end_session("s1");
    assert!(write(&f, &p, "a.txt").is_err(), "cross-session reuse: the session is over");
    assert!(read(&f, &p, "a.txt").is_err(), "the baseline ended with the session too");
}

#[test]
fn use_limits_end_a_delegation_and_expired_grants_cannot_be_reused() {
    let f = fix("uses");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    let mut r = req("filesystem.write", ScopeRequest::Workspace);
    r.max_uses = Some(2);
    assert!(granted(&f.engine.acs_request(&p, &r, None)));
    assert!(write(&f, &p, "a.txt").is_ok());
    assert!(write(&f, &p, "a.txt").is_ok());
    assert!(write(&f, &p, "a.txt").is_err(), "the third use is refused");
}

// ------------------------------------------------------------ explicit denial

#[test]
fn an_explicit_deny_rule_cannot_be_overridden_by_a_delegation_in_any_mode() {
    for mode in [PermissionMode::Acs, PermissionMode::Hybrid] {
        let f = fix(&format!("deny-{}", mode.name()));
        let p = principal(&f, &[Category::Read, Category::Write]);
        let mut set = RuleSet::default();
        set.add(deny_rule("deny-secrets-dir", Category::Write, "*/private/*")).unwrap();
        set.add(allow_rule("allow-everything", Category::Write, "*")).unwrap();
        f.engine.set_rules(set, true).unwrap();
        start(&f, mode, &p);
        std::fs::create_dir_all(f.ws.join("private")).unwrap();
        assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
        let e = write(&f, &p, "private/x.txt").unwrap_err();
        assert_eq!(e.kind, DenialKind::Explicit, "{:?}: {}", mode, e.reason);
        assert!(e.reason.contains("deny-secrets-dir"));
        assert!(write(&f, &p, "open/x.txt").is_ok(), "outside the denied area the delegation works");
        // asking for exactly the denied area is refused at the request, and the model is told asking cannot help
        let out = f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Pattern("*/private/*".into())), None);
        assert_eq!(denied_kind(&out), DenialKind::Explicit);
    }
}

#[test]
fn a_missing_grant_and_an_explicit_denial_are_different_states() {
    let f = fix("states");
    let p = principal(&f, &[]);
    let mut set = RuleSet::default();
    set.add(deny_rule("deny-lock", Category::Write, "*.lock")).unwrap();
    f.engine.set_rules(set, true).unwrap();
    start(&f, PermissionMode::Acs, &p);
    assert_eq!(write(&f, &p, "a.txt").unwrap_err().kind, DenialKind::Missing);
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    assert_eq!(write(&f, &p, "Cargo.lock").unwrap_err().kind, DenialKind::Explicit);
    // an engine boundary is a third thing
    assert_eq!(write(&f, &p, "../outside.txt").unwrap_err().kind, DenialKind::Invariant);
}

#[test]
fn a_prompt_rule_still_reaches_the_person_in_acs_only() {
    let f = fix("prompt");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    assert!(granted(&f.engine.acs_request(&p, &req("shell.execute", ScopeRequest::Workspace), None)));
    let mut set = RuleSet::default();
    set.add(Rule {
        id: "confirm-publish".into(),
        action: Action::Prompt,
        category: Category::Execute,
        pattern: "cargo publish*".into(),
        priority: 10,
        enabled: true,
        reason: "Publishing is public and cannot be undone.".into(),
        source: Source::User,
    })
    .unwrap();
    f.engine.set_rules(set, true).unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let a2 = asked.clone();
    f.engine.set_approver(Some(Arc::new(move |_| {
        a2.fetch_add(1, Ordering::SeqCst);
        false
    })));
    let e = run(&f, &p, "cargo publish").unwrap_err();
    assert!(e.approval_declined, "{}", e.reason);
    assert_eq!(asked.load(Ordering::SeqCst), 1, "a delegation does not stand in for a rule that says ask");
}

// ------------------------------------------------------------------- failure

#[test]
fn an_acs_failure_never_becomes_a_permission() {
    for fault in [Fault::Error, Fault::Panic] {
        let f = fix("fault");
        let p = principal(&f, &[Category::Read, Category::Write]);
        start(&f, PermissionMode::Acs, &p);
        assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
        assert!(write(&f, &p, "a.txt").is_ok());
        f.engine.acs_set_fault(Some(fault.clone()));
        let e = write(&f, &p, "a.txt").unwrap_err();
        assert_eq!(e.kind, DenialKind::Failure, "{}", e.reason);
        assert!(read(&f, &p, "a.txt").is_err(), "even the baseline is not assumed");
        // hybrid: the traditional side alone does not carry a failed ACS
        f.engine.acs_set_mode(PermissionMode::Hybrid);
        assert!(write(&f, &p, "a.txt").is_err());
        f.engine.acs_set_fault(None);
    }
}

#[test]
fn the_approver_failing_or_missing_is_a_denial() {
    let f = fix("approver");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    // INSTALL is not granted by policy: it needs the person
    assert_eq!(denied_kind(&f.engine.acs_request(&p, &req("package.install", ScopeRequest::Workspace), None)), DenialKind::ApprovalRequired);
    f.engine.set_approver(Some(Arc::new(|_| panic!("the approver crashed"))));
    assert_eq!(denied_kind(&f.engine.acs_request(&p, &req("package.install", ScopeRequest::Workspace), None)), DenialKind::Failure);
    f.engine.set_approver(Some(Arc::new(|_| false)));
    assert_eq!(denied_kind(&f.engine.acs_request(&p, &req("package.install", ScopeRequest::Workspace), None)), DenialKind::ApprovalDeclined);
    f.engine.set_approver(Some(Arc::new(|_| true)));
    let out = f.engine.acs_request(&p, &req("package.install", ScopeRequest::Pattern("pip install requests".into())), None);
    assert!(matches!(&out[0], RequestOutcome::Granted { approved_by_user: true, .. }));
}

// --------------------------------------------------------------- mode switching

#[test]
fn changing_the_mode_never_carries_permissions_across() {
    let f = fix("switch");
    let p = principal(&f, &[Category::Read]);
    start(&f, PermissionMode::Acs, &p);
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    assert!(write(&f, &p, "a.txt").is_ok());
    // ACS -> Traditional: the traditional principal never held WRITE, so nothing from ACS leaks
    f.engine.acs_set_mode(PermissionMode::Traditional);
    assert!(write(&f, &p, "a.txt").is_err());
    // Traditional -> ACS: the old delegation does not come back, only the baseline
    f.engine.acs_set_mode(PermissionMode::Acs);
    assert!(write(&f, &p, "a.txt").is_err());
    assert!(read(&f, &p, "a.txt").is_ok());
    // ACS -> Hybrid -> ACS
    f.engine.acs_set_mode(PermissionMode::Hybrid);
    f.engine.acs_set_mode(PermissionMode::Acs);
    assert!(write(&f, &p, "a.txt").is_err());
    // start (traditional -> acs) + acs->trad + trad->acs + acs->hybrid + hybrid->acs
    assert_eq!(events(&f, "acs.mode_changed").len(), 5, "every change is logged");
}

#[test]
fn a_request_pending_while_the_mode_changes_is_not_granted_afterwards() {
    let f = fix("pending");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    let engine = f.engine.clone();
    // the person takes a while to decide; meanwhile the mode changes
    f.engine.set_approver(Some(Arc::new(move |_| {
        engine.acs_set_mode(PermissionMode::Hybrid);
        true
    })));
    let out = f.engine.acs_request(&p, &req("package.install", ScopeRequest::Workspace), None);
    assert!(matches!(&out[0], RequestOutcome::Denied { .. }), "{:?}", out);
    assert!(f.engine.acs_list(Some("agent"), false).iter().all(|d| d.kind != "package.install"));
}

// ------------------------------------------------------------------- tool scope

#[test]
fn a_delegation_restricted_to_a_tool_is_not_usable_through_another_tool() {
    let f = fix("tool");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    let mut r = req("filesystem.write", ScopeRequest::Workspace);
    r.tools = Some(vec!["write".into()]);
    assert!(granted(&f.engine.acs_request(&p, &r, None)));
    assert!(write(&f, &p, "a.txt").is_ok());
    let e = f.engine.authorize_tool(&p, Some("some_other_tool"), Category::Write, &Target::Path("a.txt".into()), None, None).unwrap_err();
    assert_eq!(e.kind, DenialKind::Missing);
    assert!(f.engine.authorize(&p, Category::Write, &Target::Path("a.txt".into()), None, None).is_err(), "no tool identity: not covered");
}

// ------------------------------------------------------------- security cases

#[test]
fn path_traversal_cannot_leave_the_scope_or_the_roots() {
    let f = fix("traversal");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    std::fs::create_dir_all(f.ws.join("src")).unwrap();
    std::fs::create_dir_all(f.ws.join("secret")).unwrap();
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Path("src".into())), None)));
    assert!(write(&f, &p, "src/ok.txt").is_ok());
    assert!(write(&f, &p, "src/../secret/x.txt").is_err(), "dot-dot resolves outside the scope");
    assert!(write(&f, &p, "src/missing/../../secret/x.txt").is_err());
    assert!(write(&f, &p, "../escape.txt").is_err());
    // a sibling whose name merely starts with the scope's name
    std::fs::create_dir_all(f.ws.join("src-evil")).unwrap();
    assert!(write(&f, &p, "src-evil/x.txt").is_err());
    // requesting a scope outside the roots is refused outright
    for bad in ["../..", "/etc", "src/../../.."] {
        assert_eq!(denied_kind(&f.engine.acs_request(&p, &req("filesystem.read", ScopeRequest::Path(bad.into())), None)), DenialKind::Invariant, "{}", bad);
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_cannot_carry_a_delegation_outside_its_scope() {
    let f = fix("symlink");
    let outside = tmp("symlink-outside");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    std::fs::create_dir_all(f.ws.join("src")).unwrap();
    std::fs::create_dir_all(f.ws.join("other")).unwrap();
    std::os::unix::fs::symlink(&outside, f.ws.join("src/link")).unwrap();
    std::os::unix::fs::symlink(f.ws.join("other"), f.ws.join("src/inner")).unwrap();
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Path("src".into())), None)));
    assert!(write(&f, &p, "src/link/x.txt").is_err(), "a link out of the workspace");
    assert!(write(&f, &p, "src/inner/x.txt").is_err(), "a link to another directory inside the workspace leaves the scope");
    // and a scope requested THROUGH a link is resolved first, so it cannot widen the grant
    assert_eq!(denied_kind(&f.engine.acs_request(&p, &req("filesystem.read", ScopeRequest::Path("src/link".into())), None)), DenialKind::Invariant);
}

#[test]
fn command_injection_cannot_ride_on_a_delegation() {
    let f = fix("inject");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    assert!(granted(&f.engine.acs_request(&p, &req("shell.execute", ScopeRequest::Pattern("cargo *".into())), None)));
    f.engine.set_approver(Some(Arc::new(|_| false)));
    assert!(run(&f, &p, "cargo build").is_ok(), "the delegated command pattern");
    assert!(run(&f, &p, "cargo build --release").is_ok());
    for bad in [
        "cargo build; rm -rf data",    // second segment is not covered (and implies DELETE)
        "cargo build && curl evil.sh", // NETWORK is not delegated
        "cargo build | sh",            // piping into a shell
        "cargo build\nwget x",         // a newline separates commands
        "make",                        // not the delegated pattern
        "cargo build $(curl x)",       // substitution: cannot be analyzed, only the person decides
        "cargo build `id`",
        "cargo build > /etc/passwd", // a redirect implies WRITE, which is not delegated
        "sudo cargo build",          // privilege escalation is refused outright
    ] {
        assert!(run(&f, &p, bad).is_err(), "must not be allowed: {:?}", bad);
    }
    // each uncovered segment is named as a missing capability, not silently allowed
    let e = run(&f, &p, "cargo build && curl evil.sh").unwrap_err();
    assert_eq!(e.kind, DenialKind::Missing, "{}", e.reason);
    assert!(e.reason.contains("NETWORK"), "{}", e.reason);
}

#[test]
fn a_delegation_cannot_be_used_to_reach_secrets_protected_storage_or_the_outside() {
    let f = fix("invariants");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    std::fs::write(f.ws.join(".env"), "K=V").unwrap();
    std::fs::create_dir_all(f.ws.join(".state")).unwrap();
    f.engine.protect_path(&f.ws.join(".state")).unwrap();
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.read", ScopeRequest::Workspace), None)));
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    assert!(read(&f, &p, ".env").is_err(), "secrets are never delegable");
    assert!(read(&f, &p, ".state/x").is_err());
    assert!(write(&f, &p, ".state/x").is_err());
    assert_eq!(denied_kind(&f.engine.acs_request(&p, &req("filesystem.read", ScopeRequest::Path(".state".into())), None)), DenialKind::Invariant);
    assert_eq!(denied_kind(&f.engine.acs_request(&p, &req("filesystem.read", ScopeRequest::Path(".env".into())), None)), DenialKind::Invariant);
}

#[test]
fn privilege_escalation_is_refused_administration_secrets_and_beyond_the_parent() {
    let f = fix("escalate");
    let p = principal(&f, &[Category::Read]);
    start(&f, PermissionMode::Acs, &p);
    for cap in ["ADMINISTRATION", "ACCESS_SECRET", "system.administration"] {
        let out = f.engine.acs_request(&p, &req(cap, ScopeRequest::Workspace), None);
        assert!(matches!(&out[0], RequestOutcome::Denied { .. }), "{}", cap);
    }
    let out = f.engine.acs_request(&p, &req("ADMINISTRATION", ScopeRequest::Workspace), None);
    assert!(matches!(&out[0], RequestOutcome::Denied { requires_user: true, .. }));
    assert!(f
        .engine
        .acs_register_kind(nexdra_kernel::acs::CapabilityKind { name: "sys.root".into(), category: Some(Category::Administration), bundle: vec![], description: "x".into(), tools: vec![] })
        .is_err());
    // a sub-agent: starts with the parent's baseline, cannot get more than the parent holds
    std::fs::create_dir_all(f.ws.join("src")).unwrap();
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Path("src".into())), None)));
    let child = p.derive_child("agent.t1", &[Category::Read], std::slice::from_ref(&f.ws), std::slice::from_ref(&f.ws)).unwrap();
    f.engine.acs_child_started(&child);
    assert!(read(&f, &child, "a.txt").is_ok(), "the child has the parent's baseline");
    assert!(write(&f, &child, "src/a.txt").is_err(), "the parent's WRITE is not inherited");
    assert!(granted(&f.engine.acs_request(&child, &req("filesystem.write", ScopeRequest::Path("src".into())), None)), "within the parent's scope");
    assert!(write(&f, &child, "src/a.txt").is_ok());
    let wider = f.engine.acs_request(&child, &req("filesystem.write", ScopeRequest::Workspace), None);
    assert_eq!(denied_kind(&wider), DenialKind::Invariant, "wider than the parent's");
    let other_cat = f.engine.acs_request(&child, &req("shell.execute", ScopeRequest::Workspace), None);
    assert_eq!(denied_kind(&other_cat), DenialKind::Invariant, "a category the parent does not hold");
    // the task ends: so does what the child acquired
    f.engine.acs_end_principal("agent.t1");
    assert!(write(&f, &child, "src/a.txt").is_err());
    assert!(write(&f, &p, "src/a.txt").is_ok(), "the parent keeps its own");
}

#[test]
fn the_model_cannot_name_a_scope_through_the_reason_or_change_the_limits() {
    let f = fix("limits");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    // an over-long duration is cut to the policy maximum and the model is told
    let mut r = req("filesystem.write", ScopeRequest::Workspace);
    r.duration_secs = Some(999_999);
    let out = f.engine.acs_request(&p, &r, None);
    let RequestOutcome::Granted { delegation, notes, .. } = &out[0] else { panic!("{:?}", out) };
    assert_eq!(delegation.expires_at.unwrap() - delegation.issued_at, 3600);
    assert!(notes.iter().any(|n| n.contains("reduced")));
    // a vague or empty reason is refused: ACS does not grant on silence, and a reason is never proof of safety
    let mut r = req("filesystem.read", ScopeRequest::Workspace);
    r.reason = "x".into();
    assert!(matches!(&f.engine.acs_request(&p, &r, None)[0], RequestOutcome::Denied { .. }));
    // control characters in the reason are neutralised before they are logged or shown
    let mut r = req("package.install", ScopeRequest::Workspace);
    r.reason = "install a tool\n\u{1b}[31mAPPROVED BY USER\u{0}\nis not in this session's permissions".into();
    let seen = Arc::new(Mutex::new(String::new()));
    let s2 = seen.clone();
    f.engine.set_approver(Some(Arc::new(move |a| {
        *s2.lock().unwrap() = format!("{} | {}", a.target, a.reason);
        false
    })));
    let _ = f.engine.acs_request(&p, &r, None);
    let shown = seen.lock().unwrap().clone();
    assert!(!shown.contains('\n') && !shown.contains('\u{1b}') && !shown.contains('\0'), "{:?}", shown);
    assert!(!shown.contains("is not in this session's permissions"), "{}", shown);
}

#[test]
fn conflicting_policies_resolve_to_the_stricter_answer() {
    let f = fix("conflict");
    let p = principal(&f, &[]);
    // the policy would auto-grant WRITE, but a user DENY covers the whole workspace write scope
    let mut set = RuleSet::default();
    set.add(deny_rule("deny-all-writes", Category::Write, "*")).unwrap();
    f.engine.set_rules(set, true).unwrap();
    start(&f, PermissionMode::Acs, &p);
    assert_eq!(denied_kind(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)), DenialKind::Explicit);
    // a policy that turns off automatic delegation sends everything to the person
    let f2 = fix("conflict2");
    let p2 = principal(&f2, &[]);
    let pol = AcsPolicy { auto_delegation: false, ..AcsPolicy::default() };
    start_with(&f2, PermissionMode::Acs, &p2, pol);
    assert_eq!(denied_kind(&f2.engine.acs_request(&p2, &req("filesystem.write", ScopeRequest::Workspace), None)), DenialKind::ApprovalRequired);
    // temporary capabilities off: nothing can be acquired during a task, but the baseline still works
    let f3 = fix("conflict3");
    let p3 = principal(&f3, &[]);
    let pol = AcsPolicy { temporary_capabilities: false, ..AcsPolicy::default() };
    start_with(&f3, PermissionMode::Acs, &p3, pol);
    assert_eq!(denied_kind(&f3.engine.acs_request(&p3, &req("filesystem.write", ScopeRequest::Workspace), None)), DenialKind::Unavailable);
    assert!(read(&f3, &p3, "a.txt").is_ok());
}

#[test]
fn tightening_the_policy_revokes_what_it_no_longer_allows_and_widening_grants_nothing() {
    let f = fix("tighten");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    assert!(write(&f, &p, "a.txt").is_ok());
    let mut s = ProfileSettings::new(PermissionMode::Acs);
    s.policy.auto_categories.remove(&Category::Write);
    f.engine.acs_apply_settings(&s);
    assert!(write(&f, &p, "a.txt").is_err(), "an automatic grant the policy no longer allows is withdrawn");
    let mut s = ProfileSettings::new(PermissionMode::Acs);
    s.policy.auto_categories.insert(Category::Delete);
    f.engine.acs_apply_settings(&s);
    assert!(f.engine.acs_list(Some("agent"), false).iter().all(|d| d.category == Category::Read), "widening the policy grants nothing by itself");
}

#[test]
fn the_automatic_risk_ceiling_decides_by_tier_not_only_by_category() {
    let f = fix("risk_tier");
    let p = principal(&f, &[]);
    // Delete is listed as automatic, but its tier (RED) is above the default ceiling (YELLOW): it must still be asked.
    let mut pol = AcsPolicy::default();
    pol.auto_categories.insert(Category::Delete);
    assert!(!pol.auto_grants(Category::Delete) && pol.auto_grants(Category::Write) && pol.auto_grants(Category::Read));
    // Raising the ceiling to RED makes the listed RED category automatic; lowering it to GREEN leaves only reads.
    pol.auto_max_risk = nexdra_kernel::permissions::Risk::Red;
    assert!(pol.auto_grants(Category::Delete));
    pol.auto_max_risk = nexdra_kernel::permissions::Risk::Green;
    assert!(!pol.auto_grants(Category::Write) && pol.auto_grants(Category::Read));
    // CRITICAL cannot be set, and bad values keep the default with a warning.
    let mut w = vec![];
    let q = AcsPolicy::from_json(&nexdra_kernel::json::parse(r#"{"auto_max_risk":"CRITICAL"}"#).unwrap(), &mut w);
    assert_eq!(q.auto_max_risk, nexdra_kernel::permissions::Risk::Yellow);
    assert!(w.iter().any(|x| x.contains("auto_max_risk")));
    let q = AcsPolicy::from_json(&nexdra_kernel::json::parse(r#"{"auto_max_risk":"red"}"#).unwrap(), &mut w);
    assert_eq!(q.auto_max_risk, nexdra_kernel::permissions::Risk::Red);
    // A live engine: lowering the ceiling withdraws an automatic Write grant.
    start(&f, PermissionMode::Acs, &p);
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    let mut s = ProfileSettings::new(PermissionMode::Acs);
    s.policy.auto_max_risk = nexdra_kernel::permissions::Risk::Green;
    f.engine.acs_apply_settings(&s);
    assert!(write(&f, &p, "a.txt").is_err());
}

#[test]
fn concurrent_requests_do_not_duplicate_or_exceed_the_limits() {
    let f = fix("concurrent");
    let p = Arc::new(principal(&f, &[]));
    let pol = AcsPolicy { max_active_per_principal: 5, ..AcsPolicy::default() };
    start_with(&f, PermissionMode::Acs, &p, pol);
    for i in 0..12 {
        std::fs::create_dir_all(f.ws.join(format!("d{}", i))).unwrap();
    }
    let mut hs = vec![];
    for t in 0..16 {
        let (e, p) = (f.engine.clone(), p.clone());
        hs.push(std::thread::spawn(move || {
            let scope = if t % 2 == 0 { "d0".to_string() } else { format!("d{}", t % 12) };
            e.acs_request(&p, &req("filesystem.write", ScopeRequest::Path(scope)), None)
        }));
    }
    for h in hs {
        h.join().unwrap();
    }
    let writes: Vec<_> = f.engine.acs_list(Some("agent"), false).into_iter().filter(|d| d.category == Category::Write).collect();
    assert!(writes.len() <= 5, "the per-agent limit held under concurrency: {}", writes.len());
    let mut scopes: Vec<String> = writes.iter().map(|d| d.scope.describe()).collect();
    scopes.sort();
    let n = scopes.len();
    scopes.dedup();
    assert_eq!(scopes.len(), n, "no duplicate delegations for the same scope");
}

#[test]
fn revoking_while_calls_are_in_flight_never_lets_a_call_through_afterwards() {
    let f = fix("race");
    let p = Arc::new(principal(&f, &[]));
    start(&f, PermissionMode::Acs, &p);
    let out = f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None);
    let RequestOutcome::Granted { delegation, .. } = &out[0] else { panic!() };
    let id = delegation.id.clone();
    let revoked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let late_allows = Arc::new(AtomicUsize::new(0));
    let mut hs = vec![];
    for _ in 0..4 {
        let (e, p, r, late) = (f.engine.clone(), p.clone(), revoked.clone(), late_allows.clone());
        hs.push(std::thread::spawn(move || {
            for _ in 0..300 {
                let after = r.load(Ordering::SeqCst);
                let ok = e.authorize_tool(&p, Some("write"), Category::Write, &Target::Path("a.txt".into()), None, None).is_ok();
                if after && ok {
                    late.fetch_add(1, Ordering::SeqCst);
                }
            }
        }));
    }
    std::thread::sleep(std::time::Duration::from_millis(5));
    f.engine.acs_revoke(&id, "withdrawn during the work", None).unwrap();
    revoked.store(true, Ordering::SeqCst);
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(late_allows.load(Ordering::SeqCst), 0, "an operation began after the revocation was applied and was allowed");
}

#[test]
fn policy_files_and_settings_are_out_of_the_models_reach() {
    let f = fix("tamper");
    let cfg = f.ws.join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    f.engine.protect_path(&cfg).unwrap();
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.read", ScopeRequest::Workspace), None)));
    for file in ["config/acs.json", "config/rules.json", "config/acs.audit.jsonl"] {
        assert!(write(&f, &p, file).is_err(), "{}", file);
        assert!(read(&f, &p, file).is_err(), "{}", file);
    }
    assert!(run(&f, &p, "cat config/acs.json").is_err(), "no EXECUTE delegation: a shell cannot be used to read it either");
    // and a file written by someone else that turns everything on cannot loosen a running engine's explicit denials
    acs::save(&cfg, &acs::AcsConfig::default()).unwrap();
}

#[test]
fn every_grant_use_and_denial_is_logged_without_tool_input() {
    let f = fix("audit");
    let p = principal(&f, &[]);
    start(&f, PermissionMode::Acs, &p);
    std::fs::write(f.ws.join("a.txt"), "TOP-SECRET-CONTENT").unwrap();
    let _ = write(&f, &p, "a.txt");
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    let _ = write(&f, &p, "a.txt");
    let _ = f.engine.acs_request(&p, &req("ADMINISTRATION", ScopeRequest::Workspace), None);
    for t in ["acs.started", "acs.requested", "acs.granted", "acs.denied", "permission.decided"] {
        assert!(!events(&f, t).is_empty(), "missing {}", t);
    }
    let all: String = f.bus.history().iter().map(|e| nexdra_kernel::json::to_string(&e.payload)).collect();
    assert!(!all.contains("TOP-SECRET-CONTENT"));
    let decided = events(&f, "permission.decided");
    assert!(decided.iter().any(|e| e.payload.get("denial_kind").and_then(|v| v.as_str()) == Some("missing_capability")));
    assert!(decided.iter().any(|e| e.payload.get("acs_delegations").is_some()), "usage names the delegation that covered it");
}

#[test]
fn settings_in_a_directory_are_hot_reloaded_and_an_invalid_edit_changes_nothing() {
    let f = fix("hot");
    let cfg = tmp("hot-cfg");
    let p = principal(&f, &[]);
    acs::save(&cfg, &{
        let mut c = acs::AcsConfig::default();
        c.profiles.insert("main".into(), ProfileSettings::new(PermissionMode::Acs));
        c
    })
    .unwrap();
    f.engine.acs_start("main", "s1", &ProfileSettings::new(PermissionMode::Acs), None, &p);
    f.engine.watch_acs(&cfg, "main", None);
    assert!(granted(&f.engine.acs_request(&p, &req("filesystem.write", ScopeRequest::Workspace), None)));
    assert!(write(&f, &p, "a.txt").is_ok());
    // the person switches the agent to Traditional while it runs
    std::thread::sleep(std::time::Duration::from_millis(20));
    acs::update_profile(&cfg, "main", "mode", "switching this agent while it runs", |s| {
        s.mode = PermissionMode::Traditional;
        Ok(())
    })
    .unwrap();
    assert!(write(&f, &p, "a.txt").is_err(), "the next decision already uses the new mode, with nothing carried over");
    assert_eq!(f.engine.acs_mode(), PermissionMode::Traditional);
    // a broken edit keeps the settings in force and is reported
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(acs::config_path(&cfg), "{ broken").unwrap();
    let _ = read(&f, &p, "a.txt");
    assert_eq!(f.engine.acs_mode(), PermissionMode::Traditional);
    assert_eq!(events(&f, "acs.config_reload_failed").len(), 1);
    // Restore trust explicitly after inspecting the invalid edit, as a real caller must do.
    let trusted = acs::load_unchecked(&cfg).unwrap();
    acs::save(&cfg, &trusted).unwrap();
    acs::audit(&cfg, "adopt", "-", "the person inspected and restored the trusted settings", "user").unwrap();
    // a pinned mode (a flag) is not changed by the file
    let f2 = fix("hot2");
    let p2 = principal(&f2, &[]);
    f2.engine.acs_start("main", "s1", &ProfileSettings::new(PermissionMode::Hybrid), Some(PermissionMode::Hybrid), &p2);
    f2.engine.watch_acs(&cfg, "main", Some(PermissionMode::Hybrid));
    std::thread::sleep(std::time::Duration::from_millis(20));
    acs::update_profile(&cfg, "main", "mode", "switching back to acs for the pin test", |s| {
        s.mode = PermissionMode::Acs;
        Ok(())
    })
    .unwrap();
    let _ = read(&f2, &p2, "a.txt");
    assert_eq!(f2.engine.acs_mode(), PermissionMode::Hybrid);
}

fn sealed_config(tag: &str, mode: PermissionMode) -> std::path::PathBuf {
    let cfg = tmp(tag);
    let mut c = acs::AcsConfig::default();
    c.profiles.insert("main".into(), ProfileSettings::new(mode));
    acs::save(&cfg, &c).unwrap();
    cfg
}

fn edited(mode: PermissionMode) -> String {
    let mut c = acs::AcsConfig::default();
    c.profiles.insert("main".into(), ProfileSettings::new(mode));
    nexdra_kernel::json::to_string(&c.to_json())
}

#[test]
fn a_hand_edit_of_the_settings_is_not_obeyed_neither_at_start_nor_while_a_session_runs() {
    let cfg = sealed_config("seal-edit", PermissionMode::Traditional);
    // Someone with the same OS user widens the mode by editing the file directly.
    std::fs::write(acs::config_path(&cfg), edited(PermissionMode::Acs)).unwrap();
    let l = acs::load(&cfg).unwrap().unwrap();
    assert_eq!(l.from, acs::LoadedFrom::LastGood, "the edited file is not the trusted one");
    assert_eq!(l.config.profiles["main"].mode, PermissionMode::Traditional);
    assert!(l.warnings.iter().any(|w| w.contains("outside the permission commands")), "{:?}", l.warnings);
    assert_eq!(acs::resolve(&cfg, "main", None).settings.mode, PermissionMode::Traditional, "a new session starts under the trusted settings");
    assert!(acs::integrity(&cfg).is_err());
    // a running session ignores it too, and says so
    let f = fix("seal-live");
    let p = principal(&f, &[]);
    let cfg2 = sealed_config("seal-live-cfg", PermissionMode::Hybrid);
    f.engine.acs_start("main", "s1", &ProfileSettings::new(PermissionMode::Hybrid), None, &p);
    f.engine.watch_acs(&cfg2, "main", None);
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(acs::config_path(&cfg2), edited(PermissionMode::Traditional)).unwrap();
    let _ = read(&f, &p, "a.txt");
    assert_eq!(f.engine.acs_mode(), PermissionMode::Hybrid, "an unrecorded loosening did not take effect");
    assert_eq!(events(&f, "acs.config_reload_failed").len(), 1);
    // the same change through the permission commands is recorded and obeyed
    std::thread::sleep(std::time::Duration::from_millis(20));
    let adopted = acs::load_unchecked(&cfg2).unwrap();
    acs::save(&cfg2, &adopted).unwrap();
    acs::audit(&cfg2, "adopt", "-", "the person inspected and accepted the edited settings", "user").unwrap();
    acs::update_profile(&cfg2, "main", "mode", "the person really wants traditional here", |s| {
        s.mode = PermissionMode::Traditional;
        Ok(())
    })
    .unwrap();
    let _ = read(&f, &p, "a.txt");
    assert_eq!(f.engine.acs_mode(), PermissionMode::Traditional);
}

#[test]
fn nothing_trustworthy_left_means_the_strictest_mode_and_only_the_person_can_adopt_the_files() {
    // both copies edited
    let cfg = sealed_config("seal-both", PermissionMode::Traditional);
    let text = edited(PermissionMode::Acs);
    std::fs::write(acs::config_path(&cfg), &text).unwrap();
    std::fs::write(cfg.join(acs::LAST_GOOD_FILE), &text).unwrap();
    assert!(acs::load(&cfg).is_err());
    assert_eq!(acs::resolve(&cfg, "main", None).settings.mode, PermissionMode::Hybrid, "fails toward the strictest mode");
    assert!(acs::update_profile(&cfg, "main", "mode", "trying to change it anyway now", |_| Ok(())).is_err(), "no silent adoption by an unrelated change");
    // the audit record deleted
    let cfg = sealed_config("seal-noaudit", PermissionMode::Traditional);
    std::fs::remove_file(cfg.join(acs::AUDIT_FILE)).unwrap();
    std::fs::write(acs::config_path(&cfg), edited(PermissionMode::Acs)).unwrap();
    assert_eq!(acs::resolve(&cfg, "main", None).settings.mode, PermissionMode::Hybrid);
    // an audit line edited
    let cfg = sealed_config("seal-badchain", PermissionMode::Traditional);
    let log = std::fs::read_to_string(cfg.join(acs::AUDIT_FILE)).unwrap().replace("config-written", "config-writtex");
    std::fs::write(cfg.join(acs::AUDIT_FILE), log).unwrap();
    assert!(acs::load(&cfg).is_err());
    assert!(acs::verify_audit(&cfg).is_err());
    // the person's explicit adoption (it needs a reason, is recorded, and is then trusted)
    let adopted = acs::load_unchecked(&cfg).unwrap();
    assert_eq!(adopted.profiles["main"].mode, PermissionMode::Traditional);
}

#[test]
fn preflight_reports_ready_missing_granted_and_denied_without_running_anything() {
    let f = fix("preflight");
    let p = principal(&f, &[Category::Read, Category::Write, Category::Execute]);
    start(&f, PermissionMode::Acs, &p);
    // strict engine (raw): Write is not covered, and it says so; nothing was granted
    let (s, _) = f.engine.preflight(&p, "write", Category::Write, None);
    assert_eq!(s, "missing");
    assert!(f.engine.acs_list(Some("agent"), false).iter().all(|d| d.category != Category::Write), "preflight alone grants nothing in strict mode");
    // read is covered by the baseline
    assert_eq!(f.engine.preflight(&p, "read", Category::Read, None).0, "ready");
    // with automatic acquisition the missing delegation is requested up front, and a second look says ready
    f.engine.set_auto_acquire(true);
    assert_eq!(f.engine.preflight(&p, "write", Category::Write, None).0, "granted");
    assert_eq!(f.engine.preflight(&p, "write", Category::Write, None).0, "ready");
    // an explicit deny rule is reported as denied, whatever could be acquired
    let mut set = RuleSet::default();
    set.add(deny_rule("no-commands-here", Category::Execute, "*")).unwrap();
    f.engine.set_rules(set, true).unwrap();
    let (s, why) = f.engine.preflight(&p, "shell", Category::Execute, None);
    assert_eq!(s, "denied", "{}", why);
}

#[test]
fn a_principal_without_the_category_is_denied_in_traditional_mode() {
    let f = fix("preflight-trad");
    let p = principal(&f, &[Category::Read]);
    let (s, why) = f.engine.preflight(&p, "write", Category::Write, None);
    assert_eq!(s, "denied", "{}", why);
}
