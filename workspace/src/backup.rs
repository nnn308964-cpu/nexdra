//! Backup and restore (spec BN-16). A backup is a plain folder: `manifest.json` (counts and a hash of every file in it), `records.jsonl`
//! (every replicated record, one per line) and `blobs/` (every managed file's content). It can be read without Nexdra, verified without
//! restoring, and restored into an empty folder. What it does NOT contain is stated in the manifest: files that are only *referenced*
//! (they live where they are and must be backed up there), folder grants, the sync secret, and per-device bookkeeping (peers, plans).

use crate::storage::{blob_path, hash_file, valid_hash};
use crate::{Scope, Workspace, WsError, NS_CHG, NS_META};
use nexdra_kernel::json::{self, Value};
use nexdra_memory::engine::NewRecord;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

fn st(e: impl std::fmt::Display) -> WsError {
    WsError::Storage(e.to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub records: usize,
    pub blobs: usize,
    pub bytes: u64,
    pub references_not_included: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verified {
    pub ok: bool,
    pub problems: Vec<String>,
    pub records: usize,
    pub blobs: usize,
}

impl Workspace {
    fn backup_namespaces(&self) -> Result<Vec<String>, WsError> {
        let mut v: Vec<String> = ["wos:meta", "wos:schema", "wos:rel", "wos:event", "wos:op", "wos:design", "wos:rev"].iter().map(|s| s.to_string()).collect();
        for t in self.types()? {
            v.push(format!("wos:o:{}", t.name));
        }
        for d in self.cursors()?.keys() {
            v.push(format!("{}:{}", NS_CHG, d));
        }
        Ok(v)
    }

    /// Writes a backup into a new folder `<dest>/nexdra-backup-<time>`. Nothing in the workspace changes.
    pub fn backup_create(&self, dest: &Path) -> Result<BackupInfo, WsError> {
        let stamp = nexdra_memory::util::now_ms();
        let dir = dest.join(format!("nexdra-backup-{}", stamp));
        if dir.exists() {
            return Err(WsError::Conflict(format!("{} exists", dir.display())));
        }
        fs::create_dir_all(dir.join("blobs")).map_err(st)?;
        let namespaces = self.backup_namespaces()?;
        // a consistent cut: no local commit runs while the records are read
        let guard = self.seq.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = fs::File::create(dir.join("records.jsonl")).map_err(st)?;
        let mut records = 0usize;
        for ns in namespaces {
            let mut after: Option<String> = None;
            loop {
                let page = self.engine.page_ns(&ns, after.as_deref(), 500)?;
                let n = page.len();
                for r in page.iter().filter(|r| !r.deleted) {
                    if ns == NS_META && !matches!(r.kind.as_str(), "wsmeta" | "device" | "seq" | "cursor") {
                        continue;
                    }
                    let line = Value::obj().with("id", Value::str(&r.id)).with("ns", Value::str(&r.ns)).with("kind", Value::str(&r.kind)).with("src", Value::str(&r.src)).with("body", r.body.clone());
                    writeln!(out, "{}", json::to_string(&line)).map_err(st)?;
                    records += 1;
                }
                match page.last() {
                    Some(l) if n >= 500 => after = Some(l.id.clone()),
                    _ => break,
                }
            }
        }
        out.sync_all().map_err(st)?;
        let own = *guard;
        drop(guard);
        // content: every blob a file or a revision needs (blobs are immutable, so copying outside the lock is safe)
        let mut needed = std::collections::BTreeSet::new();
        let mut refs = 0usize;
        for a in self.assets(None, &Scope::Workspace)? {
            if a.text("storage") == "managed" {
                needed.insert(a.text("sha256").to_string());
            } else {
                refs += 1;
            }
        }
        for rv in self.engine.page_ns(crate::storage::NS_REV, None, 100_000)?.iter().filter(|r| !r.deleted) {
            if let Some(h) = rv.body.get("sha256").and_then(|x| x.as_str()) {
                needed.insert(h.to_string());
            }
        }
        let mut files: Vec<Value> = vec![];
        let mut bytes = 0u64;
        let mut blobs = 0usize;
        let (rh, rs) = hash_file(&dir.join("records.jsonl"))?;
        files.push(Value::obj().with("path", Value::str("records.jsonl")).with("sha256", Value::str(&rh)).with("size", Value::Num(rs as f64)));
        for h in needed.iter().filter(|h| valid_hash(h)) {
            let src = blob_path(&self.dir, h);
            if !src.is_file() {
                return Err(WsError::Unverified(format!("content {} is missing from the store; the backup was not completed (run an integrity check)", h)));
            }
            let (got, size) = hash_file(&src)?;
            if &got != h {
                return Err(WsError::Unverified(format!("content {} is damaged in the store; the backup was not completed", h)));
            }
            fs::copy(&src, dir.join("blobs").join(h)).map_err(st)?;
            bytes += size;
            blobs += 1;
            files.push(Value::obj().with("path", Value::str(&format!("blobs/{}", h))).with("sha256", Value::str(h)).with("size", Value::Num(size as f64)));
        }
        let manifest = Value::obj()
            .with("format", Value::str("nexdra-workspace-backup/1"))
            .with("workspace_id", Value::str(&self.id))
            .with("workspace_name", Value::str(&self.name))
            .with("device_id", Value::str(&self.device_id))
            .with("own_changes", Value::Num(own as f64))
            .with("created_at", Value::Num(stamp as f64))
            .with("records", Value::Num(records as f64))
            .with("blobs", Value::Num(blobs as f64))
            .with("files", Value::Arr(files))
            .with(
                "not_included",
                Value::obj().with("referenced_files", Value::Num(refs as f64)).with(
                    "note",
                    Value::str("Files that are only referenced live where they are: back them up there. Folder grants, the sync secret, peers and plans are per-device and not included."),
                ),
            );
        fs::write(dir.join("manifest.json"), json::to_string(&manifest)).map_err(st)?;
        let ev = self.event(
            &crate::Actor { kind: "system", id: "backup".into() },
            "backup_create",
            &[],
            "committed",
            Value::obj().with("records", Value::Num(records as f64)).with("blobs", Value::Num(blobs as f64)),
        );
        self.commit(vec![ev])?;
        Ok(BackupInfo { path: dir, records, blobs, bytes, references_not_included: refs })
    }

    /// Checks a backup folder against its manifest without restoring anything.
    pub fn backup_verify(dir: &Path) -> Result<Verified, WsError> {
        let m = json::parse(&fs::read_to_string(dir.join("manifest.json")).map_err(|_| WsError::NotFound("manifest.json".into()))?).map_err(|e| WsError::Storage(format!("{:?}", e)))?;
        let mut problems = vec![];
        if m.get("format").and_then(|x| x.as_str()) != Some("nexdra-workspace-backup/1") {
            problems.push("unknown backup format".into());
        }
        let mut blobs = 0;
        for f in m.get("files").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            let p = f.get("path").and_then(|x| x.as_str()).unwrap_or("");
            if p.contains("..") || p.starts_with('/') {
                problems.push(format!("unsafe path {}", p));
                continue;
            }
            match hash_file(&dir.join(p)) {
                Ok((h, s)) => {
                    if Some(h.as_str()) != f.get("sha256").and_then(|x| x.as_str()) || Some(s as i64) != f.get("size").and_then(|x| x.as_i64()) {
                        problems.push(format!("{} does not match the manifest", p));
                    }
                    if p.starts_with("blobs/") {
                        blobs += 1;
                    }
                }
                Err(_) => problems.push(format!("{} is missing", p)),
            }
        }
        let lines = fs::File::open(dir.join("records.jsonl")).map(|f| BufReader::new(f).lines().count()).unwrap_or(0);
        if Some(lines as i64) != m.get("records").and_then(|x| x.as_i64()) {
            problems.push(format!("records.jsonl has {} records, the manifest says {}", lines, m.get("records").and_then(|x| x.as_i64()).unwrap_or(-1)));
        }
        Ok(Verified { ok: problems.is_empty(), problems, records: lines, blobs })
    }

    /// Restores a verified backup into `dest`, which must not hold a workspace. With `same_device` the restored workspace keeps the
    /// backup's device identity (use it to recover this device); otherwise it becomes a new device of the same workspace, and the old
    /// device's changes are kept as another device's (so it can still sync with whatever the old device synced with).
    pub fn backup_restore(backup: &Path, dest: &Path, same_device: bool) -> Result<Workspace, WsError> {
        let v = Self::backup_verify(backup)?;
        if !v.ok {
            return Err(WsError::Refused(format!("the backup does not verify: {}", v.problems.join("; "))));
        }
        let m = json::parse(&fs::read_to_string(backup.join("manifest.json")).map_err(st)?).map_err(|e| WsError::Storage(format!("{:?}", e)))?;
        let wid = m.get("workspace_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let name = m.get("workspace_name").and_then(|x| x.as_str()).unwrap_or("Restored").to_string();
        let old_dev = m.get("device_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let own_changes = m.get("own_changes").and_then(|x| x.as_i64()).unwrap_or(0) as u64;
        {
            let w = Workspace::create_replica(dest, &name, &wid, "restored", "unknown")?;
            let mut batch: Vec<NewRecord> = vec![];
            let flush = |batch: &mut Vec<NewRecord>| -> Result<(), WsError> {
                if !batch.is_empty() {
                    w.engine.put_batch(std::mem::take(batch))?;
                }
                Ok(())
            };
            for line in BufReader::new(fs::File::open(backup.join("records.jsonl")).map_err(st)?).lines() {
                let r = json::parse(&line.map_err(st)?).map_err(|e| WsError::Storage(format!("{:?}", e)))?;
                let (id, ns, kind) = (r.get("id").and_then(|x| x.as_str()).unwrap_or(""), r.get("ns").and_then(|x| x.as_str()).unwrap_or(""), r.get("kind").and_then(|x| x.as_str()).unwrap_or(""));
                if ns == NS_META && matches!(kind, "wsmeta" | "device") {
                    continue; // the new workspace has its own; the old device record is only history
                }
                if ns == NS_META && kind == "seq" && !same_device {
                    // the old device's counter becomes a cursor: its changes are now "someone else's"
                    let seq = r.get("body").and_then(|b| b.get("seq")).cloned().unwrap_or(Value::Num(0.0));
                    batch.push(NewRecord::new(NS_META, "cursor", "restore", Value::obj().with("seq", seq)).id(&format!("cursor:{}", id.trim_start_matches("seq:"))));
                    continue;
                }
                batch.push(NewRecord::new(ns, kind, r.get("src").and_then(|x| x.as_str()).unwrap_or("restore"), r.get("body").cloned().unwrap_or(Value::Null)).id(id));
                if batch.len() >= 500 {
                    flush(&mut batch)?;
                }
            }
            flush(&mut batch)?;
            for f in fs::read_dir(backup.join("blobs")).map_err(st)?.flatten() {
                let h = f.file_name().to_string_lossy().to_string();
                if !valid_hash(&h) {
                    continue;
                }
                let to = blob_path(&w.dir, &h);
                fs::create_dir_all(to.parent().unwrap_or(&w.dir)).map_err(st)?;
                fs::copy(f.path(), &to).map_err(st)?;
            }
            if same_device && !old_dev.is_empty() {
                fs::write(dest.join("device.id"), format!("{}\n", old_dev)).map_err(st)?;
                let _ = own_changes;
            }
        }
        let w = Workspace::open(dest)?;
        if !w.verify_store()? {
            return Err(WsError::Unverified("the restored store did not verify".into()));
        }
        Ok(w)
    }

    /// Takes a backup into `root` and keeps only the newest `keep` backups there (older ones that carry our manifest are removed).
    pub fn backup_snapshot(&self, root: &Path, keep: usize) -> Result<(BackupInfo, Vec<PathBuf>), WsError> {
        if keep == 0 {
            return Err(WsError::Invalid(vec!["keep at least 1 backup".into()]));
        }
        let info = self.backup_create(root)?;
        let mut all: Vec<PathBuf> = fs::read_dir(root)
            .map_err(st)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("nexdra-backup-")).unwrap_or(false) && p.join("manifest.json").is_file())
            .collect();
        all.sort();
        let mut removed = vec![];
        while all.len() > keep {
            let old = all.remove(0);
            fs::remove_dir_all(&old).map_err(st)?;
            removed.push(old);
        }
        Ok((info, removed))
    }
}
