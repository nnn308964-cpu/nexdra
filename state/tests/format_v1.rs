//! Golden files: durable formats written by the first release must stay readable. If this test fails
//! after a code change, the on-disk format changed: add a migration (see migrations/README.md) and a new
//! fixture version instead of editing these files. Regenerate (only for a deliberate new version) with
//! NEXDRA_REGEN_FIXTURES=1 cargo test -p nexdra-state --test format_v1.

use nexdra_kernel::event::Event;
use nexdra_kernel::json::Value;
use nexdra_state::event_log::EventLog;
use nexdra_state::snapshot::SnapshotStore;
use std::path::{Path, PathBuf};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1")
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let t = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

#[test]
fn regenerate_when_asked() {
    if std::env::var("NEXDRA_REGEN_FIXTURES").is_err() {
        return;
    }
    let dir = fixture();
    let _ = std::fs::remove_dir_all(&dir);
    let (log, _) = EventLog::open(&dir.join("event_log"), 1 << 20).unwrap();
    for i in 1..=3 {
        log.append(&Event::new("fixture.event", "fixture", Value::obj().with("n", Value::Num(i as f64)).with("text", Value::str("golden")))).unwrap();
    }
    log.sync().unwrap();
    let snaps = SnapshotStore::open(&dir.join("snapshots"), 5).unwrap();
    snaps.save("golden", 3, &Value::obj().with("answer", Value::Num(42.0)).with("name", Value::str("v1"))).unwrap();
}

#[test]
fn version_1_event_log_and_snapshot_still_load() {
    let base = std::env::temp_dir().join(format!("nexdra-golden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    copy_dir(&fixture(), &base); // opening may repair files; never touch the committed fixture
    let (log, report) = EventLog::open(&base.join("event_log"), 1 << 20).unwrap();
    assert_eq!(report.events, 3);
    assert_eq!(report.truncated_bytes, 0, "a clean fixture must need no repair");
    let events = log.replay(1).unwrap();
    assert_eq!(events.iter().map(|(s, _)| *s).collect::<Vec<_>>(), vec![1, 2, 3]);
    for (i, (_, e)) in events.iter().enumerate() {
        assert_eq!(e.event_type, "fixture.event");
        assert_eq!(e.schema_version, 1);
        assert_eq!(e.payload.get("n").and_then(|n| n.as_i64()), Some(i as i64 + 1));
    }
    let snaps = SnapshotStore::open(&base.join("snapshots"), 5).unwrap();
    let s = snaps.load_latest("golden").unwrap().expect("snapshot");
    assert_eq!(s.log_seq, 3);
    assert!(s.skipped_corrupt.is_empty());
    assert_eq!(s.data.get("answer").and_then(|a| a.as_i64()), Some(42));
    // And the log keeps accepting appends after a reopen (sequence continues).
    let next = log.append(&Event::new("fixture.more", "t", Value::obj())).unwrap();
    assert_eq!(next, 4);
}
