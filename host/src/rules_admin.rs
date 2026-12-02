//! `nexdra-host rules ...`: reading and changing the policy rules (rules.json in the config directory).
//!
//! Every change is validated as a whole before anything is written, written atomically, and recorded in the audit
//! log with the reason the rule carries (or, for removals and disabling, the reason given for the removal). Rules
//! are read when a request starts; a request already running keeps the rules it began with.

use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Category;
use nexdra_kernel::rules::{self, Action, LoadedFrom, Rule, RuleSet, Source};
use std::path::Path;

#[derive(Default)]
pub struct RulesInput {
    pub id: Option<String>,
    pub action: Option<String>,
    pub category: Option<String>,
    pub pattern: Option<String>,
    pub priority: Option<String>,
    pub reason: Option<String>,
    pub limit: Option<String>,
}

fn describe(set: &RuleSet, from: LoadedFrom, warnings: &[String]) -> Value {
    let src = match from {
        LoadedFrom::Defaults => "defaults",
        LoadedFrom::File => "file",
        LoadedFrom::LastGood => "last_valid",
    };
    Value::obj()
        .with("type", Value::str("rules"))
        .with("source", Value::str(src))
        .with("warnings", Value::Arr(warnings.iter().map(|w| Value::str(w)).collect()))
        .with("rules", Value::Arr(set.rules.iter().map(|r| r.to_json()).collect()))
}

fn parse_priority(s: &str) -> Result<i64, String> {
    s.trim().parse::<i64>().map_err(|_| format!("priority '{}' is not a whole number", s))
}

fn need<'a>(v: &'a Option<String>, flag: &str) -> Result<&'a str, String> {
    v.as_deref().ok_or_else(|| format!("--{} is required", flag))
}

fn fresh_id(set: &RuleSet) -> String {
    (1..).map(|n| format!("user-{}", n)).find(|id| set.get(id).is_none()).unwrap_or_default()
}

fn changed(dir: &Path, set: &RuleSet, action: &str, id: &str, reason: &str, extra: Vec<(&str, Value)>) -> Result<Value, String> {
    rules::save(dir, set)?;
    rules::audit(dir, action, id, reason)?;
    let mut v = Value::obj().with("type", Value::str("rules_changed")).with("action", Value::str(action)).with("id", Value::str(id)).with("rules", Value::Num(set.rules.len() as f64));
    for (k, x) in extra {
        v = v.with(k, x);
    }
    Ok(v)
}

pub fn rules_command(sub: &str, dir: &Path, i: &RulesInput) -> Result<Value, String> {
    let loaded = rules::load(dir);
    let mut set = loaded.set.clone();
    match sub {
        "" | "list" => Ok(describe(&set, loaded.from, &loaded.warnings)),
        "reload" => Ok(describe(&set, loaded.from, &loaded.warnings)
            .with("type", Value::str("rules_reloaded"))
            .with("note", Value::str("takes effect for the next request; a request already running keeps the rules it started with"))),
        "validate" => {
            let text = match std::fs::read_to_string(rules::rules_path(dir)) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(Value::obj()
                        .with("type", Value::str("rules_validated"))
                        .with("valid", Value::Bool(true))
                        .with("note", Value::str("no rules.json: the built-in defaults apply"))
                        .with("errors", Value::Arr(vec![])))
                }
                Err(e) => return Err(format!("cannot read rules.json: {}", e)),
            };
            let errors = RuleSet::parse(&text).err().unwrap_or_default();
            Ok(Value::obj().with("type", Value::str("rules_validated")).with("valid", Value::Bool(errors.is_empty())).with("errors", Value::Arr(errors.iter().map(|e| Value::str(e)).collect())))
        }
        "add" => {
            let id = i.id.clone().unwrap_or_else(|| fresh_id(&set));
            let rule = Rule {
                id: id.clone(),
                action: Action::parse(need(&i.action, "action")?).ok_or("--action must be allow, prompt or deny")?,
                category: Category::parse(&need(&i.category, "category")?.to_uppercase()).ok_or("unknown --category")?,
                pattern: need(&i.pattern, "pattern")?.to_string(),
                priority: i.priority.as_deref().map(parse_priority).transpose()?.unwrap_or(0),
                enabled: true,
                reason: need(&i.reason, "reason")?.trim().to_string(),
                source: Source::User,
            };
            set.add(rule.clone())?;
            changed(dir, &set, "add", &id, &rule.reason, vec![])
        }
        "edit" => {
            let id = need(&i.id, "id")?;
            let mut r = set.get(id).cloned().ok_or_else(|| format!("no rule with id '{}'", id))?;
            if let Some(a) = &i.action {
                r.action = Action::parse(a).ok_or("--action must be allow, prompt or deny")?;
            }
            if let Some(c) = &i.category {
                r.category = Category::parse(&c.to_uppercase()).ok_or("unknown --category")?;
            }
            if let Some(p) = &i.pattern {
                r.pattern = p.clone();
            }
            if let Some(p) = &i.priority {
                r.priority = parse_priority(p)?;
            }
            if let Some(why) = &i.reason {
                r.reason = why.trim().to_string();
            }
            r.source = Source::User;
            set.replace(r.clone())?;
            changed(dir, &set, "edit", id, &r.reason, vec![])
        }
        "delete" | "disable" => {
            let id = need(&i.id, "id")?;
            // Removing or switching off a rule is as consequential as adding one: say why.
            let why = need(&i.reason, "reason (why is this rule being removed or disabled?)")?.trim().to_string();
            rules::check_reason(&why)?;
            if sub == "delete" {
                set.remove(id)?;
            } else {
                set.set_enabled(id, false)?;
            }
            changed(dir, &set, sub, id, &why, vec![])
        }
        "enable" => {
            let id = need(&i.id, "id")?;
            set.set_enabled(id, true)?;
            let why = set.get(id).map(|r| r.reason.clone()).unwrap_or_default();
            changed(dir, &set, "enable", id, &why, vec![])
        }
        "audit" => {
            let n = i.limit.as_deref().and_then(|s| s.parse::<usize>().ok()).unwrap_or(20).min(200);
            let text = std::fs::read_to_string(dir.join(rules::AUDIT_FILE)).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let tail: Vec<Value> = lines[lines.len().saturating_sub(n)..].iter().filter_map(|l| nexdra_kernel::json::parse(l).ok()).collect();
            let (chain_ok, chain_note) = match rules::verify_audit(dir) {
                Ok(n) => (true, format!("{} line(s) intact", n)),
                Err(e) => (false, e),
            };
            Ok(Value::obj().with("type", Value::str("rules_audit")).with("chain_ok", Value::Bool(chain_ok)).with("chain", Value::str(&chain_note)).with("entries", Value::Arr(tail)))
        }
        other => Err(format!("unknown rules command '{}': use list, add, edit, delete, enable, disable, validate, reload or audit", other)),
    }
}
