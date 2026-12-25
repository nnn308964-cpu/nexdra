//! Nexdra Workspace OS: the domain layer (spec `Nexdra_Workspace_OS_Engineering_Specification`, Phase 1 and parts of 3, 4 and 5).
//!
//! Persistence is the existing memory engine (journal, versions, atomic batches, verify), opened in its own directory, so there is no second
//! database. Every mutation is ONE atomic batch: the change(s) plus an audit event (plus an idempotency record), then read back; if any
//! step fails nothing is claimed and nothing is half-written. The AI proposes; this layer validates and commits.
//! Not in this crate yet (see docs/WORKSPACE_OS_AUDIT.md): storage providers, search wiring, context packages, watcher, sync, backup, UI.

pub mod backup;
pub mod discover;
pub mod insight;
pub mod mode;
pub mod net;
pub mod plan;
pub mod resolver;
pub mod schema;
pub mod storage;
pub mod sync;
pub mod tool;
mod tool_ext;

use nexdra_kernel::json::Value;
use nexdra_memory::engine::{Engine, EngineConfig, EngineError, NewRecord, Record};
use nexdra_memory::graph::{self, Dir};
use schema::Schema;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(crate) const NS_META: &str = "wos:meta";
const NS_SCHEMA: &str = "wos:schema";
const NS_REL: &str = "wos:rel";
const NS_EVENT: &str = "wos:event";
const NS_OP: &str = "wos:op";
const NS_DESIGN: &str = "wos:design";
pub(crate) const NS_CHG: &str = "wos:chg";
const SRC: &str = "workspace-os";

/// A listing never reads more than this many objects of one type (a larger set needs a secondary index; stated, not hidden).
pub const MAX_SCAN: usize = 50_000;

#[derive(Debug, Clone, PartialEq)]
pub enum WsError {
    Invalid(Vec<String>),
    NotFound(String),
    /// The object exists but lies outside the scope of the request (reported like NotFound: other projects are never revealed).
    OutOfScope(String),
    Conflict(String),
    Refused(String),
    Storage(String),
    /// The write returned success but reading it back did not match: nothing is reported as done.
    Unverified(String),
}
impl std::fmt::Display for WsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsError::Invalid(v) => write!(f, "invalid: {}", v.join("; ")),
            WsError::NotFound(s) | WsError::OutOfScope(s) => write!(f, "not found: {}", s),
            WsError::Conflict(s) => write!(f, "conflict: {}", s),
            WsError::Refused(s) => write!(f, "refused: {}", s),
            WsError::Storage(s) => write!(f, "storage: {}", s),
            WsError::Unverified(s) => write!(f, "not verified: {}", s),
        }
    }
}
impl From<EngineError> for WsError {
    fn from(e: EngineError) -> WsError {
        match e {
            EngineError::Conflict { id, expected, actual } => WsError::Conflict(format!("{} changed (expected version {}, found {})", id, expected, actual)),
            EngineError::NotFound(s) => WsError::NotFound(s),
            other => WsError::Storage(other.to_string()),
        }
    }
}
fn invalid<T>(m: impl Into<String>) -> Result<T, WsError> {
    Err(WsError::Invalid(vec![m.into()]))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    UserConfirmed,
    Verified,
    Observed,
    Inferred,
    Proposed,
    Outdated,
    Conflicting,
}
impl Label {
    pub fn name(self) -> &'static str {
        match self {
            Label::UserConfirmed => "user_confirmed",
            Label::Verified => "verified",
            Label::Observed => "observed",
            Label::Inferred => "inferred",
            Label::Proposed => "proposed",
            Label::Outdated => "outdated",
            Label::Conflicting => "conflicting",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Actor {
    pub kind: &'static str, // user | agent | automation | system
    pub id: String,
}
impl Actor {
    pub fn user(id: &str) -> Actor {
        Actor { kind: "user", id: id.into() }
    }
    pub fn agent(id: &str) -> Actor {
        Actor { kind: "agent", id: id.into() }
    }
    fn to_value(&self) -> Value {
        Value::obj().with("kind", Value::str(self.kind)).with("id", Value::str(&self.id))
    }
    /// What an AI-authored change may claim: never "user confirmed".
    fn max_label(&self) -> Label {
        if self.kind == "user" {
            Label::UserConfirmed
        } else {
            Label::Inferred
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    /// Everything in the workspace: used only when the request explicitly crosses projects.
    Workspace,
    /// One project and what is inside it.
    Project(String),
}

#[derive(Debug, Clone)]
pub struct Object {
    pub id: String,
    pub ty: String,
    pub project_id: Option<String>,
    pub fields: Value,
    pub tags: Vec<String>,
    pub label: String,
    pub source: String,
    pub ver: u64,
    pub created_at: u64,
    pub updated_at: u64,
    pub created_by: String,
}
impl Object {
    pub fn text(&self, f: &str) -> &str {
        self.fields.get(f).and_then(|x| x.as_str()).unwrap_or("")
    }
    pub fn name(&self) -> &str {
        for k in ["name", "title", "statement", "label"] {
            let t = self.text(k);
            if !t.is_empty() {
                return t;
            }
        }
        &self.id
    }
    pub fn to_value(&self) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("type", Value::str(&self.ty))
            .with("project_id", self.project_id.as_ref().map(|p| Value::str(p)).unwrap_or(Value::Null))
            .with("fields", self.fields.clone())
            .with("tags", Value::Arr(self.tags.iter().map(|t| Value::str(t)).collect()))
            .with("provenance", Value::obj().with("label", Value::str(&self.label)).with("source", Value::str(&self.source)))
            .with("version", Value::Num(self.ver as f64))
    }
}

pub struct NewObject<'a> {
    pub actor: &'a Actor,
    pub ty: &'a str,
    pub project_id: Option<&'a str>,
    pub fields: Value,
    pub tags: Vec<String>,
    pub label: Label,
    pub source: &'a str,
    /// Retrying with the same key returns the first result and writes nothing new.
    pub op_key: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    pub id: String,
    pub ver: u64,
    pub replayed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub ty: Option<String>,
    pub project_id: Option<String>,
    pub tag: Option<String>,
    pub status: Option<String>,
    pub name_contains: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub from: String,
    pub rel: String,
    pub to: String,
    /// True for relations that stop work (depends_on, blocks); the others only inform.
    pub blocking: bool,
}

/// The relation vocabulary. A relation outside it must start with `x_` (user-defined, informational only).
pub const RELATIONS: [&str; 11] = ["member_of", "contains", "references", "related_to", "depends_on", "blocks", "generated_by", "supersedes", "attached_to", "derived_from", "parent_of"];
const ACYCLIC: [&str; 6] = ["contains", "parent_of", "depends_on", "blocks", "supersedes", "derived_from"];
const SINGLE_PARENT: [&str; 2] = ["contains", "parent_of"];
const BLOCKING: [&str; 2] = ["depends_on", "blocks"];

pub fn is_blocking(rel: &str) -> bool {
    BLOCKING.contains(&rel)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Complexity {
    Simple,
    Medium,
    Large,
}
impl Complexity {
    /// Adaptive complexity: the structure may not outgrow the objective. (objects, custom types)
    pub fn limits(self) -> (usize, usize) {
        match self {
            Complexity::Simple => (3, 0),
            Complexity::Medium => (30, 3),
            Complexity::Large => (300, 15),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Complexity::Simple => "simple",
            Complexity::Medium => "medium",
            Complexity::Large => "large",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FolderSpec {
    pub name: String,
    /// Name of another folder in the same design; `None` puts it directly in the project.
    pub parent: Option<String>,
}

/// A project's structure as proposed by the AI (or dictated by the user). It is a proposal until `create_project` validates and commits it.
#[derive(Debug, Clone)]
pub struct Design {
    pub complexity: Complexity,
    pub rationale: String,
    pub folders: Vec<FolderSpec>,
    pub notes: Vec<(String, String)>,
    pub types_used: Vec<String>,
}

pub struct NewProject<'a> {
    pub actor: &'a Actor,
    pub name: &'a str,
    pub purpose: &'a str,
    pub design: Option<Design>,
    pub label: Label,
    pub op_key: Option<&'a str>,
    /// Set only when the person explicitly chose to create another project with a name that already exists.
    pub allow_same_name: bool,
}

pub struct Workspace {
    engine: Arc<Engine>,
    dir: PathBuf,
    pub id: String,
    pub name: String,
    pub device_id: String,
    /// This device's change counter. Held for the whole of a commit, so changes are numbered in the order they were written.
    seq: Mutex<u64>,
}

/// Kinds whose state is replicated to other devices (everything a person would expect to see on the other device).
pub(crate) fn replicated(kind: &str) -> bool {
    matches!(kind, "obj" | "schema" | "design" | "rel" | "event" | "rev" | "asset_blob")
}
/// Kinds that carry a version vector (state that can be edited concurrently). Events and relations are add-only, so they need none.
pub(crate) fn has_vv(kind: &str) -> bool {
    matches!(kind, "obj" | "schema" | "design" | "rev")
}

pub(crate) fn chg_id(device: &str, seq: u64) -> String {
    format!("chg:{}:{:012}", device, seq)
}
pub(crate) fn vv_from(body: &Value) -> std::collections::BTreeMap<String, u64> {
    body.get("_vv").and_then(|v| v.as_object()).map(|m| m.iter().filter_map(|(k, v)| v.as_i64().map(|n| (k.clone(), n as u64))).collect()).unwrap_or_default()
}
pub(crate) fn vv_to_value(vv: &std::collections::BTreeMap<String, u64>) -> Value {
    Value::Obj(vv.iter().map(|(k, v)| (k.clone(), Value::Num(*v as f64))).collect())
}

pub(crate) fn hexstr(d: &[u8]) -> String {
    d.iter().map(|b| format!("{:02x}", b)).collect()
}

fn rid(prefix: &str) -> String {
    format!("{}_{}", prefix, nexdra_kernel::ossl::random_hex(8).unwrap_or_else(|_| format!("{:x}", nexdra_memory::util::now_ms())))
}
fn now() -> u64 {
    nexdra_memory::util::now_ms()
}
fn prefix_of(ty: &str) -> &'static str {
    match ty {
        "project" => "prj",
        "folder" => "fld",
        "note" => "note",
        "idea" => "idea",
        "decision" => "dec",
        "task_ref" => "tsk",
        "resource" => "res",
        "collection" => "col",
        "milestone" => "mil",
        "file_asset" => "fil",
        "inbox_item" => "inb",
        "rule" => "rul",
        _ => "obj",
    }
}
fn ns_of(ty: &str) -> String {
    format!("wos:o:{}", ty)
}

fn obj_of(r: &Record) -> Option<Object> {
    let b = &r.body;
    Some(Object {
        id: r.id.clone(),
        ty: b.get("type")?.as_str()?.to_string(),
        project_id: b.get("project_id").and_then(|x| x.as_str()).map(String::from),
        fields: b.get("fields")?.clone(),
        tags: b.get("tags").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
        label: b.get("provenance").and_then(|p| p.get("label")).and_then(|x| x.as_str()).unwrap_or("observed").to_string(),
        source: b.get("provenance").and_then(|p| p.get("source")).and_then(|x| x.as_str()).unwrap_or("").to_string(),
        ver: r.ver,
        created_at: b.get("created_at").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
        updated_at: b.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
        created_by: b.get("created_by").and_then(|x| x.as_str()).unwrap_or("").to_string(),
    })
}

impl Workspace {
    /// Creates a new workspace in `dir` (which must not already hold one) and registers this device.
    pub fn create(dir: &Path, name: &str, device_label: &str, platform: &str) -> Result<Workspace, WsError> {
        Self::create_with(dir, name, None, device_label, platform)
    }

    /// Creates this device's copy of an existing workspace (same workspace id, new device id). It starts empty; a sync fills it.
    pub fn create_replica(dir: &Path, name: &str, workspace_id: &str, device_label: &str, platform: &str) -> Result<Workspace, WsError> {
        if !workspace_id.starts_with("ws_") {
            return invalid("a workspace id starts with ws_");
        }
        Self::create_with(dir, name, Some(workspace_id), device_label, platform)
    }

    fn create_with(dir: &Path, name: &str, existing: Option<&str>, device_label: &str, platform: &str) -> Result<Workspace, WsError> {
        if name.trim().is_empty() || name.len() > 120 {
            return invalid("a workspace name is 1-120 characters");
        }
        if dir.join("engine").exists() {
            return Err(WsError::Conflict(format!("{} already holds a workspace", dir.display())));
        }
        std::fs::create_dir_all(dir).map_err(|e| WsError::Storage(e.to_string()))?;
        let engine = Engine::open_shared(&dir.join("engine"), EngineConfig::default())?;
        let id = existing.map(String::from).unwrap_or_else(|| rid("ws"));
        engine.put(
            NewRecord::new(NS_META, "wsmeta", SRC, Value::obj().with("workspace_id", Value::str(&id)).with("name", Value::str(name)).with("created_at", Value::Num(now() as f64)))
                .id("workspace")
                .expect(0),
        )?;
        let w = Workspace { engine, dir: dir.to_path_buf(), id, name: name.into(), device_id: String::new(), seq: Mutex::new(0) };
        let device_id = w.register_device(device_label, platform)?;
        Ok(Workspace { device_id, ..w })
    }

    /// Opens an existing workspace. The device identity lives beside it (never inside the synchronized data); a new device gets a new id.
    pub fn open(dir: &Path) -> Result<Workspace, WsError> {
        if !dir.join("engine").exists() {
            return Err(WsError::NotFound(format!("no workspace in {}", dir.display())));
        }
        let engine = Engine::open_shared(&dir.join("engine"), EngineConfig::default())?;
        let meta = engine.get("workspace")?.ok_or_else(|| WsError::Storage("the workspace record is missing".into()))?;
        let id = meta.body.get("workspace_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let name = meta.body.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let w = Workspace { engine, dir: dir.to_path_buf(), id, name, device_id: String::new(), seq: Mutex::new(0) };
        let device_id = match std::fs::read_to_string(dir.join("device.id")) {
            Ok(t) if t.trim().starts_with("dev_") => t.trim().to_string(),
            _ => w.register_device("this device", "unknown")?,
        };
        let seq = w.engine.get(&format!("seq:{}", device_id))?.filter(|r| !r.deleted).and_then(|r| r.body.get("seq").and_then(|x| x.as_i64())).unwrap_or(0) as u64;
        Ok(Workspace { device_id, seq: Mutex::new(seq), ..w })
    }

    fn register_device(&self, label: &str, platform: &str) -> Result<String, WsError> {
        let id = rid("dev");
        self.engine.put(
            NewRecord::new(
                NS_META,
                "device",
                SRC,
                Value::obj().with("device_id", Value::str(&id)).with("label", Value::str(label)).with("platform", Value::str(platform)).with("registered_at", Value::Num(now() as f64)),
            )
            .id(&id),
        )?;
        std::fs::write(self.dir.join("device.id"), format!("{}\n", id)).map_err(|e| WsError::Storage(e.to_string()))?;
        Ok(id)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    // ---- the one write path ----------------------------------------------------------------------------------------------------------

    /// Writes a batch atomically. Replicated records get a version vector stamped with this device's next change number, and a change entry
    /// (`chg:<device>:<seq>`) naming the record, so another device can ask "what changed since N" and so the order of changes is known.
    pub(crate) fn commit(&self, mut batch: Vec<NewRecord>) -> Result<Vec<nexdra_memory::engine::Stored>, WsError> {
        let mut seq = self.seq.lock().unwrap_or_else(|e| e.into_inner());
        let mut n = *seq;
        let mut extra = vec![];
        for r in batch.iter_mut() {
            let kind = if r.delete { self.engine.get(r.id.as_deref().unwrap_or("")).ok().flatten().map(|x| x.kind).unwrap_or_default() } else { r.kind.clone() };
            if !replicated(&kind) {
                continue;
            }
            n += 1;
            let id = r.id.clone().ok_or_else(|| WsError::Storage("a replicated record needs an id".into()))?;
            if !r.delete && has_vv(&kind) {
                let mut vv = self.vv_of(&id)?;
                vv.insert(self.device_id.clone(), n);
                if let Value::Obj(m) = &mut r.body {
                    m.insert("_vv".into(), vv_to_value(&vv));
                }
            }
            let (ns, k) = if r.delete { ("-".to_string(), kind.clone()) } else { (r.ns.clone(), kind.clone()) };
            extra.push(
                NewRecord::new(
                    &format!("{}:{}", NS_CHG, self.device_id),
                    "chg",
                    SRC,
                    Value::obj()
                        .with("device", Value::str(&self.device_id))
                        .with("seq", Value::Num(n as f64))
                        .with("rid", Value::str(&id))
                        .with("ns", Value::str(&ns))
                        .with("kind", Value::str(&k))
                        .with("tomb", Value::Bool(r.delete))
                        .with("at", Value::Num(now() as f64)),
                )
                .id(&chg_id(&self.device_id, n)),
            );
        }
        if n != *seq {
            extra.push(NewRecord::new(NS_META, "seq", SRC, Value::obj().with("seq", Value::Num(n as f64))).id(&format!("seq:{}", self.device_id)));
        }
        batch.extend(extra);
        let out = self.engine.put_batch(batch)?;
        *seq = n;
        Ok(out)
    }

    pub(crate) fn vv_of(&self, id: &str) -> Result<std::collections::BTreeMap<String, u64>, WsError> {
        Ok(self.engine.get(id)?.filter(|r| !r.deleted).map(|r| vv_from(&r.body)).unwrap_or_default())
    }

    /// The last change number written by `device` that this workspace has recorded (own changes and ones received from others).
    pub fn change_cursor(&self, device: &str) -> Result<u64, WsError> {
        if device == self.device_id {
            return Ok(*self.seq.lock().unwrap_or_else(|e| e.into_inner()));
        }
        Ok(self.engine.get(&format!("cursor:{}", device))?.filter(|r| !r.deleted).and_then(|r| r.body.get("seq").and_then(|x| x.as_i64())).unwrap_or(0) as u64)
    }

    // ---- schemas -------------------------------------------------------------------------------------------------------------------

    pub fn schema(&self, ty: &str) -> Result<Schema, WsError> {
        if let Some(b) = schema::builtin().into_iter().find(|s| s.name == ty) {
            return Ok(b);
        }
        let r = self.engine.get(&format!("schema:{}", ty))?.ok_or_else(|| WsError::NotFound(format!("no object type '{}'", ty)))?;
        Schema::from_value(&r.body).map_err(WsError::Storage)
    }

    pub fn types(&self) -> Result<Vec<Schema>, WsError> {
        let mut v = schema::builtin();
        for r in self.engine.in_namespace(NS_SCHEMA, None, 1000)? {
            if let Ok(s) = Schema::from_value(&r.body) {
                v.push(s);
            }
        }
        Ok(v)
    }

    /// Defines a new object type, or the next version of a custom one. Built-in types cannot be redefined.
    pub fn define_type(&self, actor: &Actor, mut s: Schema) -> Result<Done, WsError> {
        s.builtin = false;
        s.check_definition().map_err(|e| WsError::Invalid(vec![e]))?;
        if schema::builtin_names().contains(&s.name) {
            return Err(WsError::Refused(format!("'{}' is a built-in type and cannot be redefined", s.name)));
        }
        for fd in &s.fields {
            if let schema::FieldType::Reference(Some(t)) = &fd.ty {
                if t != &s.name {
                    self.schema(t).map_err(|_| WsError::Invalid(vec![format!("field '{}' refers to unknown type '{}'", fd.name, t)]))?;
                }
            }
        }
        let id = format!("schema:{}", s.name);
        let prev = self.engine.get(&id)?;
        let expect = match &prev {
            Some(r) => {
                let old = Schema::from_value(&r.body).map_err(WsError::Storage)?;
                old.can_replace_with(&s).map_err(WsError::Refused)?;
                r.ver
            }
            None => {
                s.version = 1;
                0
            }
        };
        let ev = self.event(actor, "define_type", &[&id], "committed", Value::obj().with("version", Value::Num(s.version as f64)));
        let out = self.commit(vec![NewRecord::new(NS_SCHEMA, "schema", SRC, s.to_value()).id(&id).expect(expect), ev])?;
        let stored = self.engine.get(&id)?.ok_or_else(|| WsError::Unverified(id.clone()))?;
        if Schema::from_value(&stored.body).map(|x| x.version) != Ok(s.version) {
            return Err(WsError::Unverified(format!("{} was not read back as version {}", id, s.version)));
        }
        Ok(Done { id, ver: out[0].ver, replayed: false })
    }

    // ---- events and idempotency ----------------------------------------------------------------------------------------------------

    fn event(&self, actor: &Actor, op: &str, ids: &[&str], result: &str, detail: Value) -> NewRecord {
        let id = rid("evt");
        NewRecord::new(
            NS_EVENT,
            "event",
            SRC,
            Value::obj()
                .with("actor", actor.to_value())
                .with("operation", Value::str(op))
                .with("object_ids", Value::Arr(ids.iter().map(|i| Value::str(i)).collect()))
                .with("result", Value::str(result))
                .with("at", Value::Num(now() as f64))
                .with("device_id", Value::str(&self.device_id))
                .with("detail", detail),
        )
        .id(&id)
    }

    /// The audit trail, newest first. Events are append-only records; nothing here edits them.
    pub fn events(&self, object_id: Option<&str>, limit: usize) -> Result<Vec<Value>, WsError> {
        let mut v: Vec<Value> = self
            .engine
            .in_namespace(NS_EVENT, None, MAX_SCAN)?
            .into_iter()
            .map(|r| r.body.with("event_id", Value::str(&r.id)))
            .filter(|b| object_id.map(|o| b.get("object_ids").and_then(|a| a.as_array()).map(|a| a.iter().any(|x| x.as_str() == Some(o))).unwrap_or(false)).unwrap_or(true))
            .collect();
        v.sort_by_key(|b| std::cmp::Reverse(b.get("at").and_then(|x| x.as_i64()).unwrap_or(0)));
        v.truncate(limit);
        Ok(v)
    }

    fn op_record_id(key: &str) -> String {
        format!("op:{}", &nexdra_memory::util::sha256_hex(key.as_bytes())[..24])
    }
    fn replay(&self, key: Option<&str>) -> Result<Option<Done>, WsError> {
        let Some(k) = key else { return Ok(None) };
        Ok(self.engine.get(&Self::op_record_id(k))?.map(|r| Done {
            id: r.body.get("result_id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            ver: r.body.get("ver").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
            replayed: true,
        }))
    }
    fn op_record(&self, key: Option<&str>, id: &str, ver: u64) -> Option<NewRecord> {
        key.map(|k| {
            NewRecord::new(NS_OP, "op", SRC, Value::obj().with("result_id", Value::str(id)).with("ver", Value::Num(ver as f64)).with("at", Value::Num(now() as f64)))
                .id(&Self::op_record_id(k))
                .expect(0)
        })
    }

    // ---- objects -------------------------------------------------------------------------------------------------------------------

    fn exists_of(&self, id: &str, ty: Option<&str>) -> bool {
        self.engine.get(id).ok().flatten().filter(|r| !r.deleted && r.kind == "obj").and_then(|r| obj_of(&r)).map(|o| ty.map(|t| t == o.ty).unwrap_or(true)).unwrap_or(false)
    }

    fn check_tags(tags: &[String]) -> Result<(), WsError> {
        if tags.len() > 20 || tags.iter().any(|t| t.trim().is_empty() || t.chars().count() > 40) {
            return invalid("up to 20 tags of 1-40 characters");
        }
        Ok(())
    }

    fn check_provenance(actor: &Actor, label: Label) -> Result<(), WsError> {
        if label == Label::UserConfirmed && actor.max_label() != Label::UserConfirmed {
            return Err(WsError::Refused("only the person can mark something user_confirmed; an agent's work is inferred or proposed".into()));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)] // builds one record from its columns
    fn object_record(&self, id: &str, ty: &str, project_id: Option<&str>, fields: &Value, tags: &[String], label: Label, source: &str, actor: &Actor, created: Option<(u64, String)>) -> NewRecord {
        let (cat, cby) = created.unwrap_or((now(), actor.id.clone()));
        NewRecord::new(
            &ns_of(ty),
            "obj",
            SRC,
            Value::obj()
                .with("type", Value::str(ty))
                .with("project_id", project_id.map(Value::str).unwrap_or(Value::Null))
                .with("fields", fields.clone())
                .with("tags", Value::Arr(tags.iter().map(|t| Value::str(t)).collect()))
                .with("provenance", Value::obj().with("label", Value::str(label.name())).with("source", Value::str(source)))
                .with("created_at", Value::Num(cat as f64))
                .with("created_by", Value::str(&cby))
                .with("updated_at", Value::Num(now() as f64)),
        )
        .id(id)
    }

    fn validate_new(&self, n: &NewObject) -> Result<Schema, WsError> {
        Self::check_provenance(n.actor, n.label)?;
        Self::check_tags(&n.tags)?;
        let s = self.schema(n.ty)?;
        match (n.ty, n.project_id) {
            ("project", Some(_)) => return invalid("a project is not inside another project; relate them with parent_of"),
            ("project", None) => {}
            (_, Some(p)) => {
                if !self.exists_of(p, Some("project")) {
                    return Err(WsError::NotFound(format!("project {}", p)));
                }
                if self.get_unscoped(p)?.map(|o| o.text("status") == "archived").unwrap_or(false) {
                    return Err(WsError::Refused("the project is archived; restore it before adding to it".into()));
                }
            }
            _ => {}
        }
        s.validate(&n.fields, &|id, t| self.exists_of(id, t)).map_err(WsError::Invalid)?;
        Ok(s)
    }

    pub fn create_object(&self, n: NewObject) -> Result<Done, WsError> {
        if let Some(d) = self.replay(n.op_key)? {
            return Ok(d);
        }
        if n.ty == "project" {
            return Err(WsError::Refused("use create_project: a project needs the reuse-before-create check".into()));
        }
        self.validate_new(&n)?;
        let id = rid(prefix_of(n.ty));
        let rec = self.object_record(&id, n.ty, n.project_id, &n.fields, &n.tags, n.label, n.source, n.actor, None);
        let ev = self.event(n.actor, "create_object", &[&id], "committed", Value::obj().with("type", Value::str(n.ty)).with("project_id", n.project_id.map(Value::str).unwrap_or(Value::Null)));
        let mut batch = vec![rec.expect(0), ev];
        let probe_ver = 1;
        if let Some(op) = self.op_record(n.op_key, &id, probe_ver) {
            batch.push(op);
        }
        let out = self.commit(batch)?;
        self.verify_object(&id, n.ty, n.project_id)?;
        Ok(Done { id, ver: out[0].ver, replayed: false })
    }

    fn verify_object(&self, id: &str, ty: &str, project: Option<&str>) -> Result<(), WsError> {
        match self.get_unscoped(id)? {
            Some(o) if o.ty == ty && o.project_id.as_deref() == project => Ok(()),
            _ => Err(WsError::Unverified(format!("{} was not read back as the {} that was written", id, ty))),
        }
    }

    fn get_unscoped(&self, id: &str) -> Result<Option<Object>, WsError> {
        Ok(self.engine.get(id)?.filter(|r| !r.deleted && r.kind == "obj").and_then(|r| obj_of(&r)))
    }

    /// Reads one object. A project scope reveals nothing outside that project: a foreign id answers exactly like a missing one.
    pub fn get(&self, id: &str, scope: &Scope) -> Result<Object, WsError> {
        let o = self.get_unscoped(id)?.ok_or_else(|| WsError::NotFound(id.to_string()))?;
        match scope {
            Scope::Workspace => Ok(o),
            Scope::Project(p) if o.project_id.as_deref() == Some(p) || o.id == *p => Ok(o),
            Scope::Project(_) => Err(WsError::OutOfScope(id.to_string())),
        }
    }

    /// Changes fields (a patch: keys present are replaced, `null` clears an optional field) and tags. `expect_ver` guards against lost updates.
    pub fn update_object(&self, actor: &Actor, id: &str, patch: &Value, tags: Option<Vec<String>>, expect_ver: Option<u64>, scope: &Scope) -> Result<Done, WsError> {
        let cur = self.get(id, scope)?;
        let Some(p) = patch.as_object() else { return invalid("the change must be an object") };
        let mut fields = cur.fields.as_object().cloned().unwrap_or_default();
        for (k, v) in p {
            if matches!(v, Value::Null) {
                fields.remove(k);
            } else {
                fields.insert(k.clone(), v.clone());
            }
        }
        let fields = Value::Obj(fields);
        let s = self.schema(&cur.ty)?;
        s.validate(&fields, &|rid, t| self.exists_of(rid, t)).map_err(WsError::Invalid)?;
        if let Some(t) = &tags {
            Self::check_tags(t)?;
        }
        if cur.ty == "project" && cur.text("status") != "archived" && fields.get("status").and_then(|x| x.as_str()) == Some("archived") {
            // archiving keeps everything: it only changes the status
        }
        let tags = tags.unwrap_or(cur.tags.clone());
        let label = if actor.kind == "user" { Label::UserConfirmed } else { Label::Inferred };
        let rec = self.object_record(id, &cur.ty, cur.project_id.as_deref(), &fields, &tags, label, &actor.id, actor, Some((cur.created_at, cur.created_by.clone())));
        let rec = match expect_ver {
            Some(v) => rec.expect(v),
            None => rec.expect(cur.ver),
        };
        let changed: Vec<Value> = p.keys().map(|k| Value::str(k)).collect();
        let ev = self.event(actor, "update_object", &[id], "committed", Value::obj().with("fields_changed", Value::Arr(changed)).with("from_version", Value::Num(cur.ver as f64)));
        let out = self.commit(vec![rec, ev])?;
        let back = self.get_unscoped(id)?.ok_or_else(|| WsError::Unverified(id.into()))?;
        if back.ver != out[0].ver || back.fields != fields {
            return Err(WsError::Unverified(format!("{} did not read back as written", id)));
        }
        Ok(Done { id: id.into(), ver: back.ver, replayed: false })
    }

    /// Objects matching a filter, `limit` at a time. With a `ty` filter the cursor `after` is the last id of the previous page; without one
    /// it is `<type>|<id>` (types in name order, ids in order inside a type). Pages stream from the store, so nothing reads a whole type.
    /// A project scope can only see its own project.
    pub fn list(&self, f: &Filter, scope: &Scope, after: Option<&str>, limit: usize) -> Result<Vec<Object>, WsError> {
        let mut types: Vec<String> = match &f.ty {
            Some(t) => vec![t.clone()],
            None => self.types()?.into_iter().map(|s| s.name).collect(),
        };
        types.sort();
        let (start_ty, mut cursor) = match (&f.ty, after) {
            (Some(t), a) => (Some(t.clone()), a.map(String::from)),
            (None, Some(a)) => match a.split_once('|') {
                Some((t, id)) => (Some(t.to_string()), Some(id.to_string())),
                None => return invalid("a cursor for an unfiltered listing looks like type|id"),
            },
            (None, None) => (None, None),
        };
        let mut out = vec![];
        for t in types.iter().filter(|t| start_ty.as_ref().map(|s| *t >= s).unwrap_or(true)) {
            let mut after_id = if start_ty.as_deref() == Some(t.as_str()) { cursor.take() } else { None };
            loop {
                let page = self.engine.page_ns(&ns_of(t), after_id.as_deref(), 500)?;
                let n = page.len();
                for r in page.iter().filter(|r| !r.deleted && r.kind == "obj") {
                    let Some(o) = obj_of(r) else { continue };
                    if let Scope::Project(p) = scope {
                        if o.project_id.as_deref() != Some(p) && o.id != *p {
                            continue;
                        }
                    }
                    if f.project_id.as_ref().map(|p| o.project_id.as_deref() != Some(p.as_str())).unwrap_or(false) {
                        continue;
                    }
                    if f.tag.as_ref().map(|t| !o.tags.contains(t)).unwrap_or(false) || f.status.as_ref().map(|s| o.text("status") != s).unwrap_or(false) {
                        continue;
                    }
                    if f.name_contains.as_ref().map(|n| !o.name().to_lowercase().contains(&n.to_lowercase())).unwrap_or(false) {
                        continue;
                    }
                    out.push(o);
                    if out.len() >= limit {
                        return Ok(out);
                    }
                }
                match page.last() {
                    Some(l) if n >= 500 => after_id = Some(l.id.clone()),
                    _ => break,
                }
            }
        }
        Ok(out)
    }

    /// The cursor to pass as `after` for the page that follows `last` (see `list`).
    pub fn cursor_after(f: &Filter, last: &Object) -> String {
        if f.ty.is_some() {
            last.id.clone()
        } else {
            format!("{}|{}", last.ty, last.id)
        }
    }

    // ---- relationships -------------------------------------------------------------------------------------------------------------

    /// Adds a typed edge after checking vocabulary, endpoints, self-links, single-parent rules and cycles.
    pub fn link(&self, actor: &Actor, from: &str, rel: &str, to: &str, scope: &Scope) -> Result<Done, WsError> {
        if !RELATIONS.contains(&rel) && !(rel.starts_with("x_") && schema::valid_type_name(rel)) {
            return Err(WsError::Invalid(vec![format!("unknown relation '{}'; use one of {} or a user-defined x_name", rel, RELATIONS.join(", "))]));
        }
        if from == to {
            return invalid("an object cannot be related to itself");
        }
        let a = self.get(from, scope)?;
        let b = self.get(to, scope)?;
        if let (Scope::Project(_), Some(pa), Some(pb)) = (scope, &a.project_id, &b.project_id) {
            if pa != pb {
                return Err(WsError::Refused("this would connect two projects; make that request across the workspace explicitly".into()));
            }
        }
        if SINGLE_PARENT.contains(&rel) {
            let parents = graph::neighbors(&self.engine.catalog(), to, Dir::In, &[rel.to_string()], 0.0, 5).map_err(WsError::Storage)?;
            if let Some(p) = parents.iter().find(|e| e.from != from) {
                return Err(WsError::Conflict(format!("{} already has a parent ({}); move it instead of adding a second one", to, p.from)));
            }
        }
        if ACYCLIC.contains(&rel) && self.reaches(to, from, rel)? {
            return Err(WsError::Refused(format!("{} {} {} would create a cycle", from, rel, to)));
        }
        let id = graph::rel_id(from, rel, to);
        let ev = self.event(actor, "link", &[from, to], "committed", Value::obj().with("relation", Value::str(rel)));
        let rec =
            NewRecord::new(NS_REL, "rel", &actor.id, Value::obj().with("from", Value::str(from)).with("to", Value::str(to)).with("type", Value::str(rel)).with("confidence", Value::Num(1.0))).id(&id);
        self.commit(vec![rec, ev])?;
        let seen = graph::neighbors(&self.engine.catalog(), from, Dir::Out, &[rel.to_string()], 0.0, 1000).map_err(WsError::Storage)?;
        if !seen.iter().any(|e| e.to == to) {
            return Err(WsError::Unverified(format!("{} {} {} was not found after writing", from, rel, to)));
        }
        Ok(Done { id, ver: 1, replayed: false })
    }

    fn reaches(&self, start: &str, target: &str, rel: &str) -> Result<bool, WsError> {
        let mut seen = BTreeSet::new();
        let mut q = vec![start.to_string()];
        while let Some(n) = q.pop() {
            if n == target {
                return Ok(true);
            }
            if !seen.insert(n.clone()) || seen.len() > 20_000 {
                continue;
            }
            for e in graph::neighbors(&self.engine.catalog(), &n, Dir::Out, &[rel.to_string()], 0.0, 1000).map_err(WsError::Storage)? {
                q.push(e.to);
            }
        }
        Ok(false)
    }

    pub fn unlink(&self, actor: &Actor, from: &str, rel: &str, to: &str) -> Result<(), WsError> {
        let id = graph::rel_id(from, rel, to);
        if self.engine.get(&id)?.filter(|r| !r.deleted).is_none() {
            return Err(WsError::NotFound(format!("{} {} {}", from, rel, to)));
        }
        let ev = self.event(actor, "unlink", &[from, to], "committed", Value::obj().with("relation", Value::str(rel)));
        self.commit(vec![NewRecord::tombstone(&id), ev])?;
        if graph::neighbors(&self.engine.catalog(), from, Dir::Out, &[rel.to_string()], 0.0, 1000).map_err(WsError::Storage)?.iter().any(|e| e.to == to) {
            return Err(WsError::Unverified("the relation is still present".into()));
        }
        Ok(())
    }

    /// Every edge touching `id` (both directions). In a project scope, edges leading outside the project are not shown.
    pub fn relations(&self, id: &str, scope: &Scope) -> Result<Vec<Edge>, WsError> {
        self.get(id, scope)?;
        let mut out = vec![];
        for e in graph::neighbors(&self.engine.catalog(), id, Dir::Both, &[], 0.0, 2000).map_err(WsError::Storage)? {
            let other = if e.from == id { &e.to } else { &e.from };
            if self.get(other, scope).is_err() {
                continue;
            }
            out.push(Edge { blocking: is_blocking(&e.rel_type), from: e.from, rel: e.rel_type, to: e.to });
        }
        out.sort_by(|a, b| (&a.from, &a.rel, &a.to).cmp(&(&b.from, &b.rel, &b.to)));
        out.dedup();
        Ok(out)
    }

    /// What would be affected if `id` changed: everything that points at it with a dependency-like relation (read-only).
    pub fn dependents(&self, id: &str, scope: &Scope) -> Result<Vec<Edge>, WsError> {
        Ok(self.relations(id, scope)?.into_iter().filter(|e| e.to == id && ["depends_on", "blocks", "references", "derived_from", "attached_to", "supersedes"].contains(&e.rel.as_str())).collect())
    }

    // ---- projects and designs ------------------------------------------------------------------------------------------------------

    /// Checks a proposed design without writing anything. Returns every problem.
    pub fn check_design(&self, d: &Design) -> Result<(), WsError> {
        let mut bad = vec![];
        let (max_objects, max_types) = d.complexity.limits();
        let objects = d.folders.len() + d.notes.len();
        if objects > max_objects {
            bad.push(format!("a {} project may start with at most {} objects; this design has {} (adaptive complexity: structure follows the objective)", d.complexity.name(), max_objects, objects));
        }
        if d.types_used.len() > max_types {
            bad.push(format!("a {} project may use at most {} custom types; this design uses {}", d.complexity.name(), max_types, d.types_used.len()));
        }
        for t in &d.types_used {
            if self.schema(t).is_err() {
                bad.push(format!("type '{}' is not defined", t));
            }
        }
        let names: Vec<&str> = d.folders.iter().map(|f| f.name.as_str()).collect();
        let mut seen = BTreeSet::new();
        for f in &d.folders {
            if f.name.trim().is_empty() || f.name.len() > 120 || f.name.contains('/') {
                bad.push(format!("folder name '{}' is not valid", f.name));
            }
            if !seen.insert(f.name.to_lowercase()) {
                bad.push(format!("folder '{}' appears twice", f.name));
            }
            if let Some(p) = &f.parent {
                if !names.contains(&p.as_str()) {
                    bad.push(format!("folder '{}' has unknown parent '{}'", f.name, p));
                }
                if p == &f.name {
                    bad.push(format!("folder '{}' is its own parent", f.name));
                }
            }
        }
        // a parent chain must end at the project (no cycles among folders)
        for f in &d.folders {
            let mut cur = f.parent.clone();
            let mut hops = 0;
            while let Some(p) = cur {
                hops += 1;
                if hops > d.folders.len() {
                    bad.push(format!("folder '{}' is part of a parent cycle", f.name));
                    break;
                }
                cur = d.folders.iter().find(|x| x.name == p).and_then(|x| x.parent.clone());
            }
        }
        if d.rationale.trim().is_empty() {
            bad.push("a design must say why it has this structure".into());
        }
        if bad.is_empty() {
            Ok(())
        } else {
            Err(WsError::Invalid(bad))
        }
    }

    /// Creates a project and, if given, its design, as ONE atomic unit: all objects, relations, the stored design and the audit event, or nothing.
    /// An active project with the same name blocks creation unless the person explicitly allowed it (reuse before create).
    pub fn create_project(&self, p: NewProject) -> Result<Done, WsError> {
        if let Some(d) = self.replay(p.op_key)? {
            return Ok(d);
        }
        Self::check_provenance(p.actor, p.label)?;
        if p.name.trim().is_empty() {
            return invalid("a project needs a name");
        }
        if !p.allow_same_name {
            let same = self.projects_named(p.name)?;
            if let Some(e) = same.iter().find(|o| o.text("status") != "archived") {
                return Err(WsError::Conflict(format!("a project named '{}' already exists ({}); use it, or say explicitly that you want a second one", p.name, e.id)));
            }
        }
        if let Some(d) = &p.design {
            self.check_design(d)?;
        }
        let fields = Value::obj().with("name", Value::str(p.name)).with("purpose", Value::str(p.purpose)).with("status", Value::str("active"));
        let s = self.schema("project")?;
        s.validate(&fields, &|_, _| false).map_err(WsError::Invalid)?;
        let pid = rid("prj");
        let mut batch = vec![self.object_record(&pid, "project", None, &fields, &[], p.label, &p.actor.id, p.actor, None).expect(0)];
        let mut ids = vec![pid.clone()];
        let mut created = 1;
        if let Some(d) = &p.design {
            let mut folder_ids: Vec<(String, String)> = vec![];
            for f in &d.folders {
                let fid = rid("fld");
                batch
                    .push(self.object_record(&fid, "folder", Some(&pid), &Value::obj().with("name", Value::str(&f.name)), &[], Label::Proposed.max_for(p.actor), &p.actor.id, p.actor, None).expect(0));
                folder_ids.push((f.name.clone(), fid.clone()));
                ids.push(fid);
            }
            for f in &d.folders {
                let fid = &folder_ids.iter().find(|(n, _)| n == &f.name).unwrap().1;
                let parent = match &f.parent {
                    Some(pn) => folder_ids.iter().find(|(n, _)| n == pn).unwrap().1.clone(),
                    None => pid.clone(),
                };
                batch.push(
                    NewRecord::new(
                        NS_REL,
                        "rel",
                        &p.actor.id,
                        Value::obj().with("from", Value::str(&parent)).with("to", Value::str(fid)).with("type", Value::str("contains")).with("confidence", Value::Num(1.0)),
                    )
                    .id(&graph::rel_id(&parent, "contains", fid)),
                );
            }
            for (title, content) in &d.notes {
                let nid = rid("note");
                batch.push(
                    self.object_record(
                        &nid,
                        "note",
                        Some(&pid),
                        &Value::obj().with("title", Value::str(title)).with("content", Value::str(content)),
                        &[],
                        Label::Proposed.max_for(p.actor),
                        &p.actor.id,
                        p.actor,
                        None,
                    )
                    .expect(0),
                );
                ids.push(nid);
            }
            created += d.folders.len() + d.notes.len();
            let design = Value::obj()
                .with("project_id", Value::str(&pid))
                .with("complexity", Value::str(d.complexity.name()))
                .with("rationale", Value::str(&d.rationale))
                .with(
                    "folders",
                    Value::Arr(d.folders.iter().map(|f| Value::obj().with("name", Value::str(&f.name)).with("parent", f.parent.as_ref().map(|x| Value::str(x)).unwrap_or(Value::Null))).collect()),
                )
                .with("types_used", Value::Arr(d.types_used.iter().map(|t| Value::str(t)).collect()))
                .with("version", Value::Num(1.0))
                .with("provenance", Value::obj().with("label", Value::str(p.label.name())).with("author", Value::str(&p.actor.id)));
            batch.push(NewRecord::new(NS_DESIGN, "design", SRC, design).id(&format!("design:{}", pid)).expect(0));
        }
        let idrefs: Vec<&str> = ids.iter().map(|s| s.as_str()).collect();
        batch.push(self.event(p.actor, "create_project", &idrefs, "committed", Value::obj().with("objects", Value::Num(created as f64)).with("has_design", Value::Bool(p.design.is_some()))));
        if let Some(op) = self.op_record(p.op_key, &pid, 1) {
            batch.push(op);
        }
        self.commit(batch)?;
        // verify everything that was promised, by reading it back
        self.verify_object(&pid, "project", None)?;
        if created > 1 {
            let inside = self.list(&Filter { project_id: Some(pid.clone()), ..Default::default() }, &Scope::Workspace, None, 1000)?;
            if inside.len() != created - 1 {
                return Err(WsError::Unverified(format!("the project holds {} objects but {} were written", inside.len(), created - 1)));
            }
        }
        Ok(Done { id: pid, ver: 1, replayed: false })
    }

    pub fn projects_named(&self, name: &str) -> Result<Vec<Object>, WsError> {
        let n = name.trim().to_lowercase();
        Ok(self.list(&Filter { ty: Some("project".into()), ..Default::default() }, &Scope::Workspace, None, MAX_SCAN)?.into_iter().filter(|o| o.text("name").to_lowercase() == n).collect())
    }

    pub fn stored_design(&self, project_id: &str) -> Result<Option<Value>, WsError> {
        Ok(self.engine.get(&format!("design:{}", project_id))?.filter(|r| !r.deleted).map(|r| r.body))
    }

    /// Checks the store itself (journal, catalog, indexes).
    pub fn verify_store(&self) -> Result<bool, WsError> {
        let v = self.engine.verify()?;
        Ok(v.store_ok && v.store_damage == 0 && v.orphan_relations == 0)
    }
}

impl Label {
    /// A label an author of this kind may put on generated structure: an agent's design is only ever `proposed` or `inferred`.
    fn max_for(self, actor: &Actor) -> Label {
        if actor.kind == "user" {
            Label::UserConfirmed
        } else {
            self
        }
    }
}
