//! Phase 1: the storage foundation. An append-only, segmented, checksummed journal; every record is the
//! authoritative copy of the information it carries. Catalog, lexical, vector and graph indexes are derived
//! from it and can always be rebuilt from it.
//!
//! Durability contract: `append` / `append_batch` return only after the frame is written and `sync_data` has
//! succeeded (profile `sync = true`, the default). A committed record therefore survives process kill and, on
//! storage that honours fsync, power loss. If the write or the sync fails nothing is acknowledged, and after a
//! failed sync the store stops accepting writes until it is reopened (the on-disk state is then unknown).
//! A frame that was only partly written (kill during `write`) is detected at open: it is copied to
//! `quarantine/` and then cut off, and the recovery report says how many bytes that was. Corruption in the
//! middle of a segment is never skipped silently: it is reported with segment and offset, and reads of the
//! damaged bytes fail with an error.
//!
//! Frame: `NXR1` | payload length u32 LE | CRC-32 of payload u32 LE | payload (JSON). Offsets are u64, so
//! segments and total size are not limited to 2 GiB; a read touches one frame, never a whole file.

use crate::util::{atomic_write, crc32, crc32_update, now_ms, sync_dir};
use nexdra_kernel::json::{self, Value};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

pub const MAGIC: &[u8; 4] = b"NXR1";
pub const HEADER: u64 = 12;
pub const FORMAT: u64 = 1;

#[derive(Clone, Debug)]
pub struct Profile {
    pub segment_bytes: u64,
    pub max_record_bytes: usize,
    pub sync: bool,
}

impl Profile {
    /// Desktop/server default: 64 MiB segments, 16 MiB records.
    pub fn standard() -> Profile {
        Profile { segment_bytes: 64 << 20, max_record_bytes: 16 << 20, sync: true }
    }
    /// Low-memory devices (Android Termux, ARM32): 8 MiB segments (bounded scan at open), 1 MiB records.
    pub fn mobile() -> Profile {
        Profile { segment_bytes: 8 << 20, max_record_bytes: 1 << 20, sync: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Addr {
    pub seg: u32,
    pub off: u64,
    pub len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Put,
    Del,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub seq: u64,
    pub id: String,
    pub ns: String,
    pub kind: String,
    pub ver: u64,
    pub op: Op,
    pub ts: u64,
    pub src: String,
    pub body: Value,
}

impl Entry {
    fn to_json(&self) -> Value {
        Value::obj()
            .with("seq", Value::Num(self.seq as f64))
            .with("id", Value::str(&self.id))
            .with("ns", Value::str(&self.ns))
            .with("kind", Value::str(&self.kind))
            .with("ver", Value::Num(self.ver as f64))
            .with("op", Value::str(if self.op == Op::Put { "put" } else { "del" }))
            .with("ts", Value::Num(self.ts as f64))
            .with("src", Value::str(&self.src))
            .with("body", self.body.clone())
    }
    fn from_json(v: &Value) -> Option<Entry> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|x| x.to_string());
        Some(Entry {
            seq: v.get("seq")?.as_i64()? as u64,
            id: s("id")?,
            ns: s("ns")?,
            kind: s("kind")?,
            ver: v.get("ver")?.as_i64()? as u64,
            op: match v.get("op")?.as_str()? {
                "put" => Op::Put,
                "del" => Op::Del,
                _ => return None,
            },
            ts: v.get("ts")?.as_i64()? as u64,
            src: s("src")?,
            body: v.get("body")?.clone(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct NewEntry {
    pub id: String,
    pub ns: String,
    pub kind: String,
    pub ver: u64,
    pub op: Op,
    pub src: String,
    pub body: Value,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Committed {
    pub seq: u64,
    pub addr: Addr,
}

/// A region of a segment that could not be read, with the reason. Never silent.
#[derive(Clone, Debug, PartialEq)]
pub struct Damage {
    pub seg: u32,
    pub off: u64,
    pub skipped: u64,
    pub reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct RecoveryReport {
    pub segments: usize,
    pub records_in_active: u64,
    /// Bytes of a half-written last frame that were copied to `quarantine/` and removed.
    pub torn_bytes_removed: u64,
    pub damage: Vec<Damage>,
    pub manifest_generation: u64,
    pub manifest_fallback: bool,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct VerifyReport {
    pub segments: usize,
    pub records: u64,
    pub bytes: u64,
    pub damage: Vec<Damage>,
    pub manifest_problems: Vec<String>,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.damage.is_empty() && self.manifest_problems.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub seg: u32,
    pub off: u64,
    pub seq: u64,
}

struct Inner {
    active_seg: u32,
    active: File,
    active_len: u64,
    next_seq: u64,
    gen: u64,
    sealed: Vec<SealedInfo>,
    poisoned: Option<String>,
}

#[derive(Clone, Debug)]
struct SealedInfo {
    id: u32,
    len: u64,
    crc: u32,
    first_seq: u64,
    last_seq: u64,
}

pub struct Store {
    dir: PathBuf,
    profile: Profile,
    inner: Mutex<Inner>,
    pub report: RecoveryReport,
    /// Test hook: 1 = the next write stops half way, 2 = the next sync fails.
    fault: AtomicU8,
    _lock: DirLock,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn seg_name(id: u32) -> String {
    format!("seg-{:08}.log", id)
}

struct DirLock {
    path: PathBuf,
    key: String,
}

fn held() -> &'static Mutex<HashSet<String>> {
    static H: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashSet::new()))
}

fn pid_alive(pid: u32) -> Option<bool> {
    if cfg!(any(target_os = "linux", target_os = "android")) && Path::new("/proc/self").exists() {
        Some(Path::new(&format!("/proc/{}", pid)).exists())
    } else {
        None
    }
}

/// When the process started (clock ticks since boot, field 22 of /proc/PID/stat). A process number alone is not an identity:
/// numbers are reused (on Android quickly, and from the start again after a reboot), so a leftover LOCK could name an unrelated live process.
fn proc_start(pid: u32) -> Option<u64> {
    let t = fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
    let after = &t[t.rfind(')')? + 1..]; // the command name may contain spaces and ')'
    after.split_whitespace().nth(19)?.parse().ok()
}

/// What the LOCK file says: the owner's process number and, when it was recorded, the owner's start time.
fn parse_owner(text: &str) -> Option<(u32, Option<u64>)> {
    let mut it = text.split_whitespace();
    let pid: u32 = it.next()?.parse().ok()?;
    Some((pid, it.next().and_then(|v| v.parse().ok())))
}

/// Some(true) = that very process is still running; Some(false) = gone, or the number now belongs to another process; None = cannot be checked.
fn owner_alive(pid: u32, started: Option<u64>) -> Option<bool> {
    let up = pid_alive(pid)?;
    if !up {
        return Some(false);
    }
    match (started, proc_start(pid)) {
        (Some(was), Some(now)) => Some(was == now),
        _ => Some(true), // an old-format lock (no start time) or an unreadable stat: keep the safe answer
    }
}

impl DirLock {
    fn acquire(dir: &Path) -> Result<DirLock, String> {
        let key = dir.display().to_string();
        if !lock(held()).insert(key.clone()) {
            return Err(format!("memory store {} is already open in this process", dir.display()));
        }
        let path = dir.join("LOCK");
        let me = std::process::id();
        let attempt = || OpenOptions::new().write(true).create_new(true).open(&path);
        let mut f = match attempt() {
            Ok(f) => f,
            Err(_) => {
                let owner = fs::read_to_string(&path).ok().and_then(|t| parse_owner(&t));
                match owner.map(|(p, st)| (p, owner_alive(p, st))) {
                    Some((p, Some(true))) if p != me => {
                        lock(held()).remove(&key);
                        return Err(format!("memory store {} is in use by process {}", dir.display(), p));
                    }
                    Some((_, None)) => {
                        lock(held()).remove(&key);
                        return Err("memory store lock exists and its owner cannot be checked on this platform; remove LOCK if no other process uses the store".into());
                    }
                    _ => {
                        let _ = fs::remove_file(&path); // owner is gone (crash): take over
                        match attempt() {
                            Ok(f) => f,
                            Err(e) => {
                                lock(held()).remove(&key);
                                return Err(format!("cannot lock memory store: {}", e));
                            }
                        }
                    }
                }
            }
        };
        let _ = match proc_start(me) {
            Some(st) => writeln!(f, "{} {}", me, st),
            None => writeln!(f, "{}", me),
        };
        Ok(DirLock { path, key })
    }
}

impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        lock(held()).remove(&self.key);
    }
}

fn encode(e: &Entry, max: usize) -> Result<Vec<u8>, String> {
    let payload = json::to_string(&e.to_json()).into_bytes();
    if payload.len() > max {
        return Err(format!("record of {} bytes exceeds the limit of {} bytes (store large content as a referenced artifact)", payload.len(), max));
    }
    let mut out = Vec::with_capacity(payload.len() + HEADER as usize);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32(&payload).to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

enum Frame {
    Ok(Entry, u64),
    /// The bytes at this position are not a valid frame (bad magic/length/CRC/payload).
    Bad(String),
    /// The frame is cut off by the end of the file.
    Short,
}

fn read_frame<R: Read>(r: &mut R, pos: u64, size: u64, max: usize) -> std::io::Result<Frame> {
    if size - pos < HEADER {
        return Ok(Frame::Short);
    }
    let mut h = [0u8; 12];
    r.read_exact(&mut h)?;
    if &h[..4] != MAGIC {
        return Ok(Frame::Bad("bad frame marker".into()));
    }
    let len = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as u64;
    if len as usize > max.max(1 << 20) * 16 {
        return Ok(Frame::Bad(format!("implausible length {}", len)));
    }
    if pos + HEADER + len > size {
        return Ok(Frame::Short);
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload)?;
    let want = u32::from_le_bytes([h[8], h[9], h[10], h[11]]);
    if crc32(&payload) != want {
        return Ok(Frame::Bad("checksum mismatch".into()));
    }
    let text = match std::str::from_utf8(&payload) {
        Ok(t) => t,
        Err(_) => return Ok(Frame::Bad("payload is not UTF-8".into())),
    };
    match json::parse(text).ok().as_ref().and_then(Entry::from_json) {
        Some(e) => Ok(Frame::Ok(e, HEADER + len)),
        None => Ok(Frame::Bad("payload is not a record".into())),
    }
}

/// Finds the next offset after `from` where a complete, checksum-valid frame starts.
fn find_next_frame(f: &mut File, from: u64, size: u64, max: usize) -> std::io::Result<Option<u64>> {
    let mut pos = from + 1;
    let mut buf = vec![0u8; 1 << 16];
    while pos + HEADER <= size {
        f.seek(SeekFrom::Start(pos))?;
        let n = f.read(&mut buf)?;
        if n < 4 {
            break;
        }
        for i in 0..=(n - 4) {
            if &buf[i..i + 4] == MAGIC {
                let cand = pos + i as u64;
                f.seek(SeekFrom::Start(cand))?;
                let mut r = BufReader::new(&mut *f);
                if let Frame::Ok(..) = read_frame(&mut r, cand, size, max)? {
                    return Ok(Some(cand));
                }
            }
        }
        pos += (n - 3) as u64;
    }
    Ok(None)
}

pub struct ScanEnd {
    /// Offset just after the last good frame (or the end of the readable data).
    pub end: u64,
    /// Trailing bytes that form an incomplete or unreadable tail with nothing valid after them.
    pub tail_bytes: u64,
    pub damage: Vec<Damage>,
    pub records: u64,
    pub last_seq: Option<u64>,
    pub first_seq: Option<u64>,
}

fn scan_file(path: &Path, seg: u32, from: u64, limit: Option<u64>, max: usize, f: &mut dyn FnMut(Addr, Entry) -> bool) -> Result<ScanEnd, String> {
    let io = |e: std::io::Error| format!("{}: {}", path.display(), e);
    let mut file = File::open(path).map_err(io)?;
    let size = file.metadata().map_err(io)?.len().min(limit.unwrap_or(u64::MAX));
    let mut end = ScanEnd { end: from, tail_bytes: 0, damage: vec![], records: 0, last_seq: None, first_seq: None };
    let mut pos = from;
    file.seek(SeekFrom::Start(pos)).map_err(io)?;
    let mut r = BufReader::with_capacity(1 << 16, file.try_clone().map_err(io)?);
    while pos < size {
        match read_frame(&mut r, pos, size, max).map_err(io)? {
            Frame::Ok(e, n) => {
                end.records += 1;
                end.first_seq.get_or_insert(e.seq);
                end.last_seq = Some(e.seq);
                let go = f(Addr { seg, off: pos, len: (n - HEADER) as u32 }, e);
                pos += n;
                end.end = pos;
                if !go {
                    return Ok(end);
                }
            }
            Frame::Short => {
                end.tail_bytes = size - pos;
                break;
            }
            Frame::Bad(why) => {
                match find_next_frame(&mut file, pos, size, max).map_err(io)? {
                    Some(next) => {
                        end.damage.push(Damage { seg, off: pos, skipped: next - pos, reason: why });
                        pos = next;
                        r = BufReader::with_capacity(1 << 16, file.try_clone().map_err(io)?);
                        r.seek(SeekFrom::Start(pos)).map_err(io)?;
                    }
                    None => {
                        // Nothing valid follows: an unreadable tail. Reported as damage by the caller if it is not the active segment.
                        end.tail_bytes = size - pos;
                        end.damage.push(Damage { seg, off: pos, skipped: size - pos, reason: format!("{} (no valid record follows)", why) });
                        break;
                    }
                }
            }
        }
    }
    Ok(end)
}

fn manifest_body(gen: u64, next_seq: u64, active: u32, sealed: &[SealedInfo]) -> Value {
    let segs: Vec<Value> = sealed
        .iter()
        .map(|s| {
            Value::obj()
                .with("id", Value::Num(s.id as f64))
                .with("len", Value::Num(s.len as f64))
                .with("crc", Value::Num(s.crc as f64))
                .with("first_seq", Value::Num(s.first_seq as f64))
                .with("last_seq", Value::Num(s.last_seq as f64))
        })
        .collect();
    Value::obj()
        .with("format", Value::Num(FORMAT as f64))
        .with("gen", Value::Num(gen as f64))
        .with("next_seq", Value::Num(next_seq as f64))
        .with("active", Value::Num(active as f64))
        .with("written", Value::Num(now_ms() as f64))
        .with("sealed", Value::Arr(segs))
}

fn with_checksum(body: Value) -> String {
    let c = crc32(json::to_string(&body).as_bytes());
    json::to_string(&body.with("checksum", Value::Num(c as f64)))
}

fn verify_checksum(text: &str) -> Option<Value> {
    let v = json::parse(text).ok()?;
    let want = v.get("checksum")?.as_i64()? as u32;
    let mut o = v.as_object()?.clone();
    o.remove("checksum");
    (crc32(json::to_string(&Value::Obj(o)).as_bytes()) == want).then_some(v)
}

struct Manifest {
    gen: u64,
    next_seq: u64,
    sealed: Vec<SealedInfo>,
}

fn parse_manifest(v: &Value) -> Option<Manifest> {
    let mut sealed = vec![];
    for s in v.get("sealed")?.as_array()? {
        sealed.push(SealedInfo {
            id: s.get("id")?.as_i64()? as u32,
            len: s.get("len")?.as_i64()? as u64,
            crc: s.get("crc")?.as_i64()? as u32,
            first_seq: s.get("first_seq")?.as_i64()? as u64,
            last_seq: s.get("last_seq")?.as_i64()? as u64,
        });
    }
    Some(Manifest { gen: v.get("gen")?.as_i64()? as u64, next_seq: v.get("next_seq")?.as_i64()? as u64, sealed })
}

impl Store {
    pub fn open(dir: &Path, profile: Profile) -> Result<Store, String> {
        fs::create_dir_all(dir.join("journal")).map_err(|e| format!("memory store: {}", e))?;
        let dir = fs::canonicalize(dir).map_err(|e| e.to_string())?;
        let lock = DirLock::acquire(&dir)?;
        let jdir = dir.join("journal");
        let mut report = RecoveryReport::default();

        // 1. Manifest: the newest generation whose checksum verifies.
        let mut gens: Vec<(u64, PathBuf)> = fs::read_dir(&jdir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.strip_prefix("manifest-").and_then(|r| r.strip_suffix(".json")).and_then(|g| g.parse::<u64>().ok()).map(|g| (g, e.path()))
            })
            .collect();
        gens.sort_by_key(|g| std::cmp::Reverse(g.0));
        let mut manifest: Option<Manifest> = None;
        for (i, (g, p)) in gens.iter().enumerate() {
            match fs::read_to_string(p).ok().and_then(|t| verify_checksum(&t)).as_ref().and_then(parse_manifest) {
                Some(m) => {
                    if i > 0 {
                        report.manifest_fallback = true;
                        report.notes.push(format!("newer manifest generation(s) were unreadable; using generation {}", g));
                    }
                    manifest = Some(m);
                    break;
                }
                None => report.notes.push(format!("manifest generation {} failed its checksum", g)),
            }
        }

        // 1b. An interrupted purge leaves `*.purge-tmp` (old segment still intact: discard the partial copy) or
        // `*.purge-old` (the rewritten segment is already in place: destroy the old bytes and re-seal from the file).
        let mut reseal: Vec<u32> = vec![];
        let mut leftovers: Vec<String> = fs::read_dir(&jdir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".purge-tmp") || n.ends_with(".purge-old"))
            .collect();
        leftovers.sort();
        let id_of = |base: &str| base.strip_prefix("seg-").and_then(|r| r.strip_suffix(".log")).and_then(|x| x.parse::<u32>().ok());
        for n in leftovers.iter().filter(|n| n.ends_with(".purge-old")) {
            let base = n.trim_end_matches(".purge-old");
            let (seg, old, tmp) = (jdir.join(base), jdir.join(n), jdir.join(format!("{}.purge-tmp", base)));
            if !seg.exists() {
                // Crash between the two renames: the old bytes are the only copy unless the finished copy exists.
                if tmp.exists() {
                    fs::rename(&tmp, &seg).map_err(|e| e.to_string())?;
                    report.notes.push(format!("{}: the finished rewritten segment was moved into place", base));
                } else {
                    fs::rename(&old, &seg).map_err(|e| e.to_string())?;
                    report.notes.push(format!("{}: the purge had not produced a new segment; the original was restored (repeat the purge)", base));
                    continue;
                }
            }
            if let Some(id) = id_of(base) {
                reseal.push(id);
            }
            let _ = shred(&old);
            report.notes.push(format!("{}: bytes left by an interrupted purge were overwritten and removed", n));
        }
        for n in leftovers.iter().filter(|n| n.ends_with(".purge-tmp")) {
            let p = jdir.join(n);
            if p.exists() {
                let _ = shred(&p);
                report.notes.push(format!("{}: an unfinished purge copy was destroyed", n));
            }
        }

        // 2. Segments actually on disk are authoritative.
        let mut ids: Vec<u32> = fs::read_dir(&jdir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().to_string_lossy().strip_prefix("seg-").and_then(|r| r.strip_suffix(".log")).and_then(|n| n.parse().ok()))
            .collect();
        ids.sort();
        let (mut gen, mut sealed, mut next_seq) = manifest.as_ref().map(|m| (m.gen, m.sealed.clone(), m.next_seq)).unwrap_or((0, vec![], 1));
        report.manifest_generation = gen;
        if manifest.is_none() && !ids.is_empty() {
            report.notes.push("no valid manifest: rebuilt from the segments on disk".into());
        }
        report.segments = ids.len();

        let active_id = ids.last().copied().unwrap_or(1);
        // Sealed segments: cheap checks only (existence, length); full checksums are `verify()`.
        for s in &sealed {
            let p = jdir.join(seg_name(s.id));
            match fs::metadata(&p) {
                Ok(m) if m.len() == s.len => {}
                Ok(m) => report.damage.push(Damage {
                    seg: s.id,
                    off: s.len.min(m.len()),
                    skipped: s.len.abs_diff(m.len()),
                    reason: format!("sealed segment length is {} but the manifest says {}", m.len(), s.len),
                }),
                Err(_) => report.damage.push(Damage { seg: s.id, off: 0, skipped: s.len, reason: "sealed segment is missing".into() }),
            }
        }
        for id in &reseal {
            let p = jdir.join(seg_name(*id));
            let end = scan_file(&p, *id, 0, None, profile.max_record_bytes, &mut |_, _| true)?;
            let mut crc = 0u32;
            let len = hash_file(&p, &mut crc)?;
            let info = SealedInfo { id: *id, len, crc, first_seq: end.first_seq.unwrap_or(0), last_seq: end.last_seq.unwrap_or(0) };
            match sealed.iter_mut().find(|s| s.id == *id) {
                Some(s) => *s = info,
                None => sealed.push(info),
            }
            report.damage.retain(|d| d.seg != *id);
        }
        let known: HashSet<u32> = sealed.iter().map(|s| s.id).collect();
        // Segments on disk older than the active one but absent from the manifest (manifest fell back): adopt them.
        for id in ids.iter().filter(|i| **i != active_id && !known.contains(i)) {
            let p = jdir.join(seg_name(*id));
            let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let end = scan_file(&p, *id, 0, None, profile.max_record_bytes, &mut |_, _| true)?;
            let mut crc = 0u32;
            hash_file(&p, &mut crc)?;
            report.damage.extend(end.damage.clone());
            report.notes.push(format!("segment {} was not in the manifest and was adopted", id));
            sealed.push(SealedInfo { id: *id, len: size, crc, first_seq: end.first_seq.unwrap_or(0), last_seq: end.last_seq.unwrap_or(0) });
            next_seq = next_seq.max(end.last_seq.map(|s| s + 1).unwrap_or(0));
        }
        sealed.sort_by_key(|s| s.id);

        // 3. The active segment: scan it, cut a torn tail (after quarantining it).
        let apath = jdir.join(seg_name(active_id));
        if !apath.exists() {
            File::create(&apath).map_err(|e| e.to_string())?;
            sync_dir(&jdir);
        }
        let end = scan_file(&apath, active_id, 0, None, profile.max_record_bytes, &mut |_, _| true)?;
        let size = fs::metadata(&apath).map_err(|e| e.to_string())?.len();
        report.records_in_active = end.records;
        let (mut damage_mid, mut tail) = (vec![], end.tail_bytes);
        for d in &end.damage {
            if d.off + d.skipped >= size && tail > 0 {
                continue; // the unreadable tail is handled as a tail below
            }
            damage_mid.push(d.clone());
        }
        if tail > 0 {
            let cut = size - tail;
            let q = dir.join("quarantine");
            fs::create_dir_all(&q).map_err(|e| e.to_string())?;
            let mut data = vec![0u8; tail as usize];
            let mut f = File::open(&apath).map_err(|e| e.to_string())?;
            f.seek(SeekFrom::Start(cut)).and_then(|_| f.read_exact(&mut data)).map_err(|e| e.to_string())?;
            atomic_write(&q.join(format!("seg-{:08}.tail-{}.bin", active_id, now_ms())), &data).map_err(|e| e.to_string())?;
            OpenOptions::new().write(true).open(&apath).and_then(|f| f.set_len(cut).and_then(|_| f.sync_all())).map_err(|e| e.to_string())?;
            report.torn_bytes_removed = tail;
            report.notes.push(format!("{} bytes of an incomplete last record in segment {} were copied to quarantine/ and removed", tail, active_id));
            tail = 0;
        }
        let _ = tail;
        report.damage.extend(damage_mid);
        if let Some(l) = end.last_seq {
            next_seq = next_seq.max(l + 1);
        } else if next_seq <= 1 && !sealed.is_empty() {
            next_seq = sealed.iter().map(|s| s.last_seq + 1).max().unwrap_or(1);
        }
        let len = fs::metadata(&apath).map_err(|e| e.to_string())?.len();
        let active = OpenOptions::new().append(true).open(&apath).map_err(|e| e.to_string())?;
        if manifest.is_none() || gen == 0 || !reseal.is_empty() {
            gen += 1;
            let body = manifest_body(gen, next_seq, active_id, &sealed);
            atomic_write(&jdir.join(format!("manifest-{:08}.json", gen)), with_checksum(body).as_bytes()).map_err(|e| e.to_string())?;
            report.manifest_generation = gen;
        }
        Ok(Store { dir, profile, inner: Mutex::new(Inner { active_seg: active_id, active, active_len: len, next_seq, gen, sealed, poisoned: None }), report, fault: AtomicU8::new(0), _lock: lock })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn profile(&self) -> &Profile {
        &self.profile
    }
    fn jdir(&self) -> PathBuf {
        self.dir.join("journal")
    }
    fn seg_path(&self, id: u32) -> PathBuf {
        self.jdir().join(seg_name(id))
    }

    /// Test hook for crash/failure simulation (see `fault`).
    pub fn inject_fault(&self, kind: u8) {
        self.fault.store(kind, Ordering::SeqCst);
    }

    pub fn append(&self, e: NewEntry) -> Result<Committed, String> {
        Ok(self.append_batch(vec![e])?.remove(0))
    }

    /// Writes all entries as consecutive frames and syncs once. All of them are acknowledged or none is.
    pub fn append_batch(&self, entries: Vec<NewEntry>) -> Result<Vec<Committed>, String> {
        if entries.is_empty() {
            return Ok(vec![]);
        }
        let mut g = lock(&self.inner);
        if let Some(why) = &g.poisoned {
            return Err(format!("store is closed for writing after a failure ({}); reopen it", why));
        }
        let ts = now_ms();
        let mut seq = g.next_seq;
        let mut buf: Vec<u8> = vec![];
        let mut spans = vec![];
        for n in &entries {
            let e = Entry { seq, id: n.id.clone(), ns: n.ns.clone(), kind: n.kind.clone(), ver: n.ver, op: n.op, ts, src: n.src.clone(), body: n.body.clone() };
            let frame = encode(&e, self.profile.max_record_bytes)?;
            spans.push((seq, buf.len() as u64, (frame.len() as u64 - HEADER) as u32));
            buf.extend_from_slice(&frame);
            seq += 1;
        }
        if g.active_len > 0 && g.active_len + buf.len() as u64 > self.profile.segment_bytes {
            self.rotate(&mut g)?;
        }
        let base = g.active_len;
        let fault = self.fault.swap(0, Ordering::SeqCst);
        let wrote = if fault == 1 { g.active.write_all(&buf[..buf.len() / 2]).and_then(|_| Err(std::io::Error::other("injected write failure"))) } else { g.active.write_all(&buf) };
        if let Err(e) = wrote {
            // Nothing was acknowledged. Try to remove the partial frame so the store stays usable.
            let rolled = OpenOptions::new().write(true).open(self.seg_path(g.active_seg)).and_then(|f| f.set_len(base).and_then(|_| f.sync_all())).is_ok();
            if !rolled {
                g.poisoned = Some(format!("write failed: {}", e));
            }
            return Err(format!("write failed, nothing was stored: {}", e));
        }
        if self.profile.sync {
            let r = if fault == 2 { Err(std::io::Error::other("injected sync failure")) } else { g.active.sync_data() };
            if let Err(e) = r {
                g.poisoned = Some(format!("sync failed: {}", e));
                return Err(format!("sync failed, the records are not acknowledged: {}", e));
            }
        }
        g.active_len = base + buf.len() as u64;
        g.next_seq = seq;
        let seg = g.active_seg;
        Ok(spans.into_iter().map(|(s, off, len)| Committed { seq: s, addr: Addr { seg, off: base + off, len } }).collect())
    }

    fn rotate(&self, g: &mut Inner) -> Result<(), String> {
        g.active.sync_all().map_err(|e| e.to_string())?;
        let id = g.active_seg;
        let path = self.seg_path(id);
        let mut crc = 0u32;
        let len = hash_file(&path, &mut crc)?;
        let end = scan_file(&path, id, 0, None, self.profile.max_record_bytes, &mut |_, _| true)?;
        g.sealed.push(SealedInfo { id, len, crc, first_seq: end.first_seq.unwrap_or(g.next_seq), last_seq: end.last_seq.unwrap_or(g.next_seq.saturating_sub(1)) });
        let (new_id, new_gen) = (id + 1, g.gen + 1);
        // Manifest first (names the new active segment), then the segment itself: a crash between the two is recovered at open.
        let body = manifest_body(new_gen, g.next_seq, new_id, &g.sealed);
        atomic_write(&self.jdir().join(format!("manifest-{:08}.json", new_gen)), with_checksum(body).as_bytes()).map_err(|e| e.to_string())?;
        let f = OpenOptions::new().create(true).append(true).open(self.seg_path(new_id)).map_err(|e| e.to_string())?;
        sync_dir(&self.jdir());
        g.active = f;
        g.active_seg = new_id;
        g.active_len = 0;
        g.gen = new_gen;
        // Keep the three newest manifest generations.
        if new_gen > 3 {
            let _ = fs::remove_file(self.jdir().join(format!("manifest-{:08}.json", new_gen - 3)));
        }
        Ok(())
    }

    /// Reads exactly one record. Fails if the bytes are damaged.
    pub fn read(&self, a: Addr) -> Result<Entry, String> {
        let path = self.seg_path(a.seg);
        let mut f = File::open(&path).map_err(|e| format!("segment {} cannot be opened: {}", a.seg, e))?;
        let size = f.metadata().map_err(|e| e.to_string())?.len();
        if a.off + HEADER + a.len as u64 > size {
            return Err(format!("record at segment {} offset {} lies beyond the end of the segment", a.seg, a.off));
        }
        f.seek(SeekFrom::Start(a.off)).map_err(|e| e.to_string())?;
        match read_frame(&mut f, a.off, size, self.profile.max_record_bytes).map_err(|e| e.to_string())? {
            Frame::Ok(e, _) => Ok(e),
            Frame::Bad(why) => Err(format!("record at segment {} offset {} is damaged: {}", a.seg, a.off, why)),
            Frame::Short => Err(format!("record at segment {} offset {} is cut off", a.seg, a.off)),
        }
    }

    /// The end of the journal now; indexes record this as their checkpoint.
    pub fn position(&self) -> Position {
        let g = lock(&self.inner);
        Position { seg: g.active_seg, off: g.active_len, seq: g.next_seq.saturating_sub(1) }
    }

    pub fn segment_ids(&self) -> Vec<u32> {
        let g = lock(&self.inner);
        let mut v: Vec<u32> = g.sealed.iter().map(|s| s.id).collect();
        v.push(g.active_seg);
        v
    }

    /// Streams every record from `from` (a position previously returned by `position`, or the start) to the end as it
    /// was when the call began. Reads in a buffered stream; memory use does not depend on the journal size.
    pub fn replay(&self, from: Option<Position>, f: &mut dyn FnMut(Addr, Entry)) -> Result<(Position, Vec<Damage>), String> {
        self.replay_while(from, &mut |a, e| {
            f(a, e);
            true
        })
    }

    /// Like `replay`, but stops after the first record for which `f` returns false. The returned position is the end
    /// of the last record that was visited, so it can be saved as a checkpoint and the replay resumed from there.
    pub fn replay_while(&self, from: Option<Position>, f: &mut dyn FnMut(Addr, Entry) -> bool) -> Result<(Position, Vec<Damage>), String> {
        let (ids, active, active_len) = {
            let g = lock(&self.inner);
            let mut v: Vec<u32> = g.sealed.iter().map(|s| s.id).collect();
            v.push(g.active_seg);
            (v, g.active_seg, g.active_len)
        };
        let mut damage = vec![];
        let mut last = from.map(|p| p.seq).unwrap_or(0);
        let mut at = from.unwrap_or(Position { seg: ids[0], off: 0, seq: 0 });
        let mut stopped = false;
        for id in ids {
            let start = match from {
                Some(p) if id < p.seg => continue,
                Some(p) if id == p.seg => p.off,
                _ => 0,
            };
            let limit = (id == active).then_some(active_len);
            let mut visited_end: Option<u64> = None;
            let end = scan_file(&self.seg_path(id), id, start, limit, self.profile.max_record_bytes, &mut |a, e| {
                last = last.max(e.seq);
                let go = f(a, e);
                visited_end = Some(a.off + HEADER + a.len as u64);
                if !go {
                    stopped = true;
                }
                go
            })?;
            damage.extend(end.damage);
            if let Some(o) = visited_end {
                at = Position { seg: id, off: o, seq: last };
            }
            if stopped {
                return Ok((at, damage));
            }
            at = Position { seg: id, off: end.end.max(start), seq: last };
        }
        Ok((Position { seg: active, off: active_len, seq: last }, damage))
    }

    /// Reads every byte of every segment and checks frames, checksums and manifest agreement.
    pub fn verify(&self) -> Result<VerifyReport, String> {
        let (sealed, active) = {
            let g = lock(&self.inner);
            (g.sealed.clone(), g.active_seg)
        };
        let mut r = VerifyReport::default();
        for id in self.segment_ids() {
            r.segments += 1;
            let p = self.seg_path(id);
            let end = scan_file(&p, id, 0, None, self.profile.max_record_bytes, &mut |_, _| true)?;
            r.records += end.records;
            r.bytes += fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            r.damage.extend(end.damage);
            if end.tail_bytes > 0 && id != active && !r.damage.iter().any(|d| d.seg == id && d.off + d.skipped >= end.end + end.tail_bytes) {
                r.damage.push(Damage { seg: id, off: end.end, skipped: end.tail_bytes, reason: "sealed segment ends with an incomplete record".into() });
            }
            if let Some(s) = sealed.iter().find(|s| s.id == id) {
                let mut crc = 0u32;
                let len = hash_file(&p, &mut crc)?;
                if len != s.len || crc != s.crc {
                    r.manifest_problems.push(format!("segment {} no longer matches the checksum recorded when it was sealed", id));
                }
            }
        }
        Ok(r)
    }

    /// Physically removes every entry for which `pred` is true, from every segment, and overwrites the old bytes.
    /// Segments with unreadable regions are refused (rewriting would silently drop them). The active segment is sealed
    /// first. Callers must rebuild every index afterwards: record addresses change.
    /// `needles` are extra byte strings (record ids, text) whose presence in quarantine files destroys those files.
    pub fn purge(&self, pred: &dyn Fn(&Entry) -> bool, needles: &[Vec<u8>]) -> Result<PurgeReport, String> {
        let mut g = lock(&self.inner);
        if let Some(p) = &g.poisoned {
            return Err(format!("the store is poisoned: {}", p));
        }
        let max = self.profile.max_record_bytes;
        let mut rep = PurgeReport::default();
        // Does the active segment hold a match? Then seal it so every data file is rewritten the same way.
        let mut active_hit = false;
        scan_file(&self.seg_path(g.active_seg), g.active_seg, 0, None, max, &mut |_, e| {
            active_hit |= pred(&e);
            !active_hit
        })?;
        if active_hit {
            self.rotate(&mut g)?;
        }
        let ids: Vec<u32> = g.sealed.iter().map(|s| s.id).collect();
        let mut olds: Vec<PathBuf> = vec![];
        for id in ids {
            let path = self.seg_path(id);
            let mut hits = 0usize;
            let end = scan_file(&path, id, 0, None, max, &mut |_, e| {
                hits += pred(&e) as usize;
                true
            })?;
            if hits == 0 {
                continue;
            }
            if !end.damage.is_empty() || end.tail_bytes > 0 {
                return Err(format!("segment {} has unreadable regions; it is not rewritten so nothing is lost silently (run verify)", id));
            }
            let tmp = self.jdir().join(format!("{}.purge-tmp", seg_name(id)));
            let (mut kept_first, mut kept_last, mut w_err) = (None::<u64>, None::<u64>, None::<String>);
            {
                let mut w = BufWriter::new(File::create(&tmp).map_err(|e| e.to_string())?);
                scan_file(&path, id, 0, None, max, &mut |_, e| {
                    if pred(&e) {
                        return true;
                    }
                    kept_first.get_or_insert(e.seq);
                    kept_last = Some(e.seq);
                    match encode(&e, max).and_then(|b| w.write_all(&b).map_err(|e| e.to_string())) {
                        Ok(()) => true,
                        Err(m) => {
                            w_err = Some(m);
                            false
                        }
                    }
                })?;
                if let Some(m) = w_err {
                    let _ = fs::remove_file(&tmp);
                    return Err(m);
                }
                w.flush().map_err(|e| e.to_string())?;
                w.get_ref().sync_all().map_err(|e| e.to_string())?;
            }
            let mut crc = 0u32;
            let len = hash_file(&tmp, &mut crc)?;
            // Old file aside (still intact), new file in place, then the manifest. A crash anywhere is repaired at open.
            let old = self.jdir().join(format!("{}.purge-old", seg_name(id)));
            fs::rename(&path, &old).map_err(|e| e.to_string())?;
            fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
            sync_dir(&self.jdir());
            if let Some(s) = g.sealed.iter_mut().find(|s| s.id == id) {
                s.len = len;
                s.crc = crc;
                s.first_seq = kept_first.unwrap_or(0);
                s.last_seq = kept_last.unwrap_or(0);
            }
            rep.segments_rewritten += 1;
            rep.entries_removed += hits;
            olds.push(old);
        }
        if rep.segments_rewritten > 0 {
            let new_gen = g.gen + 1;
            let body = manifest_body(new_gen, g.next_seq, g.active_seg, &g.sealed);
            atomic_write(&self.jdir().join(format!("manifest-{:08}.json", new_gen)), with_checksum(body).as_bytes()).map_err(|e| e.to_string())?;
            g.gen = new_gen;
            if new_gen > 3 {
                let _ = fs::remove_file(self.jdir().join(format!("manifest-{:08}.json", new_gen - 3)));
            }
        }
        for o in olds {
            rep.bytes_zeroed += shred(&o)?;
        }
        // Quarantined torn tails may contain pieces of a purged record.
        if let Ok(rd) = fs::read_dir(self.dir.join("quarantine")) {
            for e in rd.filter_map(|e| e.ok()) {
                if let Ok(data) = fs::read(e.path()) {
                    if needles.iter().any(|n| !n.is_empty() && data.windows(n.len()).any(|w| w == &n[..])) {
                        rep.bytes_zeroed += shred(&e.path())?;
                        rep.quarantine_files_destroyed += 1;
                    }
                }
            }
        }
        Ok(rep)
    }

    pub fn checkpoint_load(&self, name: &str) -> Option<Position> {
        let t = fs::read_to_string(self.dir.join("checkpoints").join(format!("{}.json", name))).ok()?;
        let v = verify_checksum(&t)?;
        Some(Position { seg: v.get("seg")?.as_i64()? as u32, off: v.get("off")?.as_i64()? as u64, seq: v.get("seq")?.as_i64()? as u64 })
    }

    pub fn checkpoint_save(&self, name: &str, p: Position) -> Result<(), String> {
        let d = self.dir.join("checkpoints");
        fs::create_dir_all(&d).map_err(|e| e.to_string())?;
        let body = Value::obj().with("seg", Value::Num(p.seg as f64)).with("off", Value::Num(p.off as f64)).with("seq", Value::Num(p.seq as f64));
        atomic_write(&d.join(format!("{}.json", name)), with_checksum(body).as_bytes()).map_err(|e| e.to_string())
    }

    pub fn checkpoint_clear(&self, name: &str) {
        let _ = fs::remove_file(self.dir.join("checkpoints").join(format!("{}.json", name)));
    }

    /// Total journal size in bytes.
    pub fn size_bytes(&self) -> u64 {
        self.segment_ids().iter().map(|i| fs::metadata(self.seg_path(*i)).map(|m| m.len()).unwrap_or(0)).sum()
    }

    /// Copies sealed segments and the manifest that the replica does not have yet, then verifies the copy (log shipping).
    pub fn replicate_to(&self, replica: &Path) -> Result<usize, String> {
        let jd = replica.join("journal");
        fs::create_dir_all(&jd).map_err(|e| e.to_string())?;
        let mut copied = 0;
        let sealed = lock(&self.inner).sealed.clone();
        for s in &sealed {
            let dst = jd.join(seg_name(s.id));
            let ok = fs::metadata(&dst).map(|m| m.len() == s.len).unwrap_or(false) && {
                let mut c = 0;
                hash_file(&dst, &mut c).map(|_| c == s.crc).unwrap_or(false)
            };
            if !ok {
                let tmp = dst.with_extension("part");
                fs::copy(self.seg_path(s.id), &tmp).map_err(|e| e.to_string())?;
                let mut c = 0;
                hash_file(&tmp, &mut c)?;
                if c != s.crc {
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("replica copy of segment {} does not match its checksum", s.id));
                }
                fs::rename(&tmp, &dst).map_err(|e| e.to_string())?;
                copied += 1;
            }
        }
        Ok(copied)
    }
}

/// Overwrites a file with zeros, syncs, and removes it. Best effort at the file level: a journaling or copy-on-write
/// file system, an SSD with wear levelling, or a snapshot/backup may still hold older copies of the blocks; that cannot be
/// controlled from here and is documented, not hidden.
fn shred(path: &Path) -> Result<u64, String> {
    let len = fs::metadata(path).map_err(|e| e.to_string())?.len();
    {
        let mut f = OpenOptions::new().write(true).open(path).map_err(|e| e.to_string())?;
        let zeros = vec![0u8; 1 << 16];
        let mut left = len;
        while left > 0 {
            let n = left.min(zeros.len() as u64) as usize;
            f.write_all(&zeros[..n]).map_err(|e| e.to_string())?;
            left -= n as u64;
        }
        f.sync_all().map_err(|e| e.to_string())?;
    }
    fs::remove_file(path).map_err(|e| e.to_string())?;
    if let Some(d) = path.parent() {
        sync_dir(d);
    }
    Ok(len)
}

#[derive(Clone, Debug, Default)]
pub struct PurgeReport {
    pub segments_rewritten: usize,
    pub entries_removed: usize,
    pub bytes_zeroed: u64,
    pub quarantine_files_destroyed: usize,
}

fn hash_file(path: &Path, crc: &mut u32) -> Result<u64, String> {
    let mut f = File::open(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut buf = vec![0u8; 1 << 16];
    let mut total = 0u64;
    *crc = 0;
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        *crc = crc32_update(*crc, &buf[..n]);
        total += n as u64;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-mem-{}-{}-{}", name, std::process::id(), now_ms()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn ne(id: &str, text: &str) -> NewEntry {
        NewEntry { id: id.into(), ns: "global".into(), kind: "note".into(), ver: 1, op: Op::Put, src: "test".into(), body: Value::obj().with("text", Value::str(text)) }
    }

    #[test]
    fn committed_records_read_back_and_survive_reopen() {
        let d = tmp("basic");
        let c = {
            let s = Store::open(&d, Profile::standard()).unwrap();
            let a = s.append(ne("a", "hello")).unwrap();
            let b = s.append(ne("b", "world")).unwrap();
            assert_eq!((a.seq, b.seq), (1, 2));
            assert_eq!(s.read(a.addr).unwrap().body.get("text").unwrap().as_str(), Some("hello"));
            b
        };
        let s = Store::open(&d, Profile::standard()).unwrap();
        assert_eq!(s.read(c.addr).unwrap().id, "b");
        assert_eq!(s.append(ne("c", "x")).unwrap().seq, 3);
        assert!(s.verify().unwrap().ok());
    }

    #[test]
    fn a_second_open_of_the_same_store_is_refused() {
        let d = tmp("lock");
        let _s = Store::open(&d, Profile::standard()).unwrap();
        assert!(Store::open(&d, Profile::standard()).err().unwrap().contains("already open"));
    }

    #[test]
    fn a_half_written_last_frame_is_quarantined_and_removed_and_acknowledged_records_remain() {
        let d = tmp("torn");
        let seg = {
            let s = Store::open(&d, Profile::standard()).unwrap();
            for i in 0..5 {
                s.append(ne(&format!("r{}", i), "kept")).unwrap();
            }
            s.inject_fault(1);
            assert!(s.append(ne("lost", "never acknowledged")).is_err());
            d.join("journal").join(seg_name(1))
        };
        // Simulate the kill instead of a clean rollback: append half a frame by hand.
        let frame = encode(&Entry { seq: 99, id: "x".into(), ns: "g".into(), kind: "n".into(), ver: 1, op: Op::Put, ts: 0, src: "".into(), body: Value::Null }, 1 << 20).unwrap();
        OpenOptions::new().append(true).open(&seg).unwrap().write_all(&frame[..frame.len() / 2]).unwrap();
        let s = Store::open(&d, Profile::standard()).unwrap();
        assert_eq!(s.report.torn_bytes_removed, (frame.len() / 2) as u64);
        assert_eq!(s.report.records_in_active, 5);
        assert!(fs::read_dir(d.join("quarantine")).unwrap().count() == 1);
        assert_eq!(s.append(ne("next", "ok")).unwrap().seq, 6);
        assert!(s.verify().unwrap().ok());
    }

    #[test]
    fn a_failed_sync_acknowledges_nothing_and_stops_writes() {
        let d = tmp("sync");
        let s = Store::open(&d, Profile::standard()).unwrap();
        s.append(ne("a", "1")).unwrap();
        s.inject_fault(2);
        assert!(s.append(ne("b", "2")).unwrap_err().contains("not acknowledged"));
        assert!(s.append(ne("c", "3")).unwrap_err().contains("closed for writing"));
    }

    #[test]
    fn damage_in_the_middle_is_reported_with_its_position_and_later_records_are_still_found() {
        let d = tmp("corrupt");
        let (addr_mid, addr_last) = {
            let s = Store::open(&d, Profile::standard()).unwrap();
            let _a = s.append(ne("a", "first record")).unwrap();
            let b = s.append(ne("b", "second record")).unwrap();
            let c = s.append(ne("c", "third record")).unwrap();
            (b.addr, c.addr)
        };
        let p = d.join("journal").join(seg_name(1));
        let mut data = fs::read(&p).unwrap();
        data[(addr_mid.off + HEADER + 5) as usize] ^= 0xFF;
        fs::write(&p, &data).unwrap();
        let s = Store::open(&d, Profile::standard()).unwrap();
        assert_eq!(s.report.damage.len(), 1);
        assert_eq!(s.report.damage[0].off, addr_mid.off);
        assert!(s.read(addr_mid).unwrap_err().contains("damaged"));
        assert_eq!(s.read(addr_last).unwrap().id, "c");
        let mut seen = vec![];
        let (_, dmg) = s.replay(None, &mut |_, e| seen.push(e.id)).unwrap();
        assert_eq!(seen, vec!["a", "c"]);
        assert_eq!(dmg.len(), 1);
        assert!(!s.verify().unwrap().ok());
    }

    #[test]
    fn segments_rotate_and_a_sealed_segment_that_changes_is_detected() {
        let d = tmp("rotate");
        let p = Profile { segment_bytes: 600, ..Profile::standard() };
        let s = Store::open(&d, p.clone()).unwrap();
        let mut all = vec![];
        for i in 0..40 {
            all.push(s.append(ne(&format!("r{}", i), "some text to fill the segment")).unwrap());
        }
        assert!(s.segment_ids().len() > 3);
        assert!(all.iter().all(|c| s.read(c.addr).is_ok()));
        assert!(s.verify().unwrap().ok());
        let mut n = 0;
        s.replay(None, &mut |_, _| n += 1).unwrap();
        assert_eq!(n, 40);
        drop(s);
        let sealed = d.join("journal").join(seg_name(1));
        let mut data = fs::read(&sealed).unwrap();
        let l = data.len();
        data[l - 3] ^= 1;
        fs::write(&sealed, data).unwrap();
        let s = Store::open(&d, p).unwrap();
        let v = s.verify().unwrap();
        assert!(!v.ok() && !v.manifest_problems.is_empty(), "{:?}", v);
    }

    #[test]
    fn a_damaged_newest_manifest_falls_back_to_the_previous_generation() {
        let d = tmp("manifest");
        let p = Profile { segment_bytes: 500, ..Profile::standard() };
        {
            let s = Store::open(&d, p.clone()).unwrap();
            for i in 0..30 {
                s.append(ne(&format!("r{}", i), "filler filler filler")).unwrap();
            }
        }
        let newest = fs::read_dir(d.join("journal")).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("manifest-")).max().unwrap();
        fs::write(&newest, "{ not a manifest").unwrap();
        let s = Store::open(&d, p).unwrap();
        assert!(s.report.manifest_fallback);
        let mut n = 0;
        s.replay(None, &mut |_, _| n += 1).unwrap();
        assert_eq!(n, 30, "{:?}", s.report);
        assert_eq!(s.append(ne("z", "after")).unwrap().seq, 31);
    }

    #[test]
    fn a_stale_lock_of_a_dead_process_is_taken_over() {
        let d = tmp("stale");
        fs::write(d.join("LOCK"), "999999999\n").unwrap();
        assert!(Store::open(&d, Profile::standard()).is_ok());
    }

    #[test]
    fn a_lock_naming_a_reused_process_number_is_taken_over_but_a_real_owner_is_respected() {
        // Covers: the owner's start time is part of its identity (a leftover LOCK whose number now belongs to another process is stale);
        // a live owner with the matching start time, and an old-format lock naming a live process, still refuse a second opener.
        if !Path::new("/proc/self/stat").exists() {
            return; // the check exists only where /proc does
        }
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let start = proc_start(pid).expect("start time of a live process");
        let d = tmp("reused");
        fs::write(d.join("LOCK"), format!("{} {}\n", pid, start + 12345)).unwrap();
        let taken = Store::open(&d, Profile::standard());
        assert!(taken.is_ok(), "a recycled process number must not block the store: {:?}", taken.err());
        drop(taken);
        for text in [format!("{} {}\n", pid, start), format!("{}\n", pid)] {
            let d = tmp("owner");
            fs::write(d.join("LOCK"), text).unwrap();
            let e = Store::open(&d, Profile::standard()).err().expect("a live owner must be respected");
            assert!(e.contains("in use by process"), "{}", e);
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn oversized_records_are_refused_not_truncated() {
        let d = tmp("big");
        let s = Store::open(&d, Profile { max_record_bytes: 1000, ..Profile::standard() }).unwrap();
        assert!(s.append(ne("a", &"x".repeat(2000))).unwrap_err().contains("exceeds"));
        assert!(s.append(ne("a", "small")).is_ok());
    }

    #[test]
    fn a_batch_is_one_durable_unit_and_checkpoints_round_trip() {
        let d = tmp("batch");
        let s = Store::open(&d, Profile::standard()).unwrap();
        let c = s.append_batch((0..10).map(|i| ne(&format!("b{}", i), "x")).collect()).unwrap();
        assert_eq!(c.len(), 10);
        assert_eq!(c[9].seq, 10);
        let pos = s.position();
        s.checkpoint_save("cat", pos).unwrap();
        assert_eq!(s.checkpoint_load("cat"), Some(pos));
        fs::write(d.join("checkpoints").join("cat.json"), "{}").unwrap();
        assert_eq!(s.checkpoint_load("cat"), None);
    }
}
