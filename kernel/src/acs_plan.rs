//! ACS capability planning (specification 6.1): a PREDICTION of which capabilities a task will probably need, how risky
//! each is, and how the current policy would treat it, before any work starts.
//!
//! What this is and is not:
//! - It is deterministic keyword analysis of the task text plus the real policy and mode. It does not call a model and it
//!   cannot know what the agent will really do.
//! - It grants nothing. Delegations still happen only at the moment of use (just-in-time) through the one engine; the
//!   plan only tells the person, early, what to expect and which steps will ask them.
//! - It never widens anything: a category that can never be delegated is reported as such, and risk tiers follow the same
//!   category mapping the engine uses for a request it fully understands (the engine's own tier at use time still wins).

use crate::acs::{delegable, kind_name_for, AcsPolicy, PermissionMode};
use crate::json::Value;
use crate::permissions::{Category, Risk};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// Part of the baseline: available without any request.
    Baseline,
    /// ACS would grant it by itself, scoped and time-limited, when the task needs it.
    Automatic,
    /// The person will be asked.
    ApprovalRequired,
    /// Can never be delegated by ACS.
    NeverDelegable,
    /// Traditional mode is in force: categories, rules and approvals decide, not ACS.
    TraditionalRules,
}

impl Disposition {
    pub fn name(self) -> &'static str {
        match self {
            Disposition::Baseline => "baseline",
            Disposition::Automatic => "automatic",
            Disposition::ApprovalRequired => "approval_required",
            Disposition::NeverDelegable => "never_delegable",
            Disposition::TraditionalRules => "traditional_rules",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlanItem {
    pub capability: String,
    pub category: Category,
    pub operation: String,
    pub scope: String,
    pub risk: Risk,
    pub disposition: Disposition,
    pub why: String,
}

#[derive(Debug, Clone)]
pub struct CapabilityPlan {
    pub task: String,
    pub mode: PermissionMode,
    pub items: Vec<PlanItem>,
}

/// (category, human operation, stems that suggest it). A stem matches a word that starts with it.
const SIGNALS: &[(Category, &str, &[&str])] = &[
    (
        Category::Read,
        "read and analyse files",
        &["read", "analy", "explain", "review", "summar", "inspect", "find", "search", "list", "show", "understand", "check", "audit", "look", "اقرأ", "اشرح", "حلل", "راجع", "ابحث"],
    ),
    (
        Category::Write,
        "create or change files",
        &["write", "creat", "edit", "fix", "refactor", "implement", "add", "updat", "renam", "modify", "generat", "patch", "document", "translat", "اكتب", "أنشئ", "عدل", "أصلح", "أضف"],
    ),
    (Category::Execute, "run commands (tests, builds, scripts)", &["run", "test", "build", "compil", "execut", "lint", "format", "benchmark", "start", "launch", "شغل", "اختبر", "ابن"]),
    (Category::Delete, "delete files", &["delet", "remov", "clean", "purg", "wipe", "drop", "erase", "احذف", "امسح", "أزل"]),
    (Category::Install, "install packages or programs", &["install", "upgrad", "downgrad", "pip", "npm", "apt", "cargo", "pkg", "dependenc", "ثبت"]),
    (Category::Network, "reach the network or a service", &["fetch", "download", "http", "url", "api", "web", "online", "request", "curl", "browse", "نزل", "حمّل", "انترنت"]),
    (Category::ExternalSideEffect, "affect other systems or processes", &["deploy", "publish", "push", "send", "email", "post", "kill", "restart", "schedule", "release", "upload", "انشر", "أرسل"]),
    (Category::AccessSecret, "use secrets or credentials", &["password", "secret", "credential", "token", "apikey", "private", "كلمة", "سر"]),
    (Category::Administration, "change permissions or system settings", &["sudo", "chmod", "chown", "permission", "administ", "firewall", "root", "صلاحي"]),
];

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(|w| w.to_string()).collect()
}

/// The risk tier this category carries when the engine understands the request (same mapping as `permissions.rs`).
pub fn category_risk(c: Category) -> Risk {
    match c {
        Category::Read => Risk::Green,
        Category::Write | Category::Execute => Risk::Yellow,
        Category::Delete | Category::Install | Category::Network | Category::ExternalSideEffect => Risk::Red,
        Category::AccessSecret | Category::Administration => Risk::Critical,
    }
}

/// Path-like words in the task (they contain `/` or a dotted extension) become the scope hint, at most three.
fn scope_hints(task: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in task.split_whitespace() {
        let w = w.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ':' | '(' | ')' | '`' | '?' | '!'));
        let ext = w.rsplit_once('.').map(|(a, b)| !a.is_empty() && !b.is_empty() && b.len() <= 5 && b.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or(false);
        if (w.contains('/') || ext) && !w.starts_with("http") && !out.iter().any(|x| x == w) && w.len() <= 120 {
            out.push(w.to_string());
        }
        if out.len() == 3 {
            break;
        }
    }
    out
}

pub fn plan(task: &str, policy: &AcsPolicy, mode: PermissionMode) -> CapabilityPlan {
    let ws = words(task);
    let hints = scope_hints(task);
    let scope_text = if hints.is_empty() { "the project folder".to_string() } else { hints.join(", ") };
    let mut cats: Vec<(Category, &str, String)> = Vec::new();
    for (cat, op, stems) in SIGNALS {
        if let Some(hit) = ws.iter().find(|w| stems.iter().any(|s| w.starts_with(s))) {
            cats.push((*cat, op, hit.clone()));
        }
    }
    // Any work on files starts with reading them.
    if !cats.iter().any(|(c, _, _)| *c == Category::Read) {
        cats.insert(0, (Category::Read, "read and analyse files", "(needed first for any task)".to_string()));
    }
    let items = cats
        .into_iter()
        .map(|(category, op, hit)| {
            let risk = category_risk(category);
            let disposition = if mode == PermissionMode::Traditional {
                Disposition::TraditionalRules
            } else if !delegable(category) {
                Disposition::NeverDelegable
            } else if policy.baseline.contains(&category) {
                Disposition::Baseline
            } else if policy.temporary_capabilities && policy.auto_grants(category) {
                Disposition::Automatic
            } else {
                Disposition::ApprovalRequired
            };
            let why = match disposition {
                Disposition::Baseline => "in the baseline: available without asking".to_string(),
                Disposition::Automatic => format!("policy lets ACS grant {} by itself, scoped and for at most {} s", category.name(), policy.default_duration_secs),
                Disposition::ApprovalRequired if !policy.auto_delegation || !policy.temporary_capabilities => "automatic delegation is off, so every request goes to you".to_string(),
                Disposition::ApprovalRequired if risk > policy.auto_max_risk && policy.auto_categories.contains(&category) => {
                    format!("{} risk is above the automatic limit ({}): you will be asked", risk.name(), policy.auto_max_risk.name())
                }
                Disposition::ApprovalRequired if risk > Risk::Yellow => format!("{} risk: not granted automatically, you will be asked", risk.name()),
                Disposition::ApprovalRequired => format!("{} is not in the automatic categories, you will be asked", category.name()),
                Disposition::NeverDelegable => "ACS can never delegate this; it is refused, not asked".to_string(),
                Disposition::TraditionalRules => "traditional mode: categories, rules and approvals decide".to_string(),
            };
            PlanItem { capability: kind_name_for(category).to_string(), category, operation: format!("{} (matched \"{}\")", op, hit), scope: scope_text.clone(), risk, disposition, why }
        })
        .collect();
    CapabilityPlan { task: task.chars().take(300).collect(), mode, items }
}

impl CapabilityPlan {
    pub fn to_json(&self) -> Value {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|i| {
                Value::obj()
                    .with("capability", Value::str(&i.capability))
                    .with("category", Value::str(i.category.name()))
                    .with("operation", Value::str(&i.operation))
                    .with("scope", Value::str(&i.scope))
                    .with("risk", Value::str(i.risk.name()))
                    .with("disposition", Value::str(i.disposition.name()))
                    .with("why", Value::str(&i.why))
            })
            .collect();
        let count = |d: Disposition| Value::Num(self.items.iter().filter(|i| i.disposition == d).count() as f64);
        Value::obj()
            .with("type", Value::str("acs_plan"))
            .with("task", Value::str(&self.task))
            .with("mode", Value::str(self.mode.name()))
            .with("items", Value::Arr(items))
            .with("automatic", count(Disposition::Automatic))
            .with("approval_required", count(Disposition::ApprovalRequired))
            .with("never_delegable", count(Disposition::NeverDelegable))
            .with("granted", Value::Bool(false))
            .with("note", Value::str("A prediction from the task text and the current policy. Nothing is granted by it: capabilities are granted only when the work needs them, and the plan is re-made if the task changes."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(task: &str) -> CapabilityPlan {
        plan(task, &AcsPolicy::default(), PermissionMode::Acs)
    }
    fn item(p: &CapabilityPlan, c: Category) -> Option<&PlanItem> {
        p.items.iter().find(|i| i.category == c)
    }

    #[test]
    fn read_only_task_needs_only_the_baseline() {
        let p = d("explain how src/main.rs works");
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].disposition, Disposition::Baseline);
        assert_eq!(p.items[0].risk, Risk::Green);
        assert_eq!(p.items[0].scope, "src/main.rs");
    }
    #[test]
    fn edit_and_test_are_automatic_yellow() {
        let p = d("fix the bug in lib/parser.py and run the tests");
        assert_eq!(item(&p, Category::Write).unwrap().disposition, Disposition::Automatic);
        assert_eq!(item(&p, Category::Execute).unwrap().disposition, Disposition::Automatic);
        assert_eq!(item(&p, Category::Write).unwrap().risk, Risk::Yellow);
        assert!(item(&p, Category::Read).is_some(), "reading is always planned first");
    }
    #[test]
    fn delete_install_network_need_approval_and_are_red() {
        let p = d("delete old logs, install the dependencies and download the dataset");
        for c in [Category::Delete, Category::Install, Category::Network] {
            let i = item(&p, c).unwrap();
            assert_eq!(i.disposition, Disposition::ApprovalRequired, "{:?}", c);
            assert_eq!(i.risk, Risk::Red);
        }
        assert_eq!(p.to_json().get("approval_required").and_then(|v| v.as_i64()), Some(3));
    }
    #[test]
    fn secrets_and_administration_are_never_delegable() {
        let p = d("print the password and chmod the folder");
        assert_eq!(item(&p, Category::AccessSecret).unwrap().disposition, Disposition::NeverDelegable);
        assert_eq!(item(&p, Category::Administration).unwrap().disposition, Disposition::NeverDelegable);
        assert_eq!(item(&p, Category::AccessSecret).unwrap().risk, Risk::Critical);
    }
    #[test]
    fn automatic_delegation_off_sends_everything_to_the_person() {
        let pol = AcsPolicy { auto_delegation: false, ..AcsPolicy::default() };
        let p = plan("edit config.toml", &pol, PermissionMode::Acs);
        assert_eq!(item(&p, Category::Write).unwrap().disposition, Disposition::ApprovalRequired);
        assert!(item(&p, Category::Write).unwrap().why.contains("automatic delegation is off"));
    }
    #[test]
    fn traditional_mode_is_reported_as_such_and_acs_makes_no_promise() {
        let p = plan("fix a bug", &AcsPolicy::default(), PermissionMode::Traditional);
        assert!(p.items.iter().all(|i| i.disposition == Disposition::TraditionalRules));
    }
    #[test]
    fn a_plan_never_grants_and_says_so() {
        let j = d("run the build").to_json();
        assert_eq!(j.get("granted").and_then(|v| v.as_bool()), Some(false));
        assert!(j.get("note").and_then(|v| v.as_str()).unwrap().contains("Nothing is granted"));
    }
    #[test]
    fn arabic_task_is_understood() {
        let p = d("اكتب ملف الاختبار ثم شغل الاختبارات");
        assert!(item(&p, Category::Write).is_some() && item(&p, Category::Execute).is_some());
    }
}
