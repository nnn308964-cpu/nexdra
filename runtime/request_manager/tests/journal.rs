//! Durable acceptance and crash recovery, with faults injected at every step (crash-injection tests).
use nexdra_request_runtime::contracts::{Priority, UserRequest};
use nexdra_request_runtime::journal::*;
use nexdra_request_runtime::lifecycle::RequestState as S;
use std::io;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Disk {
    durable: Vec<u8>,
    pending: Vec<u8>,
    appends: usize,
    syncs: usize,
    fail_append_at: Option<usize>,
    fail_sync_at: Option<usize>,
    fail_replace: bool,
    replacements: usize,
}
#[derive(Clone, Copy)]
enum Crash {
    LosePending,
    KeepHalfOfPending,
    KeepAll,
}
impl Disk {
    fn crash(&mut self, how: Crash) {
        match how {
            Crash::LosePending => {}
            Crash::KeepHalfOfPending => {
                let n = self.pending.len() / 2;
                let half: Vec<u8> = self.pending[..n].to_vec();
                self.durable.extend(half);
            }
            Crash::KeepAll => {
                let p = std::mem::take(&mut self.pending);
                self.durable.extend(p);
            }
        }
        self.pending.clear();
        self.appends = 0;
        self.syncs = 0;
        self.fail_append_at = None;
        self.fail_sync_at = None;
    }
}
struct Faulty(Arc<Mutex<Disk>>);
impl Storage for Faulty {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        let d = self.0.lock().unwrap();
        Ok([d.durable.clone(), d.pending.clone()].concat())
    }
    fn append(&mut self, b: &[u8]) -> io::Result<()> {
        let mut d = self.0.lock().unwrap();
        d.appends += 1;
        if d.fail_append_at == Some(d.appends) {
            return Err(io::Error::other("injected append failure"));
        }
        d.pending.extend_from_slice(b);
        Ok(())
    }
    fn sync(&mut self) -> io::Result<()> {
        let mut d = self.0.lock().unwrap();
        d.syncs += 1;
        if d.fail_sync_at == Some(d.syncs) {
            return Err(io::Error::other("injected sync failure"));
        }
        let p = std::mem::take(&mut d.pending);
        d.durable.extend(p);
        Ok(())
    }
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        let mut d = self.0.lock().unwrap();
        let all = [d.durable.clone(), d.pending.clone()].concat();
        d.durable = all[..len as usize].to_vec();
        d.pending.clear();
        Ok(())
    }
    fn replace_all(&mut self, b: &[u8]) -> io::Result<()> {
        let mut d = self.0.lock().unwrap();
        d.replacements += 1;
        if d.fail_replace {
            return Err(io::Error::other("injected replace failure")); // the old content stays whole
        }
        d.durable = b.to_vec();
        d.pending.clear();
        Ok(())
    }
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
fn disk() -> Arc<Mutex<Disk>> {
    Arc::new(Mutex::new(Disk::default()))
}
fn open(d: &Arc<Mutex<Disk>>) -> (Journal<Faulty>, Recovery) {
    Journal::open(Faulty(d.clone())).unwrap()
}

#[test]
fn acknowledged_means_durable_and_survives_a_crash_that_loses_everything_unsynced() {
    let d = disk();
    let (j, _) = open(&d);
    assert!(matches!(j.accept(&req(1)).unwrap(), Accepted::New { .. }));
    d.lock().unwrap().crash(Crash::LosePending);
    let (j2, rec) = open(&d);
    assert_eq!(rec.requests.len(), 1);
    assert_eq!(j2.state("ureq_0001"), Some(S::Accepted));
    assert_eq!(j2.request("ureq_0001").unwrap(), req(1));
}

#[test]
fn a_failed_sync_gives_no_acknowledgement_makes_nothing_visible_and_stops_further_writes() {
    let d = disk();
    let (j, _) = open(&d);
    d.lock().unwrap().fail_sync_at = Some(1);
    assert!(matches!(j.accept(&req(1)), Err(JournalError::Io(_))));
    assert_eq!(j.state("ureq_0001"), None, "not visible");
    assert_eq!(j.accept(&req(2)), Err(JournalError::Poisoned));
    d.lock().unwrap().crash(Crash::LosePending);
    let (j2, rec) = open(&d);
    assert!(rec.requests.is_empty() && j2.ids().is_empty(), "never acknowledged, so never recovered");
}

#[test]
fn a_failed_append_gives_no_acknowledgement() {
    let d = disk();
    let (j, _) = open(&d);
    d.lock().unwrap().fail_append_at = Some(1);
    assert!(matches!(j.accept(&req(1)), Err(JournalError::Io(_))));
    assert_eq!(j.state("ureq_0001"), None);
}

#[test]
fn crash_after_sync_before_acknowledgement_is_recovered_and_a_retry_is_not_run_twice() {
    let d = disk();
    let (j, _) = open(&d);
    j.accept(&req(1)).unwrap(); // synced; imagine the process died before replying
    d.lock().unwrap().crash(Crash::KeepAll);
    let (j2, _) = open(&d);
    assert_eq!(j2.accept(&req(1)).unwrap(), Accepted::Duplicate, "the client's retry finds the same request");
    assert_eq!(j2.ids(), vec!["ureq_0001"]);
    let before = d.lock().unwrap().durable.len();
    j2.accept(&req(1)).unwrap();
    assert_eq!(d.lock().unwrap().durable.len(), before, "a duplicate writes nothing");
}

#[test]
fn a_torn_final_write_is_cut_off_and_earlier_records_survive() {
    let d = disk();
    let (j, _) = open(&d);
    j.accept(&req(1)).unwrap();
    // the second record is being written when the machine dies: half of it reaches the disk
    d.lock().unwrap().fail_sync_at = Some(2);
    let _ = j.accept(&req(2));
    d.lock().unwrap().crash(Crash::KeepHalfOfPending);
    let (j2, rec) = open(&d);
    assert!(rec.torn_tail_bytes > 0);
    assert_eq!(j2.ids(), vec!["ureq_0001"]);
    // and the journal is usable afterwards, with the tail really gone
    assert!(matches!(j2.accept(&req(2)).unwrap(), Accepted::New { .. }));
    d.lock().unwrap().crash(Crash::LosePending);
    let (j3, rec3) = open(&d);
    assert_eq!(rec3.torn_tail_bytes, 0);
    assert_eq!(j3.ids(), vec!["ureq_0001", "ureq_0002"]);
}

#[test]
fn damage_in_the_middle_fails_closed() {
    let d = disk();
    let (j, _) = open(&d);
    j.accept(&req(1)).unwrap();
    j.accept(&req(2)).unwrap();
    {
        let mut g = d.lock().unwrap();
        let i = g.durable.iter().position(|b| *b == b'r').unwrap(); // inside the first record
        g.durable[i] = b'X';
    }
    match Journal::open(Faulty(d.clone())) {
        Err(JournalError::Corrupt { line, .. }) => assert_eq!(line, 1),
        other => panic!("expected Corrupt, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn recovery_resumes_unstarted_work_and_reconciles_running_work_without_rerunning_it() {
    let d = disk();
    let (j, _) = open(&d);
    for n in 1..=4 {
        j.accept(&req(n)).unwrap();
    }
    // 1 stays accepted; 2 is running; 3 is waiting for the user; 4 is done
    for s in [S::Understanding, S::Planning, S::Ready, S::Running] {
        let cur = j.state("ureq_0002").unwrap();
        let _ = cur;
        let from = match s {
            S::Understanding => S::Accepted,
            S::Planning => S::Understanding,
            S::Ready => S::Planning,
            _ => S::Ready,
        };
        j.transition("ureq_0002", from, s).unwrap();
    }
    j.transition("ureq_0003", S::Accepted, S::Understanding).unwrap();
    j.transition("ureq_0003", S::Understanding, S::WaitingUser).unwrap();
    for (a, b) in [(S::Accepted, S::Understanding), (S::Understanding, S::Planning), (S::Planning, S::Ready), (S::Ready, S::Running), (S::Running, S::Completed)] {
        j.transition("ureq_0004", a, b).unwrap();
    }
    d.lock().unwrap().crash(Crash::LosePending);
    let (j2, rec) = open(&d);
    let act = |id: &str| rec.requests.iter().find(|r| r.id == id).unwrap().action;
    assert_eq!(act("ureq_0001"), RecoveryAction::Resume);
    assert_eq!(act("ureq_0002"), RecoveryAction::Reconcile);
    assert_eq!(act("ureq_0003"), RecoveryAction::Waiting);
    assert_eq!(act("ureq_0004"), RecoveryAction::Final);
    assert_eq!(j2.state("ureq_0002"), Some(S::Reconciliation), "never goes back to running by itself");
    // recovering again gives the same answer (the first recovery's change was journaled)
    d.lock().unwrap().crash(Crash::LosePending);
    let (j3, rec3) = open(&d);
    assert_eq!(j3.state("ureq_0002"), Some(S::Reconciliation));
    assert_eq!(rec3.requests.iter().find(|r| r.id == "ureq_0002").unwrap().action, RecoveryAction::Waiting);
}

#[test]
fn illegal_or_stale_transitions_write_nothing() {
    let d = disk();
    let (j, _) = open(&d);
    j.accept(&req(1)).unwrap();
    let len = d.lock().unwrap().durable.len();
    assert!(j.transition("ureq_0001", S::Running, S::Completed).is_err(), "stale expected state");
    assert!(j.transition("ureq_0001", S::Accepted, S::Completed).is_err(), "not in the table");
    assert!(j.transition("ureq_9999", S::Accepted, S::Understanding).is_err());
    assert_eq!(d.lock().unwrap().durable.len(), len);
}

#[test]
fn invalid_requests_are_refused_before_anything_is_written() {
    let d = disk();
    let (j, _) = open(&d);
    let mut bad = req(1);
    bad.source = "carrier-pigeon".into();
    assert!(matches!(j.accept(&bad), Err(JournalError::Invalid(_))));
    assert_eq!(d.lock().unwrap().appends, 0);
}

/// Crash at every possible point of a scripted run, in every crash mode: what was acknowledged is always recovered,
/// nothing appears twice, and every recovered state is one the lifecycle table allows.
#[test]
fn crash_at_every_step_never_loses_an_acknowledged_request_or_duplicates_one() {
    for crash_step in 0..14usize {
        for how in [Crash::LosePending, Crash::KeepHalfOfPending, Crash::KeepAll] {
            let d = disk();
            let (j, _) = open(&d);
            let mut acked: Vec<String> = vec![];
            let mut step = 0usize;
            let mut live = true;
            let mut run = |f: &dyn Fn() -> Result<(), JournalError>, id: Option<String>| {
                if !live {
                    return;
                }
                if step == crash_step {
                    // the process dies in the middle of this step: its sync fails and unsynced bytes follow `how`
                    let next = d.lock().unwrap().syncs + 1;
                    d.lock().unwrap().fail_sync_at = Some(next);
                    let _ = f();
                    live = false;
                    return;
                }
                step += 1;
                if f().is_ok() {
                    if let Some(i) = id {
                        acked.push(i);
                    }
                }
            };
            run(&|| j.accept(&req(1)).map(|_| ()), Some("ureq_0001".into()));
            run(&|| j.accept(&req(2)).map(|_| ()), Some("ureq_0002".into()));
            run(&|| j.transition("ureq_0001", S::Accepted, S::Understanding), None);
            run(&|| j.transition("ureq_0001", S::Understanding, S::Planning), None);
            run(&|| j.transition("ureq_0001", S::Planning, S::Ready), None);
            run(&|| j.transition("ureq_0001", S::Ready, S::Running), None);
            run(&|| j.accept(&req(3)).map(|_| ()), Some("ureq_0003".into()));
            run(&|| j.transition("ureq_0002", S::Accepted, S::Cancelled), None);
            run(&|| j.transition("ureq_0001", S::Running, S::Completed), None);
            d.lock().unwrap().crash(how);
            let (j2, rec) = open(&d);
            let ids = j2.ids();
            let mut dedup = ids.clone();
            dedup.dedup();
            assert_eq!(ids, dedup, "no duplicates");
            for a in &acked {
                assert!(ids.contains(a), "acknowledged {a} lost (crash_step {crash_step})");
            }
            for r in &rec.requests {
                assert!(r.state != S::Running, "never left running after recovery");
            }
        }
    }
}

#[test]
fn file_storage_survives_reopen_and_cuts_a_torn_tail_on_a_real_file() {
    let dir = std::env::temp_dir().join(format!("nx-journal-{}", std::process::id()));
    let path = dir.join("sub").join("requests.journal");
    {
        let (j, _) = Journal::open(FileStorage::open(&path).unwrap()).unwrap();
        j.accept(&req(1)).unwrap();
        j.accept(&req(2)).unwrap();
        j.transition("ureq_0001", S::Accepted, S::Understanding).unwrap();
    }
    // a crash left half a record at the end
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"deadbeef {\"seq\":9,\"kind\":\"acc").unwrap();
    }
    let (j, rec) = Journal::open(FileStorage::open(&path).unwrap()).unwrap();
    assert!(rec.torn_tail_bytes > 0);
    assert_eq!(j.ids(), vec!["ureq_0001", "ureq_0002"]);
    assert_eq!(j.state("ureq_0001"), Some(S::Understanding));
    j.accept(&req(3)).unwrap();
    let (j2, rec2) = Journal::open(FileStorage::open(&path).unwrap()).unwrap();
    assert_eq!(rec2.torn_tail_bytes, 0);
    assert_eq!(j2.ids().len(), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

fn finish(j: &Journal<Faulty>, id: &str) {
    for (a, b) in [(S::Accepted, S::Understanding), (S::Understanding, S::Planning), (S::Planning, S::Ready)] {
        j.transition(id, a, b).unwrap();
    }
    j.transition(id, S::Ready, S::Running).unwrap();
    j.transition(id, S::Running, S::Completed).unwrap();
}

#[test]
fn compaction_drops_old_finished_requests_keeps_the_rest_with_their_states_and_survives_reopen() {
    let d = disk();
    let (j, _) = open(&d);
    for n in 1..=6 {
        j.accept(&req(n)).unwrap();
    }
    for n in 1..=4 {
        finish(&j, &format!("ureq_{n:04}"));
    }
    for (a, b) in [(S::Accepted, S::Understanding), (S::Understanding, S::Planning), (S::Planning, S::Ready)] {
        j.transition("ureq_0005", a, b).unwrap();
    }
    let before = d.lock().unwrap().durable.len();
    let c = j.compact(1).unwrap();
    assert_eq!((c.kept, c.dropped), (3, 3));
    assert!(c.bytes_after < before && c.bytes_before == before);
    assert_eq!(j.state("ureq_0001"), None);
    assert_eq!(j.state("ureq_0004"), Some(S::Completed), "the newest finished request is kept");
    // The journal keeps working, and a reopen rebuilds exactly the compacted state.
    j.transition("ureq_0005", S::Ready, S::Running).unwrap();
    j.accept(&req(7)).unwrap();
    d.lock().unwrap().crash(Crash::LosePending);
    let (j2, rec) = open(&d);
    assert_eq!(j2.ids(), vec!["ureq_0004", "ureq_0005", "ureq_0006", "ureq_0007"]);
    assert_eq!(j2.state("ureq_0004"), Some(S::Completed));
    assert_eq!(j2.state("ureq_0006"), Some(S::Accepted));
    assert_eq!(j2.state("ureq_0005"), Some(S::Reconciliation), "was running when it crashed: never re-run");
    assert_eq!(j2.request("ureq_0006").unwrap(), req(6));
    assert!(rec.requests.iter().any(|r| r.id == "ureq_0005" && r.action == RecoveryAction::Reconcile));
    // A dropped id is no longer a duplicate; a kept one still is.
    assert!(matches!(j2.accept(&req(1)).unwrap(), Accepted::New { .. }));
    assert_eq!(j2.accept(&req(4)).unwrap(), Accepted::Duplicate);
}

#[test]
fn a_failed_compaction_leaves_the_old_journal_whole_and_stops_writes_until_reopened() {
    let d = disk();
    let (j, _) = open(&d);
    for n in 1..=3 {
        j.accept(&req(n)).unwrap();
        finish(&j, &format!("ureq_{n:04}"));
    }
    let before = d.lock().unwrap().durable.clone();
    d.lock().unwrap().fail_replace = true;
    assert!(matches!(j.compact(0), Err(JournalError::Io(_))));
    assert_eq!(d.lock().unwrap().durable, before, "the old content is untouched");
    assert_eq!(j.accept(&req(9)), Err(JournalError::Poisoned));
    d.lock().unwrap().fail_replace = false;
    let (j2, _) = open(&d);
    assert_eq!(j2.ids().len(), 3);
    assert_eq!(j2.compact(0).unwrap().dropped, 3);
    assert_eq!(j2.ids().len(), 0);
}

#[test]
fn compacting_twice_changes_nothing_the_second_time() {
    let d = disk();
    let (j, _) = open(&d);
    j.accept(&req(1)).unwrap();
    finish(&j, "ureq_0001");
    j.accept(&req(2)).unwrap();
    j.compact(5).unwrap();
    let once = d.lock().unwrap().durable.clone();
    let c = j.compact(5).unwrap();
    assert_eq!(c.dropped, 0);
    assert_eq!(d.lock().unwrap().durable, once);
}
