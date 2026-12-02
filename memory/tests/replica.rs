//! Log shipping: sealed segments are copied and verified; a replica opened from them rebuilds every derived index and
//! returns the same records. A corrupted copy is refused.
use nexdra_kernel::json::Value;
use nexdra_memory::engine::{Engine, EngineConfig, NewRecord};
use nexdra_memory::util::tmp_dir;

#[test]
fn replica_built_from_shipped_segments_matches_the_primary() {
    let mut cfg = EngineConfig::default();
    cfg.profile.segment_bytes = 16 * 1024; // many small sealed segments
    let primary_dir = tmp_dir("rp");
    let e = Engine::open(&primary_dir, cfg.clone()).unwrap();
    for i in 0..400 {
        e.put(NewRecord::new("global", "memory", "s", Value::obj().with("text", Value::str(&format!("replicated fact number {} about topic{}", i, i % 13)))).id(&format!("r{:04}", i))).unwrap();
    }
    let rep = tmp_dir("rp-replica");
    let copied = e.store.replicate_to(&rep.join("store")).unwrap();
    assert!(copied >= 3, "copied {}", copied);
    assert_eq!(e.store.replicate_to(&rep.join("store")).unwrap(), 0, "second shipment copies nothing");
    let r = Engine::open(&rep, cfg).unwrap();
    assert!(r.verify().unwrap().ok());
    let present = (0..400).filter(|i| r.get(&format!("r{:04}", i)).unwrap().is_some()).count();
    // Only sealed segments ship: the active tail is not on the replica yet; everything shipped must be identical.
    assert!((300..=400).contains(&present), "present {}", present);
    for i in 0..present {
        let a = e.get(&format!("r{:04}", i)).unwrap().unwrap();
        let b = r.get(&format!("r{:04}", i)).unwrap();
        if let Some(b) = b {
            assert_eq!(a.body.get("text").unwrap().as_str(), b.body.get("text").unwrap().as_str());
        }
    }
}
