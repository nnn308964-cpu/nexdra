//! Rollback journal for file changes made by the Write tool.
//!
//! Before the Write tool changes a file, the previous content is copied into the session's journal; after it
//! succeeds, a record with the hash of what it wrote is appended. `rollback` walks the records newest first and
//! restores each file, but only if the file still holds exactly what the agent wrote: if a person (or another
//! process) changed it since, that file is reported as a conflict and left alone, because overwriting someone's
//! later work to undo the agent's earlier work would trade one loss for another.
//!
//! What is NOT covered: files changed by commands run through the Shell tool (the runtime cannot see what a
//! command touched), directories created by `create_dirs`, file permissions, and files over `MAX_BLOB_BYTES`
//! (recorded as unrecoverable). Only the files the agent changed are stored, so the journal is differential.

use nexdra_kernel::checksum::sha256_hex;
use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const MAX_BLOB_BYTES: u64 = 8 << 20;
const RECORDS: &str = "journal.jsonl";

struct Active {
    dir: PathBuf,
    seq: AtomicU64,
}

static ACTIVE: Mutex<Option<Arc<Active>>> = Mutex::new(None);

fn active() -> Option<Arc<Active>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Starts journaling into `dir` (created if needed). Later calls replace the target.
pub fn activate(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir.join("blobs")).map_err(|e| format!("journal: cannot create {}: {}", dir.display(), e))?;
    let existing = std::fs::read_to_string(dir.join(RECORDS)).map(|t| t.lines().count() as u64).unwrap_or(0);
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(Active { dir: dir.to_path_buf(), seq: AtomicU64::new(existing) }));
    Ok(())
}

pub fn deactivate() {
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub struct Pending {
    a: Arc<Active>,
    seq: u64,
    existed: bool,
    before_sha: Option<String>,
    blob: Option<String>,
    unrecoverable: bool,
}

/// Call before a file is changed. `None` when journaling is off.
pub fn begin(path: &Path) -> Option<Pending> {
    let a = active()?;
    let seq = a.seq.fetch_add(1, Ordering::SeqCst);
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file());
    let mut p = Pending { a: a.clone(), seq, existed: meta.is_some(), before_sha: None, blob: None, unrecoverable: false };
    if let Some(m) = meta {
        if m.len() > MAX_BLOB_BYTES {
            p.unrecoverable = true;
        } else if let Ok(data) = std::fs::read(path) {
            let name = format!("{}", seq);
            if std::fs::write(a.dir.join("blobs").join(&name), &data).is_ok() {
                p.before_sha = Some(sha256_hex(&data));
                p.blob = Some(name);
            } else {
                p.unrecoverable = true;
            }
        } else {
            p.unrecoverable = true;
        }
    }
    Some(p)
}

/// Call after the change succeeded; appends the record. A failed change simply drops the `Pending`.
pub fn commit(p: Pending, path: &Path, op: &str) {
    use std::io::Write;
    let after = std::fs::read(path).map(|d| sha256_hex(&d)).ok();
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let rec = Value::obj()
        .with("seq", Value::Num(p.seq as f64))
        .with("ts", Value::Num(ts as f64))
        .with("op", Value::str(op))
        .with("path", Value::str(&path.display().to_string()))
        .with("existed", Value::Bool(p.existed))
        .with("before_sha", p.before_sha.as_deref().map(Value::str).unwrap_or(Value::Null))
        .with("blob", p.blob.as_deref().map(Value::str).unwrap_or(Value::Null))
        .with("unrecoverable", Value::Bool(p.unrecoverable))
        .with("after_sha", after.as_deref().map(Value::str).unwrap_or(Value::Null));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p.a.dir.join(RECORDS)) {
        let _ = writeln!(f, "{}", json::to_string(&rec));
    }
}

type Manifest = std::collections::BTreeMap<PathBuf, (u64, u128)>;

const SCAN_MAX_FILES: usize = 5000;
const SCAN_MAX_DEPTH: usize = 8;
const SCAN_SKIP: [&str; 5] = [".git", "target", "node_modules", ".venv", "__pycache__"];

fn scan(root: &Path) -> (Manifest, bool) {
    let mut m = Manifest::new();
    let mut truncated = false;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.is_dir() {
                if depth < SCAN_MAX_DEPTH && !SCAN_SKIP.contains(&e.file_name().to_string_lossy().as_ref()) {
                    stack.push((p, depth + 1));
                }
            } else if ft.is_file() {
                if m.len() >= SCAN_MAX_FILES {
                    truncated = true;
                    return (m, truncated);
                }
                if let Ok(md) = e.metadata() {
                    let t = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
                    m.insert(p, (md.len(), t));
                }
            }
        }
    }
    (m, truncated)
}

/// A look at the working directory before a shell command runs.
pub struct ShellWatch {
    a: Arc<Active>,
    root: PathBuf,
    before: Manifest,
}

/// Call before a shell command. `None` when journaling is off.
pub fn watch_begin(root: &Path) -> Option<ShellWatch> {
    let a = active()?;
    Some(ShellWatch { a, root: root.to_path_buf(), before: scan(root).0 })
}

/// Call after the command: files it created, changed or deleted (found by size and modified time) are recorded as
/// "seen but not restorable". The runtime cannot know what a command intended, so it does not claim it can undo it;
/// it makes sure rollback reports these files instead of silently ignoring them.
pub fn watch_end(w: Option<ShellWatch>) {
    use std::io::Write;
    let Some(w) = w else { return };
    let (after, truncated) = scan(&w.root);
    let mut changes: Vec<(String, &str)> = Vec::new();
    for (p, v) in &after {
        match w.before.get(p) {
            None => changes.push((p.display().to_string(), "created")),
            Some(b) if b != v => changes.push((p.display().to_string(), "modified")),
            _ => {}
        }
    }
    for p in w.before.keys().filter(|p| !after.contains_key(*p)) {
        changes.push((p.display().to_string(), "deleted"));
    }
    if changes.is_empty() && !truncated {
        return;
    }
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(w.a.dir.join(RECORDS)) {
        for (path, change) in changes {
            let seq = w.a.seq.fetch_add(1, Ordering::SeqCst);
            let rec = Value::obj()
                .with("seq", Value::Num(seq as f64))
                .with("ts", Value::Num(ts as f64))
                .with("op", Value::str(&format!("shell-{}", change)))
                .with("path", Value::str(&path))
                .with("unrecoverable", Value::Bool(true));
            let _ = writeln!(f, "{}", json::to_string(&rec));
        }
        if truncated {
            let seq = w.a.seq.fetch_add(1, Ordering::SeqCst);
            let rec = Value::obj()
                .with("seq", Value::Num(seq as f64))
                .with("ts", Value::Num(ts as f64))
                .with("op", Value::str("shell-scan-truncated"))
                .with("path", Value::str(&format!("{} (more than {} files: changes beyond that are not seen)", w.root.display(), SCAN_MAX_FILES)))
                .with("unrecoverable", Value::Bool(true));
            let _ = writeln!(f, "{}", json::to_string(&rec));
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub restored: Vec<String>,
    pub removed: Vec<String>,
    pub already_restored: Vec<String>,
    /// Files changed after the agent wrote them (or whose original could not be kept): left untouched.
    pub conflicts: Vec<String>,
    pub unrecoverable: Vec<String>,
    pub entries: usize,
}

fn read_records(dir: &Path) -> Result<Vec<Value>, String> {
    let text = match std::fs::read_to_string(dir.join(RECORDS)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(format!("cannot read the journal: {}", e)),
    };
    text.lines().map(|l| json::parse(l).map_err(|e| format!("journal line is damaged: {}", e))).collect()
}

const VIEW_MAX_BYTES: usize = 256 * 1024;

/// What the change viewer shows for one journaled change. Everything comes from the journal and the file on disk:
/// the "before" is the stored copy (checked against its hash), the "after" is the file as it is NOW and only when it still
/// hashes to what the agent wrote. Otherwise the reason is given and nothing is guessed.
pub fn changes(dir: &Path) -> Result<Vec<Value>, String> {
    let mut recs = read_records(dir)?;
    recs.sort_by_key(|r| r.get("seq").and_then(|s| s.as_i64()).unwrap_or(0));
    let mut out = Vec::new();
    for r in &recs {
        let path = PathBuf::from(r.get("path").and_then(|p| p.as_str()).unwrap_or(""));
        let existed = r.get("existed").and_then(|b| b.as_bool()).unwrap_or(false);
        let after_sha = r.get("after_sha").and_then(|s| s.as_str());
        let before_sha = r.get("before_sha").and_then(|s| s.as_str());
        let cur = std::fs::read(&path).ok();
        let cur_sha = cur.as_ref().map(|d| sha256_hex(d));
        let state = match (&cur_sha, after_sha) {
            (None, _) => "removed_since",
            (Some(c), Some(a)) if c == a => "as_written",
            _ => "changed_since",
        };
        let text = |d: &[u8]| -> Result<String, &'static str> {
            if d.len() > VIEW_MAX_BYTES {
                return Err("larger than the viewer limit");
            }
            String::from_utf8(d.to_vec()).map_err(|_| "not text (binary or another encoding)")
        };
        let before: Result<String, String> = if !existed {
            Ok(String::new())
        } else if r.get("unrecoverable").and_then(|b| b.as_bool()) == Some(true) {
            Err("no copy of the previous content was kept".into())
        } else {
            match r.get("blob").and_then(|b| b.as_str()).map(|b| std::fs::read(dir.join("blobs").join(b))) {
                Some(Ok(d)) if Some(sha256_hex(&d).as_str()) == before_sha => text(&d).map_err(String::from),
                Some(Ok(_)) => Err("the stored copy does not match its hash".into()),
                _ => Err("the stored copy is missing".into()),
            }
        };
        let after: Result<String, String> = match (&cur, state) {
            (Some(d), "as_written") => text(d).map_err(String::from),
            (_, "removed_since") => Err("the file no longer exists".into()),
            _ => Err("the file was changed after the agent wrote it, so what the agent wrote is no longer on disk".into()),
        };
        let mut rec = Value::obj()
            .with("seq", Value::Num(r.get("seq").and_then(|s| s.as_i64()).unwrap_or(0) as f64))
            .with("path", Value::str(&path.display().to_string()))
            .with("op", Value::str(r.get("op").and_then(|o| o.as_str()).unwrap_or("")))
            .with("created", Value::Bool(!existed))
            .with("state", Value::str(state));
        match (&before, &after) {
            (Ok(b), Ok(a)) => match crate::diff::unified(b, a) {
                Some((d, add, del, trunc)) => {
                    rec = rec.with("diff", Value::str(&d)).with("added", Value::Num(add as f64)).with("removed", Value::Num(del as f64)).with("truncated", Value::Bool(trunc))
                }
                None => rec = rec.with("no_diff_reason", Value::str("too many lines to diff here")),
            },
            (Err(e), _) | (_, Err(e)) => rec = rec.with("no_diff_reason", Value::str(e)),
        }
        out.push(rec);
    }
    Ok(out)
}

/// Number of journaled changes in `dir`.
pub fn count(dir: &Path) -> usize {
    read_records(dir).map(|r| r.len()).unwrap_or(0)
}

/// Undoes the journaled changes, newest first. With `dry_run` nothing is touched and the report says what would
/// happen. Safe to run twice: an already restored file is reported as such.
pub fn rollback(dir: &Path, dry_run: bool) -> Result<Report, String> {
    rollback_paths(dir, dry_run, &[])
}

/// Like `rollback`, limited to the given files (all journaled files when `only` is empty). Because each record is
/// checked against what the file holds now, undoing one file of several never disturbs the others; but if a later
/// change to the same file is not part of the selection the earlier one is reported as a conflict (the chain for that
/// file would be broken), so a selection must include every change to a file or none of them.
pub fn rollback_paths(dir: &Path, dry_run: bool, only: &[PathBuf]) -> Result<Report, String> {
    let mut recs = read_records(dir)?;
    if !only.is_empty() {
        recs.retain(|r| r.get("path").and_then(|p| p.as_str()).is_some_and(|p| only.iter().any(|o| o == Path::new(p))));
    }
    recs.sort_by_key(|r| std::cmp::Reverse(r.get("seq").and_then(|s| s.as_i64()).unwrap_or(0)));
    let mut rep = Report { entries: recs.len(), ..Report::default() };
    // What each file holds as the rollback proceeds (so a dry run can predict the whole sequence).
    let mut state: std::collections::HashMap<PathBuf, Option<String>> = std::collections::HashMap::new();
    let mut keep: Vec<&Value> = Vec::new();
    for r in &recs {
        let path = PathBuf::from(r.get("path").and_then(|p| p.as_str()).unwrap_or(""));
        let shown = path.display().to_string();
        let existed = r.get("existed").and_then(|b| b.as_bool()).unwrap_or(false);
        let before = r.get("before_sha").and_then(|s| s.as_str());
        let after = r.get("after_sha").and_then(|s| s.as_str());
        let current = state.entry(path.clone()).or_insert_with(|| std::fs::read(&path).ok().map(|d| sha256_hex(&d))).clone();
        if r.get("unrecoverable").and_then(|b| b.as_bool()) == Some(true) {
            rep.unrecoverable.push(shown);
            keep.push(r);
            continue;
        }
        if current.as_deref() == before && existed || (!existed && current.is_none()) {
            rep.already_restored.push(shown);
            continue;
        }
        if current.as_deref() != after {
            rep.conflicts.push(shown);
            keep.push(r);
            continue;
        }
        if existed {
            let blob = r.get("blob").and_then(|b| b.as_str()).ok_or("journal record without a stored copy")?;
            if !dry_run {
                let data = std::fs::read(dir.join("blobs").join(blob)).map_err(|e| format!("stored copy missing for {}: {}", shown, e))?;
                if sha256_hex(&data) != before.unwrap_or("") {
                    return Err(format!("the stored copy of {} does not match its hash; the journal is damaged, nothing more was changed", shown));
                }
                let tmp = path.with_extension("nexdra-rollback-tmp");
                std::fs::write(&tmp, &data).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("cannot restore {}: {}", shown, e))?;
            }
            state.insert(path.clone(), before.map(String::from));
            rep.restored.push(shown);
        } else {
            if !dry_run {
                std::fs::remove_file(&path).map_err(|e| format!("cannot remove {}: {}", shown, e))?;
            }
            state.insert(path.clone(), None);
            rep.removed.push(shown);
        }
    }
    if !dry_run && !recs.is_empty() {
        // The processed entries are archived; only what could not be undone, and entries outside the selection,
        // stay active, so running rollback again does not try to undo the same changes twice (and a conflict can
        // be retried once it is resolved).
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let live = dir.join(RECORDS);
        let seq_of = |r: &Value| r.get("seq").and_then(|s| s.as_i64()).unwrap_or(0);
        let all = read_records(dir)?;
        let _ = std::fs::copy(&live, dir.join(format!("journal.rolledback-{}.jsonl", ts)));
        let processed: Vec<i64> = recs.iter().map(&seq_of).collect();
        let keep_seq: Vec<i64> = keep.iter().map(|r| seq_of(r)).collect();
        let mut remain: Vec<&Value> = all.iter().filter(|r| !processed.contains(&seq_of(r)) || keep_seq.contains(&seq_of(r))).collect();
        remain.sort_by_key(|r| seq_of(r));
        let text: String = remain.iter().map(|r| json::to_string(r) + "\n").collect();
        std::fs::write(&live, text).map_err(|e| format!("cannot update the journal: {}", e))?;
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    static LOCK: Mutex<()> = Mutex::new(());

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-journal-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn change(path: &Path, content: &str, op: &str) {
        let p = begin(path).unwrap();
        std::fs::write(path, content).unwrap();
        commit(p, path, op);
    }

    #[test]
    fn viewer_shows_a_real_diff_only_while_the_file_is_as_the_agent_wrote_it() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (j, w) = (tmp("vw-j"), tmp("vw-w"));
        activate(&j).unwrap();
        let a = w.join("a.txt");
        std::fs::write(&a, "one\ntwo\n").unwrap();
        change(&a, "one\n2\n", "overwrite");
        deactivate();
        let v = changes(&j).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].get("state").and_then(|s| s.as_str()), Some("as_written"));
        let d = v[0].get("diff").and_then(|s| s.as_str()).unwrap();
        assert!(d.contains("-two") && d.contains("+2"), "{}", d);
        std::fs::write(&a, "the person kept working").unwrap();
        let v = changes(&j).unwrap();
        assert_eq!(v[0].get("state").and_then(|s| s.as_str()), Some("changed_since"));
        assert!(v[0].get("diff").is_none() && v[0].get("no_diff_reason").and_then(|s| s.as_str()).unwrap().contains("changed after"));
    }

    #[test]
    fn rollback_restores_overwrites_and_removes_creations_newest_first() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (j, w) = (tmp("rb-j"), tmp("rb-w"));
        activate(&j).unwrap();
        let (a, b) = (w.join("a.txt"), w.join("b.txt"));
        std::fs::write(&a, "original").unwrap();
        change(&a, "v1", "overwrite");
        change(&a, "v2", "overwrite");
        change(&b, "new", "create");
        deactivate();
        let dry = rollback(&j, true).unwrap();
        assert_eq!((dry.restored.len(), dry.removed.len()), (2, 1));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "v2", "a dry run touches nothing");
        let rep = rollback(&j, false).unwrap();
        assert!(rep.conflicts.is_empty(), "{:?}", rep);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "original");
        assert!(!b.exists());
        // running it again changes nothing and says so
        let again = rollback(&j, false).unwrap();
        assert_eq!(again, Report::default(), "the undone entries are archived, not undone twice");
        assert!(std::fs::read_dir(&j).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("journal.rolledback-")));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "original");
    }

    #[test]
    fn a_file_changed_after_the_agent_wrote_it_is_a_conflict_and_is_left_alone() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (j, w) = (tmp("cf-j"), tmp("cf-w"));
        activate(&j).unwrap();
        let (a, b) = (w.join("a.txt"), w.join("b.txt"));
        std::fs::write(&a, "original").unwrap();
        change(&a, "agent edit", "overwrite");
        change(&b, "agent file", "create");
        deactivate();
        std::fs::write(&a, "the person kept working").unwrap();
        let rep = rollback(&j, false).unwrap();
        assert_eq!(rep.conflicts.len(), 1);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "the person kept working", "later work is never overwritten");
        assert!(!b.exists(), "the untouched file is still rolled back");
        // the conflict stays on the journal so it can be retried
        assert_eq!(count(&j), 1);
        assert_eq!(rollback(&j, false).unwrap().conflicts.len(), 1);
    }

    #[test]
    fn a_damaged_stored_copy_stops_the_rollback_instead_of_writing_bad_data() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (j, w) = (tmp("dm-j"), tmp("dm-w"));
        activate(&j).unwrap();
        let a = w.join("a.txt");
        std::fs::write(&a, "original").unwrap();
        change(&a, "edit", "overwrite");
        deactivate();
        for e in std::fs::read_dir(j.join("blobs")).unwrap() {
            std::fs::write(e.unwrap().path(), "tampered").unwrap();
        }
        assert!(rollback(&j, false).unwrap_err().contains("does not match its hash"));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "edit");
    }

    #[test]
    fn rolling_back_some_files_leaves_the_others_and_their_records_alone() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (j, w) = (tmp("sel-j"), tmp("sel-w"));
        activate(&j).unwrap();
        let files: Vec<PathBuf> = (1..=5).map(|i| w.join(format!("f{}.txt", i))).collect();
        for f in &files {
            std::fs::write(f, "orig").unwrap();
            change(f, "agent", "overwrite");
        }
        deactivate();
        let rep = rollback_paths(&j, false, &[files[2].clone()]).unwrap();
        assert_eq!(rep.restored.len(), 1);
        for (i, f) in files.iter().enumerate() {
            assert_eq!(std::fs::read_to_string(f).unwrap(), if i == 2 { "orig" } else { "agent" });
        }
        assert_eq!(count(&j), 4, "the other four records are still active");
        let rest = rollback(&j, false).unwrap();
        assert_eq!(rest.restored.len(), 4);
        assert!(files.iter().all(|f| std::fs::read_to_string(f).unwrap() == "orig"));
    }

    #[test]
    fn changes_made_by_a_shell_command_are_seen_and_reported_as_not_restorable() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (j, w) = (tmp("sh-j"), tmp("sh-w"));
        activate(&j).unwrap();
        std::fs::write(w.join("old.txt"), "x").unwrap();
        std::fs::write(w.join("gone.txt"), "x").unwrap();
        let watch = watch_begin(&w);
        std::fs::write(w.join("new.txt"), "n").unwrap();
        std::fs::write(w.join("old.txt"), "changed and longer").unwrap();
        std::fs::remove_file(w.join("gone.txt")).unwrap();
        watch_end(watch);
        deactivate();
        let rep = rollback(&j, true).unwrap();
        assert_eq!(rep.unrecoverable.len(), 3, "{:?}", rep);
        assert!(rep.restored.is_empty() && rep.removed.is_empty());
        let untouched = std::fs::read_to_string(w.join("old.txt")).unwrap();
        assert_eq!(untouched, "changed and longer", "the runtime never guesses at undoing a command");
    }

    #[test]
    fn nothing_is_recorded_while_journaling_is_off_and_an_empty_journal_rolls_back_cleanly() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        deactivate();
        assert!(begin(&tmp("off").join("x")).is_none());
        assert_eq!(rollback(&tmp("empty"), false).unwrap(), Report::default());
    }
}
