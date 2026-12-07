use nexdra_request_runtime::admission::*;
use nexdra_request_runtime::clock::{Clock, FakeClock};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Barrier};
use std::thread;

fn acct(id: &str, provider: &str, group: Option<&str>) -> Account {
    Account { id: id.into(), provider: provider.into(), quota_group: group.map(str::to_string), models: vec![], weight: 1, healthy: true }
}
fn req(id: &str) -> AdmissionRequest {
    AdmissionRequest { api_request_id: id.into(), provider_id: "p".into(), model_id: "m".into(), deadline_ms: None, excluded_accounts: vec![] }
}
fn setup() -> (FakeClock, Arc<AdmissionController>) {
    let clock = FakeClock::new(1_000);
    let c = Arc::new(AdmissionController::new(Arc::new(clock.clone())));
    (clock, c)
}
fn permit(o: Outcome) -> Permit {
    match o {
        Outcome::Admitted(p) => p,
        other => panic!("expected admission, got {other:?}"),
    }
}
const PER_MIN: RateLimit = RateLimit { max_requests: 10, window_ms: 60_000 };

#[test]
fn ten_per_minute_is_a_rolling_window_not_ten_per_burst() {
    let (clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.set_limits(ScopeKey::Provider("p".into()), ScopeLimits { rate: Some(PER_MIN), max_concurrent: None });
    // 10 requests, each finishing at once, spread over 20 seconds: the 11th must still wait
    for i in 0..10 {
        let p = permit(c.try_admit(&req(&format!("api_{i}"))));
        c.release(&p.admission_id).unwrap();
        clock.advance(2_000);
    }
    let started = 1_000;
    match c.try_admit(&req("api_x")) {
        Outcome::Wait { reason, retry_at_ms } => {
            assert_eq!(reason, WaitReason::RateLimited(ScopeKey::Provider("p".into())));
            assert_eq!(retry_at_ms, Some(started + 60_000), "frees exactly when the oldest admission leaves the window");
        }
        o => panic!("{o:?}"),
    }
    // the slot frees one at a time, as each old admission leaves the window
    clock.set(started + 59_999);
    assert!(matches!(c.try_admit(&req("api_x")), Outcome::Wait { .. }));
    clock.set(started + 60_000);
    let p = permit(c.try_admit(&req("api_x")));
    c.release(&p.admission_id).unwrap();
    assert!(matches!(c.try_admit(&req("api_y")), Outcome::Wait { retry_at_ms: Some(t), .. } if t == started + 2_000 + 60_000));
}
#[test]
fn next_entry_goes_in_immediately_when_a_concurrency_slot_is_released() {
    let (_clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.set_limits(ScopeKey::Global, ScopeLimits { rate: None, max_concurrent: Some(1) });
    let (tx, rx) = sync_channel(4);
    c.set_notifier(tx);
    let p1 = permit(c.try_admit(&req("api_1")));
    assert!(matches!(c.try_admit(&req("api_2")), Outcome::Wait { reason: WaitReason::ConcurrencyFull(ScopeKey::Global), retry_at_ms: None }));
    c.release(&p1.admission_id).unwrap();
    assert_eq!(rx.try_recv(), Ok(Wake::Released), "the scheduler is woken by the release itself (no polling delay)");
    permit(c.try_admit(&req("api_2")));
}
#[test]
fn concurrency_and_rate_are_different_limits() {
    let (_c, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.set_limits(ScopeKey::Global, ScopeLimits { rate: Some(RateLimit { max_requests: 2, window_ms: 60_000 }), max_concurrent: Some(5) });
    let p1 = permit(c.try_admit(&req("api_1")));
    c.release(&p1.admission_id).unwrap();
    permit(c.try_admit(&req("api_2")));
    // concurrency is nearly free (1 active of 5) but the rate window is full
    assert!(matches!(c.try_admit(&req("api_3")), Outcome::Wait { reason: WaitReason::RateLimited(_), .. }));
}
#[test]
fn only_one_of_many_racing_callers_gets_the_last_slot() {
    for round in 0..20 {
        let (_clock, c) = setup();
        c.add_account(acct("a1", "p", None));
        c.set_limits(ScopeKey::Provider("p".into()), ScopeLimits { rate: Some(RateLimit { max_requests: 1, window_ms: 60_000 }), max_concurrent: Some(1) });
        let n = 12;
        let bar = Arc::new(Barrier::new(n));
        let hs: Vec<_> = (0..n)
            .map(|i| {
                let (c, bar) = (c.clone(), bar.clone());
                thread::spawn(move || {
                    bar.wait();
                    matches!(c.try_admit(&req(&format!("api_{i}"))), Outcome::Admitted(_))
                })
            })
            .collect();
        let wins = hs.into_iter().map(|h| h.join().unwrap()).filter(|w| *w).count();
        assert_eq!(wins, 1, "round {round}");
        assert_eq!(c.active(&ScopeKey::Provider("p".into())), 1);
        assert_eq!(c.rate_used(&ScopeKey::Provider("p".into())), 1);
    }
}
#[test]
fn many_callers_never_exceed_a_limit_of_five_concurrent_and_ten_per_window() {
    let (_clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.set_limits(ScopeKey::Global, ScopeLimits { rate: Some(RateLimit { max_requests: 10, window_ms: 60_000 }), max_concurrent: Some(5) });
    let bar = Arc::new(Barrier::new(32));
    let hs: Vec<_> = (0..32)
        .map(|i| {
            let (c, bar) = (c.clone(), bar.clone());
            thread::spawn(move || {
                bar.wait();
                matches!(c.try_admit(&req(&format!("api_{i}"))), Outcome::Admitted(_))
            })
        })
        .collect();
    let wins = hs.into_iter().map(|h| h.join().unwrap()).filter(|w| *w).count();
    assert_eq!(wins, 5, "bounded by concurrency, and never more than the rate allows");
}
#[test]
fn a_failed_check_reserves_nothing() {
    let (_clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.set_limits(ScopeKey::Global, ScopeLimits { rate: Some(RateLimit { max_requests: 5, window_ms: 60_000 }), max_concurrent: Some(5) });
    c.set_limits(ScopeKey::Account("a1".into()), ScopeLimits { rate: None, max_concurrent: Some(0) });
    for i in 0..3 {
        assert!(matches!(c.try_admit(&req(&format!("api_{i}"))), Outcome::Wait { .. }));
    }
    assert_eq!(c.active(&ScopeKey::Global), 0, "no concurrency slot was kept while another scope refused");
    assert_eq!(c.rate_used(&ScopeKey::Global), 0, "no rate token was consumed by refused attempts");
}
#[test]
fn shared_quota_group_limits_all_its_accounts_but_not_other_groups() {
    let (_clock, c) = setup();
    c.add_account(acct("a1", "p", Some("g1")));
    c.add_account(acct("a2", "p", Some("g1")));
    c.add_account(acct("a3", "p", Some("g2")));
    c.set_limits(ScopeKey::QuotaGroup("g1".into()), ScopeLimits { rate: Some(RateLimit { max_requests: 2, window_ms: 60_000 }), max_concurrent: None });
    let mut by_group: Vec<String> = vec![];
    for i in 0..4 {
        let p = permit(c.try_admit(&req(&format!("api_{i}"))));
        by_group.push(p.quota_group.clone().unwrap());
    }
    assert_eq!(by_group.iter().filter(|g| *g == "g1").count(), 2, "g1 is capped for a1 and a2 together");
    assert_eq!(by_group.iter().filter(|g| *g == "g2").count(), 2, "the independent group takes the rest");
    // g1 exhausted: rotating between a1 and a2 does not help, only an independent scope can
    c.set_limits(ScopeKey::Account("a3".into()), ScopeLimits { rate: None, max_concurrent: Some(0) });
    assert!(matches!(c.try_admit(&req("api_x")), Outcome::Wait { .. }));
}
#[test]
fn eligibility_beats_score() {
    let (_clock, c) = setup();
    let mut best = acct("a_best", "p", None);
    best.weight = 100;
    best.models = vec!["other-model".into()];
    c.add_account(best);
    c.add_account(acct("a_ok", "p", None));
    assert_eq!(permit(c.try_admit(&req("api_1"))).account_id, "a_ok", "the heavier account cannot serve this model");
    let mut unhealthy = acct("a_sick", "p", None);
    unhealthy.weight = 1000;
    unhealthy.healthy = false;
    c.add_account(unhealthy);
    assert_eq!(permit(c.try_admit(&req("api_2"))).account_id, "a_ok");
    let mut r = req("api_3");
    r.excluded_accounts = vec!["a_ok".into()];
    assert_eq!(c.try_admit(&r), Outcome::Rejected(Reject::NoCompatibleAccount));
    let mut wrong = req("api_4");
    wrong.provider_id = "someone-else".into();
    assert_eq!(c.try_admit(&wrong), Outcome::Rejected(Reject::NoCompatibleAccount), "cross-provider failover is never automatic");
}
#[test]
fn ranking_is_deterministic_least_loaded_then_weight_then_id() {
    let (_clock, c) = setup();
    let mut heavy = acct("b", "p", None);
    heavy.weight = 5;
    c.add_account(heavy);
    c.add_account(acct("a", "p", None));
    c.add_account(acct("c", "p", None));
    let first = permit(c.try_admit(&req("api_1")));
    assert_eq!(first.account_id, "b", "idle accounts tie; the heavier weight wins");
    let second = permit(c.try_admit(&req("api_2")));
    assert_eq!(second.account_id, "a", "b is busy now; a and c tie on load and weight; the lower id wins");
    let third = permit(c.try_admit(&req("api_3")));
    assert_eq!(third.account_id, "c");
    // same state, same answer
    let (_c2, d) = setup();
    let mut h2 = acct("b", "p", None);
    h2.weight = 5;
    d.add_account(h2);
    d.add_account(acct("a", "p", None));
    d.add_account(acct("c", "p", None));
    assert_eq!(permit(d.try_admit(&req("api_1"))).account_id, "b");
}
#[test]
fn every_retry_is_a_new_attempt_with_new_admission() {
    let (_clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.set_limits(ScopeKey::Provider("p".into()), ScopeLimits { rate: Some(PER_MIN), max_concurrent: None });
    let p1 = permit(c.try_admit(&req("api_1")));
    c.begin_dispatch(&p1.admission_id, "a1", "m").unwrap();
    c.release(&p1.admission_id).unwrap();
    let p2 = permit(c.try_admit(&req("api_1")));
    assert_ne!(p1.api_attempt_id, p2.api_attempt_id);
    assert_ne!(p1.admission_id, p2.admission_id);
    assert_eq!((p1.attempt_number, p2.attempt_number), (1, 2));
    assert_eq!(c.rate_used(&ScopeKey::Provider("p".into())), 2, "the retry used a second rate token");
    let log = c.attempts_of("api_1");
    assert_eq!(log.len(), 2, "the first attempt's record was not overwritten");
    assert_eq!(log[0].status, AttemptStatus::Finished);
    assert_eq!(log[1].status, AttemptStatus::Admitted);
}
#[test]
fn a_permit_is_one_use_and_bound_to_its_account_and_model() {
    let (_clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.add_account(acct("a2", "p", None));
    let p = permit(c.try_admit(&req("api_1")));
    assert_eq!(c.begin_dispatch(&p.admission_id, "a2", "m"), Err(PermitError::Mismatch), "cannot substitute another account");
    assert_eq!(c.begin_dispatch(&p.admission_id, &p.account_id, "other-model"), Err(PermitError::Mismatch), "cannot substitute another model");
    c.begin_dispatch(&p.admission_id, &p.account_id, "m").unwrap();
    assert_eq!(c.begin_dispatch(&p.admission_id, &p.account_id, "m"), Err(PermitError::AlreadyUsed));
    assert_eq!(c.begin_dispatch("admission_unknown", "a1", "m"), Err(PermitError::Unknown));
}
#[test]
fn double_and_stale_release_free_nothing_extra() {
    let (_clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.set_limits(ScopeKey::Global, ScopeLimits { rate: None, max_concurrent: Some(2) });
    let p1 = permit(c.try_admit(&req("api_1")));
    let _p2 = permit(c.try_admit(&req("api_2")));
    c.release(&p1.admission_id).unwrap();
    assert_eq!(c.release(&p1.admission_id), Err(PermitError::Unknown), "a stale worker cannot release again");
    assert_eq!(c.active(&ScopeKey::Global), 1, "the other request's slot is still held");
    assert_eq!(c.release("admission_made_up"), Err(PermitError::Unknown));
}
#[test]
fn cancelled_and_expired_requests_are_never_admitted() {
    let (clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.cancel("api_c");
    assert_eq!(c.try_admit(&req("api_c")), Outcome::Rejected(Reject::Cancelled));
    let mut r = req("api_d");
    r.deadline_ms = Some(clock.now_ms() + 500);
    let p = permit(c.try_admit(&r));
    clock.advance(500);
    assert_eq!(c.begin_dispatch(&p.admission_id, "a1", "m"), Err(PermitError::DeadlineExpired), "a permit does not outlive its deadline");
    assert_eq!(c.try_admit(&r), Outcome::Rejected(Reject::DeadlineExpired));
    assert_eq!(c.active(&ScopeKey::Global), 1, "only the first permit holds a slot; the refused retry reserved nothing");
}
#[test]
fn next_wakeup_is_the_earliest_window_expiry() {
    let (clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.set_limits(ScopeKey::Provider("p".into()), ScopeLimits { rate: Some(RateLimit { max_requests: 2, window_ms: 10_000 }), max_concurrent: None });
    assert_eq!(c.next_wakeup(), None);
    permit(c.try_admit(&req("api_1")));
    clock.advance(3_000);
    permit(c.try_admit(&req("api_2")));
    assert_eq!(c.next_wakeup(), Some(1_000 + 10_000));
    clock.set(11_000);
    assert_eq!(c.next_wakeup(), None, "expired admissions no longer block");
}
#[test]
fn zero_limit_admits_nothing() {
    let (_clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    c.set_limits(ScopeKey::Global, ScopeLimits { rate: Some(RateLimit { max_requests: 0, window_ms: 1000 }), max_concurrent: None });
    assert!(matches!(c.try_admit(&req("api_1")), Outcome::Wait { retry_at_ms: None, .. }));
}
#[test]
fn restart_restores_rate_use_conservatively() {
    let (clock, c) = setup();
    c.add_account(acct("a1", "p", None));
    let lim = ScopeLimits { rate: Some(RateLimit { max_requests: 3, window_ms: 60_000 }), max_concurrent: None };
    c.set_limits(ScopeKey::Provider("p".into()), lim);
    for i in 0..3 {
        permit(c.try_admit(&req(&format!("api_{i}"))));
        clock.advance(1_000);
    }
    let saved = c.export_rates();
    // a restarted process with a known downtime of 10 s: ages grow by the downtime, the window is honoured
    let (clock2, d) = setup();
    d.add_account(acct("a1", "p", None));
    d.set_limits(ScopeKey::Provider("p".into()), lim);
    d.restore_rates(saved.clone(), Some(10_000));
    assert!(matches!(d.try_admit(&req("api_n")), Outcome::Wait { .. }), "three recent admissions still fill the window");
    clock2.advance(60_000);
    permit(d.try_admit(&req("api_n")));
    // unknown downtime (the clock cannot be trusted): everything counts as just happened, the quota is NOT reset
    let (clock3, e) = setup();
    e.add_account(acct("a1", "p", None));
    e.set_limits(ScopeKey::Provider("p".into()), lim);
    e.restore_rates(saved, None);
    match e.try_admit(&req("api_n")) {
        Outcome::Wait { retry_at_ms: Some(t), .. } => assert_eq!(t, clock3.now_ms() + 60_000),
        o => panic!("{o:?}"),
    }
}

#[test]
fn scope_labels_round_trip_and_garbage_is_not_a_scope() {
    for k in [ScopeKey::Global, ScopeKey::Provider("openrouter".into()), ScopeKey::QuotaGroup("team".into()), ScopeKey::Account("a:1".into())] {
        assert_eq!(ScopeKey::parse(&k.label()), Some(k.clone()), "{k:?}");
    }
    for bad in ["", "provider", "provider:", "nonsense:x", "Global", ":x"] {
        assert_eq!(ScopeKey::parse(bad), None, "{bad:?}");
    }
}
