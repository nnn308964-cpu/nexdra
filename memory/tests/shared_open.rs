//! One memory store per directory per process: opening it again (the next request, a sub-agent, a request whose predecessor is still
//! winding down after a cancel) shares the open engine instead of failing with "already open"; the store is released when the last user lets
//! go; many threads can open, read and write at once; a directory can be reopened after an error.
use nexdra_kernel::json::Value;
use nexdra_memory::engine::{Engine, EngineConfig, NewRecord};
use nexdra_memory::util::tmp_dir;
use std::sync::Arc;

fn rec(id: &str, text: &str) -> NewRecord {
    NewRecord::new("global", "memory", "s", Value::obj().with("text", Value::str(text))).id(id)
}

#[test]
fn a_second_open_of_the_same_directory_shares_the_engine() {
    let dir = tmp_dir("shared1");
    let a = Engine::open_shared(&dir, EngineConfig::default()).unwrap();
    let b = Engine::open_shared(&dir, EngineConfig::default()).unwrap();
    assert!(Arc::ptr_eq(&a, &b), "one engine, not two");
    a.put(rec("r1", "written through the first handle")).unwrap();
    assert!(b.get("r1").unwrap().is_some(), "and the second handle sees it");
}

#[test]
fn the_store_is_released_when_the_last_user_lets_go_and_can_be_reopened() {
    let dir = tmp_dir("shared2");
    {
        let a = Engine::open_shared(&dir, EngineConfig::default()).unwrap();
        a.put(rec("keep", "persistent across a close")).unwrap();
    }
    let again = Engine::open_shared(&dir, EngineConfig::default()).unwrap();
    assert!(again.get("keep").unwrap().is_some(), "memory stays persistent after the engine was closed and reopened");
}

#[test]
fn many_threads_open_read_and_write_the_same_store_at_once() {
    let dir = tmp_dir("shared3");
    let mut handles = vec![];
    for t in 0..8 {
        let d = dir.clone();
        handles.push(std::thread::spawn(move || {
            let e = Engine::open_shared(&d, EngineConfig::default()).expect("no 'already open' under concurrency");
            for i in 0..5 {
                e.put(rec(&format!("t{}-{}", t, i), "concurrent write")).unwrap();
                assert!(e.get(&format!("t{}-{}", t, i)).unwrap().is_some());
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let e = Engine::open_shared(&dir, EngineConfig::default()).unwrap();
    for t in 0..8 {
        for i in 0..5 {
            assert!(e.get(&format!("t{}-{}", t, i)).unwrap().is_some(), "t{}-{}", t, i);
        }
    }
}

#[test]
fn a_cancelled_request_that_is_still_winding_down_does_not_block_the_next_one() {
    let dir = tmp_dir("shared4");
    let old = Engine::open_shared(&dir, EngineConfig::default()).unwrap(); // the cancelled request still holds its handle
    let next = Engine::open_shared(&dir, EngineConfig::default()).expect("the new request starts immediately");
    drop(old);
    next.put(rec("after-cancel", "works at once")).unwrap();
    assert!(next.get("after-cancel").unwrap().is_some());
}
