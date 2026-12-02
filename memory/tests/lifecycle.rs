//! Phase 7 acceptance (spec 14 and 16.11): formation is never automatic, duplicates and conflicts are detected,
//! corrections keep history, consolidation keeps originals, scopes never leak, every write is verified.
use nexdra_memory::engine::{Engine, EngineConfig};
use nexdra_memory::hybrid::{search, SearchRequest};
use nexdra_memory::lifecycle::*;
use nexdra_memory::util::tmp_dir;
use std::sync::Arc;

fn lc() -> Lifecycle {
    Lifecycle::new(Arc::new(Engine::open(&tmp_dir("lc"), EngineConfig::default()).unwrap()), Policy::default())
}
fn sc(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| x.to_string()).collect()
}

#[test]
fn nothing_is_stored_without_a_clear_retention_request_and_filler_or_secrets_are_refused() {
    let l = lc();
    let mut p = Proposal::new("Remember that the staging server runs on port 8443", Category::Project, "project:p1", &["msg:1"]);
    p.persistence = Persistence::Unspecified;
    let r = l.propose(p).unwrap();
    assert_eq!(r.outcome, Outcome::Clarify);
    assert!(r.memory_id.is_none() && r.proposal_id.is_none(), "an ambiguous request writes nothing");
    assert_eq!(l.engine.stats().get("records_written").unwrap().as_i64(), Some(0));
    assert_eq!(l.propose(Proposal::new("thanks!", Category::Global, "global", &["msg:2"]).user_explicit()).unwrap().outcome, Outcome::Irrelevant);
    assert_eq!(l.propose(Proposal::new("شكرا", Category::Global, "global", &["msg:2"]).user_explicit()).unwrap().outcome, Outcome::Irrelevant);
    let s = l.propose(Proposal::new(&"the api key is @abcdefghijklmnopqrstuvwxyz123456".replace("@", "sk-"), Category::Global, "global", &["msg:3"]).user_explicit()).unwrap();
    assert_eq!(s.outcome, Outcome::Unsafe);
    assert!(l.propose(Proposal::new("a valid memory text here", Category::Global, "global", &[])).is_err(), "source reference required");
    assert!(l.propose(Proposal::new("a valid memory text here", Category::Global, "everywhere", &["m"])).is_err(), "scope validated");
    assert!(l.propose(Proposal::new("a valid memory text here", Category::Project, "global", &["m"])).is_err(), "category must match scope");
    assert_eq!(l.engine.stats().get("records_written").unwrap().as_i64(), Some(0), "nothing was written by any refused request");
}

#[test]
fn an_explicit_user_request_commits_with_a_verified_result_but_a_model_suggestion_waits_for_approval() {
    let l = lc();
    let r = l.propose(Proposal::new("The user prefers answers in Arabic with short paragraphs", Category::Global, "user:u1", &["msg:10"]).user_explicit()).unwrap();
    assert_eq!(r.outcome, Outcome::Committed);
    assert!(r.verified, "read back and hash-checked");
    assert_eq!(r.source_refs, vec!["msg:10"]);
    let id = r.memory_id.unwrap();
    let m = l.get(&id, &sc(&["user:u1"])).unwrap();
    assert_eq!((m.knowledge, m.trust, m.ver), (Knowledge::Confirmed, Trust::User, 1));
    assert_eq!(m.content_hash.len(), 64, "SHA-256");
    // A suggestion by the model is only a proposal.
    let r = l.propose(Proposal::new("Project uses a monorepo layout with one crate per capability", Category::Project, "project:p1", &["file:README.md#1-20"])).unwrap();
    assert_eq!(r.outcome, Outcome::Pending);
    let pid = r.proposal_id.unwrap();
    let found = search(&l.engine, &SearchRequest::new("monorepo layout", &["project:p1"])).unwrap();
    assert!(found.hits.is_empty(), "a pending proposal is not retrievable as memory");
    assert_eq!(l.pending(&sc(&["project:p1"]), 10).unwrap().len(), 1);
    let a = l.approve(&pid, None).unwrap();
    assert!(a.verified && a.outcome == Outcome::Committed);
    let found = search(&l.engine, &SearchRequest::new("monorepo layout", &["project:p1"])).unwrap();
    assert_eq!(found.hits[0].id, a.memory_id.clone().unwrap());
    assert!(l.approve(&pid, None).is_err(), "a proposal is decided once");
    assert!(l.pending(&sc(&["project:p1"]), 10).unwrap().is_empty());
    let p2 = l.propose(Proposal::new("Temporary idea about renaming modules someday", Category::Project, "project:p1", &["msg:11"])).unwrap();
    l.reject(&p2.proposal_id.unwrap(), "not decided").unwrap();
    assert!(search(&l.engine, &SearchRequest::new("renaming modules", &["project:p1"])).unwrap().hits.is_empty());
}

#[test]
fn exact_and_near_duplicates_are_detected_but_unrelated_text_is_never_merged() {
    let l = lc();
    let first = l.propose(Proposal::new("Deployments go through the blue green pipeline every Tuesday", Category::Project, "project:p1", &["msg:1"]).user_explicit()).unwrap();
    let exact = l.propose(Proposal::new("Deployments go through the blue green pipeline every Tuesday", Category::Project, "project:p1", &["msg:2"]).user_explicit()).unwrap();
    assert_eq!((exact.outcome, exact.duplicate_of.clone()), (Outcome::Duplicate, first.memory_id.clone()));
    let near = l.propose(Proposal::new("Deployments go through the blue green pipeline every Tuesday morning", Category::Project, "project:p1", &["msg:3"]).user_explicit()).unwrap();
    assert_eq!(near.outcome, Outcome::Duplicate);
    assert!(near.reasons[0].contains("similar"));
    let mut keep = Proposal::new("Deployments go through the blue green pipeline every Tuesday morning", Category::Project, "project:p1", &["msg:3"]).user_explicit();
    keep.allow_near_duplicate = true;
    assert_eq!(l.propose(keep).unwrap().outcome, Outcome::Committed);
    let other = l.propose(Proposal::new("The garden sprinkler schedule runs every Tuesday evening", Category::Project, "project:p1", &["msg:4"]).user_explicit()).unwrap();
    assert_eq!(other.outcome, Outcome::Committed, "shared words alone do not make a duplicate");
    // The same text in another scope is not a duplicate: scopes are separate.
    let other_scope = l.propose(Proposal::new("Deployments go through the blue green pipeline every Tuesday", Category::Project, "project:p2", &["msg:5"]).user_explicit()).unwrap();
    assert_eq!(other_scope.outcome, Outcome::Committed);
    assert_ne!(other_scope.memory_id, first.memory_id);
}

#[test]
fn facts_are_extracted_from_common_english_and_arabic_patterns() {
    let f = extract_facts("My favourite editor is Helix. I prefer tabs. We use PostgreSQL for the main database. The deadline is June 5.");
    let has = |s: &str, a: &str| f.iter().any(|x| x.subject.contains(s) && x.attr == a);
    assert!(has("editor", "is") && has("user", "prefers") && has("database", "uses") && has("deadline", "is"), "{:?}", f);
    let ar = extract_facts("اسمي أحمد. أفضل الشاي. الموعد هو الخامس من يونيو");
    assert!(ar.iter().any(|x| x.subject == "user name") && ar.iter().any(|x| x.attr == "prefers") && ar.iter().any(|x| x.subject.contains("موعد")), "{:?}", ar);
    assert!(has_negation("this is not allowed") && has_negation("هذا ليس صحيحا") && !has_negation("this is allowed"));
}

#[test]
fn a_conflicting_statement_is_flagged_and_a_user_correction_outranks_an_older_model_claim() {
    let l = lc();
    let old = l.propose(Proposal::new("The release deadline is June 5", Category::Project, "project:p1", &["msg:1"])).unwrap();
    let old_id = l.approve(&old.proposal_id.unwrap(), None).unwrap().memory_id.unwrap();
    // The user states a different deadline: not committed silently, the conflict is shown with a suggestion.
    let new = l.propose(Proposal::new("The release deadline is June 12", Category::Project, "project:p1", &["msg:9"]).user_explicit()).unwrap();
    assert_eq!(new.outcome, Outcome::Pending);
    assert_eq!(new.conflicts.len(), 1);
    assert_eq!(new.conflicts[0].memory_id, old_id);
    assert_eq!(new.conflicts[0].kind, ConflictKind::ValueMismatch);
    assert_eq!(new.conflicts[0].suggestion, "supersede_existing", "a user statement outranks a model claim");
    let pid = new.proposal_id.unwrap();
    assert!(l.approve(&pid, None).unwrap().outcome == Outcome::Pending, "approving without a resolution is refused");
    let done = l.approve(&pid, Some(Resolution::Supersede(old_id.clone()))).unwrap();
    assert!(done.verified);
    let hits = search(&l.engine, &SearchRequest::new("release deadline", &["project:p1"])).unwrap();
    assert_eq!(hits.hits.len(), 1, "the superseded memory is no longer returned by default");
    assert!(hits.hits[0].preview.contains("June 12"));
    let old_view = l.get(&old_id, &sc(&["project:p1"])).unwrap();
    assert_eq!(old_view.state, "superseded");
    assert!(old_view.text.contains("June 5"), "the old content is kept");
    assert!(l.related(done.memory_id.as_ref().unwrap()).unwrap().iter().any(|e| e.rel_type == "supersedes"));
    // Keep-both resolution marks both uncertain.
    let a = l.propose(Proposal::new("The cache is enabled in production", Category::Knowledge, "project:p1", &["m1"])).unwrap();
    let a_id = l.approve(&a.proposal_id.unwrap(), None).unwrap().memory_id.unwrap();
    let b = l.propose(Proposal::new("The cache is not enabled in production", Category::Knowledge, "project:p1", &["m2"])).unwrap();
    assert!(b.conflicts.iter().any(|c| c.kind == ConflictKind::Negation || c.kind == ConflictKind::ValueMismatch), "{:?}", b.conflicts);
    let b_id = l.approve(&b.proposal_id.unwrap(), Some(Resolution::KeepBoth)).unwrap().memory_id.unwrap();
    assert_eq!(l.get(&a_id, &sc(&["project:p1"])).unwrap().knowledge, Knowledge::Uncertain);
    assert_eq!(l.get(&b_id, &sc(&["project:p1"])).unwrap().knowledge, Knowledge::Uncertain);
    let n = l.propose(Proposal::new("The team has 4 engineers working on the migration", Category::Knowledge, "project:p1", &["m3"])).unwrap();
    l.approve(&n.proposal_id.unwrap(), None).unwrap();
    let n2 = l.propose(Proposal::new("The team has 6 engineers working on the migration", Category::Knowledge, "project:p1", &["m4"])).unwrap();
    assert!(n2.conflicts.iter().any(|c| c.kind == ConflictKind::Numeric), "{:?}", n2.conflicts);
}

#[test]
fn corrections_create_versions_and_history_and_sources_are_traceable() {
    let l = lc();
    let r = l.propose(Proposal::new("The primary database host is db1.internal", Category::Knowledge, "project:p1", &["file:infra.md#3"]).user_explicit()).unwrap();
    let id = r.memory_id.unwrap();
    let c = l.correct(&id, &sc(&["project:p1"]), "The primary database host is db2.internal", &["msg:77"], Trust::User).unwrap();
    assert!(c.verified);
    let v = l.get(&id, &sc(&["project:p1"])).unwrap();
    assert_eq!((v.ver, v.text.as_str(), v.knowledge), (2, "The primary database host is db2.internal", Knowledge::Confirmed));
    let hist = l.engine.history(&id).unwrap();
    assert_eq!(hist.len(), 2);
    assert!(hist[0].text().contains("db1") && hist[1].text().contains("db2"));
    let trace = l.trace(&id, &sc(&["project:p1"])).unwrap();
    assert!(trace.iter().any(|t| t.contains("file:infra.md#3")) && trace.iter().any(|t| t.contains("msg:77")), "{:?}", trace);
    assert!(l.correct(&id, &sc(&["project:p2"]), "something else entirely here", &["m"], Trust::User).is_err(), "another scope cannot correct it");
}

#[test]
fn consolidation_adds_a_linked_summary_and_leaves_the_originals_untouched() {
    let l = lc();
    let mut ids = vec![];
    for (i, t) in ["Alice owns the billing service", "Bob owns the search service", "Carol owns the auth service"].iter().enumerate() {
        ids.push(l.propose(Proposal::new(t, Category::Knowledge, "project:p1", &[&format!("msg:{}", i)]).user_explicit()).unwrap().memory_id.unwrap());
    }
    let before: Vec<u64> = ids.iter().map(|i| l.get(i, &sc(&["project:p1"])).unwrap().ver).collect();
    let c = l.consolidate("project:p1", &ids, "Service ownership: billing Alice, search Bob, auth Carol", &["summary:own"]).unwrap();
    assert!(c.verified);
    let after: Vec<u64> = ids.iter().map(|i| l.get(i, &sc(&["project:p1"])).unwrap().ver).collect();
    assert_eq!(before, after, "originals have the same versions");
    assert!(ids.iter().all(|i| l.get(i, &sc(&["project:p1"])).unwrap().state == "active"));
    let sum = l.get(c.memory_id.as_ref().unwrap(), &sc(&["project:p1"])).unwrap();
    assert_eq!(sum.derived_from, ids);
    assert_eq!(sum.knowledge, Knowledge::Inferred);
    assert_eq!(l.related(c.memory_id.as_ref().unwrap()).unwrap().iter().filter(|e| e.rel_type == "consolidates").count(), 3);
    assert!(l.consolidate("project:p1", &ids[..1], "only one memory", &[]).is_err());
}

#[test]
fn scopes_do_not_leak_expiry_archives_and_deletion_needs_authorization() {
    let l = lc();
    let a = l.propose(Proposal::new("Project alpha secret launch plan details", Category::Project, "project:alpha", &["m1"]).user_explicit()).unwrap().memory_id.unwrap();
    assert!(l.get(&a, &sc(&["project:beta"])).is_err(), "another scope sees nothing, not even that it exists");
    assert!(l.get(&a, &sc(&["project:*"])).is_ok());
    assert!(l.trace(&a, &sc(&["project:beta"])).unwrap().is_empty());
    let mut p = Proposal::new("Temporary freeze until the end of the quarter", Category::Event, "project:alpha", &["m2"]).user_explicit();
    p.valid_until = Some(1_000);
    let e = l.propose(p).unwrap().memory_id.unwrap();
    assert!(l.expire_due("project:alpha", 500).unwrap().is_empty());
    assert_eq!(l.expire_due("project:alpha", 2_000).unwrap(), vec![e.clone()]);
    assert_eq!(l.get(&e, &sc(&["project:alpha"])).unwrap().state, "expired");
    assert!(search(&l.engine, &SearchRequest::new("freeze quarter", &["project:alpha"])).unwrap().hits.is_empty());
    assert!(l.forget(&a, &sc(&["project:alpha"]), false).is_err(), "destructive operations need authorization");
    l.forget(&a, &sc(&["project:alpha"]), true).unwrap();
    assert!(l.get(&a, &sc(&["project:alpha"])).is_err());
    assert_eq!(l.engine.history(&a).unwrap().len(), 2, "the journal keeps the history for audit");
}
