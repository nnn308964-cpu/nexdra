use nexdra_request_runtime::clock::FakeClock;
use nexdra_request_runtime::contracts::Priority::*;
use nexdra_request_runtime::scheduler::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn sched() -> (Scheduler, FakeClock) {
    let c = FakeClock::new(0);
    (Scheduler::new(Arc::new(c.clone())), c)
}

#[test]
fn never_more_than_four_run_and_never_more_than_sixty_four_are_held() {
    let (mut s, _) = sched();
    for i in 0..64 {
        s.submit(&format!("r{i}"), "c1", Normal).unwrap();
    }
    assert_eq!(s.submit("r64", "c1", Normal), Err(Rejected::Full));
    assert_eq!(s.dispatch().len(), 4);
    assert!(s.dispatch().is_empty(), "no free slot");
    assert_eq!(s.submit("r64", "c1", Normal), Err(Rejected::Full), "running requests count toward the 64");
    assert!(s.finished("r0"));
    assert_eq!(s.dispatch().len(), 1);
    assert_eq!(s.running(), 4);
    assert_eq!(s.submit("r0", "c1", Normal), Ok(s.queued()), "an id may be reused after it finished");
}

#[test]
fn higher_priority_first_then_arrival_order() {
    let (mut s, _) = sched();
    s.max_running = 1;
    s.submit("low", "c", Low).unwrap();
    s.submit("n1", "c", Normal).unwrap();
    s.submit("high", "c", High).unwrap();
    s.submit("n2", "c", Normal).unwrap();
    let mut order = vec![];
    for _ in 0..4 {
        let id = s.dispatch().remove(0);
        s.finished(&id);
        order.push(id);
    }
    assert_eq!(order, ["high", "n1", "n2", "low"]);
}

#[test]
fn aging_lets_a_waiting_low_priority_request_overtake_newer_normal_ones() {
    let (mut s, c) = sched();
    s.max_running = 1;
    s.aging_ms = 10_000;
    s.submit("old-low", "c", Low).unwrap();
    c.advance(25_000); // two levels of aging: Low becomes High-equivalent
    s.submit("new-normal", "c", Normal).unwrap();
    assert_eq!(s.dispatch(), ["old-low"]);
}

#[test]
fn fairness_one_conversation_cannot_take_every_slot() {
    let (mut s, _) = sched();
    for i in 0..6 {
        s.submit(&format!("a{i}"), "convA", Normal).unwrap();
    }
    s.submit("b0", "convB", Normal).unwrap();
    s.submit("c0", "convC", Normal).unwrap();
    let first = s.dispatch();
    assert_eq!(first.len(), 4);
    assert!(first.contains(&"b0".to_string()) && first.contains(&"c0".to_string()), "{first:?}");
}

#[test]
fn queued_requests_can_be_cancelled_and_duplicates_are_refused() {
    let (mut s, _) = sched();
    s.max_running = 1;
    s.submit("x", "c", Normal).unwrap();
    s.submit("y", "c", Normal).unwrap();
    assert_eq!(s.submit("y", "c", Normal), Err(Rejected::Duplicate));
    s.dispatch();
    assert!(!s.cancel_queued("x"), "running: cancelled through its token, not here");
    assert!(s.cancel_queued("y"));
    assert_eq!(s.queued(), 0);
}

#[test]
fn pool_runs_everything_with_at_most_four_threads_at_once_even_if_jobs_panic() {
    let (s, _) = sched();
    let pool = Pool::new(s);
    let (now, peak, done) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    for i in 0..30 {
        let (now, peak, done) = (now.clone(), peak.clone(), done.clone());
        pool.submit(&format!("j{i}"), &format!("conv{}", i % 3), Normal, move || {
            let n = now.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(5));
            now.fetch_sub(1, Ordering::SeqCst);
            done.fetch_add(1, Ordering::SeqCst);
            if i % 7 == 0 {
                panic!("job failure");
            }
        })
        .unwrap();
    }
    pool.wait_idle();
    assert_eq!(done.load(Ordering::SeqCst), 30);
    assert!(peak.load(Ordering::SeqCst) <= 4, "peak {}", peak.load(Ordering::SeqCst));
}
