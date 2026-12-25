//! Unified storage (spec BN-02, BN-04): managed files live in a content-addressed blob store inside the workspace; referenced files stay where
//! they are (only a path, size and hash are recorded). Every file is a `file_asset` object, so it has a project, a folder, tags, relations,
//! provenance and audit events like any other object. Every change of content is a revision (`rev` record); a revision is never rewritten.
//!
//! Access to the person's own folders needs a *grant* (a root folder, read-only or writable). A path is canonicalised (symlinks resolved)
//! and must lie inside a grant; `..` is refused outright. A revoked grant makes referenced files `unavailable`, never deleted.
//!
//! Blob writes are staged in `tmp/`, hashed while streaming, fsynced and renamed into place, so a crash leaves either no blob or a whole one.

use crate::{invalid, now, rid, Actor, Done, Label, NewObject, Object, Scope, Workspace, WsError, SRC};
use nexdra_kernel::checksum::Sha256;
use nexdra_kernel::json::Value;
use nexdra_memory::engine::NewRecord;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

pub const NS_GRANT: &str = "wos:grant";
pub const NS_REV: &str = "wos:rev";
/// Largest file the blob store accepts in one call (a stated limit, not a hidden one).
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Bytes returned by `read_content` in one call.
pub const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;

/// What a storage provider can do. A request outside these capabilities is refused with the reason, never faked.
#[derive(Debug, Clone, PartialEq)]
pub struct Capabilities {
    pub name: &'static str,
    pub read: bool,
    pub write: bool,
    pub versioning: bool,
    pub trash: bool,
    pub watch: bool,
    pub needs_grant: bool,
}
pub const MANAGED: Capabilities = Capabilities { name: "managed", read: true, write: true, versioning: true, trash: true, watch: false, needs_grant: false };
pub const LOCAL_FS: Capabilities = Capabilities { name: "local_fs", read: true, write: true, versioning: false, trash: false, watch: false, needs_grant: true };

pub fn providers() -> Vec<Capabilities> {
    vec![MANAGED, LOCAL_FS]
}

#[derive(Debug, Clone, PartialEq)]
pub struct Grant {
    pub id: String,
    pub root: PathBuf,
    pub writable: bool,
}

/// What a permanent delete removed.
#[derive(Debug, Clone, PartialEq)]
pub struct PurgeReport {
    pub revisions: usize,
    pub blobs_removed: Vec<String>,
    pub blobs_kept: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Revision {
    pub rid: String,
    pub n: u64,
    pub sha256: String,
    pub size: u64,
    pub at: u64,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Integrity {
    pub id: String,
    pub ok: bool,
    /// available | trashed | unavailable | changed | corrupt | missing
    pub state: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DuplicateGroup {
    /// identical (same content hash) | probable (same name and size, different content) | similar_name (same name once case and copy suffixes are ignored)
    pub kind: String,
    pub ids: Vec<String>,
}

pub struct Import<'a> {
    pub actor: &'a Actor,
    pub project_id: &'a str,
    pub folder: Option<&'a str>,
    pub source: &'a Path,
    pub op_key: Option<&'a str>,
}

// ---- blob store -------------------------------------------------------------------------------------------------------------------

pub fn valid_hash(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub(crate) fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{:02x}", b)).collect()
}

pub(crate) fn blob_path(dir: &Path, hash: &str) -> PathBuf {
    dir.join("blobs").join(&hash[..2]).join(hash)
}

/// Streams `r` into the store. Returns (sha256, size). Refuses more than `MAX_FILE_BYTES`.
pub(crate) fn blob_put(dir: &Path, r: &mut dyn Read) -> Result<(String, u64), WsError> {
    let tmp_dir = dir.join("tmp");
    fs::create_dir_all(&tmp_dir).map_err(io)?;
    let tmp = tmp_dir.join(format!("{}.part", rid("blob")));
    let res = (|| -> Result<(String, u64), WsError> {
        let mut f = fs::File::create(&tmp).map_err(io)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = r.read(&mut buf).map_err(io)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > MAX_FILE_BYTES {
                return Err(WsError::Refused(format!("the file is larger than the {} byte limit", MAX_FILE_BYTES)));
            }
            h.update(&buf[..n]);
            f.write_all(&buf[..n]).map_err(io)?;
        }
        f.sync_all().map_err(io)?;
        Ok((hex(&h.finalize()), total))
    })();
    let (hash, size) = match res {
        Ok(x) => x,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    };
    let dest = blob_path(dir, &hash);
    if dest.exists() {
        let _ = fs::remove_file(&tmp);
        return Ok((hash, size));
    }
    fs::create_dir_all(dest.parent().unwrap_or(dir)).map_err(io)?;
    fs::rename(&tmp, &dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        io(e)
    })?;
    Ok((hash, size))
}

/// Hashes a stored blob again (detects bit rot or tampering).
pub(crate) fn blob_verify(dir: &Path, hash: &str) -> Result<bool, WsError> {
    if !valid_hash(hash) {
        return Ok(false);
    }
    let p = blob_path(dir, hash);
    if !p.is_file() {
        return Ok(false);
    }
    Ok(hash_file(&p)?.0 == hash)
}

pub fn hash_file(p: &Path) -> Result<(String, u64), WsError> {
    let mut f = fs::File::open(p).map_err(io)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        h.update(&buf[..n]);
    }
    Ok((hex(&h.finalize()), total))
}

fn io(e: std::io::Error) -> WsError {
    WsError::Storage(e.to_string())
}

fn clean_name(n: &str) -> Result<String, WsError> {
    let n = n.trim();
    if n.is_empty() || n.chars().count() > 255 || n.contains('/') || n.contains('\\') || n.contains('\0') || n == "." || n == ".." {
        return invalid("a file name is 1-255 characters without / \\ or NUL");
    }
    Ok(n.to_string())
}

fn mime_of(name: &str) -> &'static str {
    match name.rsplit('.').next().map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("txt") | Some("log") => "text/plain",
        Some("md") => "text/markdown",
        Some("json") => "application/json",
        Some("csv") => "text/csv",
        Some("html") | Some("htm") => "text/html",
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("zip") => "application/zip",
        Some("rs") | Some("ts") | Some("js") | Some("py") | Some("sh") | Some("toml") | Some("yaml") | Some("yml") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// Name with case, a copy suffix ("copy", "(1)", "- copy") and the extension's dot normalised: used only to *suggest* duplicates.
fn normalized_name(n: &str) -> String {
    let lower = n.to_lowercase();
    let (stem, ext) = match lower.rfind('.') {
        Some(i) if i > 0 => (lower[..i].to_string(), lower[i..].to_string()),
        _ => (lower.clone(), String::new()),
    };
    let mut s = stem.trim().to_string();
    loop {
        let before = s.clone();
        for suf in [" - copy", " copy", "_copy", "-copy"] {
            if let Some(x) = s.strip_suffix(suf) {
                s = x.trim().to_string();
            }
        }
        if s.ends_with(')') {
            if let Some(i) = s.rfind('(') {
                if s[i + 1..s.len() - 1].chars().all(|c| c.is_ascii_digit()) && i > 0 {
                    s = s[..i].trim().to_string();
                }
            }
        }
        if s == before {
            break;
        }
    }
    format!("{}{}", s, ext)
}

fn has_parent_dir(p: &Path) -> bool {
    p.components().any(|c| matches!(c, Component::ParentDir))
}

fn grant_of(r: &nexdra_memory::engine::Record) -> Option<Grant> {
    Some(Grant { id: r.id.clone(), root: PathBuf::from(r.body.get("root")?.as_str()?), writable: r.body.get("writable").and_then(|x| x.as_bool()).unwrap_or(false) })
}

impl Workspace {
    // ---- grants ------------------------------------------------------------------------------------------------------------------

    /// Lets the workspace read (and, if `writable`, write) below `root`. Local to this device: grants are not synchronised.
    pub fn grant_add(&self, actor: &Actor, root: &Path, writable: bool) -> Result<Grant, WsError> {
        if has_parent_dir(root) {
            return invalid("a folder grant may not contain ..");
        }
        let canon = fs::canonicalize(root).map_err(|e| WsError::Invalid(vec![format!("cannot use {}: {}", root.display(), e)]))?;
        if !canon.is_dir() {
            return invalid("a grant is a folder");
        }
        if canon.parent().is_none() {
            return Err(WsError::Refused("the root of the file system cannot be granted; choose a specific folder".into()));
        }
        let id = format!("grant:{}", &nexdra_kernel::checksum::sha256_hex(canon.to_string_lossy().as_bytes())[..16]);
        let prev = self.engine.get(&id)?.filter(|r| !r.deleted).map(|r| r.ver).unwrap_or(0);
        let body = Value::obj().with("root", Value::str(&canon.to_string_lossy())).with("writable", Value::Bool(writable)).with("at", Value::Num(now() as f64)).with("by", Value::str(&actor.id));
        let ev = self.event(actor, "grant_add", &[&id], "committed", Value::obj().with("writable", Value::Bool(writable)));
        self.commit(vec![NewRecord::new(NS_GRANT, "grant", SRC, body).id(&id).expect(prev), ev])?;
        Ok(Grant { id, root: canon, writable })
    }

    pub fn grants(&self) -> Result<Vec<Grant>, WsError> {
        Ok(self.engine.page_ns(NS_GRANT, None, 500)?.iter().filter(|r| !r.deleted).filter_map(grant_of).collect())
    }

    /// Withdraws a grant. Referenced files below it become unavailable; nothing is deleted.
    pub fn grant_revoke(&self, actor: &Actor, id: &str) -> Result<(), WsError> {
        if !self.grants()?.iter().any(|g| g.id == id) {
            return Err(WsError::NotFound(format!("grant {}", id)));
        }
        let ev = self.event(actor, "grant_revoke", &[id], "committed", Value::obj());
        self.commit(vec![NewRecord::tombstone(id), ev])?;
        Ok(())
    }

    /// The grant that allows `p` (canonical path, symlinks resolved) or an explanation of why none does.
    fn resolve_in_grant(&self, p: &Path, need_write: bool) -> Result<(PathBuf, Grant), WsError> {
        if has_parent_dir(p) {
            return Err(WsError::Refused("paths containing .. are refused".into()));
        }
        let canon = fs::canonicalize(p).map_err(|e| WsError::Invalid(vec![format!("cannot read {}: {}", p.display(), e)]))?;
        for g in self.grants()? {
            if canon.starts_with(&g.root) {
                if need_write && !g.writable {
                    return Err(WsError::Refused(format!("{} is inside a read-only grant", canon.display())));
                }
                return Ok((canon, g));
            }
        }
        Err(WsError::Refused(format!("{} is outside every granted folder; grant its folder first", p.display())))
    }

    // ---- assets ------------------------------------------------------------------------------------------------------------------

    /// One id per (file, number, device): two devices that change the same file while apart each keep their own revision.
    fn rev_id(&self, asset: &str, n: u64) -> String {
        format!("rev:{}:{:06}:{}", asset, n, self.device_id)
    }

    fn rev_record(&self, asset: &str, n: u64, sha: &str, size: u64, actor: &Actor) -> NewRecord {
        NewRecord::new(
            NS_REV,
            "rev",
            SRC,
            Value::obj()
                .with("asset", Value::str(asset))
                .with("n", Value::Num(n as f64))
                .with("sha256", Value::str(sha))
                .with("size", Value::Num(size as f64))
                .with("at", Value::Num(now() as f64))
                .with("by", Value::str(&actor.id)),
        )
        .id(&self.rev_id(asset, n))
        .expect(0)
    }

    fn check_folder(&self, project: &str, folder: Option<&str>) -> Result<(), WsError> {
        if let Some(f) = folder {
            match self.get_unscoped(f)? {
                Some(o) if o.ty == "folder" && o.project_id.as_deref() == Some(project) => {}
                _ => return invalid(format!("folder {} is not a folder of this project", f)),
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)] // asset constructors take each column explicitly
    fn new_asset(
        &self,
        actor: &Actor,
        project: &str,
        folder: Option<&str>,
        name: &str,
        storage: &str,
        sha: &str,
        size: u64,
        path: Option<(&Path, &str)>,
        op: &str,
        op_key: Option<&str>,
        source: &str,
    ) -> Result<Done, WsError> {
        if let Some(d) = self.replay(op_key)? {
            return Ok(d);
        }
        let name = clean_name(name)?;
        self.check_folder(project, folder)?;
        let mut fields = Value::obj()
            .with("name", Value::str(&name))
            .with("storage", Value::str(storage))
            .with("size", Value::Num(size as f64))
            .with("sha256", Value::str(sha))
            .with("mime", Value::str(mime_of(&name)))
            .with("state", Value::str("active"))
            .with("rev", Value::Num(1.0));
        if let Some(f) = folder {
            fields = fields.with("folder", Value::str(f));
        }
        if let Some((p, g)) = path {
            fields = fields.with("path", Value::str(&p.to_string_lossy())).with("grant", Value::str(g));
        }
        let n =
            NewObject { actor, ty: "file_asset", project_id: Some(project), fields, tags: vec![], label: if actor.kind == "user" { Label::UserConfirmed } else { Label::Observed }, source, op_key };
        self.validate_new(&n)?;
        let id = rid("fil");
        let rec = self.object_record(&id, "file_asset", Some(project), &n.fields, &[], n.label, source, actor, None).expect(0);
        let ev = self.event(actor, op, &[&id, project], "committed", Value::obj().with("sha256", Value::str(sha)).with("size", Value::Num(size as f64)).with("storage", Value::str(storage)));
        // only managed content has revisions: a referenced file is not ours to version
        let mut batch = vec![rec, ev];
        if storage == "managed" {
            batch.push(self.rev_record(&id, 1, sha, size, actor));
        }
        if let Some(o) = self.op_record(op_key, &id, 1) {
            batch.push(o);
        }
        let out = self.commit(batch)?;
        let back = self.get_unscoped(&id)?.ok_or_else(|| WsError::Unverified(id.clone()))?;
        if back.text("sha256") != sha {
            return Err(WsError::Unverified(format!("{} did not read back with its hash", id)));
        }
        Ok(Done { id, ver: out[0].ver, replayed: false })
    }

    /// Copies a file from a granted folder into the managed store. The hash and size are computed while copying and compared with the source
    /// afterwards, so a file that changed during the copy is refused instead of stored half-old, half-new.
    pub fn import_file(&self, i: Import) -> Result<Done, WsError> {
        if let Some(d) = self.replay(i.op_key)? {
            return Ok(d);
        }
        let (canon, _g) = self.resolve_in_grant(i.source, false)?;
        if !canon.is_file() {
            return invalid("only a file can be imported; import a folder file by file");
        }
        let name = canon.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let before = fs::metadata(&canon).map_err(io)?;
        let mut f = fs::File::open(&canon).map_err(io)?;
        let (sha, size) = blob_put(&self.dir, &mut f)?;
        let after = fs::metadata(&canon).map_err(io)?;
        if size != before.len() || size != after.len() || before.modified().ok() != after.modified().ok() {
            return Err(WsError::Conflict("the file changed while it was being imported; nothing was stored under its name, try again".into()));
        }
        self.new_asset(i.actor, i.project_id, i.folder, &name, "managed", &sha, size, None, "import_file", i.op_key, &format!("import:{}", canon.display()))
    }

    /// Records a file where it is. No bytes are copied, so the file is only as safe as its own location: it is not part of a backup.
    pub fn reference_file(&self, i: Import) -> Result<Done, WsError> {
        let (canon, g) = self.resolve_in_grant(i.source, false)?;
        if !canon.is_file() {
            return invalid("only a file can be referenced");
        }
        let name = canon.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let (sha, size) = hash_file(&canon)?;
        self.new_asset(i.actor, i.project_id, i.folder, &name, "reference", &sha, size, Some((&canon, &g.id)), "reference_file", i.op_key, &format!("reference:{}", canon.display()))
    }

    /// A new managed file from bytes the caller holds (a note exported to a file, generated output).
    pub fn create_content(&self, actor: &Actor, project: &str, folder: Option<&str>, name: &str, bytes: &[u8], op_key: Option<&str>) -> Result<Done, WsError> {
        if let Some(d) = self.replay(op_key)? {
            return Ok(d);
        }
        let (sha, size) = blob_put(&self.dir, &mut &bytes[..])?;
        self.new_asset(actor, project, folder, name, "managed", &sha, size, None, "create_content", op_key, &actor.id)
    }

    fn asset(&self, id: &str, scope: &Scope) -> Result<Object, WsError> {
        let o = self.get(id, scope)?;
        if o.ty != "file_asset" {
            return invalid(format!("{} is not a file", id));
        }
        Ok(o)
    }

    /// Changes fields of an asset together with `extra` records in one atomic batch, with its own audit operation name.
    #[allow(clippy::too_many_arguments)] // asset constructors take each column explicitly
    fn mutate_asset(&self, actor: &Actor, cur: &Object, patch: Vec<(&str, Value)>, op: &str, extra: Vec<NewRecord>, detail: Value, expect_ver: Option<u64>) -> Result<Done, WsError> {
        let mut fields = cur.fields.as_object().cloned().unwrap_or_default();
        for (k, v) in patch {
            if matches!(v, Value::Null) {
                fields.remove(k);
            } else {
                fields.insert(k.to_string(), v);
            }
        }
        let fields = Value::Obj(fields);
        self.schema("file_asset")?.validate(&fields, &|rid, t| self.exists_of(rid, t)).map_err(WsError::Invalid)?;
        let label = if actor.kind == "user" { Label::UserConfirmed } else { Label::Inferred };
        let rec = self
            .object_record(&cur.id, "file_asset", cur.project_id.as_deref(), &fields, &cur.tags, label, &actor.id, actor, Some((cur.created_at, cur.created_by.clone())))
            .expect(expect_ver.unwrap_or(cur.ver));
        let ev = self.event(actor, op, &[&cur.id], "committed", detail);
        let mut batch = vec![rec, ev];
        batch.extend(extra);
        let out = self.commit(batch)?;
        let back = self.get_unscoped(&cur.id)?.ok_or_else(|| WsError::Unverified(cur.id.clone()))?;
        if back.fields != fields {
            return Err(WsError::Unverified(format!("{} did not read back as written", cur.id)));
        }
        Ok(Done { id: cur.id.clone(), ver: out[0].ver, replayed: false })
    }

    /// Replaces the content of a managed file with a new revision (the old one stays available).
    pub fn replace_content(&self, actor: &Actor, id: &str, bytes: &[u8], expect_ver: Option<u64>, scope: &Scope) -> Result<Done, WsError> {
        let a = self.asset(id, scope)?;
        if a.text("storage") != "managed" {
            return Err(WsError::Refused("a referenced file is edited where it lives; only managed files get revisions here".into()));
        }
        if a.text("state") == "trashed" {
            return Err(WsError::Refused("the file is in the trash; restore it first".into()));
        }
        let (sha, size) = blob_put(&self.dir, &mut &bytes[..])?;
        let n = a.fields.get("rev").and_then(|x| x.as_i64()).unwrap_or(1) as u64 + 1;
        let patch = vec![("sha256", Value::str(&sha)), ("size", Value::Num(size as f64)), ("rev", Value::Num(n as f64))];
        self.mutate_asset(
            actor,
            &a,
            patch,
            "replace_content",
            vec![self.rev_record(id, n, &sha, size, actor)],
            Value::obj().with("revision", Value::Num(n as f64)).with("sha256", Value::str(&sha)),
            expect_ver,
        )
    }

    pub fn revisions(&self, id: &str, scope: &Scope) -> Result<Vec<Revision>, WsError> {
        self.asset(id, scope)?;
        let mut out = vec![];
        let mut after: Option<String> = None;
        loop {
            let page = self.engine.page_ns(NS_REV, after.as_deref(), 500)?;
            let n = page.len();
            for r in &page {
                if r.deleted || r.body.get("asset").and_then(|x| x.as_str()) != Some(id) {
                    continue;
                }
                out.push(Revision {
                    rid: r.id.clone(),
                    n: r.body.get("n").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
                    sha256: r.body.get("sha256").and_then(|x| x.as_str()).unwrap_or("").into(),
                    size: r.body.get("size").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
                    at: r.body.get("at").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
                    by: r.body.get("by").and_then(|x| x.as_str()).unwrap_or("").into(),
                });
            }
            match page.last() {
                Some(l) if n >= 500 => after = Some(l.id.clone()),
                _ => break,
            }
        }
        out.sort_by(|a, b| (a.n, a.at, &a.rid).cmp(&(b.n, b.at, &b.rid)));
        Ok(out)
    }

    /// Makes an earlier revision current again. This adds a new revision (history is never rewritten).
    pub fn restore_revision(&self, actor: &Actor, id: &str, n: u64, scope: &Scope) -> Result<Done, WsError> {
        let a = self.asset(id, scope)?;
        if a.text("storage") != "managed" {
            return Err(WsError::Refused("only managed files have revisions".into()));
        }
        let revs = self.revisions(id, scope)?;
        let Some(r) = revs.iter().find(|r| r.n == n) else { return Err(WsError::NotFound(format!("revision {} of {}", n, id))) };
        if !blob_verify(&self.dir, &r.sha256)? {
            return Err(WsError::Refused(format!("revision {} is damaged or missing in the blob store; it was not restored", n)));
        }
        let next = revs.iter().map(|r| r.n).max().unwrap_or(0) + 1;
        let patch = vec![("sha256", Value::str(&r.sha256)), ("size", Value::Num(r.size as f64)), ("rev", Value::Num(next as f64))];
        self.mutate_asset(
            actor,
            &a,
            patch,
            "restore_revision",
            vec![self.rev_record(id, next, &r.sha256, r.size, actor)],
            Value::obj().with("restored", Value::Num(n as f64)).with("new_revision", Value::Num(next as f64)),
            None,
        )
    }

    /// Content of a managed file (hash-checked) or of a referenced one that is still available and unchanged. Capped at `MAX_READ_BYTES`.
    pub fn read_content(&self, id: &str, scope: &Scope) -> Result<Vec<u8>, WsError> {
        let a = self.asset(id, scope)?;
        let size = a.fields.get("size").and_then(|x| x.as_i64()).unwrap_or(0) as u64;
        if size > MAX_READ_BYTES {
            return Err(WsError::Refused(format!("the file is {} bytes; read at most {} bytes at a time (export it instead)", size, MAX_READ_BYTES)));
        }
        let path = match a.text("storage") {
            "managed" => blob_path(&self.dir, a.text("sha256")),
            _ => self.reference_path(&a)?,
        };
        let mut b = vec![];
        fs::File::open(&path).map_err(io)?.read_to_end(&mut b).map_err(io)?;
        if nexdra_kernel::checksum::sha256_hex(&b) != a.text("sha256") {
            return Err(WsError::Unverified(format!("the content of {} does not match its recorded hash", id)));
        }
        Ok(b)
    }

    fn reference_path(&self, a: &Object) -> Result<PathBuf, WsError> {
        let g = a.text("grant");
        if !self.grants()?.iter().any(|x| x.id == g) {
            return Err(WsError::Refused("the folder grant for this file was revoked; the file is unavailable".into()));
        }
        let p = PathBuf::from(a.text("path"));
        if !p.is_file() {
            return Err(WsError::NotFound(format!("the file {} is no longer there", p.display())));
        }
        Ok(p)
    }

    pub fn rename_asset(&self, actor: &Actor, id: &str, new_name: &str, scope: &Scope) -> Result<Done, WsError> {
        let a = self.asset(id, scope)?;
        let name = clean_name(new_name)?;
        self.mutate_asset(
            actor,
            &a,
            vec![("name", Value::str(&name)), ("mime", Value::str(mime_of(&name)))],
            "rename_file",
            vec![],
            Value::obj().with("from", Value::str(a.text("name"))).with("to", Value::str(&name)),
            None,
        )
    }

    /// Moves a file to another folder of the same project (or to the project root). Referenced files are not moved on disk.
    pub fn move_asset(&self, actor: &Actor, id: &str, folder: Option<&str>, scope: &Scope) -> Result<Done, WsError> {
        let a = self.asset(id, scope)?;
        self.check_folder(a.project_id.as_deref().unwrap_or(""), folder)?;
        self.mutate_asset(
            actor,
            &a,
            vec![("folder", folder.map(Value::str).unwrap_or(Value::Null))],
            "move_file",
            vec![],
            Value::obj().with("from", Value::str(a.text("folder"))).with("to", Value::str(folder.unwrap_or(""))),
            None,
        )
    }

    /// A second file object with the same content. For managed files the blob is shared, so a copy costs no space.
    pub fn copy_asset(&self, actor: &Actor, id: &str, new_name: Option<&str>, folder: Option<&str>, scope: &Scope) -> Result<Done, WsError> {
        let a = self.asset(id, scope)?;
        let project = a.project_id.clone().unwrap_or_default();
        let name = new_name.map(String::from).unwrap_or_else(|| {
            let n = a.text("name");
            match n.rfind('.') {
                Some(i) if i > 0 => format!("{} copy{}", &n[..i], &n[i..]),
                _ => format!("{} copy", n),
            }
        });
        if a.text("storage") == "managed" {
            if !blob_verify(&self.dir, a.text("sha256"))? {
                return Err(WsError::Refused("the source content is damaged; it was not copied".into()));
            }
            let size = a.fields.get("size").and_then(|x| x.as_i64()).unwrap_or(0) as u64;
            self.new_asset(actor, &project, folder, &name, "managed", a.text("sha256"), size, None, "copy_file", None, &format!("copy:{}", id))
        } else {
            let bytes = self.read_content(id, scope)?;
            let (sha, size) = blob_put(&self.dir, &mut &bytes[..])?;
            self.new_asset(actor, &project, folder, &name, "managed", &sha, size, None, "copy_file", None, &format!("copy:{}", id))
        }
    }

    /// Moves a file to the trash. Nothing is removed: content and revisions stay until the trash is emptied on purpose.
    pub fn trash_asset(&self, actor: &Actor, id: &str, scope: &Scope) -> Result<Done, WsError> {
        let a = self.asset(id, scope)?;
        if a.text("state") == "trashed" {
            return Err(WsError::Conflict("the file is already in the trash".into()));
        }
        self.mutate_asset(actor, &a, vec![("state", Value::str("trashed")), ("trashed_at", Value::Num(now() as f64))], "trash_file", vec![], Value::obj(), None)
    }

    pub fn restore_asset(&self, actor: &Actor, id: &str, scope: &Scope) -> Result<Done, WsError> {
        let a = self.asset(id, scope)?;
        if a.text("state") != "trashed" {
            return Err(WsError::Conflict("the file is not in the trash".into()));
        }
        // A restore never silently replaces a live file of the same name in the same folder: it is refused with the colliding id.
        for o in self.siblings(&a)? {
            if o.id != a.id && o.text("state") == "active" && o.text("name") == a.text("name") {
                return Err(WsError::Conflict(format!("{} already uses the name '{}' in that folder; rename one of them first", o.id, a.text("name"))));
            }
        }
        self.mutate_asset(actor, &a, vec![("state", Value::str("active")), ("trashed_at", Value::Null)], "restore_file", vec![], Value::obj(), None)
    }

    fn siblings(&self, a: &Object) -> Result<Vec<Object>, WsError> {
        let f = crate::Filter { ty: Some("file_asset".into()), project_id: a.project_id.clone(), ..Default::default() };
        let mut out = vec![];
        let mut after: Option<String> = None;
        loop {
            let page = self.list(&f, &Scope::Workspace, after.as_deref(), 200)?;
            let Some(l) = page.last() else { break };
            after = Some(Workspace::cursor_after(&f, l));
            let full = page.len() == 200;
            out.extend(page.into_iter().filter(|o| o.text("folder") == a.text("folder")));
            if !full {
                break;
            }
        }
        Ok(out)
    }

    /// Permanently deletes a trashed file object and its revision records. `confirm` must equal the file id: a deliberate act, never a side
    /// effect. Blobs no longer referenced are removed later by `gc_blobs`. Referenced files on disk are never touched.
    pub fn purge_asset(&self, actor: &Actor, id: &str, confirm: &str, scope: &Scope) -> Result<usize, WsError> {
        let a = self.asset(id, scope)?;
        if confirm != id {
            return Err(WsError::Refused("permanent delete needs the file id as confirmation".into()));
        }
        if a.text("state") != "trashed" {
            return Err(WsError::Refused("only a file in the trash can be deleted permanently".into()));
        }
        let revs = self.revisions(id, scope)?;
        let ev = self.event(
            actor,
            "purge_file",
            &[id],
            "committed",
            Value::obj().with("name", Value::str(a.text("name"))).with("sha256", Value::str(a.text("sha256"))).with("revisions", Value::Num(revs.len() as f64)),
        );
        let mut batch: Vec<NewRecord> = revs.iter().map(|r| NewRecord::tombstone(&r.rid)).collect();
        batch.push(NewRecord::tombstone(id));
        batch.push(ev);
        // relations that touch the file go with it
        for e in self.relations(id, &Scope::Workspace)? {
            batch.push(NewRecord::tombstone(&nexdra_memory::graph::rel_id(&e.from, &e.rel, &e.to)));
        }
        self.commit(batch)?;
        if self.get_unscoped(id)?.is_some() {
            return Err(WsError::Unverified(format!("{} still exists after the delete", id)));
        }
        Ok(revs.len())
    }

    /// The permanent delete the approved plan runs: `purge_asset`, then removal of the stored bytes of THIS file's revisions, and only
    /// those, and only for hashes that no remaining revision (of any file) still uses. Nothing else in the blob store is looked at, so
    /// this is never a general clean-up (that stays `gc_blobs`, person-only). Files that were only referenced are never touched.
    /// Returns the removed and the kept (still shared) hashes.
    pub fn purge_asset_and_blobs(&self, actor: &Actor, id: &str, confirm: &str, scope: &Scope) -> Result<PurgeReport, WsError> {
        let a = self.asset(id, scope)?;
        let managed = a.text("storage") == "managed";
        let mut hashes: std::collections::BTreeSet<String> = self.revisions(id, scope)?.into_iter().map(|r| r.sha256).collect();
        if managed && !a.text("sha256").is_empty() {
            hashes.insert(a.text("sha256").to_string());
        }
        let revisions = self.purge_asset(actor, id, confirm, scope)?;
        let (mut removed, mut kept) = (vec![], vec![]);
        if managed {
            let live = self.live_hashes()?;
            for h in hashes.into_iter().filter(|h| valid_hash(h)) {
                if live.contains(&h) {
                    kept.push(h);
                    continue;
                }
                match fs::remove_file(blob_path(&self.dir, &h)) {
                    Ok(()) => removed.push(h),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(io(e)),
                }
            }
        }
        Ok(PurgeReport { revisions, blobs_removed: removed, blobs_kept: kept })
    }

    /// Writes a copy of a file into a writable granted folder. Never overwrites; the written file is hashed again and must match.
    pub fn export_asset(&self, actor: &Actor, id: &str, dest: &Path, scope: &Scope) -> Result<PathBuf, WsError> {
        let a = self.asset(id, scope)?;
        if has_parent_dir(dest) {
            return Err(WsError::Refused("paths containing .. are refused".into()));
        }
        let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let (cp, _g) = self.resolve_in_grant(parent, true)?;
        let fname = dest.file_name().ok_or_else(|| WsError::Invalid(vec!["the destination needs a file name".into()]))?;
        let target = cp.join(fname);
        if target.exists() {
            return Err(WsError::Conflict(format!("{} already exists; export never overwrites", target.display())));
        }
        let bytes = if a.fields.get("size").and_then(|x| x.as_i64()).unwrap_or(0) as u64 > MAX_READ_BYTES {
            // large files stream from the blob/reference path
            let src = if a.text("storage") == "managed" { blob_path(&self.dir, a.text("sha256")) } else { self.reference_path(&a)? };
            fs::copy(&src, &target).map_err(io)?;
            None
        } else {
            Some(self.read_content(id, scope)?)
        };
        if let Some(b) = bytes {
            let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(io)?;
            f.write_all(&b).map_err(io)?;
            f.sync_all().map_err(io)?;
        }
        let (h, _) = hash_file(&target)?;
        if h != a.text("sha256") {
            let _ = fs::remove_file(&target);
            return Err(WsError::Unverified("the exported file did not match the stored hash; it was removed".into()));
        }
        let ev = self.event(actor, "export_file", &[id], "committed", Value::obj().with("to", Value::str(&target.to_string_lossy())));
        self.commit(vec![ev])?;
        Ok(target)
    }

    // ---- integrity, duplicates, garbage ---------------------------------------------------------------------------------------------

    pub fn check_asset(&self, id: &str, scope: &Scope) -> Result<Integrity, WsError> {
        let a = self.asset(id, scope)?;
        let mk = |ok: bool, state: &str, detail: &str| Integrity { id: id.into(), ok, state: state.into(), detail: detail.into() };
        let sha = a.text("sha256").to_string();
        if a.text("storage") == "managed" {
            let p = blob_path(&self.dir, &sha);
            if !p.is_file() {
                return Ok(mk(false, "missing", "the content blob is missing from the store"));
            }
            if !blob_verify(&self.dir, &sha)? {
                return Ok(mk(false, "corrupt", "the content blob does not match its hash"));
            }
        } else {
            let p = match self.reference_path(&a) {
                Ok(p) => p,
                Err(WsError::Refused(m)) => return Ok(mk(false, "unavailable", &m)),
                Err(e) => return Ok(mk(false, "missing", &e.to_string())),
            };
            if hash_file(&p)?.0 != sha {
                return Ok(mk(false, "changed", "the file on disk has changed since it was recorded"));
            }
        }
        if a.text("state") == "trashed" {
            return Ok(mk(true, "trashed", "intact, in the trash"));
        }
        Ok(mk(true, "available", "intact"))
    }

    pub fn check_all(&self, project: Option<&str>, scope: &Scope) -> Result<Vec<Integrity>, WsError> {
        let mut out = vec![];
        for a in self.assets(project, scope)? {
            out.push(self.check_asset(&a.id, scope)?);
        }
        Ok(out)
    }

    pub fn assets(&self, project: Option<&str>, scope: &Scope) -> Result<Vec<Object>, WsError> {
        let f = crate::Filter { ty: Some("file_asset".into()), project_id: project.map(String::from), ..Default::default() };
        let mut out = vec![];
        let mut after: Option<String> = None;
        loop {
            let page = self.list(&f, scope, after.as_deref(), 200)?;
            let Some(l) = page.last() else { break };
            after = Some(Workspace::cursor_after(&f, l));
            let full = page.len() == 200;
            out.extend(page);
            if !full {
                break;
            }
        }
        Ok(out)
    }

    /// Suggests duplicates. Nothing is ever merged or deleted from here: the person decides.
    pub fn duplicates(&self, project: Option<&str>, scope: &Scope) -> Result<Vec<DuplicateGroup>, WsError> {
        let all: Vec<Object> = self.assets(project, scope)?.into_iter().filter(|a| a.text("state") == "active").collect();
        let mut by_hash: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut by_ns: BTreeMap<(String, u64), Vec<(String, String)>> = BTreeMap::new();
        let mut by_norm: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for a in &all {
            let size = a.fields.get("size").and_then(|x| x.as_i64()).unwrap_or(0) as u64;
            by_hash.entry(a.text("sha256").into()).or_default().push(a.id.clone());
            by_ns.entry((a.text("name").to_lowercase(), size)).or_default().push((a.id.clone(), a.text("sha256").into()));
            by_norm.entry(normalized_name(a.text("name"))).or_default().push((a.id.clone(), a.text("sha256").into()));
        }
        let mut out = vec![];
        let mut covered: std::collections::BTreeSet<String> = Default::default();
        for ids in by_hash.values().filter(|v| v.len() > 1) {
            covered.extend(ids.iter().cloned());
            out.push(DuplicateGroup { kind: "identical".into(), ids: ids.clone() });
        }
        for v in by_ns.values().filter(|v| v.len() > 1) {
            let distinct: std::collections::BTreeSet<&String> = v.iter().map(|x| &x.1).collect();
            if distinct.len() > 1 {
                out.push(DuplicateGroup { kind: "probable".into(), ids: v.iter().map(|x| x.0.clone()).collect() });
            }
        }
        for v in by_norm.values().filter(|v| v.len() > 1) {
            let ids: Vec<String> = v.iter().map(|x| x.0.clone()).collect();
            if ids.iter().all(|i| covered.contains(i)) && v.iter().map(|x| &x.1).collect::<std::collections::BTreeSet<_>>().len() == 1 {
                continue;
            }
            let probable = out.iter().any(|g| g.kind == "probable" && ids.iter().all(|i| g.ids.contains(i)));
            if !probable {
                out.push(DuplicateGroup { kind: "similar_name".into(), ids });
            }
        }
        Ok(out)
    }

    /// Hashes of every blob that a file or a revision still needs.
    fn live_hashes(&self) -> Result<std::collections::BTreeSet<String>, WsError> {
        let mut live = std::collections::BTreeSet::new();
        let mut after: Option<String> = None;
        loop {
            let page = self.engine.page_ns(NS_REV, after.as_deref(), 500)?;
            let n = page.len();
            for r in &page {
                if !r.deleted {
                    if let Some(h) = r.body.get("sha256").and_then(|x| x.as_str()) {
                        live.insert(h.to_string());
                    }
                }
            }
            match page.last() {
                Some(l) if n >= 500 => after = Some(l.id.clone()),
                _ => break,
            }
        }
        for a in self.assets(None, &Scope::Workspace)? {
            live.insert(a.text("sha256").to_string());
        }
        Ok(live)
    }

    /// Blobs nothing refers to (left by a purge or an interrupted import). With `delete` false nothing is removed. Blobs younger than
    /// `min_age_secs` are kept: an import may be between writing the blob and recording the file.
    pub fn gc_blobs(&self, delete: bool, min_age_secs: u64) -> Result<Vec<String>, WsError> {
        let live = self.live_hashes()?;
        let mut out = vec![];
        let root = self.dir.join("blobs");
        let Ok(shards) = fs::read_dir(&root) else { return Ok(out) };
        for s in shards.flatten() {
            let Ok(files) = fs::read_dir(s.path()) else { continue };
            for f in files.flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                if !valid_hash(&name) || live.contains(&name) {
                    continue;
                }
                let age = f.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map(|d| d.as_secs()).unwrap_or(0);
                if age < min_age_secs {
                    continue;
                }
                if delete {
                    fs::remove_file(f.path()).map_err(io)?;
                }
                out.push(name);
            }
        }
        out.sort();
        Ok(out)
    }

    /// Everything in the trash older than `retention_days`, listed (never removed automatically; the person empties the trash).
    pub fn trash_due(&self, retention_days: u64) -> Result<Vec<Object>, WsError> {
        let cutoff = now().saturating_sub(retention_days * 86_400_000);
        Ok(self.assets(None, &Scope::Workspace)?.into_iter().filter(|a| a.text("state") == "trashed" && (a.fields.get("trashed_at").and_then(|x| x.as_i64()).unwrap_or(0) as u64) <= cutoff).collect())
    }
}
