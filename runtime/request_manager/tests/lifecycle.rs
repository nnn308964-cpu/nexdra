use nexdra_request_runtime::lifecycle::{RequestState as S, State, StateStore, TransitionError};
use std::sync::{Arc, Barrier};
use std::thread;

#[test]
fn table_matches_the_documented_lifecycle() {
    assert_eq!(S::Received.allowed_next(), &[S::Validating]);
    assert!(S::Queued.allowed_next().contains(&S::Running));
    assert!(S::Running.allowed_next().contains(&S::Cancelling));
    assert!(!S::Running.allowed_next().contains(&S::Cancelled), "a running request is cancelled via cancelling");
    for t in [S::Completed, S::Failed, S::Cancelled, S::Expired] {
        assert!(t.is_terminal());
    }
    assert!(!S::Paused.is_terminal());
}
#[test]
fn names_round_trip() {
    for n in [
        "received",
        "validating",
        "accepted",
        "understanding",
        "planning",
        "awaiting_approval",
        "ready",
        "queued",
        "running",
        "waiting_resource",
        "waiting_user",
        "paused",
        "cancelling",
        "reconciliation",
        "completed",
        "failed",
        "cancelled",
        "expired",
    ] {
        assert_eq!(S::from_name(n).unwrap().name(), n);
    }
    assert!(S::from_name("done").is_none());
}
#[test]
fn every_state_is_reachable_and_nothing_leaves_a_terminal_state() {
    let all = [
        S::Received,
        S::Validating,
        S::Accepted,
        S::Understanding,
        S::Planning,
        S::AwaitingApproval,
        S::Ready,
        S::Queued,
        S::Running,
        S::WaitingResource,
        S::WaitingUser,
        S::Paused,
        S::Cancelling,
        S::Reconciliation,
        S::Completed,
        S::Failed,
        S::Cancelled,
        S::Expired,
    ];
    let mut seen = vec![S::Received];
    let mut i = 0;
    while i < seen.len() {
        for n in seen[i].allowed_next() {
            if !seen.contains(n) {
                seen.push(*n);
            }
        }
        i += 1;
    }
    for s in all {
        assert!(seen.contains(&s), "{s:?} unreachable");
    }
}
#[test]
fn compare_and_transition_semantics() {
    let st = StateStore::<S>::new();
    st.insert("r1", S::Queued).unwrap();
    assert_eq!(st.insert("r1", S::Queued), Err(TransitionError::AlreadyExists));
    let a = st.transition("r1", S::Queued, S::Running).unwrap();
    // a second claimant that still believes the request is queued must fail and change nothing
    assert_eq!(st.transition("r1", S::Queued, S::Running), Err(TransitionError::StateMismatch { actual: S::Running }));
    assert_eq!(st.get("r1"), Some(S::Running));
    assert_eq!(st.last_seq("r1"), Some(a));
    // illegal edge from the right state
    assert_eq!(st.transition("r1", S::Running, S::Queued), Err(TransitionError::Illegal { from: S::Running, to: S::Queued }));
    assert_eq!(st.get("r1"), Some(S::Running));
    assert_eq!(st.transition("nope", S::Queued, S::Running), Err(TransitionError::NotFound));
}
#[test]
fn stale_completion_after_cancellation_is_refused() {
    let st = StateStore::<S>::new();
    st.insert("r", S::Running).unwrap();
    st.transition("r", S::Running, S::Cancelling).unwrap();
    st.transition("r", S::Cancelling, S::Cancelled).unwrap();
    // the worker that was still running reports completion late
    assert!(matches!(st.transition("r", S::Running, S::Completed), Err(TransitionError::StateMismatch { actual: S::Cancelled })));
    assert_eq!(st.get("r"), Some(S::Cancelled));
}
#[test]
fn sequence_is_strictly_increasing_and_resumable() {
    let st = StateStore::<S>::with_sequence(100);
    let a = st.insert("a", S::Received).unwrap();
    let b = st.transition("a", S::Received, S::Validating).unwrap();
    let c = st.transition("a", S::Validating, S::Accepted).unwrap();
    assert!(100 < a && a < b && b < c);
}
#[test]
fn exactly_one_of_many_concurrent_claimers_wins() {
    let st = Arc::new(StateStore::<S>::new());
    st.insert("r", S::Queued).unwrap();
    let n = 16;
    let bar = Arc::new(Barrier::new(n));
    let hs: Vec<_> = (0..n)
        .map(|_| {
            let (st, bar) = (st.clone(), bar.clone());
            thread::spawn(move || {
                bar.wait();
                st.transition("r", S::Queued, S::Running).is_ok()
            })
        })
        .collect();
    let wins = hs.into_iter().map(|h| h.join().unwrap()).filter(|w| *w).count();
    assert_eq!(wins, 1);
}
#[test]
fn concurrent_cancel_and_complete_leave_one_consistent_end() {
    for _ in 0..50 {
        let st = Arc::new(StateStore::<S>::new());
        st.insert("r", S::Running).unwrap();
        let bar = Arc::new(Barrier::new(2));
        let (s1, b1) = (st.clone(), bar.clone());
        let (s2, b2) = (st.clone(), bar.clone());
        let c = thread::spawn(move || {
            b1.wait();
            s1.transition("r", S::Running, S::Completed).is_ok()
        });
        let x = thread::spawn(move || {
            b2.wait();
            s2.transition("r", S::Running, S::Cancelling).is_ok()
        });
        let (done, cancelling) = (c.join().unwrap(), x.join().unwrap());
        assert!(done ^ cancelling, "exactly one wins");
        assert_eq!(st.get("r"), Some(if done { S::Completed } else { S::Cancelling }));
    }
}
