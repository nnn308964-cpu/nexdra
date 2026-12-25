//! Sync transport (spec BN-17): HTTP/1.1 over TCP, standard library only. Every request and every response carries an HMAC-SHA256 signature
//! made with a secret both devices hold (timestamp + one-time nonce + body hash), so a request cannot be forged, altered or replayed.
//!
//! Every body is also encrypted and authenticated with ChaCha20-Poly1305 (`nexdra_kernel::aead`, RFC 8439) under a key derived from the same
//! secret, with a fresh random nonce per message and the method, path, timestamp and request nonce bound in as associated data. Plaintext is
//! refused. What this does NOT give: forward secrecy (anyone who gets the secret file can read recorded traffic), hiding who talks to whom or
//! how much (sizes and addresses are visible), or protection once the secret leaks. The secret is stored in a file readable only by the
//! owner and is never logged.

use crate::sync::{unhex, ApplyReport, CHUNK};
use crate::{hexstr, Workspace, WsError};
use nexdra_kernel::checksum::{constant_time_eq, hmac_sha256_hex, sha256_hex};
use nexdra_kernel::json::{self, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_BODY: usize = 16 * 1024 * 1024;
const WINDOW_MS: u64 = 5 * 60 * 1000;

fn now_ms() -> u64 {
    nexdra_memory::util::now_ms()
}
fn st(e: impl std::fmt::Display) -> WsError {
    WsError::Storage(e.to_string())
}

// ---- the shared secret ----------------------------------------------------------------------------------------------------------

/// Creates this workspace's sync secret (32 random bytes, hex) in a file only the owner can read. Fails if one exists.
pub fn secret_create(dir: &Path) -> Result<String, WsError> {
    let hexs = nexdra_kernel::ossl::random_hex(32).map_err(st)?;
    secret_write(dir, &hexs)?;
    Ok(hexs)
}
/// Stores a secret created on another device (pairing).
pub fn secret_import(dir: &Path, hexs: &str) -> Result<(), WsError> {
    if hexs.len() != 64 || unhex(hexs).is_none() {
        return Err(WsError::Invalid(vec!["a sync secret is 64 hex characters".into()]));
    }
    secret_write(dir, hexs)
}
fn secret_write(dir: &Path, hexs: &str) -> Result<(), WsError> {
    let p = dir.join("sync.key");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    nexdra_kernel::platform::owner_only_file(&mut o);
    let mut f = o.open(&p).map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { WsError::Conflict("a sync secret already exists here".into()) } else { st(e) })?;
    f.write_all(hexs.as_bytes()).map_err(st)
}
pub fn secret_load(dir: &Path) -> Result<Vec<u8>, WsError> {
    let t = std::fs::read_to_string(dir.join("sync.key")).map_err(|_| WsError::NotFound("no sync secret on this device; create one or import the other device's".into()))?;
    unhex(t.trim()).ok_or_else(|| WsError::Storage("the sync secret file is damaged".into()))
}

fn req_sig(secret: &[u8], method: &str, path: &str, ts: u64, nonce: &str, body: &[u8]) -> String {
    hmac_sha256_hex(secret, format!("{}\n{}\n{}\n{}\n{}", method, path, ts, nonce, sha256_hex(body)).as_bytes())
}
fn resp_sig(secret: &[u8], status: u16, nonce: &str, body: &[u8]) -> String {
    hmac_sha256_hex(secret, format!("resp\n{}\n{}\n{}", status, nonce, sha256_hex(body)).as_bytes())
}

// ---- encryption of every message (ChaCha20-Poly1305; the HMAC signature is then computed over the encrypted bytes) ---------------------

fn enc_key(secret: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 32];
    if let Some(v) = unhex(&hmac_sha256_hex(secret, b"nexdra-sync-encryption-v1")) {
        k.copy_from_slice(&v[..32]);
    }
    k
}
/// nonce(12) || ciphertext || tag(16). `aad` binds the message to its method/path/timestamp/nonce (or to the request it answers).
fn seal_body(secret: &[u8], aad: &str, plain: &[u8]) -> Result<Vec<u8>, String> {
    let n = unhex(&nexdra_kernel::ossl::random_hex(12)?).ok_or("no randomness")?;
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&n);
    let mut out = nonce.to_vec();
    out.extend(nexdra_kernel::aead::seal(&enc_key(secret), &nonce, aad.as_bytes(), plain));
    Ok(out)
}
fn open_body(secret: &[u8], aad: &str, wire: &[u8]) -> Option<Vec<u8>> {
    if wire.len() < 12 + 16 {
        return None;
    }
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&wire[..12]);
    nexdra_kernel::aead::open(&enc_key(secret), &nonce, aad.as_bytes(), &wire[12..])
}

/// Test hook: the encrypted body a client would send for `plain` (so a test can hand-craft requests).
#[doc(hidden)]
pub fn test_seal_request(secret: &[u8], path: &str, ts: u64, nonce: &str, plain: &[u8]) -> Vec<u8> {
    seal_body(secret, &format!("req\nPOST\n{}\n{}\n{}", path, ts, nonce), plain).unwrap_or_default()
}

// ---- HTTP plumbing ---------------------------------------------------------------------------------------------------------------

struct Request {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

/// One HTTP message: the request line, the headers, the body.
type Message = (String, BTreeMap<String, String>, Vec<u8>);

fn read_message(s: &mut TcpStream) -> Result<Message, String> {
    let mut buf = vec![];
    let mut tmp = [0u8; 8192];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 64 * 1024 {
            return Err("headers too large".into());
        }
        let n = s.read(&mut tmp).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("connection closed".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("").to_string();
    let headers: BTreeMap<String, String> = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))).collect();
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if len > MAX_BODY {
        return Err("body too large".into());
    }
    let mut body = buf[end + 4..].to_vec();
    while body.len() < len {
        let n = s.read(&mut tmp).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("connection closed".into());
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(len);
    Ok((first, headers, body))
}

fn write_response(s: &mut TcpStream, status: u16, secret: &[u8], nonce: &str, body: &Value) {
    let b = seal_body(secret, &format!("resp\n{}\n{}", status, nonce), json::to_string(body).as_bytes()).unwrap_or_default();
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Nexdra-Sig: {}\r\nConnection: close\r\n\r\n",
        status,
        reason,
        b.len(),
        resp_sig(secret, status, nonce, &b)
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(&b);
}

// ---- server -----------------------------------------------------------------------------------------------------------------------

/// Failure injection for tests of interrupted transfers. Production code passes `Faults::none()`.
#[derive(Clone, Default)]
pub struct Faults {
    /// Close the connection without answering the Nth blob request (1-based), once.
    pub cut_blob_request: Option<usize>,
}
impl Faults {
    pub fn none() -> Faults {
        Faults::default()
    }
}

pub struct SyncServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}
impl SyncServer {
    pub fn start(ws: Arc<Workspace>, bind: &str, secret: Vec<u8>) -> Result<SyncServer, WsError> {
        Self::start_with(ws, bind, secret, Faults::none())
    }
    pub fn start_with(ws: Arc<Workspace>, bind: &str, secret: Vec<u8>, faults: Faults) -> Result<SyncServer, WsError> {
        let l = TcpListener::bind(bind).map_err(st)?;
        l.set_nonblocking(true).map_err(st)?;
        let addr = l.local_addr().map_err(st)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        type Seen = (VecDeque<(u64, String)>, BTreeSet<String>);
        let seen: Arc<Mutex<Seen>> = Arc::new(Mutex::new((VecDeque::new(), BTreeSet::new())));
        let blob_reqs = Arc::new(AtomicUsize::new(0));
        let handle = std::thread::spawn(move || {
            while !stop2.load(Ordering::Relaxed) {
                match l.accept() {
                    Ok((mut s, _)) => {
                        let (ws, secret, seen, faults, blob_reqs) = (ws.clone(), secret.clone(), seen.clone(), faults.clone(), blob_reqs.clone());
                        std::thread::spawn(move || {
                            let _ = s.set_nonblocking(false);
                            let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
                            let _ = s.set_write_timeout(Some(Duration::from_secs(15)));
                            handle_conn(&mut s, &ws, &secret, &seen, &faults, &blob_reqs);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(10)),
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        Ok(SyncServer { addr, stop, handle: Some(handle) })
    }
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
impl Drop for SyncServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

type Seen = Arc<Mutex<(VecDeque<(u64, String)>, BTreeSet<String>)>>;

fn parse_request(s: &mut TcpStream) -> Result<Request, String> {
    let (first, headers, body) = read_message(s)?;
    let mut p = first.split_whitespace();
    let method = p.next().unwrap_or("").to_string();
    let path = p.next().unwrap_or("").to_string();
    Ok(Request { method, path, headers, body })
}

fn handle_conn(s: &mut TcpStream, ws: &Workspace, secret: &[u8], seen: &Seen, faults: &Faults, blob_reqs: &AtomicUsize) {
    let Ok(req) = parse_request(s) else { return };
    let nonce = req.headers.get("x-nexdra-nonce").cloned().unwrap_or_default();
    let fail = |s: &mut TcpStream, code: u16, m: &str| write_response(s, code, secret, &nonce, &Value::obj().with("error", Value::str(m)));
    let ts: u64 = req.headers.get("x-nexdra-ts").and_then(|v| v.parse().ok()).unwrap_or(0);
    let sig = req.headers.get("x-nexdra-sig").cloned().unwrap_or_default();
    if nonce.len() < 16 || nonce.len() > 64 || !constant_time_eq(&sig, &req_sig(secret, &req.method, &req.path, ts, &nonce, &req.body)) {
        return fail(s, 401, "bad signature");
    }
    let t = now_ms();
    if t.abs_diff(ts) > WINDOW_MS {
        return fail(s, 401, "request too old or clock too far off");
    }
    {
        let mut g = seen.lock().unwrap_or_else(|e| e.into_inner());
        while g.0.front().map(|(at, _)| t.saturating_sub(*at) > WINDOW_MS * 2).unwrap_or(false) {
            if let Some((_, n)) = g.0.pop_front() {
                g.1.remove(&n);
            }
        }
        if !g.1.insert(nonce.clone()) {
            return fail(s, 401, "replayed request");
        }
        g.0.push_back((t, nonce.clone()));
    }
    if req.method != "POST" {
        return fail(s, 400, "POST only");
    }
    let Some(plain) = open_body(secret, &format!("req\n{}\n{}\n{}\n{}", req.method, req.path, ts, nonce), &req.body) else {
        return fail(s, 400, "the message could not be decrypted");
    };
    let body = match json::parse(&String::from_utf8_lossy(&plain)) {
        Ok(b) => b,
        Err(_) => return fail(s, 400, "invalid JSON"),
    };
    let peer = req.headers.get("x-nexdra-device").cloned().unwrap_or_default();
    if req.path.starts_with("/sync/blob") {
        let n = blob_reqs.fetch_add(1, Ordering::SeqCst) + 1;
        if faults.cut_blob_request == Some(n) {
            return; // the connection drops without an answer
        }
    }
    let res: Result<Value, (u16, String)> = (|| {
        let e = |x: WsError| match x {
            WsError::NotFound(m) => (404, m),
            WsError::Conflict(m) => (409, m),
            WsError::Invalid(v) => (400, v.join("; ")),
            other => (500, other.to_string()),
        };
        let hash = || body.get("hash").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let offset = || body.get("offset").and_then(|x| x.as_i64()).unwrap_or(0).max(0) as u64;
        match req.path.as_str() {
            "/sync/hello" => Ok(Value::obj()
                .with("workspace_id", Value::str(&ws.id))
                .with("name", Value::str(&ws.name))
                .with("device_id", Value::str(&ws.device_id))
                .with("cursors", cursors_value(&ws.cursors().map_err(e)?))),
            "/sync/pull" => {
                let peer_c = cursors_from(body.get("cursors"));
                let limit = body.get("limit").and_then(|x| x.as_i64()).unwrap_or(200).clamp(1, 1000) as usize;
                let (b, more) = ws.changes_for(&peer_c, limit).map_err(e)?;
                Ok(Value::obj().with("bundles", Value::Arr(b)).with("more", Value::Bool(more)))
            }
            "/sync/push" => {
                if body.get("workspace_id").and_then(|x| x.as_str()) != Some(&ws.id) {
                    return Err((400, "different workspace".into()));
                }
                let bundles = body.get("bundles").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                let rep = ws.apply_changes(&bundles).map_err(e)?;
                let theirs = cursors_from(body.get("cursors")).get(&ws.device_id).copied();
                let _ = ws.note_peer(&peer, None, rep.applied, theirs);
                Ok(rep.to_value())
            }
            "/sync/missing" => {
                let v: Vec<Value> = ws.missing_blobs().map_err(e)?.into_iter().map(|h| Value::obj().with("hash", Value::str(&h)).with("have", Value::Num(ws.blob_part_len(&h) as f64))).collect();
                Ok(Value::obj().with("blobs", Value::Arr(v)))
            }
            "/sync/blob_get" => {
                let (b, total) = ws.blob_chunk(&hash(), offset(), CHUNK).map_err(e)?;
                Ok(Value::obj().with("hex", Value::str(&hexstr(&b))).with("total", Value::Num(total as f64)))
            }
            "/sync/blob_put" => {
                let data = unhex(body.get("hex").and_then(|x| x.as_str()).unwrap_or("")).ok_or((400, "bad hex".to_string()))?;
                let n = ws.blob_append(&hash(), offset(), &data).map_err(e)?;
                Ok(Value::obj().with("len", Value::Num(n as f64)))
            }
            "/sync/blob_commit" => {
                ws.blob_commit(&hash()).map_err(|x| match x {
                    WsError::Unverified(m) => (409, m),
                    o => e(o),
                })?;
                Ok(Value::obj().with("ok", Value::Bool(true)))
            }
            _ => Err((404, "unknown endpoint".into())),
        }
    })();
    match res {
        Ok(v) => write_response(s, 200, secret, &nonce, &v),
        Err((c, m)) => fail(s, c, &m),
    }
}

fn cursors_value(c: &BTreeMap<String, u64>) -> Value {
    Value::Obj(c.iter().map(|(k, v)| (k.clone(), Value::Num(*v as f64))).collect())
}
fn cursors_from(v: Option<&Value>) -> BTreeMap<String, u64> {
    v.and_then(|x| x.as_object()).map(|m| m.iter().filter_map(|(k, v)| v.as_i64().map(|n| (k.clone(), n as u64))).collect()).unwrap_or_default()
}

// ---- client -----------------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub peer_device: String,
    pub pulled: ApplyReport,
    pub pushed: ApplyReport,
    pub blobs_in: usize,
    pub blobs_out: usize,
}
impl SyncReport {
    pub fn to_value(&self) -> Value {
        Value::obj()
            .with("peer_device", Value::str(&self.peer_device))
            .with("pulled", self.pulled.to_value())
            .with("pushed", self.pushed.to_value())
            .with("blobs_in", Value::Num(self.blobs_in as f64))
            .with("blobs_out", Value::Num(self.blobs_out as f64))
    }
}

struct Peer<'a> {
    device: &'a str,
    addr: SocketAddr,
    secret: &'a [u8],
}
impl Peer<'_> {
    fn call(&self, path: &str, body: &Value) -> Result<Value, (u16, String)> {
        let ts = now_ms();
        let nonce = nexdra_kernel::ossl::random_hex(16).map_err(|e| (0, e))?;
        let b = seal_body(self.secret, &format!("req\nPOST\n{}\n{}\n{}", path, ts, nonce), json::to_string(body).as_bytes()).map_err(|e| (0, e))?;
        let sig = req_sig(self.secret, "POST", path, ts, &nonce, &b);
        let mut s = TcpStream::connect_timeout(&self.addr, Duration::from_secs(5)).map_err(|e| (0, format!("cannot reach the other device: {}", e)))?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(20)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(20)));
        let head = format!("POST {} HTTP/1.1\r\nHost: nexdra\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Nexdra-Device: {}\r\nX-Nexdra-Ts: {}\r\nX-Nexdra-Nonce: {}\r\nX-Nexdra-Sig: {}\r\nConnection: close\r\n\r\n", path, b.len(), self.device, ts, nonce, sig);
        s.write_all(head.as_bytes()).and_then(|_| s.write_all(&b)).map_err(|e| (0, e.to_string()))?;
        let (first, headers, rb) = read_message(&mut s).map_err(|e| (0, format!("the other device did not answer: {}", e)))?;
        let code: u16 = first.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let want = resp_sig(self.secret, code, &nonce, &rb);
        if !constant_time_eq(headers.get("x-nexdra-sig").map(|x| x.as_str()).unwrap_or(""), &want) {
            return Err((401, "the answer was not signed with the shared secret (wrong device or tampered)".into()));
        }
        let plain = open_body(self.secret, &format!("resp\n{}\n{}", code, nonce), &rb).ok_or((401, "the answer could not be decrypted".to_string()))?;
        let v = json::parse(&String::from_utf8_lossy(&plain)).map_err(|_| (0, "unreadable answer".to_string()))?;
        if code == 200 {
            Ok(v)
        } else {
            Err((code, v.get("error").and_then(|x| x.as_str()).unwrap_or("error").to_string()))
        }
    }
    fn ok(&self, path: &str, body: &Value) -> Result<Value, WsError> {
        self.call(path, body).map_err(|(c, m)| {
            if c == 409 {
                WsError::Conflict(m)
            } else if c == 401 {
                WsError::Refused(m)
            } else {
                WsError::Storage(m)
            }
        })
    }
}

/// One full exchange with another device: pull what it has, push what it lacks, then move the file content both ways. Safe to repeat and
/// safe to interrupt: changes apply once, content resumes where it stopped and is checked by hash before it is used.
pub fn sync_with(ws: &Workspace, addr: &str, secret: &[u8]) -> Result<SyncReport, WsError> {
    let sa = addr.to_socket_addrs().map_err(|e| WsError::Invalid(vec![format!("bad address {}: {}", addr, e)]))?.next().ok_or_else(|| WsError::Invalid(vec!["no address".into()]))?;
    let p = Peer { device: &ws.device_id, addr: sa, secret };
    let mut rep = SyncReport::default();
    let result = (|| -> Result<(), WsError> {
        let hello = p.ok("/sync/hello", &Value::obj())?;
        if hello.get("workspace_id").and_then(|x| x.as_str()) != Some(&ws.id) {
            return Err(WsError::Refused("the other device holds a different workspace".into()));
        }
        rep.peer_device = hello.get("device_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        // pull
        loop {
            let r = p.ok("/sync/pull", &Value::obj().with("cursors", cursors_value(&ws.cursors()?)).with("limit", Value::Num(200.0)))?;
            let bundles = r.get("bundles").and_then(|x| x.as_array()).cloned().unwrap_or_default();
            let a = ws.apply_changes(&bundles)?;
            rep.pulled.applied += a.applied;
            rep.pulled.duplicates += a.duplicates;
            rep.pulled.stale += a.stale;
            rep.pulled.conflicts.extend(a.conflicts);
            let progressed = a.applied + a.stale > 0;
            if !r.get("more").and_then(|x| x.as_bool()).unwrap_or(false) || !progressed {
                break;
            }
        }
        // push
        loop {
            let h = p.ok("/sync/hello", &Value::obj())?;
            let theirs = cursors_from(h.get("cursors"));
            let (b, more) = ws.changes_for(&theirs, 200)?;
            if b.is_empty() {
                let _ = ws.note_peer(&rep.peer_device, None, rep.pulled.applied, theirs.get(&ws.device_id).copied());
                break;
            }
            let r = p.ok("/sync/push", &Value::obj().with("workspace_id", Value::str(&ws.id)).with("bundles", Value::Arr(b)).with("cursors", cursors_value(&ws.cursors()?)))?;
            rep.pushed.applied += r.get("applied").and_then(|x| x.as_i64()).unwrap_or(0) as usize;
            rep.pushed.conflicts.extend(r.get("conflicts").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default());
            if r.get("gap").and_then(|x| x.as_bool()).unwrap_or(false) {
                return Err(WsError::Storage("the other device reported a gap in the changes".into()));
            }
            if !more {
                break;
            }
        }
        // content in
        for h in ws.missing_blobs()? {
            let mut off = ws.blob_part_len(&h);
            loop {
                let r = p.ok("/sync/blob_get", &Value::obj().with("hash", Value::str(&h)).with("offset", Value::Num(off as f64)))?;
                let total = r.get("total").and_then(|x| x.as_i64()).unwrap_or(0) as u64;
                let data = unhex(r.get("hex").and_then(|x| x.as_str()).unwrap_or("")).ok_or_else(|| WsError::Storage("bad content chunk".into()))?;
                off = ws.blob_append(&h, off, &data)?;
                if off >= total {
                    break;
                }
            }
            ws.blob_commit(&h)?;
            rep.blobs_in += 1;
        }
        // content out
        let miss = p.ok("/sync/missing", &Value::obj())?;
        for m in miss.get("blobs").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            let h = m.get("hash").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if !ws.has_blob(&h) {
                continue;
            }
            let mut off = m.get("have").and_then(|x| x.as_i64()).unwrap_or(0) as u64;
            loop {
                let (b, total) = ws.blob_chunk(&h, off, CHUNK)?;
                if !b.is_empty() {
                    p.ok("/sync/blob_put", &Value::obj().with("hash", Value::str(&h)).with("offset", Value::Num(off as f64)).with("hex", Value::str(&hexstr(&b))))?;
                }
                off += b.len() as u64;
                if off >= total {
                    break;
                }
            }
            p.ok("/sync/blob_commit", &Value::obj().with("hash", Value::str(&h)))?;
            rep.blobs_out += 1;
        }
        Ok(())
    })();
    if let Err(e) = &result {
        if !rep.peer_device.is_empty() {
            let _ = ws.note_peer(&rep.peer_device, Some(&e.to_string()), rep.pulled.applied, None);
        }
    }
    result.map(|_| rep)
}

/// Joins this device to a workspace held by another device: asks it who it is (signed and encrypted with the shared secret), creates an empty
/// replica of that workspace in `dir`, stores the secret and does the first sync. Refuses to touch a folder that already holds a workspace.
pub fn join(dir: &Path, addr: &str, secret_hex: &str, device_label: &str, platform: &str) -> Result<(Workspace, SyncReport), WsError> {
    if dir.join("engine").exists() || dir.join("device.id").exists() {
        return Err(WsError::Conflict("this device already has a workspace here; joining would mix two histories. Use another state folder.".into()));
    }
    let secret = unhex(secret_hex.trim()).filter(|s| s.len() == 32).ok_or_else(|| WsError::Invalid(vec!["a sync secret is 64 hex characters".into()]))?;
    let sa = addr.to_socket_addrs().map_err(|e| WsError::Invalid(vec![format!("bad address {}: {}", addr, e)]))?.next().ok_or_else(|| WsError::Invalid(vec!["no address".into()]))?;
    let hello = Peer { device: "joining", addr: sa, secret: &secret }.ok("/sync/hello", &Value::obj())?;
    let id = hello.get("workspace_id").and_then(|x| x.as_str()).ok_or_else(|| WsError::Storage("the other device sent no workspace id".into()))?;
    let name = hello.get("name").and_then(|x| x.as_str()).unwrap_or("Workspace");
    let ws = Workspace::create_replica(dir, name, id, device_label, platform)?;
    secret_import(dir, secret_hex.trim())?;
    let rep = sync_with(&ws, addr, &secret)?;
    Ok((ws, rep))
}
