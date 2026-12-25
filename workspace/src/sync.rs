//! Sync core (spec BN-17): what two devices exchange and how they merge. Transport is in `net`.
//!
//! Every replicated write on a device gets a change number (`commit`) and a version vector. Devices exchange *changes since a cursor*
//! (per origin device, so a change can also be relayed through a third device) and apply each one by comparing version vectors:
//! the incoming version is older (ignore), newer (apply), or concurrent (a conflict). A conflict never loses data: both devices pick the
//! same winner by a fixed rule (later `updated_at`, then the larger content), the loser's content is kept in a `sync_conflict` object that
//! names the target, and files keep both revisions and both blobs. A person resolves it by choosing; the choice is an ordinary change.
//! Relations and events are add-only (union); a permanent delete replicates as a delete. Applying a change twice changes nothing.

use crate::storage::{blob_path, hex, valid_hash, NS_REV};
use crate::{chg_id, vv_from, vv_to_value, Actor, Scope, Workspace, WsError, NS_CHG, NS_META, SRC};
use nexdra_kernel::json::{self, Value};
use nexdra_memory::engine::NewRecord;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};

pub const NS_PEER: &str = "wos:peer";
pub const CHUNK: usize = 128 * 1024;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApplyReport {
    pub applied: usize,
    pub duplicates: usize,
    pub stale: usize,
    pub conflicts: Vec<String>,
    /// A change number was missing, so nothing after it was applied (the next round asks for it again).
    pub gap: bool,
}
impl ApplyReport {
    pub fn to_value(&self) -> Value {
        Value::obj()
            .with("applied", Value::Num(self.applied as f64))
            .with("duplicates", Value::Num(self.duplicates as f64))
            .with("stale", Value::Num(self.stale as f64))
            .with("conflicts", Value::Arr(self.conflicts.iter().map(|c| Value::str(c)).collect()))
            .with("gap", Value::Bool(self.gap))
    }
}

fn leq(a: &BTreeMap<String, u64>, b: &BTreeMap<String, u64>) -> bool {
    a.iter().all(|(k, v)| b.get(k).copied().unwrap_or(0) >= *v)
}
fn merge(a: &BTreeMap<String, u64>, b: &BTreeMap<String, u64>) -> BTreeMap<String, u64> {
    let mut m = a.clone();
    for (k, v) in b {
        let e = m.entry(k.clone()).or_insert(0);
        *e = (*e).max(*v);
    }
    m
}
pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}
fn without_vv(body: &Value) -> Value {
    match body {
        Value::Obj(m) => Value::Obj(m.iter().filter(|(k, _)| k.as_str() != "_vv").map(|(k, v)| (k.clone(), v.clone())).collect()),
        o => o.clone(),
    }
}

impl Workspace {
    /// Last change number known for every origin device (this device included).
    pub fn cursors(&self) -> Result<BTreeMap<String, u64>, WsError> {
        let mut m = BTreeMap::new();
        m.insert(self.device_id.clone(), self.change_cursor(&self.device_id)?);
        for r in self.engine.page_ns(NS_META, None, 5000)? {
            if r.kind == "cursor" && !r.deleted {
                m.insert(r.id.trim_start_matches("cursor:").to_string(), r.body.get("seq").and_then(|x| x.as_i64()).unwrap_or(0) as u64);
            }
        }
        Ok(m)
    }

    /// Changes the peer has not seen, oldest first per origin device. `more` is true when the limit cut the list.
    pub fn changes_for(&self, peer: &BTreeMap<String, u64>, limit: usize) -> Result<(Vec<Value>, bool), WsError> {
        let mut out = vec![];
        let mut more = false;
        for (dev, mine) in self.cursors()? {
            let since = peer.get(&dev).copied().unwrap_or(0);
            if since >= mine {
                continue;
            }
            let ns = format!("{}:{}", NS_CHG, dev);
            let after = if since > 0 { Some(chg_id(&dev, since)) } else { None };
            let room = limit.saturating_sub(out.len());
            if room == 0 {
                more = true;
                break;
            }
            let page = self.engine.page_ns(&ns, after.as_deref(), room + 1)?;
            if page.len() > room {
                more = true;
            }
            for c in page.into_iter().take(room) {
                let rid = c.body.get("rid").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let cur = self.engine.get(&rid)?;
                let (tomb, record) = match cur {
                    Some(r) if !r.deleted => {
                        (false, Value::obj().with("id", Value::str(&r.id)).with("ns", Value::str(&r.ns)).with("kind", Value::str(&r.kind)).with("src", Value::str(&r.src)).with("body", r.body.clone()))
                    }
                    _ => (true, Value::Null),
                };
                out.push(
                    Value::obj()
                        .with("device", c.body.get("device").cloned().unwrap_or(Value::Null))
                        .with("seq", c.body.get("seq").cloned().unwrap_or(Value::Null))
                        .with("rid", Value::str(&rid))
                        .with("kind", c.body.get("kind").cloned().unwrap_or(Value::Null))
                        .with("ns", c.body.get("ns").cloned().unwrap_or(Value::Null))
                        .with("at", c.body.get("at").cloned().unwrap_or(Value::Null))
                        .with("tomb", Value::Bool(tomb))
                        .with("record", record),
                );
            }
        }
        Ok((out, more))
    }

    /// Applies received changes. Idempotent: a change already applied is counted as a duplicate and does nothing.
    pub fn apply_changes(&self, bundles: &[Value]) -> Result<ApplyReport, WsError> {
        let mut rep = ApplyReport::default();
        let mut cursors = self.cursors()?;
        let mut own_n: u64;
        let mut guard = self.seq.lock().unwrap_or_else(|e| e.into_inner()); // no local commit interleaves with an apply
        for b in bundles {
            let dev = b.get("device").and_then(|x| x.as_str()).ok_or_else(|| WsError::Invalid(vec!["a change needs a device".into()]))?.to_string();
            let seq = b.get("seq").and_then(|x| x.as_i64()).filter(|s| *s > 0).ok_or_else(|| WsError::Invalid(vec!["a change needs a number".into()]))? as u64;
            if !dev.starts_with("dev_") {
                return Err(WsError::Invalid(vec![format!("'{}' is not a device id", dev)]));
            }
            let have = cursors.get(&dev).copied().unwrap_or(0);
            if dev == self.device_id || seq <= have {
                rep.duplicates += 1;
                continue;
            }
            if seq != have + 1 {
                rep.gap = true;
                break;
            }
            let rid = b.get("rid").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let tomb = b.get("tomb").and_then(|x| x.as_bool()).unwrap_or(false);
            let kind = b.get("kind").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if !crate::replicated(&kind) {
                return Err(WsError::Invalid(vec![format!("a change of kind '{}' is not replicated", kind)]));
            }
            let local = self.engine.get(&rid)?.filter(|r| !r.deleted);
            own_n = *guard;
            let mut own_log: Vec<(u64, String, String, String)> = vec![];
            let mut batch: Vec<NewRecord> = vec![];
            let mut outcome = "applied";
            let mut conflict: Option<String> = None;
            if tomb {
                if local.is_some() {
                    batch.push(NewRecord::tombstone(&rid));
                } else {
                    outcome = "stale";
                }
            } else {
                let rec = b.get("record").ok_or_else(|| WsError::Invalid(vec!["a change without a record".into()]))?;
                let ns = rec.get("ns").and_then(|x| x.as_str()).unwrap_or("");
                let src = rec.get("src").and_then(|x| x.as_str()).unwrap_or(SRC);
                let body = rec.get("body").cloned().unwrap_or(Value::Null);
                if rec.get("id").and_then(|x| x.as_str()) != Some(&rid) || ns.is_empty() {
                    return Err(WsError::Invalid(vec![format!("change {}:{} is malformed", dev, seq)]));
                }
                let put = |body: Value| NewRecord::new(ns, &kind, src, body).id(&rid);
                match (&local, crate::has_vv(&kind) && kind != "rev") {
                    (None, _) => batch.push(put(body)),
                    (Some(_), false) => outcome = "stale", // add-only kinds: what exists stays
                    (Some(l), true) => {
                        let (vi, vl) = (vv_from(&body), vv_from(&l.body));
                        if leq(&vi, &vl) {
                            outcome = "stale";
                        } else if leq(&vl, &vi) {
                            batch.push(put(body));
                        } else if without_vv(&body) == without_vv(&l.body) {
                            // both devices already reached the same content (each resolved the same conflict): only the vectors merge
                            let mut w = without_vv(&body);
                            if let Value::Obj(m) = &mut w {
                                m.insert("_vv".into(), vv_to_value(&merge(&vi, &vl)));
                            }
                            batch.push(put(w));
                        } else {
                            let mut merged = merge(&vi, &vl);
                            let key = |x: &Value| {
                                let t = x.get("updated_at").and_then(|u| u.as_i64()).unwrap_or(0);
                                (t, json::to_string(&without_vv(x)))
                            };
                            let incoming_wins = key(&body) > key(&l.body);
                            let (win, lose) = if incoming_wins { (&body, &l.body) } else { (&l.body, &body) };
                            // the merge is a change made here: it gets a change number so it replicates (and dominates both originals)
                            own_n += 1;
                            merged.insert(self.device_id.clone(), own_n);
                            let mut w = without_vv(win);
                            if let Value::Obj(m) = &mut w {
                                m.insert("_vv".into(), vv_to_value(&merged));
                            }
                            batch.push(put(w));
                            own_log.push((own_n, rid.clone(), ns.to_string(), kind.clone()));
                            let (a, z) = {
                                let (x, y) = (json::to_string(&without_vv(&body)), json::to_string(&without_vv(&l.body)));
                                if x < y {
                                    (x, y)
                                } else {
                                    (y, x)
                                }
                            };
                            let cid = format!("cnf:{}:{}", rid, &nexdra_kernel::checksum::sha256_hex(format!("{}\n{}", a, z).as_bytes())[..16]);
                            if self.engine.get(&cid)?.filter(|r| !r.deleted).is_none() {
                                let project = lose.get("project_id").and_then(|x| x.as_str()).unwrap_or("");
                                let fields = Value::obj()
                                    .with("target", Value::str(&rid))
                                    .with("project", Value::str(project))
                                    .with("state", Value::str("open"))
                                    .with("loser_fields", Value::str(&json::to_string(lose.get("fields").unwrap_or(&Value::Null))))
                                    .with("loser_updated_at", Value::Num(lose.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0) as f64))
                                    .with("note", Value::str("two devices changed this while apart; the later change is kept, the other is stored here"));
                                let cbody = Value::obj()
                                    .with("type", Value::str("sync_conflict"))
                                    .with("project_id", Value::Null)
                                    .with("fields", fields)
                                    .with("tags", Value::Arr(vec![]))
                                    .with("provenance", Value::obj().with("label", Value::str("observed")).with("source", Value::str("sync")))
                                    .with("created_at", Value::Num(crate::now() as f64))
                                    .with("created_by", Value::str("sync"))
                                    .with("updated_at", Value::Num(crate::now() as f64))
                                    .with("_vv", vv_to_value(&BTreeMap::from([("cnf".to_string(), 1u64)])));
                                own_n += 1;
                                batch.push(NewRecord::new("wos:o:sync_conflict", "obj", "sync", cbody).id(&cid));
                                own_log.push((own_n, cid.clone(), "wos:o:sync_conflict".into(), "obj".into()));
                            }
                            conflict = Some(cid);
                            outcome = "conflict";
                        }
                    }
                }
            }
            // keep the change entry (so this device can relay it) and advance the cursor, in the same atomic batch
            batch.push(
                NewRecord::new(
                    &format!("{}:{}", NS_CHG, dev),
                    "chg",
                    SRC,
                    Value::obj()
                        .with("device", Value::str(&dev))
                        .with("seq", Value::Num(seq as f64))
                        .with("rid", Value::str(&rid))
                        .with("ns", b.get("ns").cloned().unwrap_or(Value::Null))
                        .with("kind", Value::str(&kind))
                        .with("tomb", Value::Bool(tomb))
                        .with("at", b.get("at").cloned().unwrap_or(Value::Null)),
                )
                .id(&chg_id(&dev, seq)),
            );
            batch.push(NewRecord::new(NS_META, "cursor", SRC, Value::obj().with("seq", Value::Num(seq as f64))).id(&format!("cursor:{}", dev)));
            for (n, r, ns, k) in &own_log {
                batch.push(
                    NewRecord::new(
                        &format!("{}:{}", NS_CHG, self.device_id),
                        "chg",
                        SRC,
                        Value::obj()
                            .with("device", Value::str(&self.device_id))
                            .with("seq", Value::Num(*n as f64))
                            .with("rid", Value::str(r))
                            .with("ns", Value::str(ns))
                            .with("kind", Value::str(k))
                            .with("tomb", Value::Bool(false))
                            .with("at", Value::Num(crate::now() as f64)),
                    )
                    .id(&chg_id(&self.device_id, *n)),
                );
            }
            if !own_log.is_empty() {
                batch.push(NewRecord::new(NS_META, "seq", SRC, Value::obj().with("seq", Value::Num(own_n as f64))).id(&format!("seq:{}", self.device_id)));
            }
            self.engine.put_batch(batch)?;
            if !own_log.is_empty() {
                *guard = own_n;
            }
            cursors.insert(dev, seq);
            match outcome {
                "applied" => rep.applied += 1,
                "stale" => rep.stale += 1,
                _ => {
                    rep.applied += 1;
                    if let Some(c) = conflict {
                        rep.conflicts.push(c);
                    }
                }
            }
        }
        Ok(rep)
    }

    // ---- conflicts -------------------------------------------------------------------------------------------------------------

    pub fn conflicts(&self, open_only: bool) -> Result<Vec<crate::Object>, WsError> {
        Ok(self
            .list(&crate::Filter { ty: Some("sync_conflict".into()), ..Default::default() }, &Scope::Workspace, None, 500)?
            .into_iter()
            .filter(|c| !open_only || c.text("state") == "open")
            .collect())
    }

    /// `use_other`: the stored (losing) content becomes current, as a normal change on this device. `keep_current`: only closes the conflict.
    pub fn resolve_conflict(&self, actor: &Actor, id: &str, choice: &str) -> Result<(), WsError> {
        if actor.kind != "user" {
            return Err(WsError::Refused("only the person resolves a conflict".into()));
        }
        let c = self.get(id, &Scope::Workspace)?;
        if c.ty != "sync_conflict" || c.text("state") != "open" {
            return Err(WsError::Conflict("not an open conflict".into()));
        }
        match choice {
            "keep_current" => {}
            "use_other" => {
                let f = json::parse(c.text("loser_fields")).map_err(|e| WsError::Storage(format!("{:?}", e)))?;
                if self.get(c.text("target"), &Scope::Workspace).is_ok() {
                    self.update_object(actor, c.text("target"), &f, None, None, &Scope::Workspace)?;
                }
            }
            _ => return Err(WsError::Invalid(vec!["choose keep_current or use_other".into()])),
        }
        self.update_object(actor, id, &Value::obj().with("state", Value::str("resolved")), None, None, &Scope::Workspace)?;
        Ok(())
    }

    // ---- blobs -----------------------------------------------------------------------------------------------------------------

    /// Hashes of managed content this device refers to (files and revisions) but does not have.
    pub fn missing_blobs(&self) -> Result<BTreeSet<String>, WsError> {
        let mut want = BTreeSet::new();
        for a in self.assets(None, &Scope::Workspace)? {
            if a.text("storage") == "managed" {
                want.insert(a.text("sha256").to_string());
            }
        }
        let mut after: Option<String> = None;
        loop {
            let page = self.engine.page_ns(NS_REV, after.as_deref(), 500)?;
            let n = page.len();
            for r in page.iter().filter(|r| !r.deleted) {
                if let Some(h) = r.body.get("sha256").and_then(|x| x.as_str()) {
                    want.insert(h.to_string());
                }
            }
            match page.last() {
                Some(l) if n >= 500 => after = Some(l.id.clone()),
                _ => break,
            }
        }
        Ok(want.into_iter().filter(|h| valid_hash(h) && !blob_path(&self.dir, h).is_file()).collect())
    }

    pub fn has_blob(&self, hash: &str) -> bool {
        valid_hash(hash) && blob_path(&self.dir, hash).is_file()
    }

    /// One chunk of a stored blob: (bytes, total size).
    pub fn blob_chunk(&self, hash: &str, offset: u64, len: usize) -> Result<(Vec<u8>, u64), WsError> {
        if !self.has_blob(hash) {
            return Err(WsError::NotFound(format!("blob {}", hash)));
        }
        let mut f = fs::File::open(blob_path(&self.dir, hash)).map_err(|e| WsError::Storage(e.to_string()))?;
        let total = f.metadata().map_err(|e| WsError::Storage(e.to_string()))?.len();
        f.seek(SeekFrom::Start(offset)).map_err(|e| WsError::Storage(e.to_string()))?;
        let mut buf = vec![0u8; len.min(CHUNK).min(total.saturating_sub(offset) as usize)];
        f.read_exact(&mut buf).map_err(|e| WsError::Storage(e.to_string()))?;
        Ok((buf, total))
    }

    fn part_path(&self, hash: &str) -> std::path::PathBuf {
        self.dir.join("tmp").join(format!("{}.sync", hash))
    }

    /// How many bytes of an incoming blob are already stored (to resume an interrupted transfer).
    pub fn blob_part_len(&self, hash: &str) -> u64 {
        fs::metadata(self.part_path(hash)).map(|m| m.len()).unwrap_or(0)
    }

    /// Appends the next chunk of an incoming blob. `offset` must equal what is already there (chunks are in order).
    pub fn blob_append(&self, hash: &str, offset: u64, data: &[u8]) -> Result<u64, WsError> {
        if !valid_hash(hash) {
            return Err(WsError::Invalid(vec!["not a content hash".into()]));
        }
        let have = self.blob_part_len(hash);
        if offset != have {
            return Err(WsError::Conflict(format!("expected offset {}", have)));
        }
        fs::create_dir_all(self.dir.join("tmp")).map_err(|e| WsError::Storage(e.to_string()))?;
        let mut f = fs::OpenOptions::new().create(true).append(true).open(self.part_path(hash)).map_err(|e| WsError::Storage(e.to_string()))?;
        f.write_all(data).map_err(|e| WsError::Storage(e.to_string()))?;
        Ok(have + data.len() as u64)
    }

    /// Finishes an incoming blob: its hash must be the one that was announced, otherwise it is discarded.
    pub fn blob_commit(&self, hash: &str) -> Result<(), WsError> {
        let p = self.part_path(hash);
        let (h, _) = crate::storage::hash_file(&p)?;
        if h != hash {
            let _ = fs::remove_file(&p);
            return Err(WsError::Unverified(format!("received content does not match {}; it was discarded", hash)));
        }
        let dest = blob_path(&self.dir, hash);
        fs::create_dir_all(dest.parent().unwrap_or(&self.dir)).map_err(|e| WsError::Storage(e.to_string()))?;
        fs::rename(&p, &dest).map_err(|e| WsError::Storage(e.to_string()))
    }

    // ---- peers and status -------------------------------------------------------------------------------------------------------

    pub(crate) fn note_peer(&self, device: &str, error: Option<&str>, applied: usize, their_cursor_for_me: Option<u64>) -> Result<(), WsError> {
        let id = format!("peer:{}", device);
        let prev = self.engine.get(&id)?.filter(|r| !r.deleted);
        let mut b = prev.as_ref().map(|r| r.body.clone()).unwrap_or_else(|| Value::obj().with("device", Value::str(device)));
        if let Value::Obj(m) = &mut b {
            if error.is_none() {
                m.insert("last_sync".into(), Value::Num(crate::now() as f64));
            }
            m.insert("last_error".into(), error.map(Value::str).unwrap_or(Value::Null));
            m.insert("last_applied".into(), Value::Num(applied as f64));
            if let Some(c) = their_cursor_for_me {
                m.insert("their_cursor_for_me".into(), Value::Num(c as f64));
            }
        }
        let rec = NewRecord::new(NS_PEER, "peer", SRC, b).id(&id);
        self.engine.put(rec)?;
        Ok(())
    }

    /// Where sync stands: this device, every device it has exchanged with, what each is still missing, conflicts and missing content.
    pub fn sync_status(&self) -> Result<Value, WsError> {
        let own = self.change_cursor(&self.device_id)?;
        let mut peers = vec![];
        for r in self.engine.page_ns(NS_PEER, None, 500)?.into_iter().filter(|r| !r.deleted) {
            let theirs = r.body.get("their_cursor_for_me").and_then(|x| x.as_i64()).unwrap_or(0) as u64;
            peers.push(
                Value::obj()
                    .with("device", r.body.get("device").cloned().unwrap_or(Value::Null))
                    .with("last_sync", r.body.get("last_sync").cloned().unwrap_or(Value::Null))
                    .with("last_error", r.body.get("last_error").cloned().unwrap_or(Value::Null))
                    .with("pending_to_send", Value::Num(own.saturating_sub(theirs) as f64)),
            );
        }
        Ok(Value::obj()
            .with("workspace_id", Value::str(&self.id))
            .with("device_id", Value::str(&self.device_id))
            .with("own_changes", Value::Num(own as f64))
            .with("peers", Value::Arr(peers))
            .with("open_conflicts", Value::Num(self.conflicts(true)?.len() as f64))
            .with("missing_content", Value::Num(self.missing_blobs()?.len() as f64))
            .with("transport", Value::str("HTTP over TCP, every message encrypted (ChaCha20-Poly1305) and signed with a shared secret; no forward secrecy: keep the secret file private")))
    }
}

#[allow(dead_code)]
fn _hex_used(b: &[u8]) -> String {
    hex(b)
}
