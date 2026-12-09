use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_state::context::{assemble, extractive_summary, ContextError, ContextItem, Kind};
use nexdra_state::event_log::{EventLog, LogError};
use nexdra_state::labels::{Sensitivity, Trust};
use nexdra_state::recovery::StateDir;
use nexdra_state::snapshot::SnapshotStore;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-state-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    d
}

fn ev(n: usize) -> Event {
    Event::new("test.event", "t", Value::obj().with("n", Value::Num(n as f64)))
}

// ------------------------------------------------------------------ event log

#[test]
fn log_appends_and_replays_in_order_across_reopen() {
    let d = dir("log1");
    let (log, rep) = EventLog::open(&d, 1 << 20).unwrap();
    assert_eq!(rep.events, 0);
    for i in 0..50 {
        assert_eq!(log.append(&ev(i)).unwrap(), i as u64 + 1);
    }
    drop(log);
    let (log, rep) = EventLog::open(&d, 1 << 20).unwrap();
    assert_eq!((rep.events, rep.truncated_bytes), (50, 0));
    assert_eq!(log.last_seq(), 50);
    let all = log.replay(1).unwrap();
    assert_eq!(all.len(), 50);
    assert_eq!(all[10].1.payload.get("n").and_then(|v| v.as_i64()), Some(10));
    assert_eq!(log.replay(48).unwrap().len(), 3);
    assert_eq!(log.append(&ev(99)).unwrap(), 51, "sequence continues after reopen");
}

#[test]
fn log_rotates_segments_and_still_replays_everything() {
    let d = dir("rotate");
    let (log, _) = EventLog::open(&d, 2048).unwrap();
    for i in 0..100 {
        log.append(&ev(i)).unwrap();
    }
    let segs = fs::read_dir(&d).unwrap().count();
    assert!(segs > 3, "expected several segments, got {}", segs);
    drop(log);
    let (log, rep) = EventLog::open(&d, 2048).unwrap();
    assert_eq!((rep.events, rep.segments), (100, segs));
    assert_eq!(log.replay(1).unwrap().len(), 100);
}

#[test]
fn torn_final_write_is_truncated_and_reported() {
    let d = dir("torn");
    let (log, _) = EventLog::open(&d, 1 << 20).unwrap();
    for i in 0..5 {
        log.append(&ev(i)).unwrap();
    }
    drop(log);
    let seg = d.join("events-000001.log");
    fs::OpenOptions::new().append(true).open(&seg).unwrap().write_all(b"deadbeef 6 {\"half\":").unwrap();
    let (log, rep) = EventLog::open(&d, 1 << 20).unwrap();
    assert_eq!(rep.events, 5);
    assert!(rep.truncated_bytes > 0);
    assert_eq!(log.append(&ev(6)).unwrap(), 6, "log is usable after repair");
    assert_eq!(log.replay(1).unwrap().len(), 6);
}

#[test]
fn corruption_in_the_middle_is_an_error_not_skipped() {
    let d = dir("corrupt");
    let (log, _) = EventLog::open(&d, 1 << 20).unwrap();
    for i in 0..5 {
        log.append(&ev(i)).unwrap();
    }
    drop(log);
    let seg = d.join("events-000001.log");
    let mut data = fs::read(&seg).unwrap();
    let pos = data.iter().position(|b| *b == b'\n').unwrap() + 20; // inside line 2
    data[pos] ^= 0x01;
    fs::write(&seg, data).unwrap();
    match EventLog::open(&d, 1 << 20) {
        Err(LogError::Corrupt { line, .. }) => assert_eq!(line, 2),
        other => panic!("expected corruption error, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn a_missing_event_in_a_segment_is_detected_by_sequence_check() {
    let d = dir("gap");
    let (log, _) = EventLog::open(&d, 1 << 20).unwrap();
    for i in 0..4 {
        log.append(&ev(i)).unwrap();
    }
    drop(log);
    let seg = d.join("events-000001.log");
    let text = fs::read_to_string(&seg).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    lines.remove(1);
    fs::write(&seg, lines.join("\n") + "\n").unwrap();
    assert!(matches!(EventLog::open(&d, 1 << 20), Err(LogError::Corrupt { .. })));
}

#[test]
fn log_attached_to_the_bus_persists_published_events() {
    let d = dir("bus");
    let (log, _) = EventLog::open(&d, 1 << 20).unwrap();
    let log = Arc::new(log);
    let bus = EventBus::new();
    log.attach(&bus);
    bus.publish(ev(1)).unwrap();
    bus.publish(ev(2)).unwrap();
    assert_eq!(log.replay(1).unwrap().len(), 2);
    assert_eq!(log.replay(1).unwrap()[1].1.event_type, "test.event");
}

#[test]
fn a_real_process_killed_while_writing_leaves_a_recoverable_log() {
    if let Ok(d) = std::env::var("NEXDRA_CRASH_DIR") {
        let (log, _) = EventLog::open(&PathBuf::from(d), 64 * 1024).unwrap();
        let mut i = 0;
        loop {
            log.append(&ev(i)).unwrap();
            i += 1;
        }
    }
    let d = dir("crash");
    let exe = std::env::current_exe().unwrap();
    let mut total = 0;
    for round in 0..3 {
        let mut child = std::process::Command::new(&exe)
            .args(["a_real_process_killed_while_writing_leaves_a_recoverable_log", "--exact", "--nocapture"])
            .env("NEXDRA_CRASH_DIR", &d)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300 + 100 * round));
        child.kill().unwrap(); // SIGKILL: no chance to flush or clean up
        child.wait().unwrap();
        let (log, rep) = EventLog::open(&d, 64 * 1024).expect("log must reopen after a kill");
        let events = log.replay(1).unwrap();
        assert!(events.len() as u64 >= total, "events must never disappear");
        assert!(!events.is_empty());
        for (i, (seq, e)) in events.iter().enumerate() {
            assert_eq!(*seq, i as u64 + 1, "contiguous sequence");
            assert_eq!(e.event_type, "test.event");
        }
        total = events.len() as u64;
        let _ = rep;
    }
}

// ------------------------------------------------------------------ snapshots

#[test]
fn snapshot_roundtrip_keeps_last_n_and_falls_back_when_newest_is_corrupt() {
    let d = dir("snap");
    let s = SnapshotStore::open(&d, 3).unwrap();
    for seq in [10u64, 20, 30, 40, 50] {
        s.save("state", seq, &Value::obj().with("at", Value::Num(seq as f64))).unwrap();
    }
    assert_eq!(fs::read_dir(&d).unwrap().count(), 3);
    let l = s.load_latest("state").unwrap().unwrap();
    assert_eq!((l.log_seq, l.data.get("at").and_then(|v| v.as_i64())), (50, Some(50)));
    // damage the newest file: content changes but JSON stays valid, so only the checksum can catch it
    let newest = d.join("state.0000000050.snap");
    let text = fs::read_to_string(&newest).unwrap().replace("\"at\":50", "\"at\":51");
    fs::write(&newest, text).unwrap();
    let l = s.load_latest("state").unwrap().unwrap();
    assert_eq!(l.log_seq, 40);
    assert_eq!(l.skipped_corrupt.len(), 1);
    assert!(s.load_latest("other").unwrap().is_none());
    assert!(s.save("../x", 1, &Value::Null).is_err());
}

#[test]
fn a_snapshot_never_stores_a_pasted_credential_and_the_cleaned_file_still_verifies() {
    let d = dir("snap-redact");
    let s = SnapshotStore::open(&d, 3).unwrap();
    let key = format!("sk-ant-{}", "q1W2e3R4".repeat(5));
    let data = Value::obj().with("prompt", Value::str(&format!("deploy with {} please", key))).with("api_key", Value::str("abc")).with("steps", Value::Num(2.0));
    let path = s.save("session-x", 7, &data).unwrap();
    let raw = fs::read_to_string(path).unwrap();
    assert!(!raw.contains(&key) && !raw.contains("\"abc\""), "the credential must not reach the disk: {}", raw);
    let l = s.load_latest("session-x").unwrap().unwrap();
    assert_eq!(l.data.get("prompt").and_then(|v| v.as_str()), Some("deploy with [REDACTED] please"));
    assert_eq!(l.data.get("steps").and_then(|v| v.as_i64()), Some(2));
    assert!(l.skipped_corrupt.is_empty(), "checksum is computed over the cleaned data");
}

#[test]
fn scrub_cleans_old_files_only_when_applied_and_keeps_snapshots_valid() {
    use nexdra_kernel::checksum::crc32;
    use nexdra_kernel::json;
    use nexdra_state::scrub::scrub_state_dir;
    let state = dir("scrub");
    let key = format!("ghp_{}", "Zx9Y".repeat(10));
    // An old snapshot written before redaction existed: built by hand so the credential is on disk.
    let snaps = state.join("snapshots");
    fs::create_dir_all(&snaps).unwrap();
    let data = Value::obj().with("prompt", Value::str(&format!("token {}", key)));
    let env = Value::obj()
        .with("version", Value::Num(1.0))
        .with("name", Value::str("session-old"))
        .with("log_seq", Value::Num(1.0))
        .with("created", Value::Num(1.0))
        .with("crc32", Value::str(&format!("{:08x}", crc32(json::to_string(&data).as_bytes()))))
        .with("data", data);
    fs::write(snaps.join("session-old.0000000001.snap"), json::to_string(&env)).unwrap();
    fs::create_dir_all(state.join("checkpoints")).unwrap();
    fs::write(state.join("checkpoints").join("c.json"), format!("{{\"goal\":\"use {}\"}}", key)).unwrap();
    fs::write(state.join("checkpoints").join("broken.json"), "{nope").unwrap();

    let dry = scrub_state_dir(&state, false);
    assert_eq!(dry.files_scanned, 3);
    assert_eq!(dry.changed.len(), 2);
    assert_eq!(dry.unreadable.len(), 1);
    assert!(fs::read_to_string(snaps.join("session-old.0000000001.snap")).unwrap().contains(&key), "a dry run writes nothing");

    let done = scrub_state_dir(&state, true);
    assert!(done.applied && done.changed.len() == 2);
    assert!(!fs::read_to_string(snaps.join("session-old.0000000001.snap")).unwrap().contains(&key));
    assert!(!fs::read_to_string(state.join("checkpoints").join("c.json")).unwrap().contains(&key));
    assert_eq!(fs::read_to_string(state.join("checkpoints").join("broken.json")).unwrap(), "{nope", "an unreadable file is left alone");
    let s = SnapshotStore::open(&snaps, 3).unwrap();
    let l = s.load_latest("session-old").unwrap().unwrap();
    assert!(l.skipped_corrupt.is_empty(), "the checksum was recomputed");
    assert_eq!(l.data.get("prompt").and_then(|v| v.as_str()), Some("token [REDACTED]"));
    assert!(scrub_state_dir(&state, true).changed.is_empty(), "a second run finds nothing");
}

// ------------------------------------------------------------------ context

fn it(id: &str, kind: Kind, text: &str, ts: u64) -> ContextItem {
    ContextItem::new(id, kind, id, text, ts)
}

#[test]
fn context_keeps_everything_when_it_fits_in_chronological_order() {
    let items = vec![it("b", Kind::History, "second", 20), it("a", Kind::Instruction, "rules", 1), it("c", Kind::ToolResult, "result", 30)];
    let a = assemble(&items, 1000, &extractive_summary).unwrap();
    assert_eq!(a.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c"]);
    assert!(a.dropped.is_empty() && a.summarized.is_empty());
}

#[test]
fn context_never_drops_critical_items_and_fails_loudly_when_they_do_not_fit() {
    let big = "x".repeat(400); // 100 tokens
    let items = vec![it("rules", Kind::Instruction, &big, 1), it("task", Kind::Task, &big, 2), it("noise", Kind::Memory, &big, 3)];
    let a = assemble(&items, 250, &extractive_summary).unwrap();
    assert!(a.items.iter().any(|i| i.id == "rules") && a.items.iter().any(|i| i.id == "task"));
    assert_eq!(a.dropped.len(), 1);
    assert_eq!(a.dropped[0].0, "noise");
    assert!(matches!(assemble(&items, 150, &extractive_summary), Err(ContextError::CriticalExceedsBudget { needed: 200, budget: 150 })));
    let pinned = vec![it("m", Kind::Memory, &big, 1).critical(true)];
    assert!(assemble(&pinned, 10, &extractive_summary).is_err(), "explicitly critical items are protected too");
}

#[test]
fn context_prefers_relevant_and_recent_and_reports_drops() {
    let t = "y".repeat(400);
    let items = vec![it("low", Kind::Memory, &t, 5).relevance(0.0), it("high", Kind::Memory, &t, 5).relevance(1.0), it("result", Kind::ToolResult, &t, 6)];
    let a = assemble(&items, 220, &extractive_summary).unwrap();
    let kept: Vec<&str> = a.items.iter().map(|i| i.id.as_str()).collect();
    assert!(kept.contains(&"high") && kept.contains(&"result") && !kept.contains(&"low"), "{:?}", kept);
    assert!(a.dropped[0].1.contains("over budget"));
    assert!(a.total_tokens <= 220);
}

#[test]
fn context_summarizes_overflowing_old_history() {
    let t = "history line that is long enough ".repeat(20);
    let mut items = vec![it("task", Kind::Task, "do the thing", 100)];
    for i in 0..10 {
        items.push(it(&format!("h{}", i), Kind::History, &t, i));
    }
    let a = assemble(&items, 400, &extractive_summary).unwrap();
    assert!(!a.summarized.is_empty());
    assert!(a.items.iter().any(|i| i.id == "summary"));
    assert!(a.total_tokens <= 400);
    assert!(a.items.iter().any(|i| i.id == "task"));
    assert!(a.dropped.iter().all(|(id, _)| !a.summarized.contains(id)), "summarized items are not also reported dropped");
    // nothing disappears unaccounted: every history item is kept, summarized or reported dropped
    for i in 0..10 {
        let id = format!("h{}", i);
        let accounted = a.items.iter().any(|x| x.id == id) || a.summarized.contains(&id) || a.dropped.iter().any(|(d, _)| *d == id);
        assert!(accounted, "{} vanished", id);
    }
}

#[test]
fn context_excludes_secrets_and_labels_untrusted_content() {
    let items = vec![
        it("sec", Kind::ToolResult, "password=hunter2", 1).sensitivity(Sensitivity::Secret),
        it("claim", Kind::Memory, "the tests pass", 2).trust(Trust::ModelClaim),
        it("user", Kind::History, "please continue", 3).trust(Trust::User),
    ];
    let a = assemble(&items, 1000, &extractive_summary).unwrap();
    assert!(a.dropped.iter().any(|(id, why)| id == "sec" && why.contains("secret")));
    let text = a.render();
    assert!(!text.contains("hunter2"));
    assert!(text.contains("[claim | model_claim]"));
    assert!(text.contains("[user]\nplease continue"));
}

// ------------------------------------------------------------------ recovery

#[test]
fn controlled_restart_recovers_snapshot_and_events() {
    let root = dir("restart");
    {
        let s = StateDir::open(&root, 1 << 20).unwrap();
        for i in 0..10 {
            s.log.append(&ev(i)).unwrap();
        }
        s.checkpoint("session", &Value::obj().with("step", Value::Num(10.0)).with("goal", Value::str("ship"))).unwrap();
        for i in 10..14 {
            s.log.append(&ev(i)).unwrap();
        }
        // simulated crash: no shutdown, everything dropped
    }
    let s = StateDir::open(&root, 1 << 20).unwrap();
    let r = s.recover("session").unwrap();
    let snap = r.snapshot.unwrap();
    assert_eq!((snap.log_seq, snap.data.get("goal").and_then(|g| g.as_str())), (10, Some("ship")));
    assert_eq!(r.events_since.iter().map(|(s, _)| *s).collect::<Vec<_>>(), vec![11, 12, 13, 14]);
}

#[test]
fn recovery_without_a_snapshot_replays_everything() {
    let root = dir("nosnap");
    let s = StateDir::open(&root, 1 << 20).unwrap();
    s.log.append(&ev(1)).unwrap();
    s.log.append(&ev(2)).unwrap();
    let r = s.recover("session").unwrap();
    assert!(r.snapshot.is_none());
    assert_eq!(r.events_since.len(), 2);
}

#[test]
fn token_estimate_leans_high_for_punctuation_and_wide_text() {
    use nexdra_state::context::estimate_tokens;
    let prose = "the quick brown fox jumps over the lazy dog ".repeat(10);
    let json = r#"{"a":[1,2,3],"b":{"c":"d"}}"#.repeat(16);
    let cjk = "你好世界".repeat(100);
    assert_eq!(estimate_tokens(""), 0);
    assert!(estimate_tokens(&prose) <= prose.len() / 3, "prose stays near 1 per 4 characters");
    assert!(estimate_tokens(&json) > json.len() / 3, "punctuation-heavy text costs more than prose");
    assert!(estimate_tokens(&cjk) >= cjk.chars().count(), "one token per wide character at least");
}
