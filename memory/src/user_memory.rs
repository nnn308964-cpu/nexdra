//! Persistent user, project and episodic memory: durable, local-first facts that survive restarts and do not depend on
//! the working directory. This is separate from the retrieval engine in `engine.rs` and from the session tool memory.
//!
//! Guarantees: a save is reported only after the file was replaced atomically (`SAVED`/`UPDATED`); records are checked
//! when loaded and invalid lines are set aside, never fatal; secrets are refused; an explicit request to remember is
//! never dropped by an importance threshold; only relevant facts are returned for a prompt, within a size budget.

use crate::util::{atomic_write, now_ms};
use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};

pub const SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    Project,
    Episodic,
}

impl Scope {
    pub fn name(&self) -> &'static str {
        match self {
            Scope::User => "user",
            Scope::Project => "project",
            Scope::Episodic => "episodic",
        }
    }
    pub fn parse(s: &str) -> Option<Scope> {
        match s {
            "user" => Some(Scope::User),
            "project" => Some(Scope::Project),
            "episodic" => Some(Scope::Episodic),
            _ => None,
        }
    }
}

/// What a memory operation really did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Saved,
    Updated,
    Unchanged,
    Failed(String),
    Disabled,
    Refused(String),
}

impl Status {
    pub fn label(&self) -> &'static str {
        match self {
            Status::Saved => "SAVED",
            Status::Updated => "UPDATED",
            Status::Unchanged => "UNCHANGED",
            Status::Failed(_) => "FAILED",
            Status::Disabled => "DISABLED",
            Status::Refused(_) => "REFUSED",
        }
    }
    pub fn is_durable(&self) -> bool {
        matches!(self, Status::Saved | Status::Updated | Status::Unchanged)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub id: String,
    pub scope: Scope,
    /// Stable project identity for project-scoped facts (not the working directory).
    pub project: Option<String>,
    pub key: String,
    pub value: String,
    /// "explicit_user_instruction", "inferred", "import".
    pub source: String,
    pub importance: i64,
    pub confidence: i64,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub accessed_ms: u64,
    pub access_count: i64,
    pub tags: Vec<String>,
    pub expires_ms: Option<u64>,
}

impl Fact {
    fn to_json(&self) -> Value {
        Value::obj()
            .with("v", Value::Num(SCHEMA_VERSION as f64))
            .with("id", Value::str(&self.id))
            .with("scope", Value::str(self.scope.name()))
            .with("project", self.project.as_ref().map(|p| Value::str(p)).unwrap_or(Value::Null))
            .with("key", Value::str(&self.key))
            .with("value", Value::str(&self.value))
            .with("source", Value::str(&self.source))
            .with("importance", Value::Num(self.importance as f64))
            .with("confidence", Value::Num(self.confidence as f64))
            .with("created_ms", Value::Num(self.created_ms as f64))
            .with("updated_ms", Value::Num(self.updated_ms as f64))
            .with("accessed_ms", Value::Num(self.accessed_ms as f64))
            .with("access_count", Value::Num(self.access_count as f64))
            .with("tags", Value::Arr(self.tags.iter().map(|t| Value::str(t)).collect()))
            .with("expires_ms", self.expires_ms.map(|e| Value::Num(e as f64)).unwrap_or(Value::Null))
    }

    fn from_json(v: &Value) -> Result<Fact, String> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|x| x.to_string());
        let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
        let id = s("id").filter(|x| !x.is_empty()).ok_or("no id")?;
        let scope = s("scope").and_then(|x| Scope::parse(&x)).ok_or("bad scope")?;
        let key = s("key").filter(|x| !x.trim().is_empty()).ok_or("no key")?;
        let value = s("value").ok_or("no value")?;
        if n("v") > SCHEMA_VERSION {
            return Err("newer schema".into());
        }
        Ok(Fact {
            id,
            scope,
            project: s("project"),
            key,
            value,
            source: s("source").unwrap_or_else(|| "unknown".into()),
            importance: n("importance"),
            confidence: n("confidence"),
            created_ms: n("created_ms").max(0) as u64,
            updated_ms: n("updated_ms").max(0) as u64,
            accessed_ms: n("accessed_ms").max(0) as u64,
            access_count: n("access_count"),
            tags: v.get("tags").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|y| y.to_string())).collect()).unwrap_or_default(),
            expires_ms: v.get("expires_ms").and_then(|x| x.as_i64()).map(|x| x.max(0) as u64),
        })
    }
}

/// True when text looks like a credential. Such text is never stored in ordinary memory.
pub fn looks_secret(text: &str) -> bool {
    let t = text.to_lowercase();
    if ["password", "passwd", "api key", "api_key", "apikey", "secret", "token", "private key", "كلمة المرور", "كلمة السر"].iter().any(|k| t.contains(k)) {
        return true;
    }
    text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_').any(|w| {
        let l = w.len();
        (w.starts_with("sk-") && l >= 12) || (w.starts_with("AIza") && l >= 20) || (w.starts_with("ghp_") && l >= 20) || (l >= 32 && w.chars().all(|c| c.is_ascii_hexdigit()))
    })
}

/// An explicit request to remember something: returns (scope, key, value). "Remember my name is Muhammad" becomes the
/// user fact `name = Muhammad`; any other "remember ..." keeps the whole sentence as a note.
pub fn detect_explicit(text: &str) -> Option<(Scope, String, String)> {
    let t = text.trim();
    let lower = t.to_lowercase();
    let after = ["remember that ", "remember: ", "remember ", "please remember ", "تذكر أن ", "تذكر ان ", "تذكر ", "اتذكر ", "احفظ "]
        .iter()
        .find(|p| lower.starts_with(*p))
        .map(|p| p.len())?;
    // `lower` and `t` have the same byte layout for the ASCII prefixes; for Arabic prefixes compare by chars.
    let rest: String = if t.is_char_boundary(after) { t[after..].trim().to_string() } else { String::new() };
    if rest.is_empty() {
        return None;
    }
    let rl = rest.to_lowercase();
    for (prefix, key) in [("my name is ", "name"), ("i am called ", "name"), ("call me ", "name"), ("اسمي ", "name"), ("my favorite language is ", "favorite_language"), ("i prefer ", "preference")] {
        if rl.starts_with(prefix) {
            let v = rest.get(prefix.len()..).unwrap_or("").trim().trim_end_matches('.').to_string();
            if !v.is_empty() {
                return Some((Scope::User, key.to_string(), v));
            }
        }
    }
    let scope = if rl.contains("project") || rl.contains("nexdra") || rl.contains("المشروع") { Scope::Project } else { Scope::User };
    let key: String = rl.split_whitespace().take(4).collect::<Vec<_>>().join("_");
    Some((scope, format!("note_{}", key), rest))
}

pub struct UserMemory {
    path: PathBuf,
    facts: Vec<Fact>,
    pub enabled: bool,
    /// Lines that could not be read when the file was loaded (kept in a `.rejected` file, never fatal).
    pub rejected_on_load: usize,
}

impl UserMemory {
    /// Opens the memory kept in `dir` (file `memory.jsonl`). It is switched off while the file `disabled` exists there.
    pub fn open_in(dir: &Path) -> UserMemory {
        let mut m = UserMemory::open(&dir.join("memory.jsonl"));
        m.enabled = !dir.join("disabled").exists();
        m
    }

    /// Turns saving and retrieval on or off for everything that opens this directory. Stored facts are kept.
    pub fn set_enabled_in(dir: &Path, on: bool) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let marker = dir.join("disabled");
        if on {
            if marker.exists() {
                std::fs::remove_file(&marker).map_err(|e| e.to_string())?;
            }
            Ok(())
        } else {
            std::fs::write(&marker, b"off\n").map_err(|e| e.to_string())
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Opens (or starts) the memory file. A missing file is an empty memory; bad lines are set aside.
    pub fn open(path: &Path) -> UserMemory {
        let mut facts = Vec::new();
        let mut rejected = Vec::new();
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                match json::parse(line).map_err(|e| format!("{:?}", e)).and_then(|v| Fact::from_json(&v)) {
                    Ok(f) => facts.push(f),
                    Err(_) => rejected.push(line.to_string()),
                }
            }
        }
        if !rejected.is_empty() {
            let _ = atomic_write(&path.with_extension("rejected"), rejected.join("\n").as_bytes());
        }
        UserMemory { path: path.to_path_buf(), facts, enabled: true, rejected_on_load: rejected.len() }
    }

    fn persist(&self) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        if self.path.exists() {
            let _ = std::fs::copy(&self.path, self.path.with_extension("bak"));
        }
        let body: Vec<String> = self.facts.iter().map(|f| json::to_string(&f.to_json())).collect();
        let mut text = body.join("\n");
        text.push('\n');
        atomic_write(&self.path, text.as_bytes()).map_err(|e| e.to_string())
    }

    fn find(&self, scope: Scope, project: Option<&str>, key: &str) -> Option<usize> {
        self.facts.iter().position(|f| f.scope == scope && f.project.as_deref() == project && f.key.eq_ignore_ascii_case(key))
    }

    /// Saves or updates one fact. The status says what really happened; `Saved`/`Updated` mean the file was replaced.
    pub fn save(&mut self, scope: Scope, project: Option<&str>, key: &str, value: &str, source: &str) -> (Status, Option<String>) {
        if !self.enabled {
            return (Status::Disabled, None);
        }
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() || value.is_empty() {
            return (Status::Refused("empty key or value".into()), None);
        }
        if looks_secret(key) || looks_secret(value) {
            return (Status::Refused("it looks like a password, key or token; those are not stored in memory".into()), None);
        }
        let now = now_ms();
        let backup = self.facts.clone();
        let (status, id) = match self.find(scope, project, key) {
            Some(i) if self.facts[i].value == value => return (Status::Unchanged, Some(self.facts[i].id.clone())),
            Some(i) => {
                // An explicit correction becomes the active value.
                let f = &mut self.facts[i];
                f.value = value.to_string();
                f.source = source.to_string();
                f.updated_ms = now;
                (Status::Updated, f.id.clone())
            }
            None => {
                let id = format!("m{:x}{:03x}", now, self.facts.len() % 4096);
                self.facts.push(Fact {
                    id: id.clone(),
                    scope,
                    project: project.map(|p| p.to_string()),
                    key: key.to_string(),
                    value: value.to_string(),
                    source: source.to_string(),
                    importance: if source == "explicit_user_instruction" { 9 } else { 5 },
                    confidence: if source == "explicit_user_instruction" { 10 } else { 6 },
                    created_ms: now,
                    updated_ms: now,
                    accessed_ms: now,
                    access_count: 0,
                    tags: Vec::new(),
                    expires_ms: None,
                });
                (Status::Saved, id)
            }
        };
        match self.persist() {
            Ok(()) => (status, Some(id)),
            Err(e) => {
                self.facts = backup; // the memory in RAM must not claim what the disk does not hold
                (Status::Failed(e), None)
            }
        }
    }

    pub fn forget(&mut self, id: &str) -> Status {
        let before = self.facts.len();
        let backup = self.facts.clone();
        self.facts.retain(|f| f.id != id);
        if self.facts.len() == before {
            return Status::Unchanged;
        }
        match self.persist() {
            Ok(()) => Status::Saved,
            Err(e) => {
                self.facts = backup;
                Status::Failed(e)
            }
        }
    }

    /// Removes every fact. The caller must have asked the person to confirm.
    pub fn clear(&mut self) -> Status {
        let backup = std::mem::take(&mut self.facts);
        match self.persist() {
            Ok(()) => Status::Saved,
            Err(e) => {
                self.facts = backup;
                Status::Failed(e)
            }
        }
    }

    pub fn all(&self) -> &[Fact] {
        &self.facts
    }

    fn live(&self, f: &Fact) -> bool {
        f.expires_ms.is_none_or(|e| e > now_ms())
    }

    pub fn list(&self, scope: Option<Scope>, project: Option<&str>) -> Vec<&Fact> {
        self.facts.iter().filter(|f| self.live(f) && scope.is_none_or(|s| f.scope == s) && (f.scope != Scope::Project || f.project.as_deref() == project)).collect()
    }

    fn words(s: &str) -> Vec<String> {
        s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 2).map(|w| w.to_string()).collect()
    }

    pub fn search(&self, query: &str, scope: Option<Scope>, project: Option<&str>) -> Vec<&Fact> {
        let q = Self::words(query);
        let mut scored: Vec<(usize, &Fact)> = self
            .list(scope, project)
            .into_iter()
            .map(|f| {
                let hay = Self::words(&format!("{} {} {}", f.key.replace('_', " "), f.value, f.tags.join(" ")));
                (q.iter().filter(|w| hay.contains(w)).count(), f)
            })
            .filter(|(n, _)| *n > 0)
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.importance.cmp(&a.1.importance)));
        scored.into_iter().map(|(_, f)| f).collect()
    }

    /// The memory text for the start of a conversation and for each request: the stable user profile (name,
    /// preferences) plus facts that match the request, within `budget_chars`. Nothing else is injected.
    pub fn retrieve_for_context(&mut self, request: &str, project: Option<&str>, budget_chars: usize) -> String {
        if !self.enabled {
            return String::new();
        }
        let mut picked: Vec<String> = Vec::new();
        let mut ids: Vec<String> = Vec::new();
        let profile: Vec<&Fact> = self.list(Some(Scope::User), None).into_iter().filter(|f| f.importance >= 9 && ["name", "preference", "favorite_language"].contains(&f.key.as_str())).collect();
        for f in profile.iter().copied().chain(self.search(request, None, project)) {
            if ids.contains(&f.id) {
                continue;
            }
            ids.push(f.id.clone());
            picked.push(format!("- [{}] {}: {}", f.scope.name(), f.key.replace('_', " "), f.value));
        }
        let mut out = String::new();
        for line in &picked {
            if out.len() + line.len() + 1 > budget_chars {
                break;
            }
            out.push_str(line);
            out.push('\n');
        }
        let used = out.lines().count();
        let now = now_ms();
        for f in self.facts.iter_mut().filter(|f| ids[..used].contains(&f.id)) {
            f.accessed_ms = now;
            f.access_count += 1;
        }
        if out.is_empty() {
            return out;
        }
        format!("# What the person told Nexdra to remember (saved on this machine; use it, do not repeat it back unasked)\n{}", out)
    }

    /// One JSON document of every fact, for backup or transfer.
    pub fn export(&self) -> String {
        json::to_string(&Value::obj().with("schema", Value::Num(SCHEMA_VERSION as f64)).with("facts", Value::Arr(self.facts.iter().map(|f| f.to_json()).collect())))
    }

    /// Imports facts from an export. Malformed records and secrets are skipped (counted), duplicates are not added,
    /// existing facts are kept unless `overwrite` says the person confirmed replacing them.
    pub fn import(&mut self, text: &str, overwrite: bool) -> Result<(usize, usize), String> {
        let v = json::parse(text).map_err(|e| format!("not valid JSON: {:?}", e))?;
        let list = v.get("facts").and_then(|f| f.as_array()).ok_or("no facts list")?;
        let (mut added, mut skipped) = (0, 0);
        for item in list {
            match Fact::from_json(item) {
                Ok(f) if !looks_secret(&f.key) && !looks_secret(&f.value) => match self.find(f.scope, f.project.as_deref(), &f.key) {
                    Some(i) if overwrite => {
                        self.facts[i].value = f.value;
                        added += 1;
                    }
                    Some(_) => skipped += 1,
                    None => {
                        self.facts.push(f);
                        added += 1;
                    }
                },
                _ => skipped += 1,
            }
        }
        self.persist()?;
        Ok((added, skipped))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-um-{}-{}-{:?}", name, now_ms(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("memory.jsonl")
    }

    #[test]
    fn an_explicit_save_survives_a_restart_and_is_retrieved_for_a_fresh_conversation() {
        let p = temp("restart");
        let mut m = UserMemory::open(&p);
        let (scope, key, value) = detect_explicit("Remember my name is Muhammad.").unwrap();
        assert_eq!((scope, key.as_str(), value.as_str()), (Scope::User, "name", "Muhammad"));
        let (st, id) = m.save(scope, None, &key, &value, "explicit_user_instruction");
        assert_eq!(st, Status::Saved);
        assert!(id.is_some());
        drop(m); // "exit Nexdra"
        let mut again = UserMemory::open(&p); // a new process, any working directory
        let ctx = again.retrieve_for_context("What is my name?", None, 500);
        assert!(ctx.contains("name: Muhammad"), "{ctx}");
    }

    #[test]
    fn corrections_update_duplicates_do_not_multiply_and_forget_removes() {
        let p = temp("update");
        let mut m = UserMemory::open(&p);
        assert_eq!(m.save(Scope::User, None, "name", "Ali", "explicit_user_instruction").0, Status::Saved);
        assert_eq!(m.save(Scope::User, None, "name", "Ali", "explicit_user_instruction").0, Status::Unchanged);
        let (st, id) = m.save(Scope::User, None, "name", "Muhammad", "explicit_user_instruction");
        assert_eq!(st, Status::Updated);
        assert_eq!(m.all().len(), 1);
        assert_eq!(m.all()[0].value, "Muhammad");
        assert_eq!(m.forget(&id.unwrap()), Status::Saved);
        assert!(UserMemory::open(&p).all().is_empty());
    }

    #[test]
    fn secrets_are_refused_and_disabled_memory_never_claims_a_save() {
        let p = temp("secret");
        let mut m = UserMemory::open(&p);
        assert!(matches!(m.save(Scope::User, None, "note", "my password is hunter2", "explicit_user_instruction").0, Status::Refused(_)));
        assert!(matches!(m.save(Scope::User, None, "k", "sk-abcdefghijklmnop", "inferred").0, Status::Refused(_)));
        m.enabled = false;
        assert_eq!(m.save(Scope::User, None, "name", "Ali", "explicit_user_instruction").0, Status::Disabled);
        assert!(m.retrieve_for_context("name", None, 500).is_empty());
        assert!(!p.exists());
    }

    #[test]
    fn a_damaged_line_is_set_aside_and_the_rest_still_loads() {
        let p = temp("corrupt");
        let mut m = UserMemory::open(&p);
        m.save(Scope::User, None, "name", "Ali", "explicit_user_instruction");
        let mut text = std::fs::read_to_string(&p).unwrap();
        text.push_str("{not json\n");
        std::fs::write(&p, text).unwrap();
        let m2 = UserMemory::open(&p);
        assert_eq!((m2.all().len(), m2.rejected_on_load), (1, 1));
        assert!(p.with_extension("rejected").exists());
    }

    #[test]
    fn only_relevant_facts_are_injected_and_the_budget_is_respected() {
        let p = temp("relevant");
        let mut m = UserMemory::open(&p);
        m.save(Scope::User, None, "name", "Muhammad", "explicit_user_instruction");
        m.save(Scope::User, None, "phone_testing", "test Nexdra on Termux ARM32", "explicit_user_instruction");
        m.save(Scope::User, None, "garden", "roses need pruning in spring", "inferred");
        let ctx = m.retrieve_for_context("How should I test Nexdra on my phone? termux", None, 2000);
        assert!(ctx.contains("Termux") && ctx.contains("Muhammad"));
        assert!(!ctx.contains("roses"));
        assert!(m.retrieve_for_context("termux", None, 20).len() < 200, "a tiny budget keeps the text small");
    }

    #[test]
    fn project_facts_belong_to_their_project_and_export_import_round_trips() {
        let p = temp("project");
        let mut m = UserMemory::open(&p);
        m.save(Scope::Project, Some("proj-a"), "build", "cargo build --release", "explicit_user_instruction");
        assert_eq!(m.list(None, Some("proj-a")).len(), 1);
        assert_eq!(m.list(None, Some("proj-b")).len(), 0);
        let dump = m.export();
        let q = temp("import");
        let mut other = UserMemory::open(&q);
        assert_eq!(other.import(&dump, false).unwrap(), (1, 0));
        assert_eq!(other.import(&dump, false).unwrap(), (0, 1), "duplicates are not added again");
        assert!(other.import("nonsense", false).is_err());
    }

    #[test]
    fn explicit_requests_are_detected_without_an_importance_threshold() {
        assert_eq!(detect_explicit("remember that I prefer short answers").unwrap().0, Scope::User);
        assert!(detect_explicit("hello there").is_none());
        assert!(detect_explicit("remember ").is_none());
        let (_, k, v) = detect_explicit("Remember I prefer Arabic explanations").unwrap();
        assert_eq!((k.as_str(), v.as_str()), ("preference", "Arabic explanations"));
    }
}
