//! Artifact & Data Transfer Manager: the data plane (spec V1.1).
//!
//! Rule: the control plane (JSON messages and events) must never carry bulk data. Large
//! content is stored here and referred to by an abstract id, `artifact://<session>/<id>`,
//! never by a filesystem path. The manager maps ids to files inside its own root and
//! refuses anything else (no absolute paths, no traversal, no symlinks).
//!
//! Lifecycle: artifacts belong to a session and expire after a TTL since last access unless
//! pinned; closing a session deletes its artifacts. Reads are bounded and never load a whole
//! artifact. Integrity is checked with CRC-32 (accident detection only).
//!
//! Limits (see SECURITY.md): ids are unguessable-ish but are not capabilities; access is
//! mediated by session scoping. The line index is kept in memory and rebuilt lazily.

use crate::checksum::Crc32;
use crate::event::Event;
use crate::event_bus::EventBus;
use crate::json::{self, Value};
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const REF_PREFIX: &str = "artifact://";
const LINE_CHECKPOINT: u64 = 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum ArtifactError {
    Invalid(String),
    NotFound(String),
    AccessDenied(String),
    LimitExceeded(String),
    Io(String),
}

impl fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArtifactError::Invalid(m) => write!(f, "invalid artifact reference: {}", m),
            ArtifactError::NotFound(m) => write!(f, "artifact not found: {}", m),
            ArtifactError::AccessDenied(m) => write!(f, "artifact access denied: {}", m),
            ArtifactError::LimitExceeded(m) => write!(f, "artifact limit exceeded: {}", m),
            ArtifactError::Io(m) => write!(f, "artifact I/O error: {}", m),
        }
    }
}

fn io_err(e: io::Error) -> ArtifactError {
    ArtifactError::Io(e.to_string())
}

#[derive(Debug, Clone)]
pub struct ArtifactLimits {
    pub max_artifact_bytes: u64,
    pub max_store_bytes: u64,
    pub ttl: Duration,
    pub max_read_bytes: usize,
    pub max_read_lines: usize,
    pub max_line_bytes: usize,
}

impl Default for ArtifactLimits {
    fn default() -> Self {
        ArtifactLimits { max_artifact_bytes: 512 << 20, max_store_bytes: 2 << 30, ttl: Duration::from_secs(3600), max_read_bytes: 1 << 20, max_read_lines: 2000, max_line_bytes: 4096 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArtifactInfo {
    pub reference: String,
    pub session: String,
    pub id: String,
    pub size: u64,
    pub lines: u64,
    pub media_type: String,
    pub created: u64,
    pub last_access: u64,
    pub crc32: u32,
    pub pinned: bool,
}

impl ArtifactInfo {
    /// Small control-plane description: metadata and the reference, never content.
    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("ref", Value::str(&self.reference))
            .with("size", Value::Num(self.size as f64))
            .with("lines", Value::Num(self.lines as f64))
            .with("media_type", Value::str(&self.media_type))
            .with("crc32", Value::str(&format!("{:08x}", self.crc32)))
            .with("pinned", Value::Bool(self.pinned))
    }

    fn to_meta(&self) -> Value {
        self.to_json()
            .with("session", Value::str(&self.session))
            .with("id", Value::str(&self.id))
            .with("created", Value::Num(self.created as f64))
            .with("last_access", Value::Num(self.last_access as f64))
    }

    fn from_meta(v: &Value) -> Option<ArtifactInfo> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|x| x.to_string());
        let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).map(|x| x as u64);
        let session = s("session")?;
        let id = s("id")?;
        Some(ArtifactInfo {
            reference: format!("{}{}/{}", REF_PREFIX, session, id),
            session,
            id,
            size: n("size")?,
            lines: n("lines")?,
            media_type: s("media_type")?,
            created: n("created")?,
            last_access: n("last_access")?,
            crc32: u32::from_str_radix(&s("crc32")?, 16).ok()?,
            pinned: v.get("pinned").and_then(|x| x.as_bool()).unwrap_or(false),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LineRead {
    pub start_line: u64,
    pub lines: Vec<String>,
    pub total_lines: u64,
    pub has_more: bool,
    /// True when at least one returned line was cut at the per-line byte cap.
    pub line_truncated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub line: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchResult {
    pub hits: Vec<SearchHit>,
    pub scanned_lines: u64,
    pub more_matches: bool,
}

pub fn valid_session_id(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit()) && s.len() <= 64 && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn valid_artifact_id(s: &str) -> bool {
    s.len() == 36 && s.starts_with("art_") && s[4..].chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// Strict syntax check: exactly `artifact://<session>/<id>`. Returns (session, id).
pub fn parse_ref(reference: &str) -> Result<(String, String), ArtifactError> {
    let rest = reference.strip_prefix(REF_PREFIX).ok_or_else(|| ArtifactError::Invalid("must start with artifact://".into()))?;
    let mut parts = rest.split('/');
    let (session, id, extra) = (parts.next(), parts.next(), parts.next());
    match (session, id, extra) {
        (Some(s), Some(i), None) if valid_session_id(s) && valid_artifact_id(i) => Ok((s.to_string(), i.to_string())),
        _ => Err(ArtifactError::Invalid("expected artifact://<session>/<id>".into())),
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

fn new_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut a = RandomState::new().build_hasher();
    a.write_u64(ID_COUNTER.fetch_add(1, Ordering::Relaxed));
    a.write_u128(nanos);
    let h1 = a.finish();
    let mut b = RandomState::new().build_hasher();
    b.write_u64(h1);
    b.write_u32(std::process::id());
    format!("art_{:016x}{:016x}", h1, b.finish())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn push_capped(line: &mut Vec<u8>, data: &[u8], cap: usize) {
    let room = cap.saturating_sub(line.len());
    line.extend_from_slice(&data[..data.len().min(room)]);
}

/// Streams lines without ever buffering more than `cap` bytes of any single line.
/// The callback gets (1-based line number, capped bytes without the newline, full line length)
/// and returns false to stop. Returns the number of lines delivered.
fn scan_lines<R: Read>(r: R, cap: usize, mut f: impl FnMut(u64, &[u8], u64) -> bool) -> io::Result<u64> {
    let mut br = BufReader::with_capacity(64 * 1024, r);
    let mut line: Vec<u8> = Vec::new();
    let mut full: u64 = 0;
    let mut n: u64 = 0;
    loop {
        let buf = br.fill_buf()?;
        if buf.is_empty() {
            if full > 0 || !line.is_empty() {
                n += 1;
                let _ = f(n, &line, full);
            }
            return Ok(n);
        }
        match buf.iter().position(|&b| b == b'\n') {
            Some(i) => {
                push_capped(&mut line, &buf[..i], cap);
                full += i as u64;
                br.consume(i + 1);
                n += 1;
                let mut end = line.len();
                if end > 0 && line[end - 1] == b'\r' && full as usize == end {
                    end -= 1;
                }
                let keep_going = f(n, &line[..end], full);
                line.clear();
                full = 0;
                if !keep_going {
                    return Ok(n);
                }
            }
            None => {
                let l = buf.len();
                push_capped(&mut line, buf, cap);
                full += l as u64;
                br.consume(l);
            }
        }
    }
}

fn render_line(bytes: &[u8], full: u64) -> (String, bool) {
    let mut s = String::from_utf8_lossy(bytes).into_owned();
    let cut = full > bytes.len() as u64;
    if cut {
        s.push_str(&format!(" ...[{} more bytes]", full - bytes.len() as u64));
    }
    (s, cut)
}

pub struct ArtifactManager {
    base: PathBuf,
    bus: Arc<EventBus>,
    limits: ArtifactLimits,
    index: Mutex<HashMap<String, ArtifactInfo>>,
    line_index: Mutex<HashMap<String, Vec<u64>>>,
    reserved: AtomicU64,
}

impl ArtifactManager {
    /// Opens (or creates) the store. Leftovers of crashed writers (temporary files, data without
    /// metadata) are removed; complete artifacts are re-indexed.
    pub fn open(base: &Path, bus: Arc<EventBus>, limits: ArtifactLimits) -> Result<Arc<ArtifactManager>, ArtifactError> {
        fs::create_dir_all(base).map_err(io_err)?;
        let base = fs::canonicalize(base).map_err(io_err)?;
        let mut index = HashMap::new();
        for session_dir in fs::read_dir(&base).map_err(io_err)?.flatten() {
            let sp = session_dir.path();
            let sname = session_dir.file_name().to_string_lossy().into_owned();
            if !sp.is_dir() || !valid_session_id(&sname) {
                continue;
            }
            for f in fs::read_dir(&sp).map_err(io_err)?.flatten() {
                let p = f.path();
                let name = f.file_name().to_string_lossy().into_owned();
                if name.ends_with(".tmp") {
                    let _ = fs::remove_file(&p);
                } else if let Some(id) = name.strip_suffix(".json") {
                    let info = fs::read_to_string(&p)
                        .ok()
                        .and_then(|t| json::parse(&t).ok())
                        .and_then(|v| ArtifactInfo::from_meta(&v))
                        .filter(|i| i.session == sname && i.id == id && sp.join(format!("{}.bin", id)).is_file());
                    match info {
                        Some(i) => {
                            index.insert(i.reference.clone(), i);
                        }
                        None => {
                            let _ = fs::remove_file(&p);
                        }
                    }
                }
            }
            // data files without a metadata record belong to an interrupted write
            for f in fs::read_dir(&sp).map_err(io_err)?.flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                if let Some(id) = name.strip_suffix(".bin") {
                    if !index.contains_key(&format!("{}{}/{}", REF_PREFIX, sname, id)) {
                        let _ = fs::remove_file(f.path());
                    }
                }
            }
        }
        Ok(Arc::new(ArtifactManager { base, bus, limits, index: Mutex::new(index), line_index: Mutex::new(HashMap::new()), reserved: AtomicU64::new(0) }))
    }

    pub fn limits(&self) -> &ArtifactLimits {
        &self.limits
    }

    pub fn root(&self) -> &Path {
        &self.base
    }

    fn data_path(&self, session: &str, id: &str) -> PathBuf {
        self.base.join(session).join(format!("{}.bin", id))
    }

    fn meta_path(&self, session: &str, id: &str) -> PathBuf {
        self.base.join(session).join(format!("{}.json", id))
    }

    fn write_meta(&self, info: &ArtifactInfo) -> Result<(), ArtifactError> {
        let path = self.meta_path(&info.session, &info.id);
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json::to_string(&info.to_meta())).map_err(io_err)?;
        fs::rename(&tmp, &path).map_err(io_err)
    }

    fn emit(&self, t: &str, payload: Value) {
        let _ = self.bus.publish(Event::new(t, "artifact-manager", payload));
    }

    /// Resolves a reference for `session`. Another session's artifacts are never reachable.
    fn resolve(&self, session: &str, reference: &str) -> Result<(ArtifactInfo, PathBuf), ArtifactError> {
        let (rs, id) = parse_ref(reference)?;
        if rs != session {
            return Err(ArtifactError::AccessDenied("artifact belongs to another session".into()));
        }
        let info = lock(&self.index).get(reference).cloned().ok_or_else(|| ArtifactError::NotFound(reference.to_string()))?;
        let path = self.data_path(&rs, &id);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() => Ok((info, path)),
            Ok(_) => Err(ArtifactError::AccessDenied("artifact file is not a regular file".into())),
            Err(_) => Err(ArtifactError::NotFound(reference.to_string())),
        }
    }

    fn touch(&self, reference: &str) {
        let now = now_secs();
        let snapshot = {
            let mut idx = lock(&self.index);
            match idx.get_mut(reference) {
                Some(i) if now > i.last_access => {
                    let stale = now - i.last_access >= 30;
                    i.last_access = now;
                    if stale {
                        Some(i.clone())
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some(info) = snapshot {
            let _ = self.write_meta(&info);
        }
    }

    pub fn info(&self, session: &str, reference: &str) -> Result<ArtifactInfo, ArtifactError> {
        self.resolve(session, reference).map(|(i, _)| i)
    }

    pub fn usage(&self) -> (usize, u64) {
        let idx = lock(&self.index);
        (idx.len(), idx.values().map(|i| i.size).sum())
    }

    pub fn list(&self, session: &str) -> Vec<ArtifactInfo> {
        let mut v: Vec<ArtifactInfo> = lock(&self.index).values().filter(|i| i.session == session).cloned().collect();
        v.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
        v
    }

    /// Starts a streaming write. Nothing is visible until `finish`.
    pub fn writer(self: &Arc<Self>, session: &str, media_type: &str) -> Result<ArtifactWriter, ArtifactError> {
        if !valid_session_id(session) {
            return Err(ArtifactError::Invalid(format!("bad session id '{}'", session)));
        }
        if media_type.is_empty() || media_type.len() > 100 || media_type.chars().any(|c| c.is_control()) {
            return Err(ArtifactError::Invalid("bad media type".into()));
        }
        fs::create_dir_all(self.base.join(session)).map_err(io_err)?;
        let id = new_id();
        let tmp = self.base.join(session).join(format!("{}.tmp", id));
        let file = OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(io_err)?;
        Ok(ArtifactWriter {
            mgr: self.clone(),
            session: session.to_string(),
            id,
            media_type: media_type.to_string(),
            tmp,
            out: Some(BufWriter::with_capacity(64 * 1024, file)),
            size: 0,
            newlines: 0,
            last_byte: None,
            crc: Crc32::new(),
            finished: false,
        })
    }

    /// Convenience for small, already-in-memory content.
    pub fn save(self: &Arc<Self>, session: &str, media_type: &str, data: &[u8]) -> Result<ArtifactInfo, ArtifactError> {
        let mut w = self.writer(session, media_type)?;
        w.write(data)?;
        w.finish()
    }

    /// Moves a file produced by a module into the store. The file must be a regular file located
    /// directly inside `outbox` (no traversal, no links). The source is removed on success.
    pub fn ingest_file(self: &Arc<Self>, session: &str, outbox: &Path, file_name: &str, media_type: &str) -> Result<ArtifactInfo, ArtifactError> {
        if file_name.is_empty() || file_name.contains(['/', '\\', '\0']) || file_name == "." || file_name == ".." {
            return Err(ArtifactError::Invalid("outbox file name must be a plain file name".into()));
        }
        let outbox = fs::canonicalize(outbox).map_err(io_err)?;
        let source = outbox.join(file_name);
        let meta = fs::symlink_metadata(&source).map_err(|_| ArtifactError::NotFound(file_name.to_string()))?;
        if !meta.is_file() {
            return Err(ArtifactError::AccessDenied("outbox entry is not a regular file".into()));
        }
        let mut input = File::open(&source).map_err(io_err)?;
        let mut w = self.writer(session, media_type)?;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = input.read(&mut buf).map_err(io_err)?;
            if n == 0 {
                break;
            }
            w.write(&buf[..n])?;
        }
        let info = w.finish()?;
        let _ = fs::remove_file(&source);
        Ok(info)
    }

    pub fn read_range(&self, session: &str, reference: &str, offset: u64, len: usize) -> Result<Vec<u8>, ArtifactError> {
        let (info, path) = self.resolve(session, reference)?;
        let len = len.min(self.limits.max_read_bytes);
        let mut f = File::open(path).map_err(io_err)?;
        let end = offset.saturating_add(len as u64).min(info.size);
        let want = end.saturating_sub(offset.min(info.size)) as usize;
        f.seek(SeekFrom::Start(offset.min(info.size))).map_err(io_err)?;
        let mut buf = Vec::with_capacity(want);
        f.take(want as u64).read_to_end(&mut buf).map_err(io_err)?;
        self.touch(reference);
        Ok(buf)
    }

    fn checkpoints(&self, reference: &str, path: &Path) -> Result<Vec<u64>, ArtifactError> {
        if let Some(c) = lock(&self.line_index).get(reference) {
            return Ok(c.clone());
        }
        let mut f = File::open(path).map_err(io_err)?;
        let mut cps = vec![0u64];
        let (mut offset, mut line_no) = (0u64, 0u64);
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf).map_err(io_err)?;
            if n == 0 {
                break;
            }
            for (i, b) in buf[..n].iter().enumerate() {
                if *b == b'\n' {
                    line_no += 1;
                    if line_no % LINE_CHECKPOINT == 0 {
                        cps.push(offset + i as u64 + 1);
                    }
                }
            }
            offset += n as u64;
        }
        lock(&self.line_index).insert(reference.to_string(), cps.clone());
        Ok(cps)
    }

    /// Reads `count` lines starting at 1-based `start`. Cost is bounded by the checkpoint spacing.
    pub fn read_lines(&self, session: &str, reference: &str, start: u64, count: usize) -> Result<LineRead, ArtifactError> {
        if start == 0 {
            return Err(ArtifactError::Invalid("line numbers start at 1".into()));
        }
        let (info, path) = self.resolve(session, reference)?;
        let count = count.min(self.limits.max_read_lines);
        let mut out = LineRead { start_line: start, lines: Vec::new(), total_lines: info.lines, has_more: false, line_truncated: false };
        if start > info.lines || count == 0 {
            return Ok(out);
        }
        let cps = self.checkpoints(reference, &path)?;
        let k = (((start - 1) / LINE_CHECKPOINT) as usize).min(cps.len() - 1);
        let skip = (start - 1) - (k as u64) * LINE_CHECKPOINT;
        let mut f = File::open(&path).map_err(io_err)?;
        f.seek(SeekFrom::Start(cps[k])).map_err(io_err)?;
        let cap = self.limits.max_line_bytes;
        scan_lines(f, cap, |n, bytes, full| {
            if n <= skip {
                return true;
            }
            if out.lines.len() >= count {
                out.has_more = true;
                return false;
            }
            let (text, cut) = render_line(bytes, full);
            out.line_truncated |= cut;
            out.lines.push(text);
            true
        })
        .map_err(io_err)?;
        self.touch(reference);
        Ok(out)
    }

    pub fn tail(&self, session: &str, reference: &str, n: usize) -> Result<LineRead, ArtifactError> {
        let info = self.info(session, reference)?;
        let n = n.min(self.limits.max_read_lines).max(1) as u64;
        let start = info.lines.saturating_sub(n).saturating_add(1).max(1);
        self.read_lines(session, reference, start, n as usize)
    }

    /// Literal (not regex) search for any of `needles`, scanning as a stream.
    pub fn search(&self, session: &str, reference: &str, needles: &[String], case_insensitive: bool, max_matches: usize) -> Result<SearchResult, ArtifactError> {
        if needles.is_empty() || needles.iter().any(|n| n.is_empty()) {
            return Err(ArtifactError::Invalid("search needs at least one non-empty pattern".into()));
        }
        let (_, path) = self.resolve(session, reference)?;
        let max_matches = max_matches.clamp(1, self.limits.max_read_lines);
        let needles: Vec<String> = needles.iter().map(|n| if case_insensitive { n.to_lowercase() } else { n.clone() }).collect();
        let f = File::open(path).map_err(io_err)?;
        let mut res = SearchResult { hits: Vec::new(), scanned_lines: 0, more_matches: false };
        let cap = self.limits.max_line_bytes;
        scan_lines(f, cap, |n, bytes, full| {
            res.scanned_lines = n;
            let text = String::from_utf8_lossy(bytes);
            let hay = if case_insensitive { text.to_lowercase() } else { text.to_string() };
            if needles.iter().any(|p| hay.contains(p.as_str())) {
                if res.hits.len() >= max_matches {
                    res.more_matches = true;
                    return false;
                }
                let (t, _) = render_line(bytes, full);
                res.hits.push(SearchHit { line: n, text: t });
            }
            true
        })
        .map_err(io_err)?;
        self.touch(reference);
        Ok(res)
    }

    /// Re-reads the data and compares size and CRC-32 with the recorded values.
    pub fn verify(&self, session: &str, reference: &str) -> Result<bool, ArtifactError> {
        let (info, path) = self.resolve(session, reference)?;
        let mut f = File::open(path).map_err(io_err)?;
        let mut crc = Crc32::new();
        let mut size = 0u64;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf).map_err(io_err)?;
            if n == 0 {
                break;
            }
            crc.update(&buf[..n]);
            size += n as u64;
        }
        Ok(size == info.size && crc.finalize() == info.crc32)
    }

    pub fn pin(&self, session: &str, reference: &str, pinned: bool) -> Result<(), ArtifactError> {
        let (mut info, _) = self.resolve(session, reference)?;
        info.pinned = pinned;
        lock(&self.index).insert(reference.to_string(), info.clone());
        self.write_meta(&info)
    }

    fn remove(&self, info: &ArtifactInfo, reason: &str) {
        let _ = fs::remove_file(self.data_path(&info.session, &info.id));
        let _ = fs::remove_file(self.meta_path(&info.session, &info.id));
        lock(&self.index).remove(&info.reference);
        lock(&self.line_index).remove(&info.reference);
        self.emit("artifact.deleted", Value::obj().with("ref", Value::str(&info.reference)).with("reason", Value::str(reason)));
    }

    pub fn delete(&self, session: &str, reference: &str) -> Result<(), ArtifactError> {
        let (info, _) = self.resolve(session, reference)?;
        self.remove(&info, "explicit");
        Ok(())
    }

    /// Deletes every artifact of a session (called when the session is closed).
    pub fn delete_session(&self, session: &str) -> usize {
        let doomed: Vec<ArtifactInfo> = lock(&self.index).values().filter(|i| i.session == session).cloned().collect();
        for i in &doomed {
            self.remove(i, "session_closed");
        }
        let _ = fs::remove_dir(self.base.join(session));
        doomed.len()
    }

    /// Deletes a session's artifacts except the pinned ones (pinning is an explicit decision to keep one). Returns how many.
    pub fn delete_session_unpinned(&self, session: &str) -> usize {
        let doomed: Vec<ArtifactInfo> = lock(&self.index).values().filter(|i| i.session == session && !i.pinned).cloned().collect();
        for i in &doomed {
            self.remove(i, "session_closed");
        }
        let _ = fs::remove_dir(self.base.join(session)); // only succeeds when nothing is left (pinned ones stay)
        doomed.len()
    }

    /// Deletes unpinned artifacts not accessed for longer than the TTL. Returns how many.
    pub fn cleanup_expired(&self, now: u64) -> usize {
        let ttl = self.limits.ttl.as_secs();
        let doomed: Vec<ArtifactInfo> = lock(&self.index).values().filter(|i| !i.pinned && now.saturating_sub(i.last_access) > ttl).cloned().collect();
        for i in &doomed {
            self.remove(i, "ttl");
        }
        doomed.len()
    }

    pub fn cleanup_expired_now(&self) -> usize {
        self.cleanup_expired(now_secs())
    }
}

pub struct ArtifactWriter {
    mgr: Arc<ArtifactManager>,
    session: String,
    id: String,
    media_type: String,
    tmp: PathBuf,
    out: Option<BufWriter<File>>,
    size: u64,
    newlines: u64,
    last_byte: Option<u8>,
    crc: Crc32,
    finished: bool,
}

impl ArtifactWriter {
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Appends bytes. Fails (without silently dropping data) when a size limit would be exceeded.
    pub fn write(&mut self, data: &[u8]) -> Result<(), ArtifactError> {
        if data.is_empty() {
            return Ok(());
        }
        let limits = &self.mgr.limits;
        if self.size + data.len() as u64 > limits.max_artifact_bytes {
            return Err(ArtifactError::LimitExceeded(format!("artifact would exceed {} bytes", limits.max_artifact_bytes)));
        }
        let (count, bytes) = self.mgr.usage();
        let _ = count;
        let reserved = self.mgr.reserved.load(Ordering::SeqCst);
        if bytes + reserved + data.len() as u64 > limits.max_store_bytes {
            return Err(ArtifactError::LimitExceeded(format!("artifact store would exceed {} bytes", limits.max_store_bytes)));
        }
        let out = self.out.as_mut().ok_or_else(|| ArtifactError::Io("writer already finished".into()))?;
        out.write_all(data).map_err(io_err)?;
        self.mgr.reserved.fetch_add(data.len() as u64, Ordering::SeqCst);
        self.size += data.len() as u64;
        self.newlines += data.iter().filter(|&&b| b == b'\n').count() as u64;
        self.last_byte = data.last().copied();
        self.crc.update(data);
        Ok(())
    }

    pub fn finish(mut self) -> Result<ArtifactInfo, ArtifactError> {
        let mut out = self.out.take().ok_or_else(|| ArtifactError::Io("writer already finished".into()))?;
        out.flush().map_err(io_err)?;
        drop(out);
        let lines = self.newlines + if self.size > 0 && self.last_byte != Some(b'\n') { 1 } else { 0 };
        let now = now_secs();
        let info = ArtifactInfo {
            reference: format!("{}{}/{}", REF_PREFIX, self.session, self.id),
            session: self.session.clone(),
            id: self.id.clone(),
            size: self.size,
            lines,
            media_type: self.media_type.clone(),
            created: now,
            last_access: now,
            crc32: self.crc.finalize(),
            pinned: false,
        };
        let final_path = self.mgr.data_path(&self.session, &self.id);
        fs::rename(&self.tmp, &final_path).map_err(io_err)?;
        self.mgr.write_meta(&info)?;
        lock(&self.mgr.index).insert(info.reference.clone(), info.clone());
        self.mgr.reserved.fetch_sub(self.size, Ordering::SeqCst);
        self.finished = true;
        self.mgr.emit(
            "artifact.created",
            Value::obj()
                .with("ref", Value::str(&info.reference))
                .with("size", Value::Num(info.size as f64))
                .with("lines", Value::Num(info.lines as f64))
                .with("media_type", Value::str(&info.media_type)),
        );
        Ok(info)
    }
}

impl Drop for ArtifactWriter {
    fn drop(&mut self) {
        if !self.finished {
            self.out = None;
            let _ = fs::remove_file(&self.tmp);
            self.mgr.reserved.fetch_sub(self.size, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(tag: &str, limits: ArtifactLimits) -> (Arc<ArtifactManager>, Arc<EventBus>, PathBuf) {
        let d = std::env::temp_dir().join(format!("nexdra-art-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let bus = Arc::new(EventBus::new());
        (ArtifactManager::open(&d, bus.clone(), limits).unwrap(), bus, d)
    }

    fn numbered(n: usize) -> Vec<u8> {
        (1..=n).map(|i| format!("{}\n", i)).collect::<String>().into_bytes()
    }

    #[test]
    fn references_are_strict() {
        let good = format!("artifact://sess-1/{}", new_id());
        assert!(parse_ref(&good).is_ok());
        for bad in [
            "",
            "artifact://",
            "artifact://sess",
            "artifact://sess/",
            "/etc/passwd",
            "../../etc/passwd",
            "artifact://../art_00000000000000000000000000000000",
            "artifact://sess/../x",
            "artifact://sess/art_xyz",
            "artifact://sess/art_00000000000000000000000000000000/extra",
            "ARTIFACT://sess/art_00000000000000000000000000000000",
            "artifact://Sess/art_00000000000000000000000000000000",
            "artifact:///art_00000000000000000000000000000000",
            "file:///etc/passwd",
            "artifact://sess/art_0000000000000000000000000000000G",
        ] {
            assert!(parse_ref(bad).is_err(), "should reject {:?}", bad);
        }
    }

    #[test]
    fn ids_are_unique() {
        let ids: std::collections::HashSet<String> = (0..2000).map(|_| new_id()).collect();
        assert_eq!(ids.len(), 2000);
    }

    #[test]
    fn write_read_roundtrip_and_events_carry_no_content() {
        let (m, bus, _) = store("rt", ArtifactLimits::default());
        let info = m.save("s1", "text/plain", b"hello\nworld\n").unwrap();
        assert_eq!((info.size, info.lines), (12, 2));
        assert_eq!(m.read_range("s1", &info.reference, 0, 100).unwrap(), b"hello\nworld\n");
        assert_eq!(m.read_range("s1", &info.reference, 6, 3).unwrap(), b"wor");
        assert_eq!(m.read_range("s1", &info.reference, 1000, 3).unwrap(), b"");
        assert!(m.verify("s1", &info.reference).unwrap());
        let ev = bus.history_matching("artifact.created");
        assert_eq!(ev.len(), 1);
        assert!(!json::to_string(&ev[0].to_json()).contains("hello"));
    }

    #[test]
    fn line_counts_with_and_without_trailing_newline() {
        let (m, _, _) = store("lines", ArtifactLimits::default());
        assert_eq!(m.save("s", "t/p", b"a\nb").unwrap().lines, 2);
        assert_eq!(m.save("s", "t/p", b"a\nb\n").unwrap().lines, 2);
        assert_eq!(m.save("s", "t/p", b"").unwrap().lines, 0);
        assert_eq!(m.save("s", "t/p", b"\n").unwrap().lines, 1);
    }

    #[test]
    fn partial_reads_of_a_large_artifact() {
        let (m, _, _) = store("big", ArtifactLimits::default());
        let info = m.save("s", "text/plain", &numbered(10_000)).unwrap();
        assert_eq!(info.lines, 10_000);
        let r = m.read_lines("s", &info.reference, 5000, 1).unwrap();
        assert_eq!(r.lines, vec!["5000".to_string()]);
        let r = m.read_lines("s", &info.reference, 1023, 4).unwrap(); // crosses a checkpoint
        assert_eq!(r.lines, vec!["1023", "1024", "1025", "1026"]);
        assert!(r.has_more);
        let r = m.read_lines("s", &info.reference, 9999, 10).unwrap();
        assert_eq!(r.lines, vec!["9999", "10000"]);
        assert!(!r.has_more);
        assert!(m.read_lines("s", &info.reference, 10_001, 5).unwrap().lines.is_empty());
        assert!(m.read_lines("s", &info.reference, 0, 5).is_err());
        let t = m.tail("s", &info.reference, 3).unwrap();
        assert_eq!(t.lines, vec!["9998", "9999", "10000"]);
        assert_eq!(t.start_line, 9998);
    }

    #[test]
    fn read_lines_after_reopen_rebuilds_its_index() {
        let (m, bus, d) = store("reopen", ArtifactLimits::default());
        let info = m.save("s", "text/plain", &numbered(3000)).unwrap();
        drop(m);
        let m2 = ArtifactManager::open(&d, bus, ArtifactLimits::default()).unwrap();
        assert_eq!(m2.info("s", &info.reference).unwrap().lines, 3000);
        assert_eq!(m2.read_lines("s", &info.reference, 2500, 1).unwrap().lines, vec!["2500"]);
    }

    #[test]
    fn huge_lines_are_capped_and_flagged() {
        let (m, _, _) = store("hugeline", ArtifactLimits::default());
        let mut data = vec![b'x'; 1_000_000];
        data.extend_from_slice(b"\nshort\n");
        let info = m.save("s", "text/plain", &data).unwrap();
        let r = m.read_lines("s", &info.reference, 1, 2).unwrap();
        assert!(r.line_truncated);
        assert!(r.lines[0].len() < 4200 && r.lines[0].contains("more bytes"));
        assert_eq!(r.lines[1], "short");
    }

    #[test]
    fn search_finds_matches_with_line_numbers_and_stops_at_the_cap() {
        let (m, _, _) = store("search", ArtifactLimits::default());
        let mut text = String::new();
        for i in 1..=500 {
            text.push_str(&if i % 100 == 0 { format!("line {} ERROR boom\n", i) } else { format!("line {} ok\n", i) });
        }
        let info = m.save("s", "text/plain", text.as_bytes()).unwrap();
        let r = m.search("s", &info.reference, &["error".into(), "panic".into()], true, 3).unwrap();
        assert_eq!(r.hits.iter().map(|h| h.line).collect::<Vec<_>>(), vec![100, 200, 300]);
        assert!(r.more_matches);
        let r = m.search("s", &info.reference, &["error".into()], false, 10).unwrap();
        assert!(r.hits.is_empty(), "case-sensitive search must not match lowercase needle");
        assert!(m.search("s", &info.reference, &[], true, 3).is_err());
        assert!(m.search("s", &info.reference, &["".into()], true, 3).is_err());
    }

    #[test]
    fn sessions_are_isolated_and_missing_refs_reported() {
        let (m, _, _) = store("iso", ArtifactLimits::default());
        let a = m.save("alice", "text/plain", b"secret").unwrap();
        assert!(matches!(m.read_range("bob", &a.reference, 0, 10), Err(ArtifactError::AccessDenied(_))));
        assert!(matches!(m.read_lines("bob", &a.reference, 1, 1), Err(ArtifactError::AccessDenied(_))));
        assert!(matches!(m.delete("bob", &a.reference), Err(ArtifactError::AccessDenied(_))));
        let ghost = format!("artifact://alice/{}", new_id());
        assert!(matches!(m.info("alice", &ghost), Err(ArtifactError::NotFound(_))));
        assert!(matches!(m.info("alice", "../../etc/passwd"), Err(ArtifactError::Invalid(_))));
        assert!(m.list("bob").is_empty());
        assert_eq!(m.list("alice").len(), 1);
    }

    #[test]
    fn size_limits_fail_loudly_and_leave_nothing_behind() {
        let limits = ArtifactLimits { max_artifact_bytes: 100, max_store_bytes: 150, ..ArtifactLimits::default() };
        let (m, _, d) = store("limits", limits);
        let mut w = m.writer("s", "text/plain").unwrap();
        w.write(&[b'a'; 60]).unwrap();
        assert!(matches!(w.write(&[b'a'; 60]), Err(ArtifactError::LimitExceeded(_))));
        drop(w); // abandoned write
        assert_eq!(m.usage(), (0, 0));
        let leftovers = fs::read_dir(d.join("s")).unwrap().count();
        assert_eq!(leftovers, 0, "no temporary file may remain");
        // store-wide quota
        m.save("s", "t/p", &[b'a'; 90]).unwrap();
        assert!(matches!(m.save("s", "t/p", &[b'a'; 90]), Err(ArtifactError::LimitExceeded(_))));
    }

    #[test]
    fn ttl_cleanup_respects_pins_and_session_close_deletes_everything() {
        let (m, bus, d) = store("ttl", ArtifactLimits { ttl: Duration::from_secs(100), ..ArtifactLimits::default() });
        let a = m.save("s", "t/p", b"a").unwrap();
        let b = m.save("s", "t/p", b"b").unwrap();
        m.pin("s", &b.reference, true).unwrap();
        let now = now_secs();
        assert_eq!(m.cleanup_expired(now + 50), 0);
        assert_eq!(m.cleanup_expired(now + 500), 1);
        assert!(matches!(m.info("s", &a.reference), Err(ArtifactError::NotFound(_))));
        assert!(m.info("s", &b.reference).is_ok());
        assert!(!d.join("s").join(format!("{}.bin", a.id)).exists());
        assert_eq!(m.delete_session("s"), 1);
        assert_eq!(m.usage(), (0, 0));
        let reasons: Vec<String> = bus.history_matching("artifact.deleted").iter().map(|e| e.payload.get("reason").and_then(|v| v.as_str()).unwrap().to_string()).collect();
        assert_eq!(reasons, vec!["ttl", "session_closed"]);
    }

    #[test]
    fn reopening_removes_leftovers_of_interrupted_writes() {
        let (m, bus, d) = store("crash", ArtifactLimits::default());
        let ok = m.save("s", "t/p", b"complete").unwrap();
        drop(m);
        fs::write(d.join("s").join("art_00000000000000000000000000000001.tmp"), b"partial").unwrap();
        fs::write(d.join("s").join("art_00000000000000000000000000000002.bin"), b"no metadata").unwrap();
        let m2 = ArtifactManager::open(&d, bus, ArtifactLimits::default()).unwrap();
        assert_eq!(m2.usage().0, 1);
        assert_eq!(m2.read_range("s", &ok.reference, 0, 100).unwrap(), b"complete");
        let names: Vec<String> = fs::read_dir(d.join("s")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| n.starts_with(&ok.id)), "{:?}", names);
    }

    #[test]
    fn corruption_is_detected_by_verify() {
        let (m, _, d) = store("corrupt", ArtifactLimits::default());
        let info = m.save("s", "t/p", b"important data").unwrap();
        assert!(m.verify("s", &info.reference).unwrap());
        let p = d.join("s").join(format!("{}.bin", info.id));
        let mut bytes = fs::read(&p).unwrap();
        bytes[2] ^= 0xff;
        fs::write(&p, bytes).unwrap();
        assert!(!m.verify("s", &info.reference).unwrap());
    }

    #[test]
    fn ingest_only_accepts_plain_files_from_the_outbox() {
        let (m, _, d) = store("ingest", ArtifactLimits::default());
        let outbox = d.parent().unwrap().join(format!("nexdra-outbox-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outbox);
        fs::create_dir_all(outbox.join("sub")).unwrap();
        fs::write(outbox.join("out.py"), b"print('hi')\n").unwrap();
        let info = m.ingest_file("s", &outbox, "out.py", "text/x-python").unwrap();
        assert_eq!(m.read_range("s", &info.reference, 0, 100).unwrap(), b"print('hi')\n");
        assert!(!outbox.join("out.py").exists(), "source is moved");
        for bad in ["../x", "sub/x", "/etc/passwd", "", "..", "sub"] {
            assert!(m.ingest_file("s", &outbox, bad, "t/p").is_err(), "{:?}", bad);
        }
        #[cfg(unix)]
        {
            fs::write(d.join("target.txt"), b"outside").unwrap();
            crate::platform::create_symlink(&d.join("target.txt"), &outbox.join("link")).unwrap();
            assert!(m.ingest_file("s", &outbox, "link", "t/p").is_err(), "symlinks are refused");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_planted_symlink_in_the_store_is_not_followed() {
        let (m, _, d) = store("plant", ArtifactLimits::default());
        let info = m.save("s", "t/p", b"real").unwrap();
        let outside = d.parent().unwrap().join(format!("nexdra-outside-{}", std::process::id()));
        fs::write(&outside, b"OUTSIDE").unwrap();
        let p = d.join("s").join(format!("{}.bin", info.id));
        fs::remove_file(&p).unwrap();
        crate::platform::create_symlink(&outside, &p).unwrap();
        assert!(matches!(m.read_range("s", &info.reference, 0, 100), Err(ArtifactError::AccessDenied(_))));
    }
}
