//! Capability catalogue: the ONE discovery mechanism (spec: Harness-first architecture).
//!
//! The model starts with a single meta-tool (`discover_capabilities`) instead of every tool schema. Capability
//! kinds (tools, skills, agents, MCP servers, hooks, workflows, features, anything added later) each provide a
//! `CapabilitySource`; the catalogue merges them behind one search/inspect/load contract. Rules this module keeps:
//! - Finding is not running: `search` and `inspect` start nothing and grant nothing.
//! - Loading a tool is one atomic bundle (schema + the tool's own skill); a tool without a valid, compatible
//!   skill is refused, never half-loaded.
//! - A skill is guidance text. Nothing here reads permissions from it; execution still goes through the
//!   executor's authorization path.
//! - Results are bounded (page size, summary length, skill size), so a large catalogue cannot grow the context.

use crate::executor::Executor;
use crate::tool::{ExecContext, Need, Tool, ToolError, ToolSpec};
use crate::{Classification, Effect};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Grant;
use nexdra_kernel::platform::Support;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub const META_TOOL_ID: &str = "discover_capabilities";
pub const CONTRACT_VERSION: &str = "1";
pub const MAX_PAGE: usize = 20;
pub const DEFAULT_PAGE: usize = 10;
pub const MAX_SUMMARY: usize = 160;
pub const MAX_SKILL_BYTES: usize = 64 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Usage guidance paired with a tool. `tool_version` is the tool version the text was written for.
#[derive(Debug, Clone)]
pub struct ToolSkill {
    pub version: String,
    pub tool_version: String,
    pub body: String,
}

/// Why a capability cannot be loaded right now. Shown in search results, never hidden.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Available,
    Incompatible(String),
    Invalid(String),
    /// Present and compatible, but it cannot run until the person supplies something (a key, a login, a setting).
    /// This is an answer, not a reason to search again: see `Catalog::decide`.
    NeedsSetup(String),
}

/// Compact metadata returned by search. Full definitions are only produced by `inspect`/`load`.
#[derive(Debug, Clone)]
pub struct Descriptor {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub tags: Vec<String>,
    /// Where it comes from: "builtin", "extension:<id>", "mcp:<server>", "agent-card"...
    pub source: String,
    pub status: Status,
    /// Other capabilities this one needs, as `kind:id`. The catalogue resolves them: a missing, invalid or cyclic
    /// dependency makes the capability `invalid` with the reason, and it is refused at load. Listing a dependency
    /// never loads it and grants nothing.
    pub requires: Vec<String>,
}

impl Descriptor {
    /// A stable id that stays the same across runs and cannot collide between sources: `source:kind:id`.
    pub fn qualified_id(&self) -> String {
        format!("{}:{}:{}", self.source, self.kind, self.id)
    }
}

/// What loading a capability yields: text to show the model and, for tools, the tool ids that become callable.
#[derive(Debug, Clone)]
pub struct Bundle {
    pub id: String,
    pub kind: String,
    pub details: Value,
    pub guidance: String,
    pub activates: Vec<String>,
}

pub trait CapabilitySource: Send + Sync {
    fn kind(&self) -> &str;
    /// Which source this is within its kind. Default: the kind itself, so a kind has one source and a reload replaces it.
    /// A kind with several sources (several MCP servers or catalogues) gives each its own id; the catalogue then keeps
    /// them side by side and replaces only the one with the same (kind, source id).
    fn source_id(&self) -> &str {
        self.kind()
    }
    fn list(&self) -> Vec<Descriptor>;
    fn inspect(&self, id: &str) -> Result<Value, String>;
    fn load(&self, id: &str) -> Result<Bundle, String>;
}

/// Checks a skill against its tool. The skill is text only; it is compared with the tool's descriptor, which stays
/// the source of truth for schemas and permissions.
pub fn check_skill(spec: &ToolSpec, skill: &ToolSkill) -> Result<(), String> {
    let major = |v: &str| v.split('.').next().unwrap_or("").to_string();
    if skill.body.trim().is_empty() {
        return Err("its skill is empty".into());
    }
    if skill.body.len() > MAX_SKILL_BYTES {
        return Err("its skill is too large".into());
    }
    if skill.version.is_empty() {
        return Err("its skill has no version".into());
    }
    if major(&skill.tool_version) != major(&spec.version) || skill.tool_version.is_empty() {
        return Err(format!("its skill was written for tool version {} but the tool is version {}", skill.tool_version, spec.version));
    }
    if !skill.body.contains(&spec.id) {
        return Err("its skill never names the tool it documents".into());
    }
    Ok(())
}

/// Tools of an executor as a capability source. The meta-tool itself is not listed.
pub struct ToolSource {
    exec: Arc<Executor>,
    source: String,
    /// When set, only these tool ids exist as far as this source is concerned (a child agent's allow-list).
    only: Option<BTreeSet<String>>,
}

impl ToolSource {
    pub fn new(exec: Arc<Executor>, source: &str) -> ToolSource {
        ToolSource { exec, source: source.to_string(), only: None }
    }

    /// A view limited to `allowed` tool ids: a delegated child discovers and loads under the same rules as its parent,
    /// but tools outside its allow-list are not even listed. Narrowing only; this can never add a tool.
    pub fn restricted(exec: Arc<Executor>, source: &str, allowed: &[String]) -> ToolSource {
        ToolSource { exec, source: source.to_string(), only: Some(allowed.iter().cloned().collect()) }
    }

    fn visible(&self, id: &str) -> bool {
        id != META_TOOL_ID && self.only.as_ref().is_none_or(|o| o.contains(id))
    }

    fn status(&self, id: &str) -> (Status, Option<Arc<dyn Tool>>) {
        let Some(tool) = self.exec.get_tool(id) else { return (Status::Invalid("unknown tool".into()), None) };
        let spec = tool.spec();
        let plat = spec.platforms.iter().find(|p| p.0 == std::env::consts::OS).map(|p| p.1.clone());
        if !matches!(plat, Some(Support::Supported) | Some(Support::SupportedWithLimitations(_))) {
            return (Status::Incompatible(format!("not supported on {}", std::env::consts::OS)), Some(tool));
        }
        match tool.skill() {
            None => (Status::Invalid("it has no usage skill, so it cannot be loaded".into()), Some(tool)),
            Some(s) => match check_skill(spec, &s) {
                Ok(()) => (Status::Available, Some(tool)),
                Err(e) => (Status::Invalid(e), Some(tool)),
            },
        }
    }
}

impl CapabilitySource for ToolSource {
    fn kind(&self) -> &str {
        "tool"
    }

    fn list(&self) -> Vec<Descriptor> {
        let mut out = Vec::new();
        for id in self.exec.tool_ids() {
            if !self.visible(&id) {
                continue;
            }
            let (status, tool) = self.status(&id);
            if let Some(t) = tool {
                let s = t.spec();
                let mut tags: Vec<String> = s.permissions.iter().map(|c| format!("{:?}", c).to_lowercase()).collect();
                tags.push(match s.classification.effect {
                    Effect::Mutating => "mutating".into(),
                    _ => "read-only".into(),
                });
                out.push(Descriptor {
                    id: id.clone(),
                    kind: "tool".into(),
                    name: s.name.clone(),
                    version: s.version.clone(),
                    summary: s.description.clone(),
                    tags,
                    source: self.source.clone(),
                    status,
                    requires: vec![],
                });
            }
        }
        out
    }

    fn inspect(&self, id: &str) -> Result<Value, String> {
        if !self.visible(id) {
            return Err(format!("unknown tool '{}'", id));
        }
        let spec = self.exec.spec_of(id).ok_or_else(|| format!("unknown tool '{}'", id))?;
        let (status, _) = self.status(id);
        Ok(Value::obj()
            .with("id", Value::str(&spec.id))
            .with("version", Value::str(&spec.version))
            .with("description", Value::str(&spec.description))
            .with("input_schema", spec.input_schema.clone())
            .with("permissions", Value::Arr(spec.permissions.iter().map(|c| Value::str(&format!("{:?}", c))).collect()))
            .with("effect", Value::str(&format!("{:?}", spec.classification.effect)))
            .with("timeout_s", Value::Num(spec.timeout.as_secs() as f64))
            .with("loadable", Value::Bool(status == Status::Available))
            .with("status", Value::str(&status_text(&status))))
    }

    fn load(&self, id: &str) -> Result<Bundle, String> {
        if !self.visible(id) {
            return Err(format!("unknown tool '{}'", id));
        }
        let (status, tool) = self.status(id);
        let tool = tool.ok_or_else(|| format!("unknown tool '{}'", id))?;
        match status {
            Status::Available => {}
            Status::Incompatible(w) | Status::Invalid(w) | Status::NeedsSetup(w) => return Err(format!("tool '{}' was not loaded: {}", id, w)),
        }
        let spec = tool.spec();
        let skill = tool.skill().ok_or("no skill")?;
        let details = Value::obj()
            .with("tool", Value::str(&spec.id))
            .with("version", Value::str(&spec.version))
            .with("description", Value::str(&spec.description))
            .with("input_schema", spec.input_schema.clone())
            .with("output_schema", spec.output_schema.clone())
            .with("permissions", Value::Arr(spec.permissions.iter().map(|c| Value::str(&format!("{:?}", c))).collect()))
            .with("effect", Value::str(&format!("{:?}", spec.classification.effect)))
            .with("timeout_s", Value::Num(spec.timeout.as_secs() as f64))
            .with("skill_version", Value::str(&skill.version))
            .with("note", Value::str("Calling this tool still needs authorization from the permission engine; neither the schema nor the skill grants anything."));
        Ok(Bundle { id: id.to_string(), kind: "tool".into(), details, guidance: skill.body, activates: vec![id.to_string()] })
    }
}

/// Marks every capability whose dependencies are missing, not available, or part of a cycle. Pure and deterministic.
fn resolve_dependencies(all: &mut [Descriptor]) {
    let key = |d: &Descriptor| format!("{}:{}", d.kind, d.id);
    let index: std::collections::BTreeMap<String, usize> =
        all.iter().enumerate().filter(|(_, d)| !matches!(&d.status, Status::Invalid(w) if w.starts_with("duplicate "))).map(|(i, d)| (key(d), i)).collect();
    // cycles first: depth-first search over the declared edges
    let mut in_cycle = BTreeSet::new();
    for start in 0..all.len() {
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        let mut path: Vec<usize> = vec![start];
        while let Some(&(node, next)) = stack.last() {
            if next >= all[node].requires.len() {
                stack.pop();
                path.pop();
                continue;
            }
            if let Some(t) = stack.last_mut() {
                t.1 += 1;
            }
            if let Some(&dep) = index.get(&all[node].requires[next]) {
                if let Some(pos) = path.iter().position(|&p| p == dep) {
                    for &p in &path[pos..] {
                        in_cycle.insert(p);
                    }
                } else if path.len() < 32 {
                    path.push(dep);
                    stack.push((dep, 0));
                }
            }
        }
    }
    for i in &in_cycle {
        if all[*i].status == Status::Available {
            all[*i].status = Status::Invalid(format!("dependency cycle through {}", key(&all[*i])));
        }
    }
    // then fixed-point: a capability is only available if everything it requires is
    for _ in 0..all.len().max(1) {
        let mut changed = false;
        for i in 0..all.len() {
            if all[i].status != Status::Available {
                continue;
            }
            let why = all[i].requires.iter().find_map(|r| match index.get(r) {
                None => Some(format!("missing dependency {}", r)),
                Some(&j) if all[j].status != Status::Available => Some(format!("dependency {} is not available", r)),
                _ => None,
            });
            if let Some(w) = why {
                all[i].status = Status::Invalid(w);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// Lower-case words with a trailing plural/gerund trimmed, so "reviewing files" finds "review file".
fn stem(w: &str) -> String {
    let w = w.trim_matches(|c: char| !c.is_alphanumeric());
    for suf in ["ing", "es", "ed", "s"] {
        if w.len() > suf.len() + 2 && w.ends_with(suf) {
            return w[..w.len() - suf.len()].to_string();
        }
    }
    w.to_string()
}

/// Deterministic relevance: weighted field matches (id and name beat tags beat summary), exact id/phrase bonuses.
/// Scores are integers and ties break by id, so the same catalogue and query always give the same order.
pub(crate) fn score(d: &Descriptor, query: &str) -> usize {
    let q = query.to_lowercase();
    let words: Vec<String> = q.split_whitespace().map(stem).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return 1;
    }
    let (id, name, summary) = (d.id.to_lowercase(), d.name.to_lowercase(), d.summary.to_lowercase());
    let tags: Vec<String> = d.tags.iter().map(|t| t.to_lowercase()).collect();
    let mut sc = 0;
    if id == q.trim() {
        sc += 100;
    }
    if q.trim().len() > 3 && (summary.contains(q.trim()) || name.contains(q.trim())) {
        sc += 12; // the whole phrase appears
    }
    for w in &words {
        if id.split(|c: char| !c.is_alphanumeric()).any(|p| stem(p) == *w) {
            sc += 10;
        } else if id.contains(w.as_str()) {
            sc += 6;
        }
        if name.contains(w.as_str()) {
            sc += 5;
        }
        if tags.iter().any(|t| stem(t) == *w) {
            sc += 4;
        } else if tags.iter().any(|t| t.contains(w.as_str())) {
            sc += 2;
        }
        if summary.contains(w.as_str()) {
            sc += 2;
        }
    }
    sc
}

/// The answer of `Catalog::decide`.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Reuse { id: String, why: String },
    Revalidate { id: String, why: String },
    Discover(String),
    NeedsSetup { id: String, what: String },
    Blocked { id: String, why: String },
}

impl Decision {
    pub fn to_value(&self) -> Value {
        let (kind, id, why) = match self {
            Decision::Reuse { id, why } => ("reuse", Some(id), why),
            Decision::Revalidate { id, why } => ("revalidate", Some(id), why),
            Decision::Discover(why) => ("discover", None, why),
            Decision::NeedsSetup { id, what } => ("needs_setup", Some(id), what),
            Decision::Blocked { id, why } => ("blocked", Some(id), why),
        };
        let v = Value::obj().with("decision", Value::str(kind)).with("reason", Value::str(why)).with("note", Value::str("a decision, not permission: each call is still authorized when it is made"));
        match id {
            Some(i) => v.with("id", Value::str(i)),
            None => v,
        }
    }
}

pub fn status_text(s: &Status) -> String {
    match s {
        Status::Available => "available".into(),
        Status::Incompatible(w) => format!("incompatible: {}", w),
        Status::Invalid(w) => format!("invalid: {}", w),
        Status::NeedsSetup(w) => format!("needs setup: {}", w),
    }
}

/// The merged view over all sources, plus the set of tools the model has loaded in this session.
#[derive(Default)]
pub struct Catalog {
    sources: Mutex<Vec<Arc<dyn CapabilitySource>>>,
    loaded: Mutex<BTreeSet<String>>,
    ranker: Mutex<Option<Ranker>>,
    knowledge: Mutex<Option<Arc<crate::knowledge::Knowledge>>>,
    /// Every source name `learn` has seen list something in this process, so a source that later lists nothing at all
    /// (disabled, revoked, removed) still has its capabilities retired.
    learned_sources: Mutex<BTreeSet<String>>,
}

/// Optional model-assisted ordering of search hits: gets the query and the candidate ids (already filtered and
/// deterministically ranked) and may return them re-ordered. It can only REORDER that candidate list: ids it invents are
/// ignored and ids it omits keep their deterministic order after the ones it named, so it can neither add a capability,
/// hide one, nor change any permission. If it returns None (unavailable, error, timeout) the deterministic order stands.
pub type Ranker = Arc<dyn Fn(&str, &[String]) -> Option<Vec<String>> + Send + Sync>;

impl std::fmt::Debug for Catalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Catalog(loaded: {:?})", self.loaded())
    }
}

impl Catalog {
    pub fn new() -> Arc<Catalog> {
        Arc::new(Catalog::default())
    }

    /// Adds a source. A second source with the same kind AND source id replaces the first (a reloaded extension set
    /// never leaves a stale copy behind). Sources that share a kind but have different source ids live side by side;
    /// a (kind, id) that two of them list is reported invalid for the later one, never merged.
    pub fn add_source(&self, s: Arc<dyn CapabilitySource>) {
        let mut g = lock(&self.sources);
        g.retain(|x| !(x.kind() == s.kind() && x.source_id() == s.source_id()));
        g.push(s);
    }

    /// Removes one source of a kind by its source id.
    pub fn remove_source_id(&self, kind: &str, source_id: &str) {
        lock(&self.sources).retain(|x| !(x.kind() == kind && x.source_id() == source_id));
    }

    /// The ids of the sources of one kind, in the order they were added.
    pub fn source_ids(&self, kind: &str) -> Vec<String> {
        lock(&self.sources).iter().filter(|s| s.kind() == kind).map(|s| s.source_id().to_string()).collect()
    }

    /// `kind:id` -> one-line summary (shortened) for the given ids; used by a model-assisted ranker so it can judge by
    /// what a capability does, not just its name. Read-only metadata; unknown ids are skipped.
    pub fn brief(&self, ids: &[String]) -> Vec<(String, String)> {
        let all = self.all();
        ids.iter()
            .filter_map(|k| {
                let (kind, id) = k.split_once(':')?;
                all.iter().find(|d| d.kind == kind && d.id == id).map(|d| (k.clone(), d.summary.chars().take(160).collect::<String>()))
            })
            .collect()
    }

    /// Keeps what is learned about capabilities (see `knowledge`): each search records what the sources list now (and retires
    /// what a source stopped listing), and each successful load marks the capability verified. Off until set.
    pub fn set_knowledge(&self, k: Option<Arc<crate::knowledge::Knowledge>>) {
        *lock(&self.knowledge) = k;
    }

    fn knowledge_key(d: &Descriptor) -> String {
        d.qualified_id()
    }

    /// Finds a capability by its stable namespaced id (`source:kind:id`, see `Descriptor::qualified_id`). The id may itself
    /// contain colons; the source and kind are matched as prefixes, so `mcp:github:mcp:create_issue` resolves unambiguously.
    pub fn resolve(&self, qualified: &str) -> Option<Descriptor> {
        self.all().into_iter().find(|d| d.qualified_id() == qualified)
    }

    /// What the fingerprint covers: the descriptor fields a source exposes without running anything, plus the capability's
    /// input schema when its source's `inspect` shows one (a changed argument list must stop reuse even when the version
    /// and summary were not touched). A source that shows no input schema is fingerprinted by the descriptor alone.
    fn knowledge_schema(&self, d: &Descriptor) -> Value {
        let mut v = Value::obj()
            .with("version", Value::str(&d.version))
            .with("summary", Value::str(&d.summary))
            .with("tags", Value::Arr(d.tags.iter().map(|t| Value::str(t)).collect()))
            .with("requires", Value::Arr(d.requires.iter().map(|t| Value::str(t)).collect()));
        let srcs: Vec<_> = lock(&self.sources).iter().filter(|s| s.kind() == d.kind).cloned().collect();
        let own = srcs.iter().filter(|s| s.source_id() == d.source || d.source.ends_with(s.source_id()));
        for s in own.chain(srcs.iter()) {
            if let Some(schema) = s.inspect(&d.id).ok().and_then(|i| i.get("input_schema").cloned()) {
                v = v.with("input_schema", schema);
                break;
            }
        }
        v
    }

    /// The first question for any need: is something already known that fits? Reads the catalogue and the knowledge store only;
    /// it searches no network, loads nothing and grants nothing (every call is still authorized when it is made).
    ///   - `refresh` (the person or caller asked for it) always means a fresh discovery;
    ///   - nothing matches: discover (a real gap);
    ///   - the best match is disabled, invalid or retired: blocked, with the reason (not reused, not rediscovered);
    ///   - it needs a key or setting: needs-setup (an answer, so no endless search loop);
    ///   - already loaded, or verified earlier, fresh and with an unchanged fingerprint: reuse;
    ///   - known but changed, stale or never verified: revalidate just that capability, the rest of the knowledge stays valid.
    pub fn decide(&self, query: &str, now: u64, refresh: bool) -> Decision {
        if refresh {
            return Decision::Discover("a fresh discovery was asked for".into());
        }
        let hits = self.search(query, None, &[], None, 1, 5);
        let all = self.all();
        let best = hits.get("results").and_then(|r| r.as_array()).and_then(|rows| {
            rows.iter().find_map(|r| {
                let (k, i) = (r.get("kind")?.as_str()?, r.get("id")?.as_str()?);
                all.iter().find(|d| d.kind == k && d.id == i).cloned()
            })
        });
        let Some(d) = best else { return Decision::Discover("nothing already known matches".into()) };
        let q = d.qualified_id();
        match &d.status {
            Status::Available => {}
            Status::NeedsSetup(w) => return Decision::NeedsSetup { id: q, what: w.clone() },
            Status::Incompatible(w) | Status::Invalid(w) => return Decision::Blocked { id: q, why: w.clone() },
        }
        let knowledge = lock(&self.knowledge).clone();
        if let Some(k) = &knowledge {
            if let Some(r) = k.get(&Self::knowledge_key(&d)) {
                if r.life == crate::knowledge::Life::Retired {
                    return Decision::Blocked { id: q, why: "its source no longer lists it".into() };
                }
            }
        }
        if d.kind == "tool" && self.is_loaded(&d.id) {
            return Decision::Reuse { id: q, why: "it is already loaded in this session".into() };
        }
        match knowledge {
            None => Decision::Reuse { id: q, why: "listed by a source that is available now".into() },
            Some(k) => match k.can_reuse(&Self::knowledge_key(&d), &self.knowledge_schema(&d), now) {
                crate::knowledge::Reuse::Yes => Decision::Reuse { id: q, why: "verified by an earlier successful use, recent, and unchanged".into() },
                crate::knowledge::Reuse::No(why) => Decision::Revalidate { id: q, why },
            },
        }
    }

    /// Records the current listing in the knowledge store. The fingerprint covers the descriptor (version, summary, tags,
    /// dependencies) and the input schema when the source shows one.
    pub fn learn(&self, now: u64) -> Option<usize> {
        let k = lock(&self.knowledge).clone()?;
        let all = self.all();
        let mut changed = 0;
        let mut sources: BTreeSet<String> = BTreeSet::new();
        for d in &all {
            if k.observe(&Self::knowledge_key(d), &self.knowledge_schema(d), now) == crate::knowledge::Seen::SchemaChanged {
                changed += 1;
            }
            sources.insert(format!("{}:", d.source));
        }
        {
            let mut seen = lock(&self.learned_sources);
            sources.extend(seen.iter().cloned());
            seen.extend(sources.iter().cloned());
        }
        let listed: Vec<String> = all.iter().map(Self::knowledge_key).collect();
        for s in sources {
            k.retire_missing(&s, &listed);
        }
        Some(changed)
    }

    pub fn set_ranker(&self, r: Option<Ranker>) {
        *lock(&self.ranker) = r;
    }

    /// The sources of every kind except the listed ones (to give another catalogue a read-only subset).
    pub fn sources_except(&self, kinds: &[&str]) -> Vec<Arc<dyn CapabilitySource>> {
        lock(&self.sources).iter().filter(|s| !kinds.contains(&s.kind())).cloned().collect()
    }

    pub fn remove_source(&self, kind: &str) {
        lock(&self.sources).retain(|x| x.kind() != kind);
    }

    pub fn is_loaded(&self, tool: &str) -> bool {
        lock(&self.loaded).contains(tool)
    }

    pub fn loaded(&self) -> Vec<String> {
        lock(&self.loaded).iter().cloned().collect()
    }

    pub fn unload(&self, id: &str) -> bool {
        lock(&self.loaded).remove(id)
    }

    /// Drops loaded tools that no source lists any more (an extension was unloaded or failed), so a handle to a
    /// removed capability cannot linger. Called once per agent step and on every search.
    pub fn prune(&self) {
        let live: BTreeSet<String> = self.all().into_iter().filter(|d| d.kind == "tool").map(|d| d.id).collect();
        lock(&self.loaded).retain(|id| live.contains(id));
    }

    pub fn all(&self) -> Vec<Descriptor> {
        let srcs: Vec<_> = lock(&self.sources).clone();
        let mut out: Vec<Descriptor> = srcs.iter().flat_map(|s| s.list()).collect();
        // Duplicate (kind, id): the first one wins and the later copy is reported invalid, never silently merged.
        let mut seen = BTreeSet::new();
        for d in out.iter_mut() {
            if !seen.insert((d.kind.clone(), d.id.clone())) {
                d.status = Status::Invalid(format!("duplicate {} id '{}' (an earlier one is used)", d.kind, d.id));
            }
        }
        resolve_dependencies(&mut out);
        out
    }

    /// The source of `kind` that lists `id`; with none listing it, the first of that kind (so its own error is shown).
    fn source_of(&self, kind: &str, id: &str) -> Option<Arc<dyn CapabilitySource>> {
        let of_kind: Vec<_> = lock(&self.sources).iter().filter(|s| s.kind() == kind).cloned().collect();
        of_kind.iter().find(|s| s.list().iter().any(|d| d.id == id)).or_else(|| of_kind.first()).cloned()
    }

    /// Bounded, filtered, paginated metadata. Nothing is started or loaded.
    pub fn search(&self, query: &str, kind: Option<&str>, tags: &[String], status: Option<&str>, page: usize, limit: usize) -> Value {
        self.prune();
        let limit = limit.clamp(1, MAX_PAGE);
        let mut hits: Vec<(usize, Descriptor)> = self
            .all()
            .into_iter()
            .filter(|d| kind.is_none_or(|k| d.kind == k))
            .filter(|d| tags.iter().all(|t| d.tags.iter().any(|x| x.eq_ignore_ascii_case(t))))
            .filter(|d| match status {
                Some("available") => d.status == Status::Available,
                Some("unavailable") => d.status != Status::Available,
                _ => true,
            })
            .filter_map(|d| {
                let sc = score(&d, query);
                (sc > 0).then_some((sc, d))
            })
            .collect();
        // Available capabilities first, then relevance, then id: deterministic.
        hits.sort_by(|a, b| (b.1.status == Status::Available).cmp(&(a.1.status == Status::Available)).then(b.0.cmp(&a.0)).then(a.1.kind.cmp(&b.1.kind)).then(a.1.id.cmp(&b.1.id)));
        // Optional model-assisted order: may only permute these candidates; any problem keeps the order above.
        if let Some(r) = lock(&self.ranker).clone() {
            let ids: Vec<String> = hits.iter().map(|h| format!("{}:{}", h.1.kind, h.1.id)).collect();
            if !query.trim().is_empty() && ids.len() > 1 {
                if let Some(order) = r(query, &ids) {
                    let mut rank: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
                    for (i, o) in order.iter().enumerate() {
                        if ids.contains(o) {
                            rank.entry(o.as_str()).or_insert(i);
                        }
                    }
                    let mut keyed: Vec<(usize, usize, (usize, Descriptor))> =
                        hits.into_iter().enumerate().map(|(i, h)| (rank.get(format!("{}:{}", h.1.kind, h.1.id).as_str()).copied().unwrap_or(usize::MAX), i, h)).collect();
                    keyed.sort_by_key(|k| (k.0, k.1));
                    hits = keyed.into_iter().map(|k| k.2).collect();
                    // Availability still comes first: the model's order is only used inside each group.
                    hits.sort_by_key(|h| h.1.status != Status::Available);
                }
            }
        }
        let total = hits.len();
        let dup_ids: BTreeSet<String> = {
            let all = self.all();
            all.iter().filter(|d| all.iter().filter(|e| e.id == d.id).count() > 1).map(|d| d.id.clone()).collect()
        };
        let start = page.saturating_sub(1).saturating_mul(limit);
        let rows: Vec<Value> = hits
            .into_iter()
            .skip(start)
            .take(limit)
            .map(|(_, d)| {
                let mut summary: String = d.summary.chars().take(MAX_SUMMARY).collect();
                if d.summary.chars().count() > MAX_SUMMARY {
                    summary.push('…');
                }
                Value::obj()
                    .with("id", Value::str(&d.id))
                    .with("kind", Value::str(&d.kind))
                    .with("version", Value::str(&d.version))
                    .with("summary", Value::str(&summary))
                    .with("tags", Value::Arr(d.tags.iter().map(|t| Value::str(t)).collect()))
                    .with("source", Value::str(&d.source))
                    .with("status", Value::str(&status_text(&d.status)))
                    .with("loaded", Value::Bool(self.is_loaded(&d.id)))
                    .with("requires", Value::Arr(d.requires.iter().map(|r| Value::str(r)).collect()))
                    .with("same_id_in_other_kind", Value::Bool(dup_ids.contains(&d.id)))
            })
            .collect();
        let mut out =
            Value::obj().with("contract", Value::str(CONTRACT_VERSION)).with("total", Value::Num(total as f64)).with("page", Value::Num(page.max(1) as f64)).with("results", Value::Arr(rows));
        if start + limit < total {
            out = out.with("next_page", Value::Num((page.max(1) + 1) as f64));
        }
        out
    }

    pub fn inspect(&self, kind: &str, id: &str) -> Result<Value, String> {
        self.source_of(kind, id).ok_or_else(|| format!("no capability source of kind '{}'", kind))?.inspect(id)
    }

    /// Loads one capability. A tool that is already loaded is reported, not repeated, so the schema and skill text
    /// enter the conversation once.
    /// The kind to use when the caller named none: the only kind that has this id, or an error naming the choices.
    pub fn resolve_kind(&self, id: &str) -> Result<String, String> {
        let mut kinds: Vec<String> = self.all().into_iter().filter(|d| d.id == id).map(|d| d.kind).collect();
        kinds.sort();
        kinds.dedup();
        match kinds.len() {
            0 => Err(format!("nothing named '{}' was found; use action=search", id)),
            1 => Ok(kinds.remove(0)),
            _ => Err(format!("'{}' exists as several kinds ({}); pass kind", id, kinds.join(", "))),
        }
    }

    pub fn load(&self, kind: &str, id: &str) -> Result<Value, String> {
        if let Some(d) = self.all().into_iter().find(|d| d.kind == kind && d.id == id) {
            match &d.status {
                Status::Available => {}
                Status::Incompatible(w) | Status::Invalid(w) | Status::NeedsSetup(w) => return Err(format!("{} '{}' was not loaded: {}", kind, id, w)),
            }
        }
        if kind == "tool" && self.is_loaded(id) {
            return Ok(Value::obj()
                .with("id", Value::str(id))
                .with("kind", Value::str(kind))
                .with("already_loaded", Value::Bool(true))
                .with("note", Value::str("Its schema and skill are earlier in this conversation; it is ready to call.")));
        }
        let b = self.source_of(kind, id).ok_or_else(|| format!("no capability source of kind '{}'", kind))?.load(id)?;
        if let Some(k) = lock(&self.knowledge).clone() {
            if let Some(d) = self.all().into_iter().find(|d| d.kind == kind && d.id == id) {
                k.verified(&Self::knowledge_key(&d), nexdra_kernel::capability::now());
            }
        }
        {
            let mut g = lock(&self.loaded);
            for t in &b.activates {
                g.insert(t.clone());
            }
        }
        Ok(Value::obj()
            .with("id", Value::str(&b.id))
            .with("kind", Value::str(&b.kind))
            .with("details", b.details)
            .with("guidance", Value::str(&b.guidance))
            .with("guidance_note", Value::str("Guidance from the capability's skill: how to use it, not permission to."))
            .with("loaded", Value::Arr(b.activates.iter().map(|t| Value::str(t)).collect())))
    }
}

/// The only model-visible tool at the start of a run.
/// Which catalogue a calling agent sees. The meta-tool is one registered tool, but every agent (the main one and each
/// delegated child) has its OWN catalogue and loaded set, found by the caller's principal id, so a child can neither
/// see nor change what its parent has loaded, and its parent's catalogue is not widened by the child.
#[derive(Default)]
pub struct Bindings {
    map: Mutex<HashMap<String, Arc<Catalog>>>,
}

impl Bindings {
    pub fn bind(&self, principal_id: &str, cat: Arc<Catalog>) {
        lock(&self.map).insert(principal_id.to_string(), cat);
    }
    pub fn unbind(&self, principal_id: &str) {
        lock(&self.map).remove(principal_id);
    }
    fn get(&self, principal_id: &str) -> Option<Arc<Catalog>> {
        lock(&self.map).get(principal_id).cloned()
    }
}

pub struct DiscoverTool {
    spec: ToolSpec,
    catalog: Arc<Catalog>,
    bindings: Arc<Bindings>,
}

impl DiscoverTool {
    pub fn new(catalog: Arc<Catalog>) -> DiscoverTool {
        let schema = Value::obj()
            .with("type", Value::str("object"))
            .with(
                "properties",
                Value::obj()
                    .with("action", Value::obj().with("type", Value::str("string")).with("enum", Value::Arr(["search", "decide", "inspect", "load", "unload"].iter().map(|s| Value::str(s)).collect())))
                    .with("query", Value::obj().with("type", Value::str("string")).with("description", Value::str("words describing what you need")))
                    .with("kind", Value::obj().with("type", Value::str("string")).with("description", Value::str("tool, skill, agent, mcp, hook, workflow, feature ...")))
                    .with("tags", Value::obj().with("type", Value::str("array")).with("items", Value::obj().with("type", Value::str("string"))))
                    .with("status", Value::obj().with("type", Value::str("string")).with("enum", Value::Arr(["available", "unavailable"].iter().map(|s| Value::str(s)).collect())))
                    .with("id", Value::obj().with("type", Value::str("string")))
                    .with("refresh", Value::obj().with("type", Value::str("boolean")).with("description", Value::str("with action=decide: force a fresh discovery")))
                    .with("page", Value::obj().with("type", Value::str("integer")))
                    .with("limit", Value::obj().with("type", Value::str("integer"))),
            )
            .with("required", Value::Arr(vec![Value::str("action")]));
        let spec = ToolSpec {
            id: META_TOOL_ID.into(),
            name: META_TOOL_ID.into(),
            description: "Find and load capabilities (tools, skills, agents, MCP servers, workflows, hooks). action=search with a focused query returns compact metadata; action=inspect shows one; action=load makes a tool callable and gives you its schema and usage skill together. Searching runs nothing and grants nothing. Only loaded tools can be called.".into(),
            version: "1.0.0".into(),
            input_schema: schema,
            output_schema: Value::obj().with("type", Value::str("object")),
            permissions: vec![],
            platforms: vec![("linux", Support::Supported), ("android", Support::Supported), ("macos", Support::Supported), ("windows", Support::Supported)],
            timeout: Duration::from_secs(10),
            classification: Classification::READ_ONLY,
        };
        DiscoverTool { spec, catalog, bindings: Arc::new(Bindings::default()) }
    }

    pub fn bindings(&self) -> Arc<Bindings> {
        self.bindings.clone()
    }
}

impl Tool for DiscoverTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn skill(&self) -> Option<ToolSkill> {
        Some(ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/discover_capabilities.md").to_string() })
    }

    /// Discovery needs no authorization: it reads metadata and changes what the model may *ask* for, not what it may do.
    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let cat = self.bindings.get(ctx.principal.id()).unwrap_or_else(|| self.catalog.clone());
        let this = DiscoverView { catalog: &cat };
        this.run(input)
    }
}

struct DiscoverView<'a> {
    catalog: &'a Arc<Catalog>,
}

impl DiscoverView<'_> {
    fn run(&self, input: &Value) -> Result<Value, ToolError> {
        let s = |k: &str| input.get(k).and_then(|v| v.as_str()).map(String::from);
        let n = |k: &str, d: i64| input.get(k).and_then(|v| v.as_i64()).unwrap_or(d).max(0) as usize;
        let tags: Vec<String> = input.get("tags").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        match s("action").as_deref() {
            Some("search") => Ok(self.catalog.search(&s("query").unwrap_or_default(), s("kind").as_deref(), &tags, s("status").as_deref(), n("page", 1).max(1), n("limit", DEFAULT_PAGE as i64))),
            Some("decide") => Ok(self.catalog.decide(&s("query").unwrap_or_default(), nexdra_kernel::capability::now(), input.get("refresh").and_then(|v| v.as_bool()).unwrap_or(false)).to_value()),
            Some("inspect") | Some("load") => {
                let id = s("id").ok_or_else(|| ToolError::Failed("id is required".into()))?;
                // The kind defaults to "tool"; search results name the kind of anything else.
                let kind = match s("kind") {
                    Some(k) => k,
                    None => self.catalog.resolve_kind(&id).map_err(ToolError::Failed)?,
                };
                let r = if s("action").as_deref() == Some("load") { self.catalog.load(&kind, &id) } else { self.catalog.inspect(&kind, &id) };
                r.map_err(ToolError::Failed)
            }
            Some("unload") => {
                let id = s("id").ok_or_else(|| ToolError::Failed("id is required".into()))?;
                Ok(Value::obj().with("id", Value::str(&id)).with("unloaded", Value::Bool(self.catalog.unload(&id))))
            }
            _ => Err(ToolError::Failed("action must be search, decide, inspect, load or unload".into())),
        }
    }
}
