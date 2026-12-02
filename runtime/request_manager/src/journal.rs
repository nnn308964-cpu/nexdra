//! Durable acceptance and recovery of requests (appendix D2/D5).
//!
//! The rule: a request is acknowledged only after its record is on disk. Order for every change is
//! validate -> append -> sync -> confirm the sync succeeded -> make the change visible in memory -> acknowledge.
//! If any step fails there is no acknowledgement and nothing becomes visible; the journal then refuses further writes
//! (its tail may be torn) until it is reopened, which runs recovery.
//!
//! This is the crate's only I/O module. It goes through the small [`Storage`] trait so tests can inject faults at
//! every step (a failed append, a failed sync, a crash with unsynced bytes lost or half written) without a real disk.
//!
//! Record format, one line each: `<crc32 of the JSON, 8 hex digits> <JSON>\n`. A damaged FINAL line is a torn write
//! from a crash and is cut off. A damaged line anywhere else means the file was changed or the disk failed: recovery
//! stops with an error rather than skipping records (fail closed).
//!
//! Recovery (conservative, D5): requests that had not started work resume; a request that was running or cancelling
//! when the process died moves to `reconciliation` and is never re-run automatically, because its tools may already
//! have had effects; waiting and finished requests keep their state. Recovery's own changes are journaled, so
//! recovering twice gives the same result.

use crate::contracts::UserRequest;
use crate::lifecycle::{RequestState, StateStore, TransitionError};
use nexdra_kernel::checksum::crc32;
use nexdra_kernel::json::{self, Value};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub trait Storage: Send {
    fn read_all(&mut self) -> io::Result<Vec<u8>>;
    fn append(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Forces everything appended so far to stable storage.
    fn sync(&mut self) -> io::Result<()>;
    fn truncate(&mut self, len: u64) -> io::Result<()>;
    /// Atomically replaces the whole content: after a crash the file is entirely the old content or entirely the
    /// new one, never a mixture. Used by compaction.
    fn replace_all(&mut self, bytes: &[u8]) -> io::Result<()>;
}

pub struct FileStorage {
    path: PathBuf,
    file: File,
}

impl FileStorage {
    pub fn open(path: &Path) -> io::Result<FileStorage> {
        let existed = path.exists();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().read(true).append(true).create(true).open(path)?;
        if !existed {
            // A new file is only durable once its directory entry is.
            if let Some(dir) = path.parent() {
                if let Ok(d) = File::open(dir) {
                    let _ = d.sync_all();
                }
            }
        }
        Ok(FileStorage { path: path.to_path_buf(), file })
    }
}

impl Storage for FileStorage {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        let mut v = Vec::new();
        File::open(&self.path)?.read_to_end(&mut v)?;
        Ok(v)
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_all()
    }
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.file.set_len(len)?;
        self.file.sync_all()
    }
    fn replace_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let tmp = self.path.with_extension("compact.tmp");
        {
            let mut f = File::create(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        if let Some(dir) = self.path.parent() {
            if let Ok(d) = File::open(dir) {
                let _ = d.sync_all(); // make the rename itself durable
            }
        }
        self.file = OpenOptions::new().read(true).append(true).open(&self.path)?;
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
pub enum JournalError {
    Invalid(String),
    /// The change was not made durable; no acknowledgement was given and nothing became visible.
    Io(String),
    /// An earlier write failed; reopen the journal (which recovers) before writing again.
    Poisoned,
    /// A damaged record that is not the last line: the file was altered or the disk failed.
    Corrupt {
        line: usize,
        why: String,
    },
    Transition(String),
}

#[derive(Debug, PartialEq)]
pub enum Accepted {
    /// Newly accepted; the record is on stable storage.
    New { seq: u64 },
    /// The same request id was accepted before (a retry after a lost acknowledgement): nothing was written again.
    Duplicate,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum RecoveryAction {
    /// No work had started; the scheduler may run it.
    Resume,
    /// It was running or cancelling when the process died: now in reconciliation, never re-run automatically.
    Reconcile,
    /// Waiting for the user, a resource or a pause: unchanged.
    Waiting,
    Final,
}

#[derive(Debug, PartialEq)]
pub struct Recovered {
    pub id: String,
    pub state: RequestState,
    pub action: RecoveryAction,
}

#[derive(Debug, PartialEq)]
pub struct Compaction {
    pub kept: usize,
    pub dropped: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
}

#[derive(Debug, Default, PartialEq)]
pub struct Recovery {
    pub records: usize,
    /// Bytes cut from the end because the last write was incomplete.
    pub torn_tail_bytes: usize,
    pub requests: Vec<Recovered>,
}

struct Inner<S: Storage> {
    storage: S,
    poisoned: bool,
    next_seq: u64,
}

pub struct Journal<S: Storage> {
    inner: Mutex<Inner<S>>,
    store: StateStore<RequestState>,
    requests: Mutex<HashMap<String, UserRequest>>,
}

fn encode(body: &Value) -> Vec<u8> {
    let text = json::to_string(body);
    format!("{:08x} {}\n", crc32(text.as_bytes()), text).into_bytes()
}

fn decode(line: &str) -> Result<Value, String> {
    let (crc, text) = line.split_once(' ').ok_or("no checksum")?;
    let want = u32::from_str_radix(crc, 16).map_err(|_| "bad checksum field")?;
    if crc32(text.as_bytes()) != want {
        return Err("checksum mismatch".into());
    }
    json::parse(text).map_err(|e| format!("bad JSON: {:?}", e))
}

fn get_str(v: &Value, k: &str) -> Result<String, String> {
    match v.get(k) {
        Some(Value::Str(s)) => Ok(s.clone()),
        _ => Err(format!("missing '{}'", k)),
    }
}

impl<S: Storage> Journal<S> {
    /// Opens the journal and recovers. The request map and states are rebuilt from the file alone.
    pub fn open(mut storage: S) -> Result<(Journal<S>, Recovery), JournalError> {
        let data = storage.read_all().map_err(|e| JournalError::Io(e.to_string()))?;
        let text_all = String::from_utf8_lossy(&data).to_string();
        let mut recovery = Recovery::default();
        let store = StateStore::new();
        let mut requests: HashMap<String, UserRequest> = HashMap::new();
        let mut valid_len = 0usize;
        let mut last_seq = 0u64;
        let lines: Vec<&str> = text_all.split_inclusive('\n').collect();
        for (i, raw) in lines.iter().enumerate() {
            let is_last = i + 1 == lines.len();
            let complete = raw.ends_with('\n');
            let parsed = if complete { decode(raw.trim_end_matches('\n')) } else { Err("incomplete line".to_string()) };
            let body = match parsed {
                Ok(b) => b,
                Err(why) if is_last => {
                    let _ = why;
                    break; // a torn final write: cut below
                }
                Err(why) => return Err(JournalError::Corrupt { line: i + 1, why }),
            };
            let applied = (|| -> Result<(), String> {
                let seq = match body.get("seq") {
                    Some(Value::Num(n)) => *n as u64,
                    _ => return Err("missing seq".into()),
                };
                if seq <= last_seq {
                    return Err("sequence goes backwards".into());
                }
                match get_str(&body, "kind")?.as_str() {
                    "accepted" => {
                        let r = UserRequest::from_json(body.get("request").ok_or("missing request")?)?;
                        // A compacted journal records the state a request had reached in its `accepted` record.
                        let initial = match body.get("state") {
                            Some(Value::Str(s)) => RequestState::from_name(s).ok_or("unknown state")?,
                            _ => RequestState::Accepted,
                        };
                        store.insert(&r.user_request_id, initial).map_err(|_| "duplicate acceptance".to_string())?;
                        requests.insert(r.user_request_id.clone(), r);
                    }
                    "transition" => {
                        let id = get_str(&body, "id")?;
                        let from = RequestState::from_name(&get_str(&body, "from")?).ok_or("unknown state")?;
                        let to = RequestState::from_name(&get_str(&body, "to")?).ok_or("unknown state")?;
                        store.transition(&id, from, to).map_err(|e| format!("{:?}", e))?;
                    }
                    k => return Err(format!("unknown record kind '{}'", k)),
                }
                last_seq = seq;
                Ok(())
            })();
            if let Err(why) = applied {
                return if is_last && !complete { break } else { Err(JournalError::Corrupt { line: i + 1, why }) };
            }
            valid_len += raw.len();
            recovery.records += 1;
        }
        if valid_len < data.len() {
            recovery.torn_tail_bytes = data.len() - valid_len;
            storage.truncate(valid_len as u64).map_err(|e| JournalError::Io(e.to_string()))?;
        }
        let j = Journal { inner: Mutex::new(Inner { storage, poisoned: false, next_seq: last_seq + 1 }), store, requests: Mutex::new(requests) };
        let mut ids: Vec<String> = j.requests.lock().unwrap().keys().cloned().collect();
        ids.sort();
        for id in ids {
            let st = j.store.get(&id).unwrap();
            let (state, action) = match st {
                RequestState::Running | RequestState::Cancelling => {
                    j.transition(&id, st, RequestState::Reconciliation)?;
                    (RequestState::Reconciliation, RecoveryAction::Reconcile)
                }
                RequestState::Completed | RequestState::Failed | RequestState::Cancelled | RequestState::Expired => (st, RecoveryAction::Final),
                RequestState::WaitingResource | RequestState::WaitingUser | RequestState::Paused | RequestState::Reconciliation | RequestState::AwaitingApproval => (st, RecoveryAction::Waiting),
                _ => (st, RecoveryAction::Resume),
            };
            recovery.requests.push(Recovered { id, state, action });
        }
        Ok((j, recovery))
    }

    fn write(&self, make: impl FnOnce(u64) -> Value) -> Result<u64, JournalError> {
        let mut g = self.inner.lock().unwrap();
        if g.poisoned {
            return Err(JournalError::Poisoned);
        }
        let seq = g.next_seq;
        let line = encode(&make(seq));
        if let Err(e) = g.storage.append(&line).and_then(|_| g.storage.sync()) {
            g.poisoned = true;
            return Err(JournalError::Io(e.to_string()));
        }
        g.next_seq += 1;
        Ok(seq)
    }

    /// Accepts a request durably. Returns only after the record is synced.
    pub fn accept(&self, req: &UserRequest) -> Result<Accepted, JournalError> {
        // validate: the same checks a reader applies, so what is journaled is always readable on recovery
        UserRequest::from_json(&req.to_json()).map_err(JournalError::Invalid)?;
        let mut reqs = self.requests.lock().unwrap(); // held across the write: acceptance is atomic with visibility
        if reqs.contains_key(&req.user_request_id) {
            return Ok(Accepted::Duplicate);
        }
        let body = |seq: u64| Value::obj().with("seq", Value::Num(seq as f64)).with("kind", Value::str("accepted")).with("request", req.to_json());
        let seq = self.write(body)?;
        self.store.insert(&req.user_request_id, RequestState::Accepted).map_err(|_| JournalError::Invalid("duplicate id".into()))?;
        reqs.insert(req.user_request_id.clone(), req.clone());
        Ok(Accepted::New { seq })
    }

    /// Compare-and-transition, journaled before it is applied.
    pub fn transition(&self, id: &str, expected: RequestState, new: RequestState) -> Result<(), JournalError> {
        match self.store.get(id) {
            None => return Err(JournalError::Transition("not found".into())),
            Some(s) if s != expected => return Err(JournalError::Transition(format!("state is {}, not {}", s.name(), expected.name()))),
            _ => {}
        }
        if !crate::lifecycle::State::allowed_next(expected).contains(&new) {
            return Err(JournalError::Transition(format!("{} -> {} is not allowed", expected.name(), new.name())));
        }
        let (id_s, from, to) = (id.to_string(), expected.name(), new.name());
        self.write(|seq| {
            Value::obj().with("seq", Value::Num(seq as f64)).with("kind", Value::str("transition")).with("id", Value::str(&id_s)).with("from", Value::str(from)).with("to", Value::str(to))
        })?;
        self.store.transition(id, expected, new).map(|_| ()).map_err(|e: TransitionError<RequestState>| JournalError::Transition(format!("{:?}", e)))
    }

    /// Rewrites the journal as one record per kept request, dropping the oldest finished requests beyond
    /// `keep_finished`. Requests that are not finished are always kept, with their current state. The replacement is
    /// atomic (see [`Storage::replace_all`]); if it fails the old journal is intact and this journal refuses further
    /// writes until reopened. A dropped id can be accepted again, so keep enough finished requests to cover the
    /// time within which a client may retry.
    pub fn compact(&self, keep_finished: usize) -> Result<Compaction, JournalError> {
        let mut reqs = self.requests.lock().unwrap();
        let mut g = self.inner.lock().unwrap();
        if g.poisoned {
            return Err(JournalError::Poisoned);
        }
        let old = g.storage.read_all().map_err(|e| JournalError::Io(e.to_string()))?;
        // Acceptance order, from the file itself.
        let mut order: Vec<String> = vec![];
        for line in String::from_utf8_lossy(&old).lines() {
            if let Ok(b) = decode(line) {
                if let (Some(Value::Str(k)), Some(r)) = (b.get("kind"), b.get("request")) {
                    if k == "accepted" {
                        if let Some(Value::Str(id)) = r.get("user_request_id") {
                            order.push(id.clone());
                        }
                    }
                }
            }
        }
        let finished: Vec<&String> = order
            .iter()
            .filter(|id| self.store.get(id).map(|s| matches!(s, RequestState::Completed | RequestState::Failed | RequestState::Cancelled | RequestState::Expired)).unwrap_or(false))
            .collect();
        let drop_n = finished.len().saturating_sub(keep_finished);
        let dropped: Vec<String> = finished.into_iter().take(drop_n).cloned().collect();
        let mut bytes = vec![];
        let mut seq = 0u64;
        let mut kept = 0usize;
        for id in order.iter().filter(|id| !dropped.contains(id)) {
            let (Some(r), Some(st)) = (reqs.get(id), self.store.get(id)) else { continue };
            seq += 1;
            kept += 1;
            bytes.extend(encode(&Value::obj().with("seq", Value::Num(seq as f64)).with("kind", Value::str("accepted")).with("request", r.to_json()).with("state", Value::str(st.name()))));
        }
        if let Err(e) = g.storage.replace_all(&bytes) {
            g.poisoned = true;
            return Err(JournalError::Io(e.to_string()));
        }
        g.next_seq = seq + 1;
        for id in &dropped {
            reqs.remove(id);
            self.store.remove(id);
        }
        Ok(Compaction { kept, dropped: dropped.len(), bytes_before: old.len(), bytes_after: bytes.len() })
    }

    pub fn state(&self, id: &str) -> Option<RequestState> {
        self.store.get(id)
    }

    pub fn request(&self, id: &str) -> Option<UserRequest> {
        self.requests.lock().unwrap().get(id).cloned()
    }

    pub fn ids(&self) -> Vec<String> {
        let mut v: Vec<String> = self.requests.lock().unwrap().keys().cloned().collect();
        v.sort();
        v
    }
}
