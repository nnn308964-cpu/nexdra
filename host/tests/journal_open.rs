//! The serve journal: one writer at a time, and never a permanent lock-out (see `host/src/journal_open.rs`).
use nexdra_host::journal_open;
use nexdra_request_runtime::contracts::{Priority, UserRequest};
use nexdra_request_runtime::journal::{FileStorage, Journal};
use std::path::PathBuf;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nx-jopen-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn req(n: u32) -> UserRequest {
    UserRequest {
        user_request_id: format!("ureq_{n:04}"),
        conversation_id: "conv_1".into(),
        session_id: "sess_1".into(),
        sequence_number: n as i64,
        parent_request_id: None,
        source: "cli".into(),
        content_ref: format!("ref_{n}"),
        priority: Priority::parse("normal").unwrap(),
        status: "accepted".into(),
        created_at: "2026-11-25T00:00:00Z".into(),
        deadline: None,
        workspace_id: "ws_1".into(),
    }
}

/// Covers: the corruption seen on a phone. Two writers on one journal file number their own records, so the file ends up with
/// "sequence goes backwards"; the host used to refuse to start from then on. It must set the file aside, say so, and start again.
#[test]
fn a_journal_written_by_two_hosts_is_set_aside_and_the_host_starts_again() {
    let state = tmp("backwards");
    let path = state.join("requests.journal");
    // Two "hosts" open the same file and append in turn: each keeps its own counter.
    let (a, _) = Journal::open(FileStorage::open(&path).unwrap()).unwrap();
    let (b, _) = Journal::open(FileStorage::open(&path).unwrap()).unwrap();
    a.accept(&req(1)).unwrap();
    a.accept(&req(2)).unwrap();
    b.accept(&req(3)).unwrap(); // seq 1 again, after a's seq 2
    drop((a, b));
    let broke = Journal::open(FileStorage::open(&path).unwrap()).err().expect("the file must be refused as it was");
    assert!(format!("{:?}", broke).contains("sequence goes backwards"), "{:?}", broke);

    let o = journal_open::open(&state).expect("the host must start");
    assert!(o.notices.iter().any(|n| n.contains("damaged") && n.contains("corrupt-")), "{:?}", o.notices);
    let aside: Vec<_> = std::fs::read_dir(&state).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with("requests.journal.corrupt-")).collect();
    assert_eq!(aside.len(), 1, "the damaged file is kept for inspection");
    assert_eq!(o.recovery.records, 0, "the new journal starts empty");
    o.journal.accept(&req(9)).expect("and it accepts requests");
}

/// Covers: a second host on the same state folder must not write the first host's journal.
#[test]
fn a_second_host_on_the_same_state_folder_uses_its_own_journal_and_the_first_stays_readable() {
    let state = tmp("second");
    let first = journal_open::open(&state).unwrap();
    assert!(first.notices.is_empty(), "{:?}", first.notices);
    let second = journal_open::open(&state).unwrap();
    assert!(second.notices.iter().any(|n| n.contains("already serving")), "{:?}", second.notices);
    first.journal.accept(&req(1)).unwrap();
    first.journal.accept(&req(2)).unwrap();
    second.journal.accept(&req(3)).unwrap();
    let private = state.join(format!("requests-{}.journal", std::process::id()));
    assert!(private.exists(), "the second host writes its own file");
    drop(second);
    assert!(!private.exists(), "and removes it when it ends");
    drop(first);
    let again = journal_open::open(&state).unwrap();
    assert!(again.notices.is_empty(), "the shared journal was never corrupted: {:?}", again.notices);
    assert_eq!(again.recovery.records, 2, "only the first host's two requests are in it");
}
