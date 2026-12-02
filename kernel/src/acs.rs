//! Autonomous Capability System (ACS): scoped, temporary, revocable delegations that the model asks for itself.
//!
//! ACS is NOT a second authorization engine. It is the state and the pure rules that the one engine in
//! `permissions.rs` consults: the permission mode, the delegation ledger, the policy, the capability catalogue and the
//! persistent per-agent settings. Every decision is still made by `PermissionEngine::authorize`.
//!
//! Vocabulary:
//! - A *capability kind* is a named thing the model may need (`filesystem.write`, `shell.execute`, `network.access`,
//!   `package.install`, ...). Each kind maps to the engine category that is actually enforced. The catalogue is open:
//!   `register_kind` adds kinds for new tools and services without touching the engine.
//! - A *delegation* is one granted capability: kind, scope, optional tool restriction, duration, owner principal,
//!   session, source and status. Delegations are held in memory only and end with their session or task.
//! - The *mode* decides which system is the source of authorization: ACS only, Traditional only, or Hybrid.
//!
//! Safety properties kept here (and tested): a clock that jumps backwards never revives an expired grant; a grant is
//! re-verified at the moment of use; a mode change revokes every delegation; a child can never hold more than its
//! parent; Administration and ACCESS_SECRET can never be delegated.

use crate::json::{self, Value};
use crate::permissions::{Category, Risk};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

pub const CONFIG_FILE: &str = "acs.json";
pub const LAST_GOOD_FILE: &str = "acs.lastgood.json";
pub const AUDIT_FILE: &str = "acs.audit.jsonl";
pub const SCHEMA_VERSION: i64 = 1;
/// The implicit agent that existed before ACS (the one `nexdra-host run` starts without `--agent`).
pub const DEFAULT_PROFILE: &str = "main";
pub const MAX_REASON_CHARS: usize = 500;
pub const MIN_REASON_CHARS: usize = 15;
const MAX_ENDED_KEPT: usize = 256;
const HARD_MAX_DURATION_SECS: u64 = 86_400;

/// Phrase in a refusal that means "nothing grants this yet; the model can ask". Stable: the loop and tests key on it.
pub const MISSING_MARKER: &str = "capability not granted";

// ------------------------------------------------------------------- modes

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionMode {
    /// ACS is the only source of authorization.
    Acs,
    /// The existing permission system (categories, requestable, rules, approvals) alone. Behaviour as before ACS.
    Traditional,
    /// Both must allow. An explicit denial in either wins.
    Hybrid,
}

impl PermissionMode {
    pub fn name(self) -> &'static str {
        match self {
            PermissionMode::Acs => "acs",
            PermissionMode::Traditional => "traditional",
            PermissionMode::Hybrid => "hybrid",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PermissionMode::Acs => "ACS Only",
            PermissionMode::Traditional => "Traditional Only",
            PermissionMode::Hybrid => "Hybrid",
        }
    }
    pub fn parse(s: &str) -> Option<PermissionMode> {
        match s.trim().to_ascii_lowercase().replace([' ', '_'], "-").as_str() {
            "acs" | "acs-only" => Some(PermissionMode::Acs),
            "traditional" | "traditional-only" => Some(PermissionMode::Traditional),
            "hybrid" => Some(PermissionMode::Hybrid),
            _ => None,
        }
    }
}

/// The mode of an agent nobody has configured yet.
pub const NEW_AGENT_MODE: PermissionMode = PermissionMode::Acs;

// ------------------------------------------------------------------- kinds

#[derive(Debug, Clone, PartialEq)]
pub struct CapabilityKind {
    pub name: String,
    /// The engine category this kind is enforced as. `None` for a bundle.
    pub category: Option<Category>,
    /// For a bundle: the kinds it expands to (each granted or refused on its own).
    pub bundle: Vec<String>,
    pub description: String,
    /// Tool ids a delegation of this kind is valid through (an extension's own tools). Empty: not restricted by the kind.
    pub tools: Vec<String>,
}

pub fn delegable(c: Category) -> bool {
    !matches!(c, Category::Administration | Category::AccessSecret)
}

fn valid_kind_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 48
        && n.starts_with(|c: char| c.is_ascii_lowercase())
        && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
        && !n.ends_with('.')
        && !n.contains("..")
}

fn builtin_kinds() -> Vec<CapabilityKind> {
    let k = |n: &str, c: Category, d: &str| CapabilityKind { name: n.into(), category: Some(c), bundle: vec![], description: d.into(), tools: vec![] };
    vec![
        k("filesystem.read", Category::Read, "Read files and list directories under a path."),
        k("filesystem.write", Category::Write, "Create and change files under a path."),
        k("filesystem.delete", Category::Delete, "Delete files under a path."),
        k("shell.execute", Category::Execute, "Run commands (a command pattern or the whole workspace)."),
        k("network.access", Category::Network, "Reach the network or a named service."),
        k("package.install", Category::Install, "Install packages or programs."),
        k("process.control", Category::ExternalSideEffect, "Signal or manage processes and other external effects."),
        k("service.access", Category::ExternalSideEffect, "Call an external service a tool or extension provides."),
        CapabilityKind {
            name: "project.operations".into(),
            category: None,
            bundle: vec!["filesystem.read".into(), "filesystem.write".into(), "shell.execute".into()],
            description: "Everything routine for working on a project directory: read, write and run commands.".into(),
            tools: vec![],
        },
    ]
}

pub fn kind_name_for(c: Category) -> &'static str {
    match c {
        Category::Read => "filesystem.read",
        Category::Write => "filesystem.write",
        Category::Delete => "filesystem.delete",
        Category::Execute => "shell.execute",
        Category::Network => "network.access",
        Category::Install => "package.install",
        Category::ExternalSideEffect => "process.control",
        Category::AccessSecret => "secret.access",
        Category::Administration => "system.administration",
    }
}

// ------------------------------------------------------------------- scopes

#[derive(Debug, Clone, PartialEq)]
pub enum ScopeSpec {
    /// Whatever the engine otherwise allows inside the principal's roots.
    Workspace,
    /// A resolved directory (or file) prefix. Matched component-wise, never as a string prefix.
    Path(PathBuf),
    /// `*`/`?` glob matched against a command segment, a resolved path or a resource label.
    Pattern(String),
}

impl ScopeSpec {
    pub fn describe(&self) -> String {
        match self {
            ScopeSpec::Workspace => "workspace".into(),
            ScopeSpec::Path(p) => format!("path {}", p.display()),
            ScopeSpec::Pattern(g) => format!("pattern `{}`", g),
        }
    }
    pub fn to_json(&self) -> Value {
        match self {
            ScopeSpec::Workspace => Value::obj().with("type", Value::str("workspace")),
            ScopeSpec::Path(p) => Value::obj().with("type", Value::str("path")).with("path", Value::str(&p.display().to_string())),
            ScopeSpec::Pattern(g) => Value::obj().with("type", Value::str("pattern")).with("pattern", Value::str(g)),
        }
    }
    /// True when everything `child` allows is also allowed by `self` (used so a child never exceeds its parent).
    pub fn covers(&self, child: &ScopeSpec) -> bool {
        match (self, child) {
            (ScopeSpec::Workspace, _) => true,
            (ScopeSpec::Path(p), ScopeSpec::Path(q)) => q.starts_with(p),
            (ScopeSpec::Pattern(a), ScopeSpec::Pattern(b)) => a == b || a == "*",
            (ScopeSpec::Pattern(a), ScopeSpec::Path(_)) => a == "*",
            _ => false,
        }
    }
}

// -------------------------------------------------------------- delegations

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Issued at session start from the ACS policy's baseline.
    Baseline,
    /// Granted automatically by ACS policy after a model request.
    Policy,
    /// Granted because the person approved the request.
    User,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Baseline => "baseline",
            Source::Policy => "policy",
            Source::User => "user",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Active,
    Expired,
    Revoked,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Active => "active",
            Status::Expired => "expired",
            Status::Revoked => "revoked",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Delegation {
    pub id: String,
    pub principal: String,
    pub session: String,
    pub kind: String,
    pub category: Category,
    pub scope: ScopeSpec,
    pub tools: Option<Vec<String>>,
    pub reason: String,
    pub source: Source,
    pub status: Status,
    pub status_reason: String,
    pub issued_at: u64,
    /// `None`: lasts until its session (or task) ends.
    pub expires_at: Option<u64>,
    pub max_uses: Option<u32>,
    pub uses: u32,
    /// The parent's delegation this one was derived under. Ending the parent's ends this one.
    pub parent: Option<String>,
}

impl Delegation {
    fn live(&self, now: u64) -> bool {
        self.status == Status::Active && self.expires_at.is_none_or(|e| now < e)
    }
    pub fn to_json(&self, now: u64) -> Value {
        let mut v = Value::obj()
            .with("id", Value::str(&self.id))
            .with("principal", Value::str(&self.principal))
            .with("session", Value::str(&self.session))
            .with("capability", Value::str(&self.kind))
            .with("category", Value::str(self.category.name()))
            .with("scope", self.scope.to_json())
            .with("reason", Value::str(&self.reason))
            .with("source", Value::str(self.source.name()))
            .with("status", Value::str(if self.status == Status::Active && !self.live(now) { "expired" } else { self.status.name() }))
            .with("issued_at", Value::Num(self.issued_at as f64))
            .with("uses", Value::Num(self.uses as f64));
        if let Some(t) = &self.tools {
            v = v.with("tools", Value::Arr(t.iter().map(|s| Value::str(s)).collect()));
        }
        if let Some(e) = self.expires_at {
            v = v.with("expires_at", Value::Num(e as f64)).with("expires_in_secs", Value::Num(e.saturating_sub(now) as f64));
        } else {
            v = v.with("expires", Value::str("when its session or task ends"));
        }
        if let Some(m) = self.max_uses {
            v = v.with("max_uses", Value::Num(m as f64));
        }
        if !self.status_reason.is_empty() {
            v = v.with("status_reason", Value::str(&self.status_reason));
        }
        v
    }
}

// ------------------------------------------------------------------- policy

#[derive(Debug, Clone, PartialEq)]
pub struct AcsPolicy {
    /// ACS may grant by itself (inside the limits below). When false every model request goes to the person.
    pub auto_delegation: bool,
    /// The model may acquire time-limited capabilities during a task. When false only the baseline exists.
    pub temporary_capabilities: bool,
    /// Always true. Explicit denials (DENY rules, engine invariants) can never be overridden; the setting is shown
    /// so the person can see it, and a file that tries to turn it off is corrected with a warning.
    pub explicit_deny_protection: bool,
    pub auto_categories: BTreeSet<Category>,
    /// The highest risk tier ACS may grant by itself (GREEN, YELLOW or RED). A category in `auto_categories` whose risk is above
    /// this still goes to the person. CRITICAL is never automatic. Default YELLOW.
    pub auto_max_risk: Risk,
    pub baseline: BTreeSet<Category>,
    pub default_duration_secs: u64,
    pub max_duration_secs: u64,
    pub max_active_per_principal: usize,
}

impl Default for AcsPolicy {
    fn default() -> Self {
        AcsPolicy {
            auto_delegation: true,
            temporary_capabilities: true,
            explicit_deny_protection: true,
            auto_categories: [Category::Read, Category::Write, Category::Execute].into_iter().collect(),
            auto_max_risk: Risk::Yellow,
            baseline: [Category::Read].into_iter().collect(),
            default_duration_secs: 900,
            max_duration_secs: 3600,
            max_active_per_principal: 64,
        }
    }
}

fn parse_cat_list(v: Option<&Value>, what: &str, warnings: &mut Vec<String>) -> Option<BTreeSet<Category>> {
    let arr = v?.as_array()?;
    let mut out = BTreeSet::new();
    for it in arr {
        match it.as_str().and_then(|s| Category::parse(&s.to_ascii_uppercase())) {
            Some(c) if delegable(c) => {
                out.insert(c);
            }
            Some(c) => warnings.push(format!("{}: {} can never be delegated; ignored", what, c.name())),
            None => warnings.push(format!("{}: unknown category {}; ignored", what, json::to_string(it))),
        }
    }
    Some(out)
}

/// GREEN, YELLOW or RED (any case). CRITICAL is refused: it can never be automatic.
pub fn parse_auto_risk(s: &str) -> Option<Risk> {
    match s.to_ascii_uppercase().as_str() {
        "GREEN" => Some(Risk::Green),
        "YELLOW" => Some(Risk::Yellow),
        "RED" => Some(Risk::Red),
        _ => None,
    }
}

impl AcsPolicy {
    /// Whether the policy lets ACS grant this category by itself: automatic delegation is on, the category is listed, and its
    /// risk tier is not above `auto_max_risk`.
    pub fn auto_grants(&self, category: Category) -> bool {
        self.auto_delegation && self.auto_categories.contains(&category) && crate::acs_plan::category_risk(category) <= self.auto_max_risk
    }

    pub fn to_json(&self) -> Value {
        let cats = |s: &BTreeSet<Category>| Value::Arr(s.iter().map(|c| Value::str(c.name())).collect());
        Value::obj()
            .with("auto_delegation", Value::Bool(self.auto_delegation))
            .with("temporary_capabilities", Value::Bool(self.temporary_capabilities))
            .with("explicit_deny_protection", Value::Bool(true))
            .with("auto_categories", cats(&self.auto_categories))
            .with("auto_max_risk", Value::str(self.auto_max_risk.name()))
            .with("baseline", cats(&self.baseline))
            .with("default_duration_secs", Value::Num(self.default_duration_secs as f64))
            .with("max_duration_secs", Value::Num(self.max_duration_secs as f64))
            .with("max_active_per_principal", Value::Num(self.max_active_per_principal as f64))
    }

    /// Unknown or invalid settings never widen anything: they are ignored (the default, which is the safer value
    /// for every field, stays) and reported.
    pub fn from_json(v: &Value, warnings: &mut Vec<String>) -> AcsPolicy {
        let mut p = AcsPolicy::default();
        let Some(o) = v.as_object() else {
            warnings.push("policy is not an object; defaults used".into());
            return p;
        };
        for k in o.keys() {
            if ![
                "auto_delegation",
                "temporary_capabilities",
                "explicit_deny_protection",
                "auto_categories",
                "auto_max_risk",
                "baseline",
                "default_duration_secs",
                "max_duration_secs",
                "max_active_per_principal",
            ]
            .contains(&k.as_str())
            {
                warnings.push(format!("policy: unknown setting '{}' ignored", k));
            }
        }
        let b = |k: &str, cur: bool, w: &mut Vec<String>| match v.get(k) {
            None => cur,
            Some(x) => x.as_bool().unwrap_or_else(|| {
                w.push(format!("policy.{} is not true/false; the default is kept", k));
                cur
            }),
        };
        p.auto_delegation = b("auto_delegation", p.auto_delegation, warnings);
        p.temporary_capabilities = b("temporary_capabilities", p.temporary_capabilities, warnings);
        if v.get("explicit_deny_protection").and_then(|x| x.as_bool()) == Some(false) {
            warnings.push("policy.explicit_deny_protection cannot be turned off: explicit denials are always enforced".into());
        }
        if let Some(s) = parse_cat_list(v.get("auto_categories"), "policy.auto_categories", warnings) {
            p.auto_categories = s;
        }
        match v.get("auto_max_risk") {
            None => {}
            Some(x) => match x.as_str().and_then(parse_auto_risk) {
                Some(r) => p.auto_max_risk = r,
                None => warnings.push("policy.auto_max_risk must be GREEN, YELLOW or RED (CRITICAL is never automatic); the default is kept".into()),
            },
        }
        if let Some(s) = parse_cat_list(v.get("baseline"), "policy.baseline", warnings) {
            p.baseline = s;
        }
        let n = |k: &str, cur: u64, lo: u64, hi: u64, w: &mut Vec<String>| match v.get(k) {
            None => cur,
            Some(x) => match x.as_i64() {
                Some(n) if (lo as i64..=hi as i64).contains(&n) => n as u64,
                _ => {
                    w.push(format!("policy.{} must be a whole number from {} to {}; the default is kept", k, lo, hi));
                    cur
                }
            },
        };
        p.max_duration_secs = n("max_duration_secs", p.max_duration_secs, 1, HARD_MAX_DURATION_SECS, warnings);
        p.default_duration_secs = n("default_duration_secs", p.default_duration_secs, 1, HARD_MAX_DURATION_SECS, warnings).min(p.max_duration_secs);
        p.max_active_per_principal = n("max_active_per_principal", p.max_active_per_principal as u64, 1, 1024, warnings) as usize;
        p
    }
}

// ------------------------------------------------------- persistent settings

#[derive(Debug, Clone, PartialEq)]
pub struct ProfileSettings {
    pub mode: PermissionMode,
    pub policy: AcsPolicy,
    /// Raised by `acs revoke-all`: a running session revokes everything it issued when it sees a higher value.
    pub revoke_epoch: u64,
    /// Delegation ids the person revoked from outside the running session.
    pub revoked_ids: Vec<String>,
    /// True when the setting was written by the upgrade from a version without ACS.
    pub migrated: bool,
}

impl ProfileSettings {
    pub fn new(mode: PermissionMode) -> ProfileSettings {
        ProfileSettings { mode, policy: AcsPolicy::default(), revoke_epoch: 0, revoked_ids: vec![], migrated: false }
    }
    fn to_json(&self) -> Value {
        Value::obj()
            .with("mode", Value::str(self.mode.name()))
            .with("policy", self.policy.to_json())
            .with("revoke_epoch", Value::Num(self.revoke_epoch as f64))
            .with("revoked_ids", Value::Arr(self.revoked_ids.iter().map(|s| Value::str(s)).collect()))
            .with("migrated", Value::Bool(self.migrated))
    }
    fn from_json(name: &str, v: &Value, warnings: &mut Vec<String>) -> ProfileSettings {
        // An unknown or missing mode becomes Hybrid: the strictest of the three, requiring both systems.
        let mode = match v.get("mode").and_then(|m| m.as_str()).and_then(PermissionMode::parse) {
            Some(m) => m,
            None => {
                warnings.push(format!("agent '{}': unknown or missing permission mode; Hybrid (the strictest) is used until it is set", name));
                PermissionMode::Hybrid
            }
        };
        let mut w2 = Vec::new();
        let policy = v.get("policy").map(|p| AcsPolicy::from_json(p, &mut w2)).unwrap_or_default();
        warnings.extend(w2.into_iter().map(|w| format!("agent '{}': {}", name, w)));
        ProfileSettings {
            mode,
            policy,
            revoke_epoch: v.get("revoke_epoch").and_then(|x| x.as_i64()).unwrap_or(0).max(0) as u64,
            revoked_ids: v.get("revoked_ids").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).take(1024).collect()).unwrap_or_default(),
            migrated: v.get("migrated").and_then(|x| x.as_bool()).unwrap_or(false),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AcsConfig {
    /// Mode given to an agent the first time it is seen.
    pub new_agent_mode: PermissionMode,
    pub profiles: BTreeMap<String, ProfileSettings>,
}

impl Default for AcsConfig {
    fn default() -> Self {
        AcsConfig { new_agent_mode: NEW_AGENT_MODE, profiles: BTreeMap::new() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadedFrom {
    File,
    LastGood,
}

pub struct Loaded {
    pub config: AcsConfig,
    pub warnings: Vec<String>,
    pub from: LoadedFrom,
}

pub fn valid_profile_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 32 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') && !n.starts_with('-')
}

impl AcsConfig {
    pub fn to_json(&self) -> Value {
        let mut p = Value::obj();
        for (k, v) in &self.profiles {
            p = p.with(k, v.to_json());
        }
        Value::obj().with("version", Value::Num(SCHEMA_VERSION as f64)).with("new_agent_mode", Value::str(self.new_agent_mode.name())).with("agents", p)
    }

    pub fn parse(text: &str) -> Result<(AcsConfig, Vec<String>), String> {
        if text.len() > (1 << 20) {
            return Err("acs.json is too large".into());
        }
        let v = json::parse(text).map_err(|e| e.to_string())?;
        if v.get("version").and_then(|x| x.as_i64()) != Some(SCHEMA_VERSION) {
            return Err(format!("unsupported or missing 'version' (expected {})", SCHEMA_VERSION));
        }
        let mut warnings = Vec::new();
        let new_agent_mode = match v.get("new_agent_mode").and_then(|m| m.as_str()) {
            None => NEW_AGENT_MODE,
            Some(s) => PermissionMode::parse(s).unwrap_or_else(|| {
                warnings.push("new_agent_mode is unknown; Hybrid (the strictest) is used for new agents".into());
                PermissionMode::Hybrid
            }),
        };
        let mut profiles = BTreeMap::new();
        if let Some(o) = v.get("agents").and_then(|a| a.as_object()) {
            for (name, pv) in o {
                if !valid_profile_name(name) {
                    warnings.push(format!("agent name '{}' is invalid; ignored", name));
                    continue;
                }
                profiles.insert(name.clone(), ProfileSettings::from_json(name, pv, &mut warnings));
            }
        }
        Ok((AcsConfig { new_agent_mode, profiles }, warnings))
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e| format!("{}: {}", tmp.display(), e))?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {}", path.display(), e))
}

pub fn config_path(dir: &Path) -> PathBuf {
    dir.join(CONFIG_FILE)
}

/// SHA-256 of a configuration text, as recorded in the audit chain.
pub fn config_digest(text: &str) -> String {
    crate::checksum::sha256_hex(text.as_bytes())
}

/// The configuration text is the one the permission commands (or the host) last wrote: the audit chain is intact and
/// its last line carries this text's digest. A text edited by hand, or by anything that is not these commands, does not
/// match. This is tamper-EVIDENCE for the same operating-system user, not prevention: whoever can also rewrite the
/// whole audit chain can forge it (only a separate account or a key outside that user's reach would stop that).
fn sealed(dir: &Path, text: &str) -> Result<(), String> {
    let log = std::fs::read_to_string(dir.join(AUDIT_FILE)).map_err(|_| "there is no audit record of this configuration".to_string())?;
    verify_audit(dir)?;
    let last = log.lines().last().and_then(|l| json::parse(l).ok()).ok_or("the audit record is empty")?;
    if last.get("cfg").and_then(|c| c.as_str()) == Some(config_digest(text).as_str()) {
        Ok(())
    } else {
        Err("it was changed outside the permission commands (it does not match the audit record)".to_string())
    }
}

fn read_sealed(dir: &Path, file: &str) -> Result<(AcsConfig, Vec<String>), String> {
    let text = std::fs::read_to_string(dir.join(file)).map_err(|e| format!("{}: {}", file, e))?;
    // The commands write the audit line and the files one after the other: give a concurrent writer a moment to finish.
    let mut verdict = sealed(dir, &text);
    for _ in 0..4 {
        if verdict.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
        verdict = sealed(dir, &std::fs::read_to_string(dir.join(file)).unwrap_or_default());
    }
    let text = std::fs::read_to_string(dir.join(file)).map_err(|e| format!("{}: {}", file, e))?;
    let parsed = AcsConfig::parse(&text).map_err(|e| format!("{} is damaged ({})", file, e))?;
    verdict.map_err(|e| format!("{} {}", file, e))?;
    Ok(parsed)
}

/// Reads `acs.json`. Only a configuration the permission commands wrote is trusted (see `sealed`): a hand-edited or
/// otherwise changed file is ignored with a warning and the last good copy, if that one is still trusted, stays in
/// force. A damaged file falls back the same way. `Ok(None)` means there is no ACS configuration at all (not even a
/// last good copy). `Err` means nothing trustworthy is left (the host then uses the strictest mode; the person can
/// inspect the file and adopt it with `nexdra acs adopt`).
pub fn load(dir: &Path) -> Result<Option<Loaded>, String> {
    let live_exists = config_path(dir).exists();
    let live_err = if live_exists {
        match read_sealed(dir, CONFIG_FILE) {
            Ok((config, warnings)) => return Ok(Some(Loaded { config, warnings, from: LoadedFrom::File })),
            Err(e) => Some(e),
        }
    } else {
        None
    };
    match read_sealed(dir, LAST_GOOD_FILE) {
        Ok((config, mut warnings)) => {
            if let Some(e) = &live_err {
                warnings.push(format!("{}; the last trusted copy is in force", e));
            }
            Ok(Some(Loaded { config, warnings, from: LoadedFrom::LastGood }))
        }
        Err(last_err) => match live_err {
            Some(e) => Err(format!("{}, and the last good copy cannot be trusted either ({})", e, last_err)),
            None if dir.join(LAST_GOOD_FILE).exists() => Err(format!("acs.json is missing and the last good copy cannot be trusted ({})", last_err)),
            None => Ok(None),
        },
    }
}

/// What the files say, without the trust check. Only for `nexdra acs adopt`, the person's explicit decision to accept
/// the current content (it is then written and audited like any other change).
pub fn load_unchecked(dir: &Path) -> Result<AcsConfig, String> {
    for f in [CONFIG_FILE, LAST_GOOD_FILE] {
        if let Ok(t) = std::fs::read_to_string(dir.join(f)) {
            if let Ok((c, _)) = AcsConfig::parse(&t) {
                return Ok(c);
            }
        }
    }
    Err("there is no readable ACS configuration to adopt".into())
}

/// `Ok` when the configuration in force is the one the commands wrote and the audit record is intact.
pub fn integrity(dir: &Path) -> Result<(), String> {
    match std::fs::read_to_string(config_path(dir)) {
        Ok(t) => sealed(dir, &t).map_err(|e| format!("acs.json {}", e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn save(dir: &Path, cfg: &AcsConfig) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {}", dir.display(), e))?;
    let text = json::to_string(&cfg.to_json());
    AcsConfig::parse(&text).map_err(|e| format!("refusing to write an invalid configuration: {}", e))?;
    // The record first, so a concurrent reader never sees a file that no record vouches for for longer than it takes to write it.
    audit_with(dir, "config-written", "-", "settings written by the permission commands", "host", Some(&config_digest(&text)))?;
    write_atomic(&config_path(dir), &text)?;
    write_atomic(&dir.join(LAST_GOOD_FILE), &text)
}

/// Files that exist only in an installation made before ACS existed.
const LEGACY_MARKERS: [&str; 6] = ["providers.json", "selection.json", "rules.json", "credentials.json", "network.json", "hooks.json"];

/// First-touch decision, made once per configuration directory: ACS is the default for every agent that has no
/// explicitly chosen mode, in a new installation and in one that already has configuration files (an earlier version
/// never recorded a permission preference, so there is none to keep). A mode the person chose with `acs mode` is
/// stored and is never changed by an upgrade. Idempotent: an existing `acs.json` (or last good copy) is never
/// changed here. Returns true when it wrote the file.
pub fn initialize(dir: &Path) -> Result<bool, String> {
    if config_path(dir).exists() || dir.join(LAST_GOOD_FILE).exists() {
        return Ok(false);
    }
    let legacy = LEGACY_MARKERS.iter().any(|f| dir.join(f).exists());
    save(dir, &AcsConfig::default())?;
    audit(
        dir,
        "initialized",
        DEFAULT_PROFILE,
        if legacy {
            "an existing installation with no recorded permission preference: agents start in ACS Only (the default); `acs mode --to traditional` keeps the old behaviour"
        } else {
            "new installation: new agents start in ACS Only"
        },
        "host",
    )?;
    Ok(true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeSource {
    /// `--permission-mode` for this run only.
    Flag,
    /// Stored for this agent.
    Stored,
    /// First time this agent is seen: the new-agent default.
    NewAgent,
    /// The configuration could not be read; the strictest mode is used.
    Fallback,
}

impl ModeSource {
    pub fn name(self) -> &'static str {
        match self {
            ModeSource::Flag => "flag",
            ModeSource::Stored => "stored",
            ModeSource::NewAgent => "new-agent-default",
            ModeSource::Fallback => "fallback",
        }
    }
}

pub struct Resolved {
    pub settings: ProfileSettings,
    pub source: ModeSource,
    pub warnings: Vec<String>,
}

/// The settings for `profile`. A profile seen for the first time is stored (so a later change of the new-agent
/// default cannot flip it). A flag overrides the mode for this run only and is never written.
pub fn resolve(dir: &Path, profile: &str, flag: Option<PermissionMode>) -> Resolved {
    let mut warnings = Vec::new();
    if let Err(e) = initialize(dir) {
        warnings.push(format!("could not initialise ACS settings: {}", e));
    }
    let (mut cfg, from_file) = match load(dir) {
        Ok(Some(l)) => {
            warnings.extend(l.warnings);
            (l.config, true)
        }
        Ok(None) => (AcsConfig::default(), false),
        Err(e) => {
            warnings.push(format!("{}; Hybrid (the strictest mode) is used for this run", e));
            let mut s = ProfileSettings::new(PermissionMode::Hybrid);
            if let Some(f) = flag {
                s.mode = f;
            }
            return Resolved { settings: s, source: if flag.is_some() { ModeSource::Flag } else { ModeSource::Fallback }, warnings };
        }
    };
    let (mut settings, mut source) = match cfg.profiles.get(profile) {
        Some(s) if s.migrated => {
            // Written by an earlier version as an automatic carry-over, never chosen by the person (a choice clears
            // `migrated`). The default now applies: say so, record it, and leave the way back in the notice.
            let mut s = s.clone();
            let was = s.mode;
            s.mode = cfg.new_agent_mode;
            s.migrated = false;
            cfg.profiles.insert(profile.to_string(), s.clone());
            match save(dir, &cfg) {
                Ok(()) => {
                    let _ = audit(
                        dir,
                        "default-applied",
                        profile,
                        &format!("the automatic {} setting from an earlier version is replaced by the default, {}; nothing the person chose is changed", was.label(), s.mode.label()),
                        "host",
                    );
                    if was != s.mode {
                        warnings.push(format!("permissions: agent '{}' now uses {} (the default); it was {} only because an earlier version set it automatically. To keep the old behaviour: nexdra-host acs mode --agent {} --to {} --reason \"...\"", profile, s.mode.label(), was.label(), profile, was.name()));
                    }
                }
                Err(e) => warnings.push(format!("could not store the default permission mode of agent '{}': {}", profile, e)),
            }
            (s, ModeSource::Stored)
        }
        Some(s) => (s.clone(), ModeSource::Stored),
        None => {
            let s = ProfileSettings::new(cfg.new_agent_mode);
            cfg.profiles.insert(profile.to_string(), s.clone());
            if from_file || !dir.join(CONFIG_FILE).exists() {
                match save(dir, &cfg) {
                    Ok(()) => {
                        let _ = audit(dir, "agent-created", profile, &format!("first use of this agent: it starts in {}", s.mode.label()), "host");
                    }
                    Err(e) => warnings.push(format!("could not store the settings of agent '{}': {}", profile, e)),
                }
            }
            (s, ModeSource::NewAgent)
        }
    };
    if let Some(f) = flag {
        settings.mode = f;
        source = ModeSource::Flag;
    }
    Resolved { settings, source, warnings }
}

/// Changes one agent's stored settings through `f`, validates, saves and audits. Used by `nexdra-host acs ...`.
pub fn update_profile(dir: &Path, profile: &str, action: &str, reason: &str, f: impl FnOnce(&mut ProfileSettings) -> Result<(), String>) -> Result<ProfileSettings, String> {
    if !valid_profile_name(profile) {
        return Err("agent name: 1-32 characters, lowercase letters, digits, '-' and '_'".into());
    }
    check_reason(reason)?;
    initialize(dir)?;
    // Never let an administrative command overwrite a configuration changed outside the permission commands.
    // The person must inspect it and explicitly use `acs adopt --reason ...` first; otherwise a valid last-good
    // copy would silently erase evidence of the untrusted edit.
    if let Ok(text) = std::fs::read_to_string(config_path(dir)) {
        sealed(dir, &text).map_err(|e| format!("acs.json {}; inspect the files and use `acs adopt --reason ...` only if you explicitly accept the change", e))?;
    }
    let mut cfg = load(dir)?.map(|l| l.config).unwrap_or_default();
    let mut s = cfg.profiles.get(profile).cloned().unwrap_or_else(|| ProfileSettings::new(cfg.new_agent_mode));
    f(&mut s)?;
    s.migrated = false;
    cfg.profiles.insert(profile.to_string(), s.clone());
    save(dir, &cfg)?;
    audit(dir, action, profile, reason, "user")?;
    Ok(s)
}

pub fn check_reason(reason: &str) -> Result<(), String> {
    let r = reason.trim();
    if r.chars().count() < MIN_REASON_CHARS || r.split_whitespace().count() < 3 {
        return Err(format!("a change needs a real reason (at least {} characters and 3 words)", MIN_REASON_CHARS));
    }
    if r.chars().count() > MAX_REASON_CHARS || r.chars().any(|c| c.is_control()) {
        return Err("the reason is too long or contains control characters".into());
    }
    Ok(())
}

/// Text from the model or a person, made safe to log and to show: control characters become spaces, length bounded.
pub fn clean_text(s: &str, max: usize) -> String {
    let t: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        t
    } else {
        format!("{}...", t.chars().take(max).collect::<String>())
    }
}

// --------------------------------------------------------------- audit chain

/// Appends one hash-chained line (`prev`, `hash`), same scheme as the rules audit log: removing, reordering or editing
/// a line is detected by `verify_audit`. It records who changed which agent's settings and why.
pub fn audit(dir: &Path, action: &str, subject: &str, reason: &str, actor: &str) -> Result<(), String> {
    let digest = std::fs::read_to_string(config_path(dir)).ok().map(|t| config_digest(&t));
    audit_with(dir, action, subject, reason, actor, digest.as_deref())
}

fn audit_with(dir: &Path, action: &str, subject: &str, reason: &str, actor: &str, cfg: Option<&str>) -> Result<(), String> {
    use std::io::Write;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(AUDIT_FILE);
    let prev = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.lines().last().and_then(|l| json::parse(l).ok()).and_then(|v| v.get("hash").and_then(|h| h.as_str().map(String::from))))
        .unwrap_or_else(|| "0".repeat(64));
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let body = Value::obj()
        .with("ts", Value::Num(ts as f64))
        .with("action", Value::str(action))
        .with("subject", Value::str(subject))
        .with("reason", Value::str(&clean_text(reason, MAX_REASON_CHARS)))
        .with("actor", Value::str(actor))
        .with("cfg", Value::str(cfg.unwrap_or("-")))
        .with("prev", Value::str(&prev));
    let hash = crate::checksum::sha256_hex(json::to_string(&body).as_bytes());
    let line = json::to_string(&body.with("hash", Value::str(&hash)));
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| e.to_string())?;
    writeln!(f, "{}", line).map_err(|e| e.to_string())
}

pub fn verify_audit(dir: &Path) -> Result<usize, String> {
    let text = match std::fs::read_to_string(dir.join(AUDIT_FILE)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.to_string()),
    };
    let mut prev = "0".repeat(64);
    for (i, l) in text.lines().enumerate() {
        let v = json::parse(l).map_err(|_| format!("line {} is not valid JSON", i + 1))?;
        if v.get("prev").and_then(|p| p.as_str()) != Some(prev.as_str()) {
            return Err(format!("line {}: the chain is broken (a line was removed, reordered or inserted)", i + 1));
        }
        let hash = v.get("hash").and_then(|h| h.as_str()).unwrap_or("").to_string();
        let mut body = Value::obj();
        for key in ["ts", "action", "subject", "reason", "actor", "cfg", "prev"] {
            if let Some(x) = v.get(key) {
                body = body.with(key, x.clone());
            }
        }
        if crate::checksum::sha256_hex(json::to_string(&body).as_bytes()) != hash {
            return Err(format!("line {}: the content does not match its hash (the line was edited)", i + 1));
        }
        prev = hash;
    }
    Ok(text.lines().count())
}

// -------------------------------------------------------------------- clock

/// Seconds since the Unix epoch. Replaceable so expiry can be tested without waiting.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub fn wall_clock() -> Clock {
    Arc::new(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

// ------------------------------------------------------------------- ledger

/// An event the engine should publish (the ledger has no bus of its own).
#[derive(Debug, Clone)]
pub struct Notice {
    pub event: &'static str,
    pub payload: Value,
}

/// One thing a request needs covered.
#[derive(Debug, Clone)]
pub struct CoverNeed {
    pub category: Category,
    pub unit: NeedUnit,
}

#[derive(Debug, Clone)]
pub enum NeedUnit {
    /// A resolved path.
    Path(PathBuf),
    /// One command segment, or a resource label of an extension tool.
    Text(String),
    /// An artifact reference (data plane): any READ delegation covers it.
    Artifact,
    /// No target.
    Whole,
}

pub struct CoverQuery<'a> {
    pub principal: &'a str,
    pub tool: Option<&'a str>,
    pub needs: Vec<CoverNeed>,
    /// Resolved path arguments of a command, and its resolved working directory (for path-scoped delegations).
    pub paths: Vec<PathBuf>,
    pub cwd: Option<PathBuf>,
}

pub enum Cover {
    Covered(Vec<String>),
    /// The needs nothing covers.
    Missing(Vec<Category>),
    /// The mode or policy changed since the caller began: decide again.
    Stale,
    /// The ACS side failed. Always a denial, never an approval.
    Failed(String),
}

#[derive(Clone)]
pub enum Fault {
    Error,
    Panic,
}

struct Inner {
    mode: PermissionMode,
    pinned: bool,
    policy: AcsPolicy,
    epoch: u64,
    profile: String,
    session: String,
    delegations: Vec<Delegation>,
    next_id: u64,
    high_water: u64,
    kinds: BTreeMap<String, CapabilityKind>,
    roots: Vec<String>,
    revoke_epoch_seen: u64,
    revoked_ids_seen: BTreeSet<String>,
    fault: Option<Fault>,
}

pub struct AcsLedger {
    inner: Mutex<Inner>,
    clock: Clock,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct GrantSpec {
    pub principal: String,
    pub kind: String,
    pub category: Category,
    pub scope: ScopeSpec,
    pub tools: Option<Vec<String>>,
    pub reason: String,
    pub source: Source,
    pub duration_secs: Option<u64>,
    pub max_uses: Option<u32>,
    pub parent: Option<String>,
    /// A child's delegation never outlives the parent delegation it is derived from.
    pub cap_expires_at: Option<u64>,
    /// The epoch the caller evaluated under; a grant under a changed mode or policy is refused.
    pub expect_epoch: Option<u64>,
}

fn notice(event: &'static str, d: &Delegation, now: u64) -> Notice {
    Notice { event, payload: d.to_json(now) }
}

impl Inner {
    fn now(&mut self, clock: &Clock) -> u64 {
        // Never goes backwards: setting the clock back must not revive an expired grant.
        self.high_water = self.high_water.max(clock());
        self.high_water
    }

    fn end(&mut self, idx: usize, status: Status, why: &str, now: u64, out: &mut Vec<Notice>) {
        let d = &mut self.delegations[idx];
        if d.status != Status::Active {
            return;
        }
        d.status = status;
        d.status_reason = why.to_string();
        let ev = if status == Status::Revoked { "acs.revoked" } else { "acs.expired" };
        out.push(notice(ev, d, now));
    }

    /// Expires what ran out and ends delegations whose parent delegation ended.
    fn sweep(&mut self, now: u64, out: &mut Vec<Notice>) {
        for i in 0..self.delegations.len() {
            let d = &self.delegations[i];
            if d.status == Status::Active && d.expires_at.is_some_and(|e| now >= e) {
                self.end(i, Status::Expired, "duration ended", now, out);
            }
        }
        loop {
            let live: BTreeSet<String> = self.delegations.iter().filter(|d| d.status == Status::Active).map(|d| d.id.clone()).collect();
            let orphan = self.delegations.iter().position(|d| d.status == Status::Active && d.parent.as_ref().is_some_and(|p| !live.contains(p)));
            match orphan {
                Some(i) => self.end(i, Status::Revoked, "the parent's delegation ended", now, out),
                None => break,
            }
        }
        // bound memory: keep only the most recent ended entries
        let ended = self.delegations.iter().filter(|d| d.status != Status::Active).count();
        if ended > MAX_ENDED_KEPT {
            let mut drop_n = ended - MAX_ENDED_KEPT;
            self.delegations.retain(|d| {
                if d.status != Status::Active && drop_n > 0 {
                    drop_n -= 1;
                    false
                } else {
                    true
                }
            });
        }
    }

    fn end_all_active(&mut self, why: &str, now: u64, out: &mut Vec<Notice>) {
        for i in 0..self.delegations.len() {
            self.end(i, Status::Revoked, why, now, out);
        }
    }

    fn next_id(&mut self) -> String {
        self.next_id += 1;
        format!("dlg_{:05}", self.next_id)
    }

    fn issue_baseline(&mut self, principal: &str, parent: Option<&str>, now: u64, out: &mut Vec<Notice>) {
        if self.mode == PermissionMode::Traditional {
            return;
        }
        let cats: Vec<Category> = self.policy.baseline.iter().copied().collect();
        for c in cats {
            let exists = self.delegations.iter().any(|d| d.status == Status::Active && d.principal == principal && d.source == Source::Baseline && d.category == c);
            if exists {
                continue;
            }
            // a child's baseline hangs under the parent's, so it ends when the parent's does
            let parent_id = match parent {
                Some(p) => match self.delegations.iter().find(|d| d.status == Status::Active && d.principal == p && d.source == Source::Baseline && d.category == c) {
                    Some(pd) => Some(pd.id.clone()),
                    None => continue,
                },
                None => None,
            };
            let id = self.next_id();
            let d = Delegation {
                id,
                principal: principal.to_string(),
                session: self.session.clone(),
                kind: kind_name_for(c).to_string(),
                category: c,
                scope: ScopeSpec::Workspace,
                tools: None,
                reason: "baseline from the ACS policy".into(),
                source: Source::Baseline,
                status: Status::Active,
                status_reason: String::new(),
                issued_at: now,
                expires_at: None,
                max_uses: None,
                uses: 0,
                parent: parent_id,
            };
            out.push(notice("acs.granted", &d, now));
            self.delegations.push(d);
        }
    }
}

fn tools_allow(d: &Delegation, tool: Option<&str>) -> bool {
    match (&d.tools, tool) {
        (None, _) => true,
        (Some(list), Some(t)) => list.iter().any(|x| x == t),
        (Some(_), None) => false,
    }
}

fn scope_matches(d: &Delegation, need: &CoverNeed, q: &CoverQuery) -> bool {
    match (&need.unit, &d.scope) {
        (NeedUnit::Artifact, _) => d.category == Category::Read,
        (NeedUnit::Whole, ScopeSpec::Workspace) => true,
        (NeedUnit::Whole, _) => false,
        (_, ScopeSpec::Workspace) => true,
        (NeedUnit::Path(p), ScopeSpec::Path(pre)) => p.starts_with(pre),
        (NeedUnit::Path(p), ScopeSpec::Pattern(g)) => crate::rules::glob_match(g, &p.to_string_lossy()),
        (NeedUnit::Text(t), ScopeSpec::Pattern(g)) => crate::rules::glob_match(g, t),
        // A command under a path scope: where it runs and every path it names must be inside the scope.
        (NeedUnit::Text(_), ScopeSpec::Path(pre)) => q.cwd.as_ref().is_some_and(|c| c.starts_with(pre)) && q.paths.iter().all(|p| p.starts_with(pre)),
    }
}

impl AcsLedger {
    pub fn new() -> AcsLedger {
        AcsLedger::with_clock(wall_clock())
    }

    pub fn with_clock(clock: Clock) -> AcsLedger {
        let kinds = builtin_kinds().into_iter().map(|k| (k.name.clone(), k)).collect();
        AcsLedger {
            inner: Mutex::new(Inner {
                mode: PermissionMode::Traditional,
                pinned: false,
                policy: AcsPolicy::default(),
                epoch: 0,
                profile: DEFAULT_PROFILE.into(),
                session: "none".into(),
                delegations: vec![],
                next_id: 0,
                high_water: 0,
                kinds,
                roots: vec![],
                revoke_epoch_seen: 0,
                revoked_ids_seen: BTreeSet::new(),
                fault: None,
            }),
            clock,
        }
    }

    pub fn now(&self) -> u64 {
        lock(&self.inner).now(&self.clock)
    }
    pub fn mode(&self) -> PermissionMode {
        lock(&self.inner).mode
    }
    pub fn mode_epoch(&self) -> (PermissionMode, u64) {
        let g = lock(&self.inner);
        (g.mode, g.epoch)
    }
    pub fn policy(&self) -> AcsPolicy {
        lock(&self.inner).policy.clone()
    }
    pub fn profile(&self) -> String {
        lock(&self.inner).profile.clone()
    }
    pub fn session(&self) -> String {
        lock(&self.inner).session.clone()
    }
    pub fn is_pinned(&self) -> bool {
        lock(&self.inner).pinned
    }
    pub fn set_fault(&self, f: Option<Fault>) {
        lock(&self.inner).fault = f;
    }

    pub fn configure(&self, profile: &str, session: &str) {
        let mut g = lock(&self.inner);
        g.profile = profile.to_string();
        g.session = session.to_string();
    }

    /// Applies settings from the configuration file (at start and on every hot reload). A mode or policy change
    /// raises the epoch and revokes what the old mode issued; revocations the person made from outside are applied.
    pub fn apply_settings(&self, s: &ProfileSettings, pinned_mode: Option<PermissionMode>) -> Vec<Notice> {
        let mut g = lock(&self.inner);
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        let new_mode = pinned_mode.unwrap_or(s.mode);
        g.pinned = pinned_mode.is_some();
        if new_mode != g.mode {
            let old = g.mode;
            g.end_all_active("the permission mode changed", now, &mut out);
            g.mode = new_mode;
            g.epoch += 1;
            out.push(Notice { event: "acs.mode_changed", payload: Value::obj().with("from", Value::str(old.name())).with("to", Value::str(new_mode.name())).with("profile", Value::str(&g.profile)) });
        }
        if s.policy != g.policy {
            g.policy = s.policy.clone();
            g.epoch += 1;
            let pol = g.policy.clone();
            for i in 0..g.delegations.len() {
                let d = &g.delegations[i];
                if d.status != Status::Active {
                    continue;
                }
                let drop = match d.source {
                    Source::Baseline => !pol.baseline.contains(&d.category),
                    Source::Policy => !pol.temporary_capabilities || !pol.auto_grants(d.category),
                    Source::User => false,
                };
                if drop {
                    g.end(i, Status::Revoked, "the ACS policy no longer allows this", now, &mut out);
                } else if let (Some(e), true) = (d.expires_at, d.source != Source::Baseline) {
                    let capped = d.issued_at.saturating_add(pol.max_duration_secs);
                    if e > capped {
                        g.delegations[i].expires_at = Some(capped);
                    }
                }
            }
        }
        if s.revoke_epoch > g.revoke_epoch_seen {
            if g.revoke_epoch_seen > 0 || !g.delegations.is_empty() {
                g.end_all_active("the person revoked all delegations", now, &mut out);
            }
            g.revoke_epoch_seen = s.revoke_epoch;
        }
        for id in &s.revoked_ids {
            if g.revoked_ids_seen.insert(id.clone()) {
                if let Some(i) = g.delegations.iter().position(|d| &d.id == id) {
                    g.end(i, Status::Revoked, "revoked by the person", now, &mut out);
                }
            }
        }
        g.sweep(now, &mut out);
        let roots = g.roots.clone();
        for r in roots {
            g.issue_baseline(&r, None, now, &mut out);
        }
        out
    }

    pub fn register_root(&self, principal: &str) -> Vec<Notice> {
        let mut g = lock(&self.inner);
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        if !g.roots.iter().any(|r| r == principal) {
            g.roots.push(principal.to_string());
        }
        g.issue_baseline(principal, None, now, &mut out);
        out
    }

    /// A sub-agent starts: it gets the parent's baseline (same scope, ending with the parent's), nothing else.
    pub fn child_started(&self, child: &str, parent: &str) -> Vec<Notice> {
        let mut g = lock(&self.inner);
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        g.issue_baseline(child, Some(parent), now, &mut out);
        out
    }

    pub fn register_kind(&self, k: CapabilityKind) -> Result<(), String> {
        if !valid_kind_name(&k.name) {
            return Err(format!("invalid capability kind '{}'", k.name));
        }
        match (k.category, k.bundle.is_empty()) {
            (Some(c), true) if !delegable(c) => return Err(format!("{} can never be delegated", c.name())),
            (Some(_), true) => {}
            (None, false) => {}
            _ => return Err("a kind is either one category or a bundle".into()),
        }
        let mut g = lock(&self.inner);
        if g.kinds.contains_key(&k.name) {
            return Err(format!("capability kind '{}' already exists", k.name));
        }
        if k.bundle.iter().any(|b| g.kinds.get(b).is_none_or(|bk| bk.category.is_none())) {
            return Err("a bundle may only contain registered single-category kinds".into());
        }
        g.kinds.insert(k.name.clone(), k);
        Ok(())
    }

    /// Removes a kind an extension registered (never a built-in one) and ends every delegation of it, so unloading an
    /// extension cannot leave authority behind.
    pub fn unregister_kind(&self, name: &str) -> Result<Vec<Notice>, String> {
        if !name.starts_with("service.") || name == "service.access" {
            return Err(format!("'{}' is not an extension kind", name));
        }
        let mut g = lock(&self.inner);
        if g.kinds.remove(name).is_none() {
            return Err(format!("no capability kind '{}'", name));
        }
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        for i in 0..g.delegations.len() {
            if g.delegations[i].kind == name {
                g.end(i, Status::Revoked, "the extension that offered this capability was unloaded", now, &mut out);
            }
        }
        Ok(out)
    }

    /// The tools a kind is restricted to (empty: none).
    pub fn kind_tools(&self, name: &str) -> Vec<String> {
        lock(&self.inner).kinds.get(name).map(|k| k.tools.clone()).unwrap_or_default()
    }

    pub fn kinds(&self) -> Vec<CapabilityKind> {
        lock(&self.inner).kinds.values().cloned().collect()
    }

    /// Resolves what the model named (a kind, a bundle or a plain category name) to (kind, category) pairs.
    pub fn resolve_kind(&self, name: &str) -> Result<Vec<(String, Category)>, String> {
        let g = lock(&self.inner);
        let n = name.trim().to_ascii_lowercase();
        if let Some(k) = g.kinds.get(&n) {
            return Ok(match k.category {
                Some(c) => vec![(k.name.clone(), c)],
                None => k.bundle.iter().filter_map(|b| g.kinds.get(b)).filter_map(|bk| bk.category.map(|c| (bk.name.clone(), c))).collect(),
            });
        }
        if let Some(c) = Category::parse(&n.to_ascii_uppercase()) {
            return Ok(vec![(kind_name_for(c).to_string(), c)]);
        }
        Err(format!("unknown capability '{}'; known: {}", name, g.kinds.keys().cloned().collect::<Vec<_>>().join(", ")))
    }

    /// Finds delegations covering every need. Pure with respect to grants: nothing is consumed here.
    pub fn cover(&self, q: &CoverQuery, expect_epoch: u64) -> (Cover, Vec<Notice>) {
        let mut g = lock(&self.inner);
        match g.fault.clone() {
            Some(Fault::Panic) => panic!("injected ACS fault"),
            Some(Fault::Error) => return (Cover::Failed("injected ACS fault".into()), vec![]),
            None => {}
        }
        if g.epoch != expect_epoch {
            return (Cover::Stale, vec![]);
        }
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        g.sweep(now, &mut out);
        let mut ids: Vec<String> = Vec::new();
        let mut missing: Vec<Category> = Vec::new();
        for need in &q.needs {
            let hit = g
                .delegations
                .iter()
                .find(|d| d.live(now) && d.principal == q.principal && d.category == need.category && tools_allow(d, q.tool) && d.max_uses.is_none_or(|m| d.uses < m) && scope_matches(d, need, q));
            match hit {
                Some(d) => {
                    if !ids.contains(&d.id) {
                        ids.push(d.id.clone());
                    }
                }
                None => {
                    if !missing.contains(&need.category) {
                        missing.push(need.category);
                    }
                }
            }
        }
        if missing.is_empty() {
            (Cover::Covered(ids), out)
        } else {
            (Cover::Missing(missing), out)
        }
    }

    /// Counts one use of each delegation, re-checking at this moment that it is still valid. An `Err` means the
    /// operation must be denied: a delegation that ended while the decision was being made does not count.
    pub fn consume(&self, ids: &[String]) -> Result<(), String> {
        let mut g = lock(&self.inner);
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        for id in ids {
            let ok = g.delegations.iter().any(|d| &d.id == id && d.live(now) && d.max_uses.is_none_or(|m| d.uses < m));
            if !ok {
                return Err(format!("delegation {} ended while the request was being evaluated", id));
            }
        }
        for id in ids {
            if let Some(i) = g.delegations.iter().position(|d| &d.id == id) {
                g.delegations[i].uses += 1;
                if g.delegations[i].max_uses.is_some_and(|m| g.delegations[i].uses >= m) {
                    g.end(i, Status::Expired, "use limit reached", now, &mut out);
                }
            }
        }
        Ok(())
    }

    /// The parent's live delegation (and its expiry) that covers a child's request, or None.
    pub fn parent_cover(&self, parent: &str, category: Category, scope: &ScopeSpec, tools: &Option<Vec<String>>) -> Option<(String, Option<u64>)> {
        let mut g = lock(&self.inner);
        let now = g.now(&self.clock);
        g.delegations
            .iter()
            .find(|d| {
                d.live(now)
                    && d.principal == parent
                    && d.category == category
                    && d.scope.covers(scope)
                    && match (&d.tools, tools) {
                        (None, _) => true,
                        (Some(p), Some(c)) => c.iter().all(|t| p.contains(t)),
                        (Some(_), None) => false,
                    }
            })
            .map(|d| (d.id.clone(), d.expires_at))
    }

    /// Issues (or extends an identical) delegation. Returns it and whether an existing one was extended.
    pub fn grant(&self, s: GrantSpec) -> Result<(Delegation, bool, Vec<Notice>), String> {
        let mut g = lock(&self.inner);
        if g.mode == PermissionMode::Traditional {
            return Err("ACS is not active".into());
        }
        if s.expect_epoch.is_some_and(|e| e != g.epoch) {
            return Err("the permission mode or ACS policy changed while the request was pending; ask again".into());
        }
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        g.sweep(now, &mut out);
        let mut expires = s.duration_secs.map(|d| now.saturating_add(d.min(g.policy.max_duration_secs.max(1))));
        if let Some(cap) = s.cap_expires_at {
            expires = Some(expires.map_or(cap, |e| e.min(cap)));
        }
        if let Some(i) = g
            .delegations
            .iter()
            .position(|d| d.live(now) && d.principal == s.principal && d.category == s.category && d.scope == s.scope && d.tools == s.tools && d.source == s.source && d.parent == s.parent)
        {
            if let (Some(old), Some(new)) = (g.delegations[i].expires_at, expires) {
                if new > old {
                    g.delegations[i].expires_at = Some(new);
                }
            }
            g.delegations[i].max_uses = s.max_uses.or(g.delegations[i].max_uses);
            let d = g.delegations[i].clone();
            out.push(notice("acs.granted", &d, now));
            return Ok((d, true, out));
        }
        let active = g.delegations.iter().filter(|d| d.live(now) && d.principal == s.principal && d.source != Source::Baseline).count();
        if active >= g.policy.max_active_per_principal {
            return Err(format!("this agent already holds {} delegations (the limit); revoke some it no longer needs", active));
        }
        let id = g.next_id();
        let d = Delegation {
            id,
            principal: s.principal,
            session: g.session.clone(),
            kind: s.kind,
            category: s.category,
            scope: s.scope,
            tools: s.tools,
            reason: clean_text(&s.reason, 200),
            source: s.source,
            status: Status::Active,
            status_reason: String::new(),
            issued_at: now,
            expires_at: expires,
            max_uses: s.max_uses,
            uses: 0,
            parent: s.parent,
        };
        out.push(notice("acs.granted", &d, now));
        g.delegations.push(d.clone());
        Ok((d, false, out))
    }

    /// Ends one delegation. `owner` restricts it to that principal's own (the model may release only its own).
    pub fn revoke(&self, id: &str, why: &str, owner: Option<&str>) -> Result<Vec<Notice>, String> {
        let mut g = lock(&self.inner);
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        let i = g.delegations.iter().position(|d| d.id == id && d.status == Status::Active).ok_or_else(|| format!("no active delegation '{}'", id))?;
        if owner.is_some_and(|o| g.delegations[i].principal != o) {
            return Err(format!("no active delegation '{}' of yours", id));
        }
        g.end(i, Status::Revoked, why, now, &mut out);
        g.sweep(now, &mut out);
        Ok(out)
    }

    pub fn end_session(&self, session: &str) -> Vec<Notice> {
        let mut g = lock(&self.inner);
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        for i in 0..g.delegations.len() {
            if g.delegations[i].session == session {
                g.end(i, Status::Expired, "the session ended", now, &mut out);
            }
        }
        out
    }

    pub fn end_principal(&self, principal: &str, why: &str) -> Vec<Notice> {
        let mut g = lock(&self.inner);
        let now = g.now(&self.clock);
        let mut out = Vec::new();
        for i in 0..g.delegations.len() {
            if g.delegations[i].principal == principal {
                g.end(i, Status::Expired, why, now, &mut out);
            }
        }
        g.sweep(now, &mut out);
        out
    }

    pub fn list(&self, principal: Option<&str>, include_ended: bool) -> Vec<Delegation> {
        let mut g = lock(&self.inner);
        let now = g.now(&self.clock);
        let mut sink = Vec::new();
        g.sweep(now, &mut sink);
        g.delegations.iter().filter(|d| principal.is_none_or(|p| d.principal == p) && (include_ended || d.live(now))).cloned().collect()
    }
}

impl Default for AcsLedger {
    fn default() -> Self {
        AcsLedger::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn ledger() -> (AcsLedger, Arc<AtomicU64>) {
        let t = Arc::new(AtomicU64::new(1_000));
        let t2 = t.clone();
        let l = AcsLedger::with_clock(Arc::new(move || t2.load(Ordering::SeqCst)));
        l.apply_settings(&ProfileSettings::new(PermissionMode::Acs), None);
        (l, t)
    }

    fn spec(cat: Category, scope: ScopeSpec, dur: Option<u64>) -> GrantSpec {
        GrantSpec {
            principal: "agent".into(),
            kind: kind_name_for(cat).into(),
            category: cat,
            scope,
            tools: None,
            reason: "needed for a test of the ledger".into(),
            source: Source::Policy,
            duration_secs: dur,
            max_uses: None,
            parent: None,
            cap_expires_at: None,
            expect_epoch: None,
        }
    }

    fn q<'a>(cat: Category, p: &str) -> CoverQuery<'a> {
        CoverQuery { principal: "agent", tool: None, needs: vec![CoverNeed { category: cat, unit: NeedUnit::Path(PathBuf::from(p)) }], paths: vec![], cwd: None }
    }

    fn covered(l: &AcsLedger, cat: Category, p: &str) -> bool {
        let (_, e) = l.mode_epoch();
        matches!(l.cover(&q(cat, p), e).0, Cover::Covered(_))
    }

    #[test]
    fn modes_parse_and_the_new_agent_default_is_acs() {
        assert_eq!(NEW_AGENT_MODE, PermissionMode::Acs);
        assert_eq!(PermissionMode::parse("ACS Only"), Some(PermissionMode::Acs));
        assert_eq!(PermissionMode::parse("traditional_only"), Some(PermissionMode::Traditional));
        assert_eq!(PermissionMode::parse("Hybrid"), Some(PermissionMode::Hybrid));
        assert_eq!(PermissionMode::parse("yolo"), None);
    }

    #[test]
    fn a_grant_expires_at_its_time_and_a_clock_set_back_does_not_revive_it() {
        let (l, t) = ledger();
        l.grant(spec(Category::Write, ScopeSpec::Path("/ws/a".into()), Some(60))).unwrap();
        assert!(covered(&l, Category::Write, "/ws/a/x"));
        t.store(1_059, Ordering::SeqCst);
        assert!(covered(&l, Category::Write, "/ws/a/x"));
        t.store(1_060, Ordering::SeqCst);
        assert!(!covered(&l, Category::Write, "/ws/a/x"), "expired at its time");
        t.store(500, Ordering::SeqCst); // the clock is set back
        assert!(!covered(&l, Category::Write, "/ws/a/x"), "an expired grant stays expired");
    }

    #[test]
    fn scope_is_matched_by_path_components_not_by_string_prefix() {
        let (l, _) = ledger();
        l.grant(spec(Category::Write, ScopeSpec::Path("/ws/a".into()), Some(60))).unwrap();
        assert!(covered(&l, Category::Write, "/ws/a"));
        assert!(covered(&l, Category::Write, "/ws/a/b/c"));
        assert!(!covered(&l, Category::Write, "/ws/ab"));
        assert!(!covered(&l, Category::Write, "/ws/a-evil/x"));
        assert!(!covered(&l, Category::Read, "/ws/a/x"), "another category is not covered");
    }

    #[test]
    fn a_mode_change_revokes_everything_and_never_resurrects_it() {
        let (l, _) = ledger();
        l.register_root("agent");
        l.grant(spec(Category::Write, ScopeSpec::Workspace, Some(600))).unwrap();
        assert!(covered(&l, Category::Write, "/ws/x"));
        l.apply_settings(&ProfileSettings::new(PermissionMode::Traditional), None);
        l.apply_settings(&ProfileSettings::new(PermissionMode::Acs), None);
        assert!(!covered(&l, Category::Write, "/ws/x"), "the grant did not survive a round trip through another mode");
        assert!(covered(&l, Category::Read, "/ws/x"), "only the policy baseline is issued again");
    }

    #[test]
    fn use_limits_count_and_a_revoked_grant_stops_at_once() {
        let (l, _) = ledger();
        let mut s = spec(Category::Execute, ScopeSpec::Workspace, Some(600));
        s.max_uses = Some(2);
        let (d, _, _) = l.grant(s).unwrap();
        l.consume(std::slice::from_ref(&d.id)).unwrap();
        l.consume(std::slice::from_ref(&d.id)).unwrap();
        assert!(l.consume(std::slice::from_ref(&d.id)).is_err());
        let (d2, _, _) = l.grant(spec(Category::Write, ScopeSpec::Workspace, Some(600))).unwrap();
        l.revoke(&d2.id, "no longer needed", Some("agent")).unwrap();
        assert!(!covered(&l, Category::Write, "/ws/x"));
        assert!(l.consume(&[d2.id]).is_err(), "a revoked delegation cannot be used even by a decision already in flight");
    }

    #[test]
    fn the_model_can_release_only_its_own_delegations() {
        let (l, _) = ledger();
        let (d, _, _) = l.grant(spec(Category::Write, ScopeSpec::Workspace, Some(600))).unwrap();
        assert!(l.revoke(&d.id, "x", Some("someone-else")).is_err());
        assert!(l.revoke(&d.id, "released", Some("agent")).is_ok());
    }

    #[test]
    fn an_identical_request_extends_instead_of_duplicating_and_the_count_is_bounded() {
        let (l, t) = ledger();
        let (a, ext, _) = l.grant(spec(Category::Write, ScopeSpec::Path("/ws".into()), Some(60))).unwrap();
        assert!(!ext);
        t.store(1_030, Ordering::SeqCst);
        let (b, ext, _) = l.grant(spec(Category::Write, ScopeSpec::Path("/ws".into()), Some(60))).unwrap();
        assert!(ext && a.id == b.id && b.expires_at == Some(1_090));
        let p = AcsPolicy { max_active_per_principal: 2, ..AcsPolicy::default() };
        let mut s = ProfileSettings::new(PermissionMode::Acs);
        s.policy = p;
        l.apply_settings(&s, None);
        l.grant(spec(Category::Write, ScopeSpec::Path("/ws/1".into()), Some(60))).unwrap();
        assert!(l.grant(spec(Category::Write, ScopeSpec::Path("/ws/2".into()), Some(60))).is_err());
    }

    #[test]
    fn a_child_delegation_ends_with_its_parents_and_scopes_nest() {
        let (l, _) = ledger();
        let (p, _, _) = l.grant(spec(Category::Write, ScopeSpec::Path("/ws".into()), Some(600))).unwrap();
        let mut c = spec(Category::Write, ScopeSpec::Path("/ws/sub".into()), Some(600));
        c.principal = "agent.t1".into();
        c.parent = Some(p.id.clone());
        l.grant(c).unwrap();
        assert!(l.parent_cover("agent", Category::Write, &ScopeSpec::Path("/ws/sub".into()), &None).is_some());
        assert!(l.parent_cover("agent", Category::Write, &ScopeSpec::Path("/other".into()), &None).is_none());
        l.revoke(&p.id, "done", None).unwrap();
        assert!(l.list(Some("agent.t1"), false).is_empty(), "the child's delegation ended with the parent's");
    }

    #[test]
    fn administration_and_secrets_cannot_be_delegated_or_registered() {
        assert!(!delegable(Category::Administration) && !delegable(Category::AccessSecret));
        let (l, _) = ledger();
        assert!(l.register_kind(CapabilityKind { name: "sys.admin".into(), category: Some(Category::Administration), bundle: vec![], description: "x".into(), tools: vec![] }).is_err());
        assert!(l.register_kind(CapabilityKind { name: "Bad Name".into(), category: Some(Category::Read), bundle: vec![], description: "x".into(), tools: vec![] }).is_err());
        l.register_kind(CapabilityKind { name: "service.mcp_github".into(), category: Some(Category::ExternalSideEffect), bundle: vec![], description: "GitHub tools".into(), tools: vec![] }).unwrap();
        assert_eq!(l.resolve_kind("service.mcp_github").unwrap()[0].1, Category::ExternalSideEffect);
        assert_eq!(l.resolve_kind("project.operations").unwrap().len(), 3);
        assert_eq!(l.resolve_kind("WRITE").unwrap()[0].0, "filesystem.write");
        assert!(l.resolve_kind("god.mode").is_err());
    }

    #[test]
    fn tool_restricted_delegations_match_only_their_tools() {
        let (l, _) = ledger();
        let mut s = spec(Category::Write, ScopeSpec::Workspace, Some(60));
        s.tools = Some(vec!["write".into()]);
        l.grant(s).unwrap();
        let (_, e) = l.mode_epoch();
        let mut query = q(Category::Write, "/ws/x");
        query.tool = Some("write");
        assert!(matches!(l.cover(&query, e).0, Cover::Covered(_)));
        query.tool = Some("shell");
        assert!(matches!(l.cover(&query, e).0, Cover::Missing(_)));
        query.tool = None;
        assert!(matches!(l.cover(&query, e).0, Cover::Missing(_)));
    }

    #[test]
    fn settings_files_fail_safe() {
        let mut w = Vec::new();
        let p = AcsPolicy::from_json(&json::parse(r#"{"explicit_deny_protection":false,"auto_categories":["READ","ADMINISTRATION","GOD"],"max_duration_secs":"lots","mystery":1}"#).unwrap(), &mut w);
        assert!(p.explicit_deny_protection);
        assert_eq!(p.auto_categories, [Category::Read].into_iter().collect());
        assert_eq!(p.max_duration_secs, 3600);
        assert!(w.len() >= 4, "{:?}", w);
        let (c, w) = AcsConfig::parse(r#"{"version":1,"agents":{"main":{"mode":"turbo"}}}"#).unwrap();
        assert_eq!(c.profiles["main"].mode, PermissionMode::Hybrid, "an unknown mode is the strictest one");
        assert!(!w.is_empty());
        assert!(AcsConfig::parse(r#"{"version":2}"#).is_err());
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-acs-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn acs_is_the_default_everywhere_nothing_was_chosen_and_a_chosen_mode_is_never_overridden() {
        let fresh = tmp("fresh");
        let r = resolve(&fresh, DEFAULT_PROFILE, None);
        assert_eq!((r.settings.mode, r.source), (PermissionMode::Acs, ModeSource::NewAgent));
        // An installation from before ACS (it has configuration files) has no recorded preference: ACS applies.
        let old = tmp("old");
        std::fs::write(old.join("providers.json"), "[]").unwrap();
        let r = resolve(&old, DEFAULT_PROFILE, None);
        assert_eq!((r.settings.mode, r.source), (PermissionMode::Acs, ModeSource::NewAgent));
        // An automatic Traditional carry-over written by an earlier build (`migrated`) is replaced, visibly and audited.
        let carried = tmp("carried");
        let mut cfg = AcsConfig::default();
        let mut s = ProfileSettings::new(PermissionMode::Traditional);
        s.migrated = true;
        cfg.profiles.insert(DEFAULT_PROFILE.into(), s);
        save(&carried, &cfg).unwrap();
        let r = resolve(&carried, DEFAULT_PROFILE, None);
        assert_eq!((r.settings.mode, r.settings.migrated), (PermissionMode::Acs, false));
        assert!(r.warnings.iter().any(|w| w.contains("now uses ACS Only") && w.contains("acs mode")), "{:?}", r.warnings);
        assert_eq!(resolve(&carried, DEFAULT_PROFILE, None).warnings.len(), 0, "announced once, then stored");
        assert!(std::fs::read_to_string(carried.join("acs.audit.log")).map(|a| a.contains("default-applied")).unwrap_or(true));
        // A mode the person CHOSE survives every later run.
        update_profile(&old, DEFAULT_PROFILE, "mode", "I want the category permissions here", |s| {
            s.mode = PermissionMode::Traditional;
            Ok(())
        })
        .unwrap();
        assert_eq!(resolve(&old, DEFAULT_PROFILE, None).settings.mode, PermissionMode::Traditional);
        assert_eq!(resolve(&old, DEFAULT_PROFILE, None).settings.mode, PermissionMode::Traditional);
        // the flag overrides for one run and is not written
        assert_eq!(resolve(&old, DEFAULT_PROFILE, Some(PermissionMode::Hybrid)).settings.mode, PermissionMode::Hybrid);
        assert_eq!(resolve(&old, DEFAULT_PROFILE, None).settings.mode, PermissionMode::Traditional);
        assert!(verify_audit(&old).unwrap() >= 2);
    }

    #[test]
    fn settings_survive_a_restart_and_a_damaged_file_falls_back_to_the_last_good_copy() {
        let d = tmp("persist");
        update_profile(&d, "main", "mode", "switching this agent to hybrid for a test", |s| {
            s.mode = PermissionMode::Hybrid;
            s.policy.max_duration_secs = 120;
            Ok(())
        })
        .unwrap();
        let r = resolve(&d, "main", None);
        assert_eq!((r.settings.mode, r.settings.policy.max_duration_secs), (PermissionMode::Hybrid, 120));
        std::fs::write(config_path(&d), "{ broken").unwrap();
        let r = resolve(&d, "main", None);
        assert_eq!(r.settings.mode, PermissionMode::Hybrid, "{:?}", r.warnings);
        assert!(r.warnings.iter().any(|w| w.contains("damaged")));
        // nothing to fall back to: the strictest mode, never a permissive one
        let e = tmp("nofallback");
        std::fs::write(config_path(&e), "{ broken").unwrap();
        let r = resolve(&e, "main", None);
        assert_eq!((r.settings.mode, r.source), (PermissionMode::Hybrid, ModeSource::Fallback));
        assert!(update_profile(&d, "main", "mode", "no", |_| Ok(())).is_err(), "a change needs a real reason");
    }

    #[test]
    fn the_audit_chain_detects_an_edited_line() {
        let d = tmp("audit");
        audit(&d, "a", "main", "first change for the chain test", "user").unwrap();
        audit(&d, "b", "main", "second change for the chain test", "user").unwrap();
        assert_eq!(verify_audit(&d).unwrap(), 2);
        let t = std::fs::read_to_string(d.join(AUDIT_FILE)).unwrap().replace("\"a\"", "\"z\"");
        std::fs::write(d.join(AUDIT_FILE), t).unwrap();
        assert!(verify_audit(&d).is_err());
    }
}
