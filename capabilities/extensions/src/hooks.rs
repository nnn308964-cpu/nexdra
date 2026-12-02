//! Hooks observe or veto tool calls. A hook can only RESTRICT: it can block a call that was already
//! authorized, never authorize one, never change the input and never change the result.
//! A hook that fails, crashes or times out blocks the call (fail closed).

use crate::host::ExtensionHost;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Grant;
use nexdra_tool_runtime::{ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    Pre,
    Post,
}

pub struct HookInfo<'a> {
    pub tool: &'a str,
    pub principal: &'a str,
    pub input: &'a Value,
    /// Post hooks only.
    pub result: Option<&'a Result<Value, ToolError>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HookVerdict {
    Allow,
    Block(String),
}

pub trait Hook: Send + Sync {
    fn owner(&self) -> &str;
    fn event(&self) -> HookEvent;
    fn applies_to(&self, tool_id: &str) -> bool;
    fn run(&self, info: &HookInfo) -> HookVerdict;

    /// Discovery metadata. A hook runs by itself inside the Harness; it is never called by the model. Its skill is
    /// text that explains when it fires and what it may do (for example block a call), and grants nothing.
    fn id(&self) -> String {
        format!("{}:{}", self.owner(), if self.event() == HookEvent::Pre { "pre" } else { "post" })
    }
    fn summary(&self) -> String {
        format!("{} hook of {}", if self.event() == HookEvent::Pre { "pre-tool" } else { "post-tool" }, self.owner())
    }
    fn version(&self) -> String {
        "1.0.0".into()
    }
    fn tools(&self) -> Vec<String> {
        vec![]
    }
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        None
    }
    /// Why the hook cannot do its job right now (for example its process died), if it cannot.
    fn unhealthy(&self) -> Option<String> {
        None
    }
    /// A lifecycle hook fires on a session event, not on tool calls (its `applies_to` is false for every tool). Returns
    /// the event name, for example `session_close`.
    fn lifecycle(&self) -> Option<&'static str> {
        None
    }
    /// Called once when a session closes (lifecycle hooks only). Returns a short note about what it did, if anything.
    fn on_session_close(&self, _session: &str) -> Option<String> {
        None
    }
}

/// Hooks the user switched off, kept in a small file so the setting survives restarts and takes effect in a running
/// session. Only the person can change it (`nexdra-host hooks disable|enable`); no tool exposes it. A hook can only
/// restrict, so disabling one removes a restriction: it is therefore audited and never done by the model.
pub fn read_disabled(path: &Path) -> Result<BTreeMap<String, String>, String> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let v = nexdra_kernel::json::parse(&text).map_err(|e| format!("hooks.json is not valid JSON: {}", e))?;
    let obj = v.get("disabled").and_then(|d| d.as_object()).ok_or("hooks.json has no 'disabled' table")?;
    Ok(obj.iter().map(|(k, r)| (k.clone(), r.as_str().unwrap_or("").to_string())).collect())
}

pub fn write_disabled(path: &Path, disabled: &BTreeMap<String, String>) -> Result<(), String> {
    let mut o = Value::obj();
    for (k, r) in disabled {
        o = o.with(k, Value::str(r));
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, nexdra_kernel::json::to_string(&Value::obj().with("disabled", o))).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// What discovery and `hooks list` show about one hook.
#[derive(Debug, Clone)]
pub struct HookReport {
    pub id: String,
    pub event: &'static str,
    /// Position in the run order of its event (1 = runs first). Registration order: extensions in load order.
    pub order: usize,
    pub disabled: Option<String>,
    pub unhealthy: Option<String>,
    /// Other hooks of the same event whose tool patterns overlap this one's: they run on the same calls.
    pub overlaps: Vec<String>,
}

#[derive(Default)]
pub struct HookRegistry {
    hooks: Mutex<Vec<Arc<dyn Hook>>>,
    wrapped: Mutex<HashSet<String>>,
    disabled: Mutex<BTreeMap<String, String>>,
    state_file: Mutex<Option<PathBuf>>,
}

impl HookRegistry {
    pub fn new() -> Arc<HookRegistry> {
        Arc::new(HookRegistry::default())
    }

    pub fn add(&self, h: Arc<dyn Hook>) {
        lock(&self.hooks).push(h);
    }

    pub fn remove_owner(&self, owner: &str) -> usize {
        let mut g = lock(&self.hooks);
        let before = g.len();
        g.retain(|h| h.owner() != owner);
        before - g.len()
    }

    pub fn count(&self) -> usize {
        lock(&self.hooks).len()
    }

    /// Where the user's disabled-hooks list lives. It is re-read when the file changes, so a change applies to the next
    /// tool call of a running session. A file that cannot be read or parsed disables nothing (restrictions stay on).
    pub fn set_state_file(&self, path: PathBuf) {
        *lock(&self.state_file) = Some(path);
        self.refresh();
    }

    fn refresh(&self) {
        // The file is tiny and read per call: a change (even two within one timestamp tick) is never missed.
        let path = lock(&self.state_file).clone();
        if let Some(path) = path {
            *lock(&self.disabled) = read_disabled(&path).unwrap_or_default();
        }
    }

    /// Runs every lifecycle hook that is not disabled for the closing session. A failing hook never stops the others and
    /// never fails the session; it is reported in the returned notes. Returns `(hook id, note)`.
    pub fn run_session_close(&self, session: &str) -> Vec<(String, String)> {
        let hooks: Vec<Arc<dyn Hook>> = lock(&self.hooks).clone();
        let mut out = Vec::new();
        for h in hooks.iter().filter(|h| h.lifecycle() == Some("session_close")) {
            if let Some(why) = self.is_disabled(&h.id()) {
                out.push((h.id(), format!("skipped: disabled by the user{}", if why.is_empty() { String::new() } else { format!(" ({})", why) })));
                continue;
            }
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.on_session_close(session)));
            match r {
                Ok(Some(n)) => out.push((h.id(), n)),
                Ok(None) => {}
                Err(_) => out.push((h.id(), "failed: the hook panicked; the session was not affected".into())),
            }
        }
        out
    }

    pub fn is_disabled(&self, id: &str) -> Option<String> {
        self.refresh();
        lock(&self.disabled).get(id).cloned()
    }

    /// The run order and overlaps of every hook, for people and for discovery.
    pub fn report(&self) -> Vec<HookReport> {
        self.refresh();
        let hooks: Vec<Arc<dyn Hook>> = lock(&self.hooks).clone();
        let overlap = |a: &Arc<dyn Hook>, b: &Arc<dyn Hook>| {
            let (ta, tb) = (a.tools(), b.tools());
            ta.iter().any(|x| x == "*") || tb.iter().any(|x| x == "*") || ta.iter().any(|x| tb.contains(x))
        };
        let mut out = Vec::new();
        for ev in [HookEvent::Pre, HookEvent::Post] {
            let same: Vec<&Arc<dyn Hook>> = hooks.iter().filter(|h| h.event() == ev).collect();
            for (i, h) in same.iter().enumerate() {
                out.push(HookReport {
                    id: h.id(),
                    event: if ev == HookEvent::Pre { "pre_tool_use" } else { "post_tool_use" },
                    order: i + 1,
                    disabled: lock(&self.disabled).get(&h.id()).cloned(),
                    unhealthy: h.unhealthy(),
                    overlaps: same.iter().filter(|o| o.id() != h.id() && overlap(h, o)).map(|o| o.id()).collect(),
                });
            }
        }
        out
    }

    fn matching(&self, ev: HookEvent, tool: &str) -> Vec<Arc<dyn Hook>> {
        self.refresh();
        let off = lock(&self.disabled).clone();
        lock(&self.hooks).iter().filter(|h| h.event() == ev && h.applies_to(tool) && !off.contains_key(&h.id())).cloned().collect()
    }

    /// Wraps a tool so hooks run around it. Hooks added later also apply (looked up per call).
    pub fn wrap(self: &Arc<Self>, tool: Arc<dyn Tool>) -> Arc<dyn Tool> {
        Arc::new(HookedTool { inner: tool, hooks: self.clone() })
    }

    /// Wraps every tool already registered in the executor (once each).
    pub fn attach_all(self: &Arc<Self>, exec: &Executor) -> usize {
        let mut n = 0;
        for id in exec.tool_ids() {
            if lock(&self.wrapped).contains(&id) {
                continue;
            }
            if let Some(t) = exec.get_tool(&id) {
                if exec.replace(self.wrap(t)).is_ok() {
                    lock(&self.wrapped).insert(id);
                    n += 1;
                }
            }
        }
        n
    }

    /// For tools registered by the extension manager (already wrapped by it).
    pub fn mark_wrapped(&self, id: &str) {
        lock(&self.wrapped).insert(id.to_string());
    }

    pub fn forget_wrapped(&self, id: &str) {
        lock(&self.wrapped).remove(id);
    }
}

pub struct HookedTool {
    inner: Arc<dyn Tool>,
    hooks: Arc<HookRegistry>,
}

impl Tool for HookedTool {
    fn spec(&self) -> &ToolSpec {
        self.inner.spec()
    }

    /// A wrapper must not hide the wrapped tool's skill, or every hooked tool would look undocumented.
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        self.inner.skill()
    }

    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        self.inner.needs(input)
    }

    fn execute(&self, ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let id = self.inner.spec().id.clone();
        let principal = ctx.principal.id().to_string();
        for h in self.hooks.matching(HookEvent::Pre, &id) {
            let info = HookInfo { tool: &id, principal: &principal, input, result: None };
            // A panicking hook blocks like a failing one.
            let v = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.run(&info))).unwrap_or(HookVerdict::Block("hook panicked".into()));
            if let HookVerdict::Block(why) = v {
                return Err(ToolError::Failed(format!("blocked by hook of '{}': {}", h.owner(), why)));
            }
        }
        let result = self.inner.execute(ctx, grants, input);
        for h in self.hooks.matching(HookEvent::Post, &id) {
            let info = HookInfo { tool: &id, principal: &principal, input, result: Some(&result) };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.run(&info)));
        }
        result
    }
}

/// A hook implemented by an extension process (method `hook.run`).
pub struct ExternalHook {
    pub owner: String,
    pub event: HookEvent,
    pub tools: Vec<String>,
    pub host: Arc<ExtensionHost>,
    pub name: String,
    pub description: String,
    pub version: String,
    pub skill: Option<nexdra_tool_runtime::catalog::ToolSkill>,
}

impl ExternalHook {
    /// Start-up behaviour check: the hook must answer a synthetic event with a boolean `allow`. A declared skill says what
    /// a hook is supposed to do; this checks that the process behind it speaks the protocol at all. It cannot prove the
    /// hook's logic is right, and a hook that vetoes the probe is fine (veto is a valid answer).
    pub fn probe(&self) -> Result<(), String> {
        let p = Value::obj()
            .with("event", Value::str(if self.event == HookEvent::Pre { "pre_tool_use" } else { "post_tool_use" }))
            .with("tool", Value::str("nexdra.probe"))
            .with("principal", Value::str("nexdra-probe"))
            .with("input", Value::obj())
            .with("probe", Value::Bool(true));
        let v = self.host.call("hook.run", p, Duration::from_secs(5)).map_err(|e| format!("hook '{}' failed its start-up check: {}", self.id(), e))?;
        match v.get("allow").and_then(|a| a.as_bool()) {
            Some(_) => Ok(()),
            None => Err(format!("hook '{}' failed its start-up check: it did not answer with a boolean 'allow'", self.id())),
        }
    }
}

impl Hook for ExternalHook {
    fn id(&self) -> String {
        format!("{}:{}", self.owner, self.name)
    }
    fn summary(&self) -> String {
        if self.description.is_empty() {
            format!("{} hook of {}", if self.event == HookEvent::Pre { "pre-tool" } else { "post-tool" }, self.owner)
        } else {
            self.description.clone()
        }
    }
    fn version(&self) -> String {
        self.version.clone()
    }
    fn tools(&self) -> Vec<String> {
        self.tools.clone()
    }
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        self.skill.clone()
    }
    fn owner(&self) -> &str {
        &self.owner
    }
    fn event(&self) -> HookEvent {
        self.event
    }
    fn unhealthy(&self) -> Option<String> {
        (!self.host.is_alive()).then(|| "its extension process is not running (a pre-tool hook that cannot answer blocks matching calls)".to_string())
    }
    fn applies_to(&self, tool_id: &str) -> bool {
        // A hook never sees calls to its own extension's tools (avoids self-deadlock on the process).
        !tool_id.starts_with(&format!("{}.", self.owner.replace('_', "-"))) && self.tools.iter().any(|t| t == "*" || t == tool_id)
    }
    fn run(&self, info: &HookInfo) -> HookVerdict {
        let mut p = Value::obj()
            .with("event", Value::str(if self.event == HookEvent::Pre { "pre_tool_use" } else { "post_tool_use" }))
            .with("tool", Value::str(info.tool))
            .with("principal", Value::str(info.principal))
            .with("input", info.input.clone());
        if let Some(r) = info.result {
            p = p.with("ok", Value::Bool(r.is_ok()));
        }
        match self.host.call("hook.run", p, Duration::from_secs(5)) {
            Ok(v) => match v.get("allow").and_then(|a| a.as_bool()) {
                Some(true) => HookVerdict::Allow,
                Some(false) => HookVerdict::Block(v.get("reason").and_then(|r| r.as_str()).unwrap_or("blocked").chars().take(200).collect()),
                None => HookVerdict::Block("hook returned no decision".into()),
            },
            Err(e) => HookVerdict::Block(format!("hook failed: {}", e)),
        }
    }
}

/// The `hook` capability kind: installed hooks are discoverable with their own skills, like tools. A hook cannot be
/// "loaded" into callability (it is not a tool); loading returns its guidance and starts, stops and changes nothing.
pub struct HookSource {
    registry: Arc<HookRegistry>,
}

impl HookSource {
    pub fn new(registry: Arc<HookRegistry>) -> HookSource {
        HookSource { registry }
    }

    fn status(&self, h: &Arc<dyn Hook>) -> nexdra_tool_runtime::catalog::Status {
        use nexdra_tool_runtime::catalog::Status;
        if let Some(why) = h.unhealthy() {
            return Status::Invalid(why);
        }
        if let Some(r) = self.registry.is_disabled(&h.id()) {
            return Status::Incompatible(format!(
                "disabled by the user{}; the user re-enables it with `nexdra hooks enable --id {}`",
                if r.is_empty() { String::new() } else { format!(" ({})", r) },
                h.id()
            ));
        }
        Self::skill_status(h)
    }

    fn skill_status(h: &Arc<dyn Hook>) -> nexdra_tool_runtime::catalog::Status {
        use nexdra_tool_runtime::catalog::{Status, MAX_SKILL_BYTES};
        match h.skill() {
            None => Status::Invalid("it has no usage skill, so it cannot be loaded".into()),
            Some(s) if s.body.trim().is_empty() => Status::Invalid("its skill is empty".into()),
            Some(s) if s.body.len() > MAX_SKILL_BYTES => Status::Invalid("its skill is too large".into()),
            Some(s) if !s.body.contains(&h.id()) => Status::Invalid("its skill never names the hook it documents".into()),
            Some(_) => Status::Available,
        }
    }

    fn find(&self, id: &str) -> Option<Arc<dyn Hook>> {
        lock(&self.registry.hooks).iter().find(|h| h.id() == id).cloned()
    }
}

impl nexdra_tool_runtime::catalog::CapabilitySource for HookSource {
    fn kind(&self) -> &str {
        "hook"
    }

    fn list(&self) -> Vec<nexdra_tool_runtime::catalog::Descriptor> {
        let hooks: Vec<Arc<dyn Hook>> = lock(&self.registry.hooks).clone();
        hooks
            .iter()
            .map(|h| nexdra_tool_runtime::catalog::Descriptor {
                id: h.id(),
                kind: "hook".into(),
                name: h.id(),
                version: h.version(),
                summary: h.summary(),
                tags: vec![match (h.lifecycle(), h.event()) {
                    (Some(l), _) => l.replace('_', "-"),
                    (None, HookEvent::Pre) => "pre-tool".into(),
                    _ => "post-tool".into(),
                }],
                source: format!("extension:{}", h.owner()),
                status: self.status(h),
                requires: vec![],
            })
            .collect()
    }

    fn inspect(&self, id: &str) -> Result<Value, String> {
        let h = self.find(id).ok_or_else(|| format!("unknown hook '{}'", id))?;
        Ok(self.details(&h))
    }

    fn load(&self, id: &str) -> Result<nexdra_tool_runtime::catalog::Bundle, String> {
        let h = self.find(id).ok_or_else(|| format!("unknown hook '{}'", id))?;
        if let nexdra_tool_runtime::catalog::Status::Invalid(w) | nexdra_tool_runtime::catalog::Status::Incompatible(w) = self.status(&h) {
            return Err(format!("hook '{}' was not loaded: {}", id, w));
        }
        let skill = h.skill().ok_or("no skill")?;
        Ok(nexdra_tool_runtime::catalog::Bundle {
            id: id.to_string(),
            kind: "hook".into(),
            details: self.details(&h).with("skill_version", Value::str(&skill.version)),
            guidance: skill.body,
            activates: vec![],
        })
    }
}

impl HookSource {
    fn details(&self, h: &Arc<dyn Hook>) -> Value {
        let rep = self.registry.report().into_iter().find(|r| r.id == h.id());
        let mut v = Value::obj()
            .with("id", Value::str(&h.id()))
            .with("owner", Value::str(h.owner()))
            .with(
                "event",
                Value::str(match (h.lifecycle(), h.event()) {
                    (Some(l), _) => l,
                    (None, HookEvent::Pre) => "pre_tool_use",
                    _ => "post_tool_use",
                }),
            )
            .with("applies_to", Value::Arr(h.tools().iter().map(|t| Value::str(t)).collect()))
            .with("note", Value::str("Hooks run automatically; you cannot call, enable or disable one. Reading this changes nothing and grants nothing."));
        if let Some(r) = rep {
            v = v
                .with("run_order", Value::Num(r.order as f64))
                .with("overlaps_with", Value::Arr(r.overlaps.iter().map(|o| Value::str(o)).collect()))
                .with("order_note", Value::str("Pre-tool hooks run in this order and the first block stops the call; a hook can only block, never allow, change input or change a result."));
        }
        v
    }
}
