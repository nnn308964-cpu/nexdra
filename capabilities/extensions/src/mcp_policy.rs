//! MCP tool inventory and per-tool permission policy.
//!
//! Inventory: every tool a server actually advertises (all pages), with its exact name, description, input/output schema and
//! annotations, a hash of the schema, and a record of whether the listing was complete. Annotations are the SERVER'S hints: they
//! are stored and shown but never trusted as an effect classification.
//!
//! Policy: first-class rules (allow / deny / ask) bound to a server and a tool (or the whole server, or an effect group for
//! denials), with scope, lifetime, resource constraints and provenance. Evaluated immediately before every call by
//! `ExternalTool`, which every caller (the model, retries, resumed tasks, sub-agents) goes through.
//!
//! Precedence (fixed, no model involved): 1. any matching deny wins; 2. otherwise the most specific matching allow/ask rule
//! (tool > server), and `ask` beats `allow` when equally specific; 3. no rule: the existing permission engine decides, as before.
//! A rule never widens what the engine, the principal's categories, Emergency Lockdown or the provider's own scopes allow:
//! an `allow` only removes the per-call question for a call the engine would otherwise ask the person about.

use nexdra_kernel::json::{self, Value};
use nexdra_kernel::pending::FileLock;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

// ---------------------------------------------------------------- inventory

#[derive(Debug, Clone, PartialEq)]
pub struct ToolRecord {
    /// Stable identity: `<server>::<exact tool name>`.
    pub id: String,
    pub server: String,
    pub name: String,
    pub title: Option<String>,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    /// Exactly what the server declared (readOnlyHint, destructiveHint, idempotentHint, openWorldHint ...). Unverified.
    pub annotations: Value,
    pub schema_hash: String,
    /// What the server's hints suggest: read, destructive, unknown. A HINT, never a verified effect.
    pub effect_hint: String,
}

fn hash_of(v: &Value) -> String {
    nexdra_kernel::checksum::sha256_hex(json::to_string(v).as_bytes())[..16].to_string()
}

fn hint_from(annotations: &Value) -> &'static str {
    if annotations.get("destructiveHint").and_then(|b| b.as_bool()) == Some(true) {
        "destructive"
    } else if annotations.get("readOnlyHint").and_then(|b| b.as_bool()) == Some(true) {
        "read"
    } else {
        "unknown"
    }
}

impl ToolRecord {
    /// Builds a record from one entry of the adapter's `tools.list` answer.
    pub fn from_listed(server: &str, t: &Value) -> Option<ToolRecord> {
        let name = t.get("name")?.as_str()?.to_string();
        if name.is_empty() {
            return None;
        }
        let input_schema = t.get("input_schema")?.clone();
        let annotations = t.get("annotations").cloned().unwrap_or_else(Value::obj);
        let hashed = Value::obj().with("input", input_schema.clone()).with("output", t.get("output_schema").cloned().unwrap_or(Value::Null));
        Some(ToolRecord {
            id: format!("{}::{}", server, name),
            server: server.to_string(),
            name,
            title: t.get("title").and_then(|x| x.as_str()).map(|s| s.to_string()),
            description: t.get("description").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            output_schema: t.get("output_schema").cloned().filter(|o| !matches!(o, Value::Null)),
            effect_hint: hint_from(&annotations).to_string(),
            annotations,
            schema_hash: hash_of(&hashed),
            input_schema,
        })
    }

    pub fn to_json(&self) -> Value {
        let mut v = Value::obj()
            .with("id", Value::str(&self.id))
            .with("server", Value::str(&self.server))
            .with("name", Value::str(&self.name))
            .with("description", Value::str(&self.description))
            .with("input_schema", self.input_schema.clone())
            .with("annotations", self.annotations.clone())
            .with("schema_hash", Value::str(&self.schema_hash))
            .with("effect_hint", Value::str(&self.effect_hint))
            .with("effect_hint_note", Value::str("the server's own hint; not verified"));
        if let Some(t) = &self.title {
            v = v.with("title", Value::str(t));
        }
        if let Some(o) = &self.output_schema {
            v = v.with("output_schema", o.clone());
        }
        v
    }

    pub fn from_json(v: &Value) -> Option<ToolRecord> {
        let mut t = ToolRecord::from_listed(v.get("server")?.as_str()?, v)?;
        // keep the stored hash/hint (they were computed from the same fields)
        if let Some(h) = v.get("schema_hash").and_then(|x| x.as_str()) {
            t.schema_hash = h.to_string();
        }
        Some(t)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Inventory {
    pub server: String,
    pub server_version: String,
    pub transport: String,
    pub discovered_at: u64,
    /// True only when every page of the server's tool list was read successfully.
    pub complete: bool,
    pub incomplete_reason: Option<String>,
    pub pages: u32,
    pub tools: Vec<ToolRecord>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Changes {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub schema_changed: Vec<String>,
}
impl Changes {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.schema_changed.is_empty()
    }
    pub fn to_json(&self) -> Value {
        let l = |v: &Vec<String>| Value::Arr(v.iter().map(|s| Value::str(s)).collect());
        Value::obj().with("added", l(&self.added)).with("removed", l(&self.removed)).with("schema_changed", l(&self.schema_changed))
    }
}

impl Inventory {
    pub fn from_listing(server: &str, listing: &Value, server_version: &str, transport: &str, now: u64) -> Inventory {
        let mut tools = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut complete = listing.get("complete").and_then(|c| c.as_bool()).unwrap_or(false);
        let mut reason = listing.get("incomplete_reason").and_then(|r| r.as_str()).map(|s| s.to_string());
        for t in listing.get("tools").and_then(|t| t.as_array()).cloned().unwrap_or_default() {
            match ToolRecord::from_listed(server, &t) {
                Some(r) if seen.insert(r.name.clone()) => tools.push(r),
                Some(r) => {
                    complete = false;
                    reason = Some(format!("the server listed the tool '{}' twice", r.name));
                }
                None => {
                    complete = false;
                    reason = Some("a tool without a name or an input schema was listed and could not be recorded".into());
                }
            }
        }
        if !complete && reason.is_none() {
            reason = Some("the adapter did not confirm that every page was read".into());
        }
        Inventory {
            server: server.into(),
            server_version: server_version.into(),
            transport: transport.into(),
            discovered_at: now,
            complete,
            incomplete_reason: if complete { None } else { reason },
            pages: listing.get("pages").and_then(|p| p.as_i64()).unwrap_or(0) as u32,
            tools,
        }
    }

    pub fn diff(&self, old: &Inventory) -> Changes {
        let o: BTreeMap<&str, &ToolRecord> = old.tools.iter().map(|t| (t.name.as_str(), t)).collect();
        let n: BTreeMap<&str, &ToolRecord> = self.tools.iter().map(|t| (t.name.as_str(), t)).collect();
        Changes {
            added: n.keys().filter(|k| !o.contains_key(*k)).map(|k| k.to_string()).collect(),
            removed: o.keys().filter(|k| !n.contains_key(*k)).map(|k| k.to_string()).collect(),
            schema_changed: n.iter().filter(|(k, t)| o.get(*k).map(|x| x.schema_hash != t.schema_hash).unwrap_or(false)).map(|(k, _)| k.to_string()).collect(),
        }
    }

    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("server", Value::str(&self.server))
            .with("server_version", Value::str(&self.server_version))
            .with("transport", Value::str(&self.transport))
            .with("discovered_at", Value::Num(self.discovered_at as f64))
            .with("complete", Value::Bool(self.complete))
            .with("incomplete_reason", self.incomplete_reason.as_ref().map(|r| Value::str(r)).unwrap_or(Value::Null))
            .with("pages", Value::Num(self.pages as f64))
            .with("tools", Value::Arr(self.tools.iter().map(|t| t.to_json()).collect()))
    }

    pub fn from_json(v: &Value) -> Option<Inventory> {
        let server = v.get("server")?.as_str()?.to_string();
        let tools = v.get("tools")?.as_array()?.iter().filter_map(ToolRecord::from_json).collect();
        Some(Inventory {
            server,
            server_version: v.get("server_version").and_then(|x| x.as_str()).unwrap_or("").into(),
            transport: v.get("transport").and_then(|x| x.as_str()).unwrap_or("").into(),
            discovered_at: v.get("discovered_at").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
            complete: v.get("complete").and_then(|x| x.as_bool()).unwrap_or(false),
            incomplete_reason: v.get("incomplete_reason").and_then(|x| x.as_str()).map(|s| s.to_string()),
            pages: v.get("pages").and_then(|x| x.as_i64()).unwrap_or(0) as u32,
            tools,
        })
    }
}

/// One file per server under `<dir>`; a new listing replaces the old one and reports what changed.
pub struct InventoryStore {
    dir: PathBuf,
}
impl InventoryStore {
    pub fn new(dir: &Path) -> InventoryStore {
        InventoryStore { dir: dir.to_path_buf() }
    }
    fn file(&self, server: &str) -> PathBuf {
        self.dir.join(format!("{}.json", server))
    }
    pub fn load(&self, server: &str) -> Option<Inventory> {
        Inventory::from_json(&json::parse(&std::fs::read_to_string(self.file(server)).ok()?).ok()?)
    }
    pub fn servers(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.dir)
            .map(|d| d.filter_map(|e| e.ok()).filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".json")).map(|s| s.to_string())).collect())
            .unwrap_or_default();
        v.sort();
        v
    }
    /// Replaces the stored inventory and returns what changed since the previous one (everything is "added" the first time).
    pub fn save(&self, inv: &Inventory) -> Result<Changes, String> {
        let old = self.load(&inv.server);
        let changes = match &old {
            Some(o) => inv.diff(o),
            None => Inventory { tools: vec![], ..inv.clone() }.pipe(|empty| inv.diff(&empty)),
        };
        nexdra_kernel::ossl::private_dir(&self.dir)?;
        let f = self.file(&inv.server);
        let tmp = f.with_extension("tmp");
        std::fs::write(&tmp, json::to_string(&inv.to_json())).map_err(|e| format!("cannot save the tool inventory: {}", e))?;
        std::fs::rename(&tmp, &f).map_err(|e| format!("cannot save the tool inventory: {}", e))?;
        Ok(changes)
    }
    pub fn remove(&self, server: &str) {
        let _ = std::fs::remove_file(self.file(server));
    }
}

trait Pipe: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl<T> Pipe for T {}

// ---------------------------------------------------------------- policy

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    Ask,
}
impl Decision {
    pub fn name(&self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Deny => "deny",
            Decision::Ask => "ask",
        }
    }
    pub fn parse(s: &str) -> Option<Decision> {
        match s {
            "allow" => Some(Decision::Allow),
            "deny" => Some(Decision::Deny),
            "ask" => Some(Decision::Ask),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    Global,
    /// The workspace (canonical path) the rule belongs to.
    Project(String),
    /// This session only (the id is created when the session starts; nothing outlives it).
    Session(String),
    /// A principal and everything derived from it (a task and its sub-agents).
    Principal(String),
}
impl Scope {
    pub fn to_json(&self) -> Value {
        let (k, v) = match self {
            Scope::Global => ("global", String::new()),
            Scope::Project(p) => ("project", p.clone()),
            Scope::Session(s) => ("session", s.clone()),
            Scope::Principal(p) => ("task", p.clone()),
        };
        Value::obj().with("kind", Value::str(k)).with("value", Value::str(&v))
    }
    pub fn from_json(v: &Value) -> Option<Scope> {
        let val = v.get("value").and_then(|x| x.as_str()).unwrap_or("").to_string();
        match v.get("kind")?.as_str()? {
            "global" => Some(Scope::Global),
            "project" => Some(Scope::Project(val)),
            "session" => Some(Scope::Session(val)),
            "task" => Some(Scope::Principal(val)),
            _ => None,
        }
    }
    pub fn label(&self) -> String {
        match self {
            Scope::Global => "everywhere".into(),
            Scope::Project(p) => format!("project {}", p),
            Scope::Session(_) => "this session".into(),
            Scope::Principal(_) => "this task".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Lifetime {
    Persistent,
    Until(u64),
    Once { used: bool },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Constraints {
    /// For each named argument, the values it may take (an entry ending in `*` is a prefix). A missing argument fails closed.
    pub resources: Vec<(String, Vec<String>)>,
    /// Arguments that must be absent (or false/empty). For example `force`, `delete`.
    pub forbid_args: Vec<String>,
}
impl Constraints {
    fn is_empty(&self) -> bool {
        self.resources.is_empty() && self.forbid_args.is_empty()
    }
    /// Why `args` falls outside the constraints, or None.
    pub fn violation(&self, args: &Value) -> Option<String> {
        for f in &self.forbid_args {
            match args.get(f) {
                None | Some(Value::Null) | Some(Value::Bool(false)) => {}
                Some(Value::Str(s)) if s.is_empty() => {}
                Some(_) => return Some(format!("the argument '{}' is not permitted", f)),
            }
        }
        for (arg, allowed) in &self.resources {
            let Some(v) = args.get(arg).and_then(|v| v.as_str()) else {
                return Some(format!("the argument '{}' is required to check the allowed resources", arg));
            };
            let ok = allowed.iter().any(|a| match a.strip_suffix('*') {
                Some(prefix) => v.starts_with(prefix),
                None => v == a,
            });
            if !ok {
                return Some(format!("'{}' is outside what was allowed for '{}'", v, arg));
            }
        }
        None
    }
    fn to_json(&self) -> Value {
        Value::obj()
            .with("resources", Value::Arr(self.resources.iter().map(|(a, v)| Value::obj().with("arg", Value::str(a)).with("allowed", Value::Arr(v.iter().map(|s| Value::str(s)).collect()))).collect()))
            .with("forbid_args", Value::Arr(self.forbid_args.iter().map(|s| Value::str(s)).collect()))
    }
    fn from_json(v: &Value) -> Constraints {
        Constraints {
            resources: v
                .get("resources")
                .and_then(|r| r.as_array())
                .map(|a| {
                    a.iter().filter_map(|x| Some((x.get("arg")?.as_str()?.to_string(), x.get("allowed")?.as_array()?.iter().filter_map(|s| s.as_str().map(|s| s.to_string())).collect()))).collect()
                })
                .unwrap_or_default(),
            forbid_args: v.get("forbid_args").and_then(|r| r.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(|s| s.to_string())).collect()).unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Provenance {
    pub by: String,
    pub at: u64,
    /// The person's instruction in their own words (shortened), or the approval that authorized the rule.
    pub instruction: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub id: String,
    pub server: String,
    /// None: every tool of the server. Some: exactly this tool.
    pub tool: Option<String>,
    /// For deny rules only: every tool whose server hint is this effect group (`read`, `destructive`, `unknown`).
    pub effect_group: Option<String>,
    pub decision: Decision,
    pub scope: Scope,
    pub lifetime: Lifetime,
    pub constraints: Constraints,
    /// The tool's schema hash when an allow was given: a changed schema stops the allow from applying until the person renews it.
    pub schema_hash: Option<String>,
    pub provenance: Provenance,
    pub revoked_at: Option<u64>,
}

impl Rule {
    pub fn to_json(&self) -> Value {
        let mut v = Value::obj()
            .with("id", Value::str(&self.id))
            .with("server", Value::str(&self.server))
            .with("decision", Value::str(self.decision.name()))
            .with("scope", self.scope.to_json())
            .with("constraints", self.constraints.to_json())
            .with("by", Value::str(&self.provenance.by))
            .with("at", Value::Num(self.provenance.at as f64))
            .with("instruction", Value::str(&self.provenance.instruction));
        if let Some(t) = &self.tool {
            v = v.with("tool", Value::str(t));
        }
        if let Some(g) = &self.effect_group {
            v = v.with("effect_group", Value::str(g));
        }
        if let Some(h) = &self.schema_hash {
            v = v.with("schema_hash", Value::str(h));
        }
        if let Some(r) = self.revoked_at {
            v = v.with("revoked_at", Value::Num(r as f64));
        }
        match self.lifetime {
            Lifetime::Persistent => v.with("lifetime", Value::str("persistent")),
            Lifetime::Until(t) => v.with("lifetime", Value::str("until")).with("expires_at", Value::Num(t as f64)),
            Lifetime::Once { used } => v.with("lifetime", Value::str("once")).with("used", Value::Bool(used)),
        }
    }
    pub fn from_json(v: &Value) -> Option<Rule> {
        Some(Rule {
            id: v.get("id")?.as_str()?.to_string(),
            server: v.get("server")?.as_str()?.to_string(),
            tool: v.get("tool").and_then(|x| x.as_str()).map(|s| s.to_string()),
            effect_group: v.get("effect_group").and_then(|x| x.as_str()).map(|s| s.to_string()),
            decision: Decision::parse(v.get("decision")?.as_str()?)?,
            scope: Scope::from_json(v.get("scope")?)?,
            lifetime: match v.get("lifetime")?.as_str()? {
                "persistent" => Lifetime::Persistent,
                "until" => Lifetime::Until(v.get("expires_at")?.as_i64()? as u64),
                "once" => Lifetime::Once { used: v.get("used").and_then(|u| u.as_bool()).unwrap_or(false) },
                _ => return None,
            },
            constraints: Constraints::from_json(v.get("constraints").unwrap_or(&Value::Null)),
            schema_hash: v.get("schema_hash").and_then(|x| x.as_str()).map(|s| s.to_string()),
            provenance: Provenance { by: v.get("by")?.as_str()?.to_string(), at: v.get("at")?.as_i64()? as u64, instruction: v.get("instruction").and_then(|x| x.as_str()).unwrap_or("").to_string() },
            revoked_at: v.get("revoked_at").and_then(|x| x.as_i64()).map(|t| t as u64),
        })
    }
    fn live(&self, now: u64) -> bool {
        self.revoked_at.is_none()
            && match self.lifetime {
                Lifetime::Persistent => true,
                Lifetime::Until(t) => now < t,
                Lifetime::Once { used } => !used,
            }
    }
}

/// Where and when a call happens, for scope matching.
#[derive(Debug, Clone, Default)]
pub struct CallContext {
    pub project: String,
    pub session: String,
    pub principal: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Refused by this rule (or by the constraints of an allow rule); the call must not run.
    Deny { rule: String, reason: String },
    /// The person allowed exactly this call in advance; the per-call question is not asked.
    Allow { rule: String },
    /// The rule says to ask the person each time (same as no rule, but explicit).
    Ask { rule: String },
    /// No rule applies: the permission engine decides as it always did.
    NoRule,
}

fn scope_matches(s: &Scope, c: &CallContext) -> bool {
    match s {
        Scope::Global => true,
        Scope::Project(p) => !p.is_empty() && *p == c.project,
        Scope::Session(id) => !id.is_empty() && *id == c.session,
        // The task's principal and everything derived from it ("parent.child" ids).
        Scope::Principal(p) => !p.is_empty() && (c.principal == *p || c.principal.starts_with(&format!("{}.", p))),
    }
}

pub struct PolicyStore {
    path: PathBuf,
    /// Emergency Lockdown's marker file. While it exists no allowance applies, and every standing allowance is revoked (not restored when it lifts).
    lockdown_file: Option<PathBuf>,
    lock: Mutex<()>,
}

impl PolicyStore {
    pub fn new(path: &Path) -> PolicyStore {
        PolicyStore { path: path.to_path_buf(), lockdown_file: None, lock: Mutex::new(()) }
    }

    pub fn with_lockdown_file(mut self, f: &Path) -> PolicyStore {
        self.lockdown_file = Some(f.to_path_buf());
        self
    }

    fn read(&self) -> Vec<Rule> {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|t| json::parse(&t).ok())
            .and_then(|v| v.get("rules").and_then(|r| r.as_array()).map(|a| a.iter().filter_map(Rule::from_json).collect()))
            .unwrap_or_default()
    }

    fn write(&self, rules: &[Rule]) -> Result<(), String> {
        if let Some(d) = self.path.parent() {
            nexdra_kernel::ossl::private_dir(d)?;
        }
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, json::to_string(&Value::obj().with("version", Value::Num(1.0)).with("rules", Value::Arr(rules.iter().map(|r| r.to_json()).collect())))).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }

    /// Runs `f` on the current rules under the in-process and cross-process locks and saves the result.
    fn modify<R>(&self, f: impl FnOnce(&mut Vec<Rule>) -> Result<R, String>) -> Result<R, String> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let _file = FileLock::take(&self.path);
        let mut rules = self.read();
        let r = f(&mut rules)?;
        self.write(&rules)?;
        Ok(r)
    }

    pub fn rules_path(&self) -> PathBuf {
        self.path.clone()
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.read()
    }

    pub fn add(&self, mut rule: Rule) -> Result<Rule, String> {
        if rule.decision != Decision::Deny && rule.effect_group.is_some() {
            return Err("only a denial can be given for a group of tools; to allow, name the exact tools".into());
        }
        if rule.tool.is_none() && rule.effect_group.is_none() && rule.decision == Decision::Allow {
            return Err("an allow must name exact tools: enabling a server never allows all of its tools".into());
        }
        if matches!(rule.scope, Scope::Session(ref s) if s.is_empty()) {
            return Err("there is no session to attach a session rule to".into());
        }
        self.modify(|rules| {
            rule.id = format!("pol_{}", nexdra_kernel::ossl::random_hex(5).unwrap_or_else(|_| "x".into()));
            rules.push(rule.clone());
            Ok(rule)
        })
    }

    /// Revokes rules by id, or every live rule of one server/tool. Returns the ids revoked. A revoked rule stays on file for the record.
    pub fn revoke(&self, id: Option<&str>, server: Option<&str>, tool: Option<&str>, now: u64) -> Result<Vec<String>, String> {
        if id.is_none() && server.is_none() {
            return Err("say which rule, or which server (and tool), to revoke".into());
        }
        self.modify(|rules| {
            let mut done = vec![];
            for r in rules.iter_mut().filter(|r| r.revoked_at.is_none()) {
                let hit = match id {
                    Some(i) => r.id == i,
                    None => Some(r.server.as_str()) == server && (tool.is_none() || r.tool.as_deref() == tool),
                };
                if hit {
                    r.revoked_at = Some(now);
                    done.push(r.id.clone());
                }
            }
            Ok(done)
        })
    }

    /// Revokes everything (used by Emergency Lockdown: no standing allow survives it).
    pub fn revoke_all_allows(&self, now: u64) -> Result<usize, String> {
        self.modify(|rules| {
            let mut n = 0;
            for r in rules.iter_mut().filter(|r| r.revoked_at.is_none() && r.decision == Decision::Allow) {
                r.revoked_at = Some(now);
                n += 1;
            }
            Ok(n)
        })
    }

    /// The verdict for one call. `consume` uses up a matching one-use allow (call it only from the real invocation).
    #[allow(clippy::too_many_arguments)] // one call evaluates one rule set against every fact of the call
    pub fn evaluate(&self, server: &str, tool: &str, tool_hash: &str, effect_hint: &str, args: &Value, ctx: &CallContext, now: u64, consume: bool) -> Verdict {
        self.eval(server, tool, tool_hash, effect_hint, Some(args), ctx, now, consume)
    }

    /// The verdict before the arguments exist (when the person would be asked): denials without argument constraints and allows
    /// are decided; constraints are checked by `evaluate` at the call itself, which stays the authoritative gate.
    pub fn evaluate_before_call(&self, server: &str, tool: &str, tool_hash: &str, effect_hint: &str, ctx: &CallContext, now: u64) -> Verdict {
        self.eval(server, tool, tool_hash, effect_hint, None, ctx, now, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn eval(&self, server: &str, tool: &str, tool_hash: &str, effect_hint: &str, args: Option<&Value>, ctx: &CallContext, now: u64, consume: bool) -> Verdict {
        if self.lockdown_file.as_ref().is_some_and(|f| f.exists()) {
            // Emergency Lockdown: whatever the person allowed before is revoked now and stays revoked when the lockdown is lifted.
            let _ = self.revoke_all_allows(now);
            return Verdict::Deny { rule: "lockdown".into(), reason: "Emergency Lockdown is on: no MCP tool can be used until the person lifts it, and every earlier allowance was revoked".into() };
        }
        let rules = self.read();
        let applies = |r: &Rule| {
            r.live(now)
                && r.server == server
                && scope_matches(&r.scope, ctx)
                && r.tool.as_deref().map(|t| t == tool).unwrap_or(true)
                && r.effect_group.as_deref().map(|g| g == effect_hint).unwrap_or(true)
        };
        // 1. Denials: unconditional unless the rule carries constraints, in which case it denies only the calls they describe.
        for r in rules.iter().filter(|r| r.decision == Decision::Deny && applies(r)) {
            if r.constraints.is_empty() || args.map(|a| r.constraints.violation(a).is_none()).unwrap_or(false) {
                return Verdict::Deny { rule: r.id.clone(), reason: format!("denied by rule {} ({})", r.id, r.provenance.instruction) };
            }
        }
        // 2. The most specific allow/ask rule; `ask` wins a tie.
        let specificity = |r: &Rule| if r.tool.is_some() { 2 } else { 1 };
        let mut best: Option<&Rule> = None;
        for r in rules.iter().filter(|r| r.decision != Decision::Deny && applies(r)) {
            // An allow bound to an older schema no longer applies; the person has to renew it.
            if r.decision == Decision::Allow && r.schema_hash.as_deref().map(|h| h != tool_hash).unwrap_or(false) {
                continue;
            }
            best = match best {
                None => Some(r),
                Some(b) if specificity(r) > specificity(b) => Some(r),
                Some(b) if specificity(r) == specificity(b) && r.decision == Decision::Ask && b.decision == Decision::Allow => Some(r),
                keep => keep,
            };
        }
        match best {
            None => Verdict::NoRule,
            Some(r) if r.decision == Decision::Ask => Verdict::Ask { rule: r.id.clone() },
            Some(r) => {
                if let Some(why) = args.and_then(|a| r.constraints.violation(a)) {
                    return Verdict::Deny { rule: r.id.clone(), reason: format!("rule {} only allows a narrower use: {}", r.id, why) };
                }
                if consume {
                    if let Lifetime::Once { .. } = r.lifetime {
                        let id = r.id.clone();
                        let _ = self.modify(|all| {
                            if let Some(x) = all.iter_mut().find(|x| x.id == id) {
                                x.lifetime = Lifetime::Once { used: true };
                            }
                            Ok(())
                        });
                    }
                }
                Verdict::Allow { rule: r.id.clone() }
            }
        }
    }
}

// ---------------------------------------------------------------- shared handle

/// What `ExternalTool` and the approver share: the stores plus the identity of this session and project.
pub struct McpGovernance {
    pub policy: PolicyStore,
    pub inventory: InventoryStore,
    pub project: String,
    pub session: String,
    pub audit_dir: PathBuf,
    /// Set only while a lifecycle operation the person approved in chat starts this server's process.
    starting: Mutex<Option<String>>,
}

impl McpGovernance {
    pub fn new(state_dir: &Path, project: &str, session: &str) -> McpGovernance {
        McpGovernance {
            policy: PolicyStore::new(&state_dir.join("mcp-tool-policy.json")).with_lockdown_file(&state_dir.join(nexdra_kernel::permissions::LOCKDOWN_FILE)),
            inventory: InventoryStore::new(&state_dir.join("mcp-inventory")),
            project: project.into(),
            session: session.into(),
            audit_dir: state_dir.to_path_buf(),
            starting: Mutex::new(None),
        }
    }
    pub fn context(&self, principal: &str) -> CallContext {
        CallContext { project: self.project.clone(), session: self.session.clone(), principal: principal.into() }
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The local (registered) name of an MCP tool: lowercase letters, digits, `_` and `-`, at most 40 characters. The server's own
/// exact name is kept separately; policy is always keyed by the exact name.
pub fn local_name(raw: &str) -> String {
    let s: String = raw.to_lowercase().chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' { c } else { '_' }).collect();
    s.chars().take(40).collect()
}

impl McpGovernance {
    /// What the per-tool policy says about a permission request whose target is `ext:<server>:<local tool name>`, before the person is
    /// asked. None when the target is not an MCP tool of a server with a stored inventory.
    pub fn preapproval(&self, target: &str, principal: &str) -> Option<(Verdict, String)> {
        let rest = target.strip_prefix("ext:")?;
        let (server, local) = rest.split_once(':')?;
        let inv = self.inventory.load(server)?;
        let t = inv.tools.iter().find(|t| local_name(&t.name) == local)?;
        let v = self.policy.evaluate_before_call(server, &t.name, &t.schema_hash, &t.effect_hint, &self.context(principal), now_secs());
        Some((v, format!("{}::{}", server, t.name)))
    }
}

impl McpGovernance {
    /// The answer the person's standing decisions give to a permission request for an MCP tool, or None (ask the person as usual).
    /// `Some(false)`: a denial covers it. `Some(true)`: an allow covers it and the request is of a kind a rule may relax.
    /// Every automatic answer is written to the audit log (no arguments, no secrets).
    pub fn approval_answer(&self, target: &str, principal: &str, reason_is_relaxable: bool) -> Option<bool> {
        let (verdict, tool) = self.preapproval(target, principal)?;
        match verdict {
            Verdict::Deny { rule, .. } => {
                let _ = nexdra_kernel::acs::audit(&self.audit_dir, "mcp.tool_refused", &tool, &format!("rule {}", rule), principal);
                Some(false)
            }
            Verdict::Allow { rule } if reason_is_relaxable => {
                let _ = nexdra_kernel::acs::audit(&self.audit_dir, "mcp.tool_preapproved", &tool, &format!("rule {}", rule), principal);
                Some(true)
            }
            _ => None,
        }
    }
}

/// While alive, the launcher's request to start this one server's process is answered yes (the person already said yes in chat to
/// exactly this activation). Cleared on drop, also when the start fails.
pub struct StartGuard<'a> {
    gov: &'a McpGovernance,
}
impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        *self.gov.starting.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
impl McpGovernance {
    pub fn authorize_start(&self, server: &str) -> StartGuard<'_> {
        *self.starting.lock().unwrap_or_else(|e| e.into_inner()) = Some(server.to_string());
        StartGuard { gov: self }
    }
    /// True for the launcher's own request to start a process while a start is authorized.
    pub fn start_open(&self, principal: &str) -> Option<String> {
        if principal != "host" {
            return None;
        }
        let s = self.starting.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        let _ = nexdra_kernel::acs::audit(&self.audit_dir, "mcp.start_authorized", &s, "the person approved this activation in chat", principal);
        Some(s)
    }
}
