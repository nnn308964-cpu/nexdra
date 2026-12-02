use nexdra_memory::engine::{Engine, EngineConfig};
use nexdra_memory::jobs::Scheduler;
use nexdra_memory::util::tmp_dir;
use std::sync::Arc;

fn eng(dir: &std::path::Path) -> Arc<Engine> {
    Arc::new(Engine::open(dir, EngineConfig::default()).unwrap())
}

#[test]
fn priority_retry_backoff_cancel_and_failure() {
    let (s, _) = Scheduler::open(eng(&tmp_dir("j1"))).unwrap();
    let low = s.submit("compact", "low", 1, 1).unwrap();
    let high = s.submit("embed", "high", 9, 1).unwrap();
    let cancelled = s.submit("x", "c", 5, 1).unwrap();
    assert!(s.cancel(&cancelled).unwrap());
    let order = std::sync::Mutex::new(vec![]);
    for _ in 0..2 {
        s.run_next(&|j| {
            order.lock().unwrap().push(j.payload.clone());
            Ok(())
        })
        .unwrap();
    }
    assert_eq!(*order.lock().unwrap(), vec!["high", "low"]);
    assert!(s.run_next(&|_| Ok(())).unwrap().is_none());
    assert_eq!(s.get(&high).unwrap().unwrap().state, "succeeded");
    assert_eq!(s.get(&low).unwrap().unwrap().state, "succeeded");
    // retry with backoff, then permanent failure
    let r = s.submit("flaky", "f", 1, 2).unwrap();
    let (_, st) = s.run_next(&|_| Err("boom".into())).unwrap().unwrap();
    assert_eq!(st, "queued");
    assert!(s.run_next(&|_| Ok(())).unwrap().is_none(), "backoff delays the retry");
    std::thread::sleep(std::time::Duration::from_millis(260));
    let (_, st) = s.run_next(&|_| Err("boom again".into())).unwrap().unwrap();
    assert_eq!(st, "failed");
    assert_eq!(s.get(&r).unwrap().unwrap().last_error, "boom again");
    // a panicking handler is a failure, not a crash
    let p = s.submit("panic", "p", 1, 1).unwrap();
    s.run_next(&|_| panic!("handler bug")).unwrap();
    assert_eq!(s.get(&p).unwrap().unwrap().state, "failed");
}

#[test]
fn interrupted_job_is_resumed_after_restart() {
    use nexdra_kernel::json::Value;
    use nexdra_memory::engine::NewRecord;
    let dir = tmp_dir("j2");
    {
        // What the journal holds when a process dies in the middle of a job: state "running", one attempt spent.
        let e = eng(&dir);
        let body = Value::obj()
            .with("kind", Value::str("embed"))
            .with("state", Value::str("running"))
            .with("priority", Value::Num(1.0))
            .with("attempts", Value::Num(1.0))
            .with("max_attempts", Value::Num(3.0))
            .with("not_before", Value::Num(0.0))
            .with("payload", Value::str("big"))
            .with("last_error", Value::str(""));
        e.put(NewRecord::new("jobs", "job", "scheduler", body).id("job:crashed")).unwrap();
    }
    let (s, resumed) = Scheduler::open(eng(&dir)).unwrap();
    assert_eq!(resumed, 1);
    assert_eq!(s.get("job:crashed").unwrap().unwrap().state, "queued");
    let (id, st) = s
        .run_next(&|j| {
            assert_eq!(j.attempts, 2);
            Ok(())
        })
        .unwrap()
        .unwrap();
    assert_eq!((id.as_str(), st.as_str()), ("job:crashed", "succeeded"));
}
