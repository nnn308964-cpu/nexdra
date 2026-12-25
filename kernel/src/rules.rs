//! Policy rules: the user-editable layer of the permission engine.
//!
//! A rule is two things that cannot be separated: the rule itself (action, category, pattern, priority) and the
//! reason it exists. A rule without a real reason is rejected when it is loaded, added or edited, because a rule
//! nobody can explain cannot be reviewed, trusted or safely removed later.
//!
//! Rules never replace the engine's own checks. They can tighten any decision (DENY, PROMPT) and can relax only
//! the approvals the engine marks as relaxable (see `permissions::is_relaxable`). Invariants (protected storage,
//! paths outside the roots, sensitive files, commands that cannot be analyzed, ADMINISTRATION, ACCESS_SECRET,
//! categories the principal does not hold and cannot request) are decided before any rule is consulted.
//!
//! Precedence when several rules match one command segment or path:
//!   1. any matching DENY rule wins (highest priority, then most specific, among the DENY rules);
//!   2. otherwise the highest priority wins;
//!   3. on equal priority the more specific pattern (more literal characters) wins;
//!   4. on a full tie the more restrictive action wins (PROMPT before ALLOW).

use crate::json::{self, Value};
use crate::permissions::Category;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub const RULES_FILE: &str = "rules.json";
pub const LAST_GOOD_FILE: &str = "rules.lastgood.json";
pub const AUDIT_FILE: &str = "rules.audit.jsonl";
pub const SCHEMA_VERSION: i64 = 1;

pub const MIN_REASON_CHARS: usize = 15;
pub const MIN_REASON_WORDS: usize = 3;
pub const MAX_REASON_CHARS: usize = 500;
pub const MAX_PATTERN_CHARS: usize = 256;
pub const MAX_RULES: usize = 500;
const MAX_FILE_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Allow,
    Prompt,
    Deny,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Action::Allow => "ALLOW",
            Action::Prompt => "PROMPT",
            Action::Deny => "DENY",
        }
    }
    pub fn parse(s: &str) -> Option<Action> {
        match s.to_ascii_uppercase().as_str() {
            "ALLOW" => Some(Action::Allow),
            "PROMPT" => Some(Action::Prompt),
            "DENY" => Some(Action::Deny),
            _ => None,
        }
    }
    fn restrictiveness(self) -> u8 {
        match self {
            Action::Allow => 0,
            Action::Prompt => 1,
            Action::Deny => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Default,
    User,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Default => "default",
            Source::User => "user",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub id: String,
    pub action: Action,
    pub category: Category,
    /// `*` matches any run of characters, `?` one character. Matched against one normalized command segment
    /// (whitespace collapsed) or against a resolved absolute path.
    pub pattern: String,
    pub priority: i64,
    pub enabled: bool,
    /// Why the rule exists. Mandatory, shown to the person whenever the rule decides something.
    pub reason: String,
    pub source: Source,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A reason must explain, not just exist: long enough and made of several words.
pub fn check_reason(reason: &str) -> Result<(), String> {
    let r = reason.trim();
    if r.chars().count() < MIN_REASON_CHARS || r.split_whitespace().count() < MIN_REASON_WORDS {
        return Err(format!("a rule needs a real reason (at least {} characters and {} words) saying why it exists", MIN_REASON_CHARS, MIN_REASON_WORDS));
    }
    if r.chars().count() > MAX_REASON_CHARS {
        return Err(format!("the reason is longer than {} characters", MAX_REASON_CHARS));
    }
    if r.chars().any(|c| c.is_control()) {
        return Err("the reason contains control characters".into());
    }
    Ok(())
}

impl Rule {
    pub fn validate(&self) -> Result<(), String> {
        if !valid_id(&self.id) {
            return Err(format!("invalid rule id '{}' (lowercase letters, digits, '-' and '_', at most 64)", self.id));
        }
        if matches!(self.category, Category::Administration | Category::AccessSecret) {
            return Err(format!("{} is denied by an invariant of the engine; a rule cannot change that", self.category.name()));
        }
        if self.pattern.trim().is_empty() || self.pattern.chars().count() > MAX_PATTERN_CHARS || self.pattern.chars().any(|c| c.is_control()) {
            return Err(format!("rule '{}': the pattern must be 1-{} printable characters", self.id, MAX_PATTERN_CHARS));
        }
        if !(-1000..=1000).contains(&self.priority) {
            return Err(format!("rule '{}': priority must be between -1000 and 1000", self.id));
        }
        check_reason(&self.reason).map_err(|e| format!("rule '{}': {}", self.id, e))
    }

    fn matches(&self, category: Category, text: &str) -> bool {
        self.enabled && self.category == category && glob_match(&self.pattern, text)
    }

    fn specificity(&self) -> usize {
        self.pattern.chars().filter(|c| *c != '*' && *c != '?').count()
    }

    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("action", Value::str(self.action.name()))
            .with("category", Value::str(self.category.name()))
            .with("pattern", Value::str(&self.pattern))
            .with("priority", Value::Num(self.priority as f64))
            .with("enabled", Value::Bool(self.enabled))
            .with("reason", Value::str(&self.reason))
            .with("source", Value::str(self.source.name()))
    }

    fn from_json(v: &Value) -> Result<Rule, String> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).ok_or_else(|| format!("missing or non-text field '{}'", k));
        let id = s("id")?.to_string();
        let action = Action::parse(s("action")?).ok_or_else(|| format!("rule '{}': action must be ALLOW, PROMPT or DENY", id))?;
        let category = Category::parse(&s("category")?.to_ascii_uppercase()).ok_or_else(|| format!("rule '{}': unknown category", id))?;
        let reason = v.get("reason").and_then(|x| x.as_str()).ok_or_else(|| format!("rule '{}': missing 'reason' (every rule must say why it exists)", id))?.to_string();
        let source = match v.get("source").and_then(|x| x.as_str()) {
            Some("default") => Source::Default,
            _ => Source::User,
        };
        let rule = Rule {
            id,
            action,
            category,
            pattern: s("pattern")?.to_string(),
            priority: v.get("priority").and_then(|x| x.as_i64()).unwrap_or(0),
            enabled: v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true),
            reason,
            source,
        };
        rule.validate()?;
        Ok(rule)
    }
}

/// `*` and `?` wildcards, everything else literal, whole-string match.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) && p[pi] != '*' {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// A narrower hole in one restriction: its DENY and PROMPT rules on files do not apply under `under`, to everyone or to one
/// agent. It grants nothing: every other rule and the engine's own decision still apply.
#[derive(Debug, Clone, PartialEq)]
pub struct Exception {
    pub id: String,
    /// The group of rules it narrows: the rules whose ids start with this and a `-`.
    pub restriction: String,
    /// The agent card id it is for; `None` is everyone.
    pub agent: Option<String>,
    /// An absolute folder or file.
    pub under: String,
    pub reason: String,
}

impl Exception {
    fn covers(&self, rule: &Rule, text: &str, agent: Option<&str>) -> bool {
        rule.action != Action::Allow
            && matches!(rule.category, Category::Write | Category::Delete)
            && rule.id.strip_prefix(&self.restriction).is_some_and(|rest| rest.starts_with('-'))
            && self.agent.as_deref().is_none_or(|a| Some(a) == agent)
            && std::path::Path::new(text).starts_with(&self.under)
    }

    pub fn to_json(&self) -> Value {
        let v = Value::obj().with("id", Value::str(&self.id)).with("restriction", Value::str(&self.restriction)).with("under", Value::str(&self.under)).with("reason", Value::str(&self.reason));
        match &self.agent {
            Some(a) => v.with("agent", Value::str(a)),
            None => v,
        }
    }

    fn from_json(v: &Value) -> Result<Exception, String> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(String::from).ok_or_else(|| format!("exception: missing '{}'", k));
        let e = Exception { id: s("id")?, restriction: s("restriction")?, agent: v.get("agent").and_then(|x| x.as_str()).map(String::from), under: s("under")?, reason: s("reason")? };
        if !std::path::Path::new(&e.under).is_absolute() {
            return Err(format!("exception '{}': the path must be absolute", e.id));
        }
        check_reason(&e.reason)?;
        Ok(e)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuleSet {
    pub rules: Vec<Rule>,
    pub exceptions: Vec<Exception>,
}

impl RuleSet {
    /// The rules that ship with Nexdra. They reproduce Dynamic Mode (inside the workspace, edits and ordinary
    /// commands are approved and logged) and add a few guard rails; each carries its reason.
    pub fn defaults() -> RuleSet {
        let d = |id: &str, action, category, pattern: &str, priority, reason: &str| Rule {
            id: id.into(),
            action,
            category,
            pattern: pattern.into(),
            priority,
            enabled: true,
            reason: reason.into(),
            source: Source::Default,
        };
        RuleSet {
            exceptions: vec![],
            rules: vec![
                d(
                    "default-write-workspace",
                    Action::Allow,
                    Category::Write,
                    "*",
                    0,
                    "Editing files is the normal work of a coding task, and the engine has already confined the path to the workspace and denied protected storage.",
                ),
                d(
                    "default-execute-workspace",
                    Action::Allow,
                    Category::Execute,
                    "*",
                    0,
                    "Build, test and ordinary commands are needed to finish a coding task; the engine has already shown they have no hidden constructs and touch only the workspace.",
                ),
                d(
                    "default-protect-git-internals",
                    Action::Deny,
                    Category::Write,
                    "*/.git/*",
                    900,
                    "Hand-editing repository internals can corrupt history in ways that are hard to repair; use git commands instead.",
                ),
                d(
                    "default-confirm-cargo-publish",
                    Action::Prompt,
                    Category::Execute,
                    "cargo publish*",
                    800,
                    "Publishing a crate is public and cannot be undone, so a person must confirm it each time.",
                ),
                d(
                    "default-confirm-cargo-install",
                    Action::Prompt,
                    Category::Install,
                    "cargo install*",
                    800,
                    "Installing a program changes the machine outside the workspace, so a person must confirm it.",
                ),
                d("default-confirm-npm-publish", Action::Prompt, Category::Install, "npm publish*", 800, "Publishing a package is public and cannot be undone, so a person must confirm it each time."),
            ],
        }
    }

    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();
        let mut seen = BTreeSet::new();
        if self.rules.len() > MAX_RULES {
            errs.push(format!("more than {} rules", MAX_RULES));
        }
        for r in &self.rules {
            if let Err(e) = r.validate() {
                errs.push(e);
            }
            if !seen.insert(r.id.clone()) {
                errs.push(format!("duplicate rule id '{}'", r.id));
            }
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }

    pub fn parse(text: &str) -> Result<RuleSet, Vec<String>> {
        if text.len() > MAX_FILE_BYTES {
            return Err(vec!["rules file is too large".into()]);
        }
        let v = json::parse(text).map_err(|e| vec![e.to_string()])?;
        if v.get("version").and_then(|x| x.as_i64()) != Some(SCHEMA_VERSION) {
            return Err(vec![format!("unsupported or missing 'version' (expected {})", SCHEMA_VERSION)]);
        }
        let arr = v.get("rules").and_then(|r| r.as_array()).ok_or_else(|| vec!["missing 'rules' array".to_string()])?;
        let mut set = RuleSet::default();
        let mut errs = Vec::new();
        for (i, item) in arr.iter().enumerate() {
            match Rule::from_json(item) {
                Ok(r) => set.rules.push(r),
                Err(e) => errs.push(format!("rule #{}: {}", i + 1, e)),
            }
        }
        if !errs.is_empty() {
            return Err(errs);
        }
        if let Some(list) = v.get("exceptions") {
            for item in list.as_array().ok_or_else(|| vec!["'exceptions' must be an array".to_string()])? {
                set.exceptions.push(Exception::from_json(item).map_err(|e| vec![e])?);
            }
        }
        set.validate()?;
        Ok(set)
    }

    pub fn to_json(&self) -> Value {
        let v = Value::obj().with("version", Value::Num(SCHEMA_VERSION as f64)).with("rules", Value::Arr(self.rules.iter().map(|r| r.to_json()).collect()));
        if self.exceptions.is_empty() {
            v
        } else {
            v.with("exceptions", Value::Arr(self.exceptions.iter().map(|e| e.to_json()).collect()))
        }
    }

    pub fn get(&self, id: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.id == id)
    }

    pub fn add(&mut self, rule: Rule) -> Result<(), String> {
        rule.validate()?;
        if self.get(&rule.id).is_some() {
            return Err(format!("a rule with id '{}' already exists", rule.id));
        }
        if self.rules.len() >= MAX_RULES {
            return Err(format!("at most {} rules", MAX_RULES));
        }
        self.rules.push(rule);
        Ok(())
    }

    /// Replaces a rule; the new version must be valid on its own (including its reason).
    pub fn replace(&mut self, rule: Rule) -> Result<(), String> {
        rule.validate()?;
        let slot = self.rules.iter_mut().find(|r| r.id == rule.id).ok_or_else(|| format!("no rule with id '{}'", rule.id))?;
        *slot = rule;
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<Rule, String> {
        let i = self.rules.iter().position(|r| r.id == id).ok_or_else(|| format!("no rule with id '{}'", id))?;
        Ok(self.rules.remove(i))
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        let r = self.rules.iter_mut().find(|r| r.id == id).ok_or_else(|| format!("no rule with id '{}'", id))?;
        r.enabled = enabled;
        Ok(())
    }

    /// The winning rule for one segment or path, by the precedence in the module documentation.
    pub fn best_match(&self, category: Category, text: &str) -> Option<&Rule> {
        self.best_match_any(&[category], text)
    }

    /// Same precedence over the rules of several categories. A command segment such as `cargo install x` is both an
    /// EXECUTE and an INSTALL; a restriction written for either must see it.
    pub fn best_match_any(&self, categories: &[Category], text: &str) -> Option<&Rule> {
        self.best_match_for(categories, text, None)
    }

    /// [`Self::best_match_any`] for a named agent, which may have an exception of its own.
    pub fn best_match_for(&self, categories: &[Category], text: &str, agent: Option<&str>) -> Option<&Rule> {
        let excepted = |r: &Rule| self.exceptions.iter().any(|e| e.covers(r, text, agent));
        let hits: Vec<&Rule> = self.rules.iter().filter(|r| categories.iter().any(|c| r.matches(*c, text)) && !excepted(r)).collect();
        let key = |r: &&&Rule| (r.priority, r.specificity(), r.action.restrictiveness());
        if let Some(d) = hits.iter().filter(|r| r.action == Action::Deny).max_by_key(key) {
            return Some(*d);
        }
        hits.iter().max_by_key(key).copied()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadedFrom {
    Defaults,
    File,
    LastGood,
}

pub struct Loaded {
    pub set: RuleSet,
    pub from: LoadedFrom,
    /// Why the primary file was not used, if it was not. Never silent.
    pub warnings: Vec<String>,
}

pub fn rules_path(dir: &Path) -> PathBuf {
    dir.join(RULES_FILE)
}

/// Loads `rules.json`. A missing file means the built-in defaults. A file that fails validation never replaces a
/// working configuration: the last valid copy is used instead (and the problem is returned as a warning), and if
/// there is none the built-in defaults apply. Falling back to defaults can only ever be stricter than a broken file
/// that might have contained half-applied ALLOW rules.
pub fn load(dir: &Path) -> Loaded {
    let path = rules_path(dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Loaded { set: RuleSet::defaults(), from: LoadedFrom::Defaults, warnings: vec![] },
        Err(e) => return fallback(dir, vec![format!("cannot read {}: {}", path.display(), e)]),
    };
    match RuleSet::parse(&text) {
        Ok(set) => Loaded { set, from: LoadedFrom::File, warnings: vec![] },
        Err(errs) => fallback(dir, errs.into_iter().map(|e| format!("{}: {}", RULES_FILE, e)).collect()),
    }
}

fn fallback(dir: &Path, mut warnings: Vec<String>) -> Loaded {
    if let Ok(t) = std::fs::read_to_string(dir.join(LAST_GOOD_FILE)) {
        if let Ok(set) = RuleSet::parse(&t) {
            warnings.push("using the last valid rules".into());
            return Loaded { set, from: LoadedFrom::LastGood, warnings };
        }
    }
    warnings.push("using the built-in default rules".into());
    Loaded { set: RuleSet::defaults(), from: LoadedFrom::Defaults, warnings }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("write {}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename to {}: {}", path.display(), e)
    })
}

/// Validates, then writes `rules.json` atomically and refreshes the last-valid copy. An invalid set is refused
/// before anything on disk changes.
pub fn save(dir: &Path, set: &RuleSet) -> Result<(), String> {
    set.validate().map_err(|e| e.join("; "))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {}", dir.display(), e))?;
    let text = json::to_string(&set.to_json());
    write_atomic(&rules_path(dir), &text)?;
    write_atomic(&dir.join(LAST_GOOD_FILE), &text)
}

/// Appends one audit line (who changed which rule, and the reason it carries). Content of commands never appears.
/// Each line carries `prev` (the hash of the line before it) and its own `hash`, so removing, reordering or editing
/// a line breaks the chain and `verify_audit` reports it. This detects accidental or casual tampering; someone who
/// rewrites the whole file consistently (or deletes it) is not detected, because there is no external anchor.
pub fn audit(dir: &Path, action: &str, rule_id: &str, reason: &str) -> Result<(), String> {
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
        .with("rule_id", Value::str(rule_id))
        .with("reason", Value::str(reason))
        .with("actor", Value::str("user"))
        .with("prev", Value::str(&prev));
    let hash = crate::checksum::sha256_hex(json::to_string(&body).as_bytes());
    let line = json::to_string(&body.with("hash", Value::str(&hash)));
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| e.to_string())?;
    writeln!(f, "{}", line).map_err(|e| e.to_string())
}

/// Checks the hash chain of the audit log. `Ok(n)` is the number of intact lines; `Err` names the first bad line.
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
        for key in ["ts", "action", "rule_id", "reason", "actor", "prev"] {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str, action: Action, cat: Category, pat: &str, prio: i64) -> Rule {
        Rule { id: id.into(), action, category: cat, pattern: pat.into(), priority: prio, enabled: true, reason: "This rule exists for a test of precedence.".into(), source: Source::User }
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-rules-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn glob_basics() {
        assert!(glob_match("*", ""));
        assert!(glob_match("cargo *", "cargo build"));
        assert!(!glob_match("cargo *", "cargo"));
        assert!(glob_match("*/.git/*", "/w/.git/config"));
        assert!(glob_match("a?c", "abc") && !glob_match("a?c", "ac"));
        assert!(glob_match("*a*b*", "xxaYYbzz") && !glob_match("*a*b*", "xxbYYazz"));
        assert!(!glob_match("abc", "abcd"));
    }

    #[test]
    fn a_rule_without_a_real_reason_is_rejected_everywhere() {
        for bad in ["", "   ", "ok", "because", "just because", "x y z"] {
            let mut r = rule("r1", Action::Allow, Category::Write, "*", 0);
            r.reason = bad.into();
            assert!(r.validate().is_err(), "reason {:?} must be rejected", bad);
            let mut set = RuleSet::default();
            assert!(set.add(r.clone()).is_err());
            set.add(rule("r1", Action::Allow, Category::Write, "*", 0)).unwrap();
            assert!(set.replace(r).is_err(), "editing a rule into one without a reason must fail");
        }
        let v = json::parse(r#"{"version":1,"rules":[{"id":"r1","action":"ALLOW","category":"WRITE","pattern":"*"}]}"#).unwrap();
        assert!(Rule::from_json(&v.get("rules").unwrap().as_array().unwrap()[0]).unwrap_err().contains("reason"));
        assert!(RuleSet::parse(r#"{"version":1,"rules":[{"id":"r1","action":"ALLOW","category":"WRITE","pattern":"*"}]}"#).is_err());
    }

    #[test]
    fn every_default_rule_is_valid_and_has_a_reason() {
        let d = RuleSet::defaults();
        d.validate().unwrap();
        assert!(d.rules.iter().all(|r| r.reason.split_whitespace().count() >= MIN_REASON_WORDS && r.source == Source::Default));
    }

    #[test]
    fn rules_cannot_target_administration_or_secrets() {
        assert!(rule("r1", Action::Allow, Category::Administration, "*", 0).validate().is_err());
        assert!(rule("r2", Action::Allow, Category::AccessSecret, "*", 0).validate().is_err());
    }

    #[test]
    fn precedence_deny_then_priority_then_specificity_then_restrictive() {
        let mut s = RuleSet::default();
        s.add(rule("allow-hi", Action::Allow, Category::Execute, "*", 500)).unwrap();
        s.add(rule("deny-lo", Action::Deny, Category::Execute, "git push*", -5)).unwrap();
        // an explicit DENY wins over a higher-priority ALLOW
        assert_eq!(s.best_match(Category::Execute, "git push origin").unwrap().id, "deny-lo");
        // without the deny, the highest priority wins
        s.set_enabled("deny-lo", false).unwrap();
        s.add(rule("prompt-lo", Action::Prompt, Category::Execute, "git push*", 10)).unwrap();
        assert_eq!(s.best_match(Category::Execute, "git push origin").unwrap().id, "allow-hi");
        // equal priority: more specific pattern
        let mut s = RuleSet::default();
        s.add(rule("broad", Action::Allow, Category::Execute, "*", 5)).unwrap();
        s.add(rule("narrow", Action::Prompt, Category::Execute, "cargo publish*", 5)).unwrap();
        assert_eq!(s.best_match(Category::Execute, "cargo publish --dry-run").unwrap().id, "narrow");
        // full tie: restrictive wins
        let mut s = RuleSet::default();
        s.add(rule("a", Action::Allow, Category::Execute, "ls*", 5)).unwrap();
        s.add(rule("p", Action::Prompt, Category::Execute, "ls*", 5)).unwrap();
        assert_eq!(s.best_match(Category::Execute, "ls -l").unwrap().id, "p");
        // disabled and other-category rules never match
        s.set_enabled("p", false).unwrap();
        assert_eq!(s.best_match(Category::Execute, "ls").unwrap().id, "a");
        assert!(s.best_match(Category::Write, "ls").is_none());
    }

    #[test]
    fn duplicate_ids_and_bad_priorities_are_refused() {
        let mut s = RuleSet::default();
        s.add(rule("a", Action::Allow, Category::Write, "*", 0)).unwrap();
        assert!(s.add(rule("a", Action::Deny, Category::Write, "*", 0)).is_err());
        assert!(rule("b", Action::Allow, Category::Write, "*", 5000).validate().is_err());
        assert!(rule("B!", Action::Allow, Category::Write, "*", 0).validate().is_err());
    }

    #[test]
    fn save_and_load_round_trip_and_a_broken_file_falls_back_to_the_last_valid_rules() {
        let d = tmpdir("persist");
        assert_eq!(load(&d).from, LoadedFrom::Defaults);
        let mut s = RuleSet::defaults();
        s.add(rule("mine", Action::Deny, Category::Write, "*/notes/*", 50)).unwrap();
        save(&d, &s).unwrap();
        let l = load(&d);
        assert_eq!(l.from, LoadedFrom::File);
        assert_eq!(l.set, s);
        // corrupt the live file: the last valid copy is used and the problem is reported
        std::fs::write(rules_path(&d), "{ not json").unwrap();
        let l = load(&d);
        assert_eq!(l.from, LoadedFrom::LastGood);
        assert_eq!(l.set, s);
        assert!(l.warnings.iter().any(|w| w.contains("last valid")));
        // a file with an unexplained rule is just as invalid
        std::fs::write(rules_path(&d), r#"{"version":1,"rules":[{"id":"x","action":"ALLOW","category":"EXECUTE","pattern":"*","reason":"x"}]}"#).unwrap();
        assert_eq!(load(&d).from, LoadedFrom::LastGood);
        // no last-good copy: built-in defaults
        std::fs::remove_file(d.join(LAST_GOOD_FILE)).unwrap();
        let l = load(&d);
        assert_eq!(l.from, LoadedFrom::Defaults);
        assert_eq!(l.set, RuleSet::defaults());
    }

    #[test]
    fn saving_an_invalid_set_changes_nothing_on_disk() {
        let d = tmpdir("invalid-save");
        let mut s = RuleSet::defaults();
        save(&d, &s).unwrap();
        let before = std::fs::read_to_string(rules_path(&d)).unwrap();
        s.rules[0].reason = "no".into();
        assert!(save(&d, &s).is_err());
        assert_eq!(std::fs::read_to_string(rules_path(&d)).unwrap(), before);
    }

    #[test]
    fn audit_lines_are_appended_with_the_reason() {
        let d = tmpdir("audit");
        audit(&d, "add", "r1", "Because the build must run.").unwrap();
        audit(&d, "delete", "r1", "Because the build must run.").unwrap();
        let t = std::fs::read_to_string(d.join(AUDIT_FILE)).unwrap();
        assert_eq!(t.lines().count(), 2);
        assert!(t.contains("\"rule_id\":\"r1\"") && t.contains("\"action\":\"delete\""));
        assert_eq!(verify_audit(&d), Ok(2));
    }

    #[test]
    fn editing_removing_or_reordering_audit_lines_is_detected() {
        let d = tmpdir("audit-chain");
        for (a, id) in [("add", "r1"), ("edit", "r1"), ("delete", "r1")] {
            audit(&d, a, id, "Because the build must run.").unwrap();
        }
        let path = d.join(AUDIT_FILE);
        let good = std::fs::read_to_string(&path).unwrap();
        assert_eq!(verify_audit(&d), Ok(3));
        std::fs::write(&path, good.replace("\"edit\"", "\"add\"")).unwrap();
        assert!(verify_audit(&d).unwrap_err().contains("edited"));
        let lines: Vec<&str> = good.lines().collect();
        std::fs::write(&path, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
        assert!(verify_audit(&d).unwrap_err().contains("chain"));
        std::fs::write(&path, format!("{}\n{}\n{}\n", lines[1], lines[0], lines[2])).unwrap();
        assert!(verify_audit(&d).is_err());
        assert_eq!(verify_audit(&tmpdir("audit-none")), Ok(0));
    }
}
