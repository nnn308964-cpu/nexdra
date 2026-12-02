//! Waiting sub-agents. A child that needs an answer ends its turn with `needs_input` and a question; the conversation
//! so far is kept here under a one-time token so a LATER `task` call (possibly in a later session of the same
//! conversation) can resume it with the reply. The token names a stored conversation, nothing more: on resume the child
//! is derived again from the caller's CURRENT permissions and its stored tool list, so waiting never widens authority.
//!
//! Stored content (the child's transcript) can contain file text it read, so every file is ENCRYPTED and SIGNED (AES-256 +
//! Ed25519 through the system OpenSSL 3 tool, see `nexdra_kernel::ossl::Sealer`), mode 0600 in a 0700 directory, capped in
//! number and age, and removed when the child finishes, is cancelled or is superseded. A file that fails its signature is
//! ignored (never decrypted, never deleted). If OpenSSL is unavailable the store is in memory only (session lifetime):
//! it never falls back to plaintext on disk. Keys are kept in a separate private directory; they protect the files if the
//! files are copied or read without that directory and make tampering detectable, not against the same user's key access.
//! Files written as plain JSON by v0.9.0 are sealed on first open and the plain copy is removed.

use nexdra_kernel::json::{self, Value};
use nexdra_kernel::ossl::Sealer;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const MAX_WAITING: usize = 16;
pub const MAX_AGE_SECS: u64 = 7 * 24 * 3600;
pub const MAX_TURNS: u32 = 6;

#[derive(Debug, Clone, PartialEq)]
pub struct Waiting {
    pub token: String,
    /// Principal id of the agent that delegated (only that agent may resume it).
    pub parent: String,
    pub agent: String,
    pub tools: Vec<String>,
    pub transcript: Vec<Value>,
    pub turns: u32,
    pub question: String,
    pub require_tool_use: bool,
    pub expect_files: Vec<String>,
    pub max_steps: usize,
    pub created: u64,
}

pub struct SuspendStore {
    dir: Option<PathBuf>,
    sealer: Option<Arc<Sealer>>,
    mem: Mutex<BTreeMap<String, Waiting>>,
    counter: std::sync::atomic::AtomicU64,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn valid_token(t: &str) -> bool {
    t.starts_with("wait-") && t.len() <= 64 && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

impl Waiting {
    fn to_json(&self) -> Value {
        let strs = |v: &Vec<String>| Value::Arr(v.iter().map(|s| Value::str(s)).collect());
        Value::obj()
            .with("token", Value::str(&self.token))
            .with("parent", Value::str(&self.parent))
            .with("agent", Value::str(&self.agent))
            .with("tools", strs(&self.tools))
            .with("transcript", Value::Arr(self.transcript.clone()))
            .with("turns", Value::Num(self.turns as f64))
            .with("question", Value::str(&self.question))
            .with("require_tool_use", Value::Bool(self.require_tool_use))
            .with("expect_files", strs(&self.expect_files))
            .with("max_steps", Value::Num(self.max_steps as f64))
            .with("created", Value::Num(self.created as f64))
    }

    fn from_json(v: &Value) -> Option<Waiting> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        let list = |k: &str| v.get(k).and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|y| y.as_str().map(String::from)).collect::<Vec<_>>());
        let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).filter(|n| *n >= 0);
        Some(Waiting {
            token: s("token")?,
            parent: s("parent")?,
            agent: s("agent")?,
            tools: list("tools")?,
            transcript: v.get("transcript")?.as_array()?.to_vec(),
            turns: n("turns")? as u32,
            question: s("question")?,
            require_tool_use: v.get("require_tool_use")?.as_bool()?,
            expect_files: list("expect_files")?,
            max_steps: n("max_steps")? as usize,
            created: n("created")? as u64,
        })
    }
}

impl SuspendStore {
    pub fn in_memory() -> SuspendStore {
        SuspendStore { dir: None, sealer: None, mem: Mutex::new(BTreeMap::new()), counter: Default::default() }
    }

    /// A sealed on-disk store. Fails (so the caller can use the in-memory store) when OpenSSL 3 is unavailable.
    pub fn in_dir(dir: PathBuf, keys: PathBuf) -> Result<SuspendStore, String> {
        let sealer = Arc::new(Sealer::open(&keys)?);
        Self::in_dir_with(dir, sealer)
    }

    pub fn in_dir_with(dir: PathBuf, sealer: Arc<Sealer>) -> Result<SuspendStore, String> {
        nexdra_kernel::ossl::private_dir(&dir)?;
        let st = SuspendStore { dir: Some(dir), sealer: Some(sealer), mem: Mutex::new(BTreeMap::new()), counter: Default::default() };
        st.migrate_plain();
        Ok(st)
    }

    /// v0.9.0 wrote `<token>.json` in plain text. Seal each readable one, then remove the plain file.
    fn migrate_plain(&self) {
        let Some(d) = &self.dir else { return };
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")) {
            let w = std::fs::read_to_string(e.path()).ok().and_then(|t| json::parse(&t).ok()).and_then(|v| Waiting::from_json(&v));
            if let Some(w) = w {
                if valid_token(&w.token) && self.put_file(&w).is_ok() {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }

    fn read_file(&self, p: &std::path::Path) -> Option<Waiting> {
        let bytes = std::fs::read(p).ok()?;
        let plain = self.sealer.as_ref()?.unseal(&bytes).ok()?;
        json::parse(std::str::from_utf8(&plain).ok()?).ok().and_then(|v| Waiting::from_json(&v))
    }

    pub fn new_token(&self) -> String {
        let n = self.counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        format!("wait-{}-{}-{}", now(), std::process::id(), n)
    }

    fn path(&self, token: &str) -> Option<PathBuf> {
        self.dir.as_ref().filter(|_| valid_token(token)).map(|d| d.join(format!("{}.nxs", token)))
    }

    /// Everything currently waiting (expired entries are removed first). Files that fail their signature are skipped,
    /// never decrypted and never deleted.
    pub fn list(&self) -> Vec<Waiting> {
        let out: Vec<Waiting> = match &self.dir {
            None => self.mem.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect(),
            Some(d) => std::fs::read_dir(d).map(|rd| rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "nxs")).filter_map(|e| self.read_file(&e.path())).collect()).unwrap_or_default(),
        };
        let t = now();
        let (live, old): (Vec<_>, Vec<_>) = out.into_iter().partition(|w| t.saturating_sub(w.created) <= MAX_AGE_SECS);
        for w in old {
            self.remove(&w.token);
        }
        let mut live = live;
        live.sort_by(|a, b| a.created.cmp(&b.created).then(a.token.cmp(&b.token)));
        live
    }

    pub fn put(&self, w: &Waiting) -> Result<(), String> {
        let others = self.list().into_iter().filter(|x| x.token != w.token).count();
        if others >= MAX_WAITING {
            return Err(format!("{} sub-agents are already waiting for answers; answer or cancel one first", MAX_WAITING));
        }
        if self.dir.is_some() {
            return self.put_file(w);
        }
        self.mem.lock().unwrap_or_else(|e| e.into_inner()).insert(w.token.clone(), w.clone());
        Ok(())
    }

    fn put_file(&self, w: &Waiting) -> Result<(), String> {
        let p = self.path(&w.token).ok_or("invalid token")?;
        let sealed = self.sealer.as_ref().ok_or("no sealer")?.seal(json::to_string(&w.to_json()).as_bytes())?;
        let tmp = p.with_extension("tmp");
        {
            use std::io::Write;
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            let mut f = o.open(&tmp).map_err(|e| format!("cannot store the waiting sub-agent: {}", e))?;
            f.write_all(&sealed).and_then(|_| f.sync_all()).map_err(|e| format!("cannot store the waiting sub-agent: {}", e))?;
        }
        std::fs::rename(&tmp, &p).map_err(|e| format!("cannot store the waiting sub-agent: {}", e))
    }

    /// The waiting child for `token`, only for the agent that delegated it.
    pub fn get(&self, token: &str, parent: &str) -> Result<Waiting, String> {
        let found = match self.path(token) {
            None if self.dir.is_some() => None,
            None => self.mem.lock().unwrap_or_else(|e| e.into_inner()).get(token).cloned(),
            Some(p) => self.read_file(&p),
        };
        let w = found.ok_or_else(|| format!("no sub-agent is waiting under '{}' (it was answered, cancelled, has expired, or its stored file failed its integrity check)", token))?;
        if w.parent != parent {
            return Err(format!("no sub-agent is waiting under '{}'", token));
        }
        Ok(w)
    }

    pub fn remove(&self, token: &str) {
        match self.path(token) {
            None => {
                self.mem.lock().unwrap_or_else(|e| e.into_inner()).remove(token);
            }
            Some(p) => {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}
