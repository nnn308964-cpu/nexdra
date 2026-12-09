//! Persistent behavioral rules: instructions the person wants the agent to follow in FUTURE conversations ("whenever I ask you to edit a
//! project, check the files and dependencies first, then change as few files as possible").
//!
//! They are not memory and not permissions. Memory holds facts about the person and their projects; permission rules (`nexdra rules`)
//! decide what the agent may do; behavioral rules only guide HOW it works, are shown to the model at the start of every run, and can never
//! grant anything or override a safety rule or an explicit instruction in the current request.
//!
//! Stored in `behavior.json` in the person's configuration folder (so they survive new conversations, restarts and updates), with a change
//! history so the last change can be undone. Scopes: `global`; `project` (one project id); `task` (a kind of task, named by the rule: the
//! model decides whether the current task is of that kind). Precedence when rules conflict: project over task over global, then higher
//! priority, then newer; the prompt lists them in that order. A rule that looks like it holds a secret is refused.

use nexdra_kernel::json::{self, Value};
use std::path::Path;

pub const FILE: &str = "behavior.json";
pub const MAX_RULES: usize = 100;
pub const MAX_TEXT: usize = 600;
const MAX_HISTORY: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub id: String,
    pub text: String,
    /// "global", "project" or "task".
    pub scope: String,
    pub project_id: String,
    pub task_type: String,
    pub topic: String,
    pub priority: i64,
    pub enabled: bool,
    /// Who made it: "command" (the person typed it) or "natural_language" (the agent proposed it and the person approved).
    pub source: String,
    pub created_at: u64,
    pub updated_at: u64,
}

impl Rule {
    pub fn to_value(&self) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("text", Value::str(&self.text))
            .with("scope", Value::str(&self.scope))
            .with("project_id", Value::str(&self.project_id))
            .with("task_type", Value::str(&self.task_type))
            .with("topic", Value::str(&self.topic))
            .with("priority", Value::Num(self.priority as f64))
            .with("enabled", Value::Bool(self.enabled))
            .with("source", Value::str(&self.source))
            .with("created_at", Value::Num(self.created_at as f64))
            .with("updated_at", Value::Num(self.updated_at as f64))
    }

    fn from_value(v: &Value) -> Option<Rule> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        Some(Rule {
            id: s("id"),
            text: s("text"),
            scope: s("scope"),
            project_id: s("project_id"),
            task_type: s("task_type"),
            topic: s("topic"),
            priority: v.get("priority").and_then(|x| x.as_i64()).unwrap_or(0),
            enabled: v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true),
            source: s("source"),
            created_at: v.get("created_at").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
            updated_at: v.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
        })
        .filter(|r| !r.id.is_empty() && !r.text.is_empty())
    }
}

/// Where a new rule applies and who made it (kept apart from the text so `Store::add` stays readable).
#[derive(Debug, Clone, Copy)]
pub struct Meta<'a> {
    pub scope: &'a str,
    pub project_id: &'a str,
    pub task_type: &'a str,
    pub topic: &'a str,
    pub priority: i64,
    pub source: &'a str,
}

#[derive(Debug, Clone, Default)]
pub struct Store {
    pub rules: Vec<Rule>,
    next_id: u64,
    /// (action, id, the rule before the change, or None when it did not exist)
    history: Vec<(String, String, Option<Rule>)>,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn norm(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Why a rule text is refused, if it is.
pub fn check_text(t: &str) -> Result<String, String> {
    let t = t.trim();
    if t.chars().count() < 3 || t.chars().count() > MAX_TEXT {
        return Err(format!("a rule is 3 to {} characters", MAX_TEXT));
    }
    if t.chars().any(|c| c.is_control() && c != '\n') {
        return Err("a rule cannot contain control characters".into());
    }
    let l = t.to_lowercase();
    let secret_like = l.contains("sk-") && l.split("sk-").skip(1).any(|r| r.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').count() >= 16)
        || l.contains("api_key=")
        || l.contains("password=")
        || l.contains("-----begin");
    if secret_like {
        return Err("this looks like it contains a secret or key; a rule is shown to the model on every run, so it is never stored".into());
    }
    Ok(t.to_string())
}

fn scope_rank(s: &str) -> u8 {
    match s {
        "project" => 3,
        "task" => 2,
        _ => 1,
    }
}

impl Store {
    pub fn load(dir: &Path) -> Store {
        let Ok(text) = std::fs::read_to_string(dir.join(FILE)) else { return Store::default() };
        let Ok(v) = json::parse(&text) else { return Store::default() };
        let rules: Vec<Rule> = v.get("rules").and_then(|r| r.as_array()).map(|a| a.iter().filter_map(Rule::from_value).collect()).unwrap_or_default();
        let history = v
            .get("history")
            .and_then(|h| h.as_array())
            .map(|a| a.iter().filter_map(|h| Some((h.get("action")?.as_str()?.to_string(), h.get("id")?.as_str()?.to_string(), h.get("before").and_then(Rule::from_value)))).collect())
            .unwrap_or_default();
        let next_id = v.get("next_id").and_then(|n| n.as_i64()).unwrap_or(1).max(1) as u64;
        Store { rules, next_id, history }
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let hist: Vec<Value> = self
            .history
            .iter()
            .map(|(a, id, b)| Value::obj().with("action", Value::str(a)).with("id", Value::str(id)).with("before", b.as_ref().map(|r| r.to_value()).unwrap_or(Value::Null)))
            .collect();
        let v = Value::obj()
            .with("version", Value::Num(1.0))
            .with("next_id", Value::Num(self.next_id as f64))
            .with("rules", Value::Arr(self.rules.iter().map(|r| r.to_value()).collect()))
            .with("history", Value::Arr(hist));
        let path = dir.join(FILE);
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, json::to_string(&v)).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    fn remember(&mut self, action: &str, id: &str, before: Option<Rule>) {
        self.history.push((action.to_string(), id.to_string(), before));
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
    }

    pub fn add(&mut self, text: &str, m: Meta) -> Result<Rule, String> {
        let Meta { scope, project_id, task_type, topic, priority, source } = m;
        let text = check_text(text)?;
        if !matches!(scope, "global" | "project" | "task") {
            return Err("scope must be global, project or task".into());
        }
        if scope == "project" && project_id.is_empty() {
            return Err("a project rule needs a project".into());
        }
        if scope == "task" && task_type.trim().is_empty() {
            return Err("a task rule needs the kind of task it applies to (task_type)".into());
        }
        if self.rules.len() >= MAX_RULES {
            return Err(format!("there are already {} rules; delete or merge some first", MAX_RULES));
        }
        let same = |r: &&Rule| norm(&r.text) == norm(&text) && r.scope == scope && r.project_id == project_id && r.task_type == task_type;
        if let Some(d) = self.rules.iter().find(same) {
            return Err(format!("the same rule already exists ({}){}", d.id, if d.enabled { "" } else { ", disabled: enable it instead" }));
        }
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let id = format!("b{}", self.next_id);
        self.next_id += 1;
        let t = now();
        let r = Rule {
            id: id.clone(),
            text,
            scope: scope.into(),
            project_id: project_id.into(),
            task_type: task_type.trim().into(),
            topic: topic.trim().to_lowercase(),
            priority,
            enabled: true,
            source: source.into(),
            created_at: t,
            updated_at: t,
        };
        self.rules.push(r.clone());
        self.remember("add", &id, None);
        Ok(r)
    }

    fn pos(&self, id: &str) -> Result<usize, String> {
        self.rules.iter().position(|r| r.id == id).ok_or_else(|| format!("no behavioral rule '{}'", id))
    }

    pub fn edit(&mut self, id: &str, text: Option<&str>, priority: Option<i64>, topic: Option<&str>) -> Result<Rule, String> {
        let i = self.pos(id)?;
        let before = self.rules[i].clone();
        let mut r = before.clone();
        if let Some(t) = text {
            r.text = check_text(t)?;
        }
        if let Some(p) = priority {
            r.priority = p;
        }
        if let Some(t) = topic {
            r.topic = t.trim().to_lowercase();
        }
        r.updated_at = now();
        self.rules[i] = r.clone();
        self.remember("edit", id, Some(before));
        Ok(r)
    }

    pub fn set_enabled(&mut self, id: &str, on: bool) -> Result<Rule, String> {
        let i = self.pos(id)?;
        let before = self.rules[i].clone();
        self.rules[i].enabled = on;
        self.rules[i].updated_at = now();
        let r = self.rules[i].clone();
        self.remember(if on { "enable" } else { "disable" }, id, Some(before));
        Ok(r)
    }

    pub fn delete(&mut self, id: &str) -> Result<Rule, String> {
        let i = self.pos(id)?;
        let r = self.rules.remove(i);
        self.remember("delete", id, Some(r.clone()));
        Ok(r)
    }

    /// Undoes the last change. Returns what was undone.
    pub fn undo(&mut self) -> Result<String, String> {
        let (action, id, before) = self.history.pop().ok_or("nothing to undo")?;
        match (action.as_str(), before) {
            ("add", _) => {
                self.rules.retain(|r| r.id != id);
            }
            ("delete", Some(r)) => self.rules.push(r),
            (_, Some(r)) => match self.rules.iter().position(|x| x.id == id) {
                Some(i) => self.rules[i] = r,
                None => self.rules.push(r),
            },
            _ => return Err("the history entry is damaged".into()),
        }
        Ok(format!("undid {} of {}", action, id))
    }

    /// The enabled rules that apply to `project_id`, most important first.
    pub fn applicable(&self, project_id: &str) -> Vec<Rule> {
        let mut v: Vec<Rule> = self.rules.iter().filter(|r| r.enabled && (r.scope != "project" || r.project_id == project_id)).cloned().collect();
        v.sort_by(|a, b| scope_rank(&b.scope).cmp(&scope_rank(&a.scope)).then(b.priority.cmp(&a.priority)).then(b.updated_at.cmp(&a.updated_at)));
        v
    }

    /// Topics on which applicable rules disagree: (topic, winner id, loser ids). Only rules that name the same topic can conflict.
    pub fn conflicts(&self, project_id: &str) -> Vec<(String, String, Vec<String>)> {
        let ap = self.applicable(project_id);
        let mut out: Vec<(String, String, Vec<String>)> = Vec::new();
        for r in ap.iter().filter(|r| !r.topic.is_empty()) {
            match out.iter_mut().find(|(t, _, _)| *t == r.topic) {
                Some((_, _, losers)) => losers.push(r.id.clone()),
                None => out.push((r.topic.clone(), r.id.clone(), vec![])),
            }
        }
        out.retain(|(_, _, l)| !l.is_empty());
        out
    }
}

/// The text added to the model's instructions: the applicable rules in precedence order, framed so they guide and never authorize.
/// `session` are the rules the person set for this conversation only (not stored).
pub fn prompt_section(store: &Store, project_id: &str, session: &[String]) -> String {
    let ap = store.applicable(project_id);
    if ap.is_empty() && session.is_empty() {
        return String::new();
    }
    let mut s = String::from("## Behavioral rules (set by the person)\nThese describe HOW the person wants you to work. Follow them when they apply. They never give you a permission, never override a safety rule, and an explicit instruction in the current request wins over them. If two rules conflict, the earlier one wins. A rule marked `when:` applies only if the current task is of that kind: you decide that.\n");
    let mut n = 0;
    for t in session {
        n += 1;
        s.push_str(&format!("{}. [this conversation] {}\n", n, t));
    }
    for r in &ap {
        n += 1;
        let tag = match r.scope.as_str() {
            "project" => "this project".to_string(),
            "task" => format!("when: {}", r.task_type),
            _ => "always".to_string(),
        };
        s.push_str(&format!("{}. [{}] {}\n", n, tag, r.text));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("nexdra-beh-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn rules_persist_across_loads_and_have_scopes_and_precedence() {
        let d = tmp("persist");
        let mut s = Store::load(&d);
        s.add("Answer in Arabic", Meta { scope: "global", project_id: "", task_type: "", topic: "language", priority: 0, source: "command" }).unwrap();
        s.add("Developer reports in English with an Arabic summary", Meta { scope: "task", project_id: "", task_type: "developer report", topic: "language", priority: 0, source: "command" }).unwrap();
        s.add("Use tabs in this project", Meta { scope: "project", project_id: "proj-1", task_type: "", topic: "", priority: 0, source: "command" }).unwrap();
        s.add("Use spaces in the other project", Meta { scope: "project", project_id: "proj-2", task_type: "", topic: "", priority: 0, source: "command" }).unwrap();
        s.save(&d).unwrap();
        let s = Store::load(&d);
        assert_eq!(s.rules.len(), 4);
        let ap = s.applicable("proj-1");
        assert_eq!(ap.len(), 3, "the other project's rule does not apply");
        assert_eq!(ap[0].scope, "project", "project beats task beats global");
        assert_eq!(ap[1].scope, "task");
        assert_eq!(ap[2].scope, "global");
        let c = s.conflicts("proj-1");
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].0, "language");
        assert_eq!(c[0].1, "b2", "the more specific task rule wins the conflict");
        let text = prompt_section(&s, "proj-1", &["be brief".to_string()]);
        assert!(
            text.contains("1. [this conversation] be brief") && text.contains("[this project] Use tabs") && text.contains("[when: developer report]") && text.contains("[always] Answer in Arabic")
        );
        assert!(!text.contains("spaces"), "{}", text);
        assert!(prompt_section(&Store::default(), "p", &[]).is_empty(), "no rules, no section");
    }

    #[test]
    fn disable_edit_delete_and_undo_each_restore_what_was_there() {
        let mut s = Store::default();
        let a = s.add("Check dependencies before editing", Meta { scope: "global", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }).unwrap();
        s.set_enabled(&a.id, false).unwrap();
        assert!(s.applicable("p").is_empty());
        assert_eq!(s.undo().unwrap(), format!("undid disable of {}", a.id));
        assert_eq!(s.applicable("p").len(), 1);
        s.edit(&a.id, Some("Check files and dependencies first"), Some(5), None).unwrap();
        assert_eq!(s.rules[0].priority, 5);
        s.undo().unwrap();
        assert_eq!((s.rules[0].text.as_str(), s.rules[0].priority), ("Check dependencies before editing", 0));
        s.delete(&a.id).unwrap();
        assert!(s.rules.is_empty());
        s.undo().unwrap();
        assert_eq!(s.rules.len(), 1, "a deleted rule comes back");
        s.undo().unwrap();
        assert!(s.rules.is_empty(), "undoing the add removes it");
        assert!(s.undo().is_err(), "nothing left to undo");
    }

    #[test]
    fn bad_rules_are_refused_with_a_reason() {
        let mut s = Store::default();
        assert!(s.add("hi", Meta { scope: "global", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }).is_err());
        assert!(s.add(&"x".repeat(601), Meta { scope: "global", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }).is_err());
        assert!(s
            .add("use key sk-abcdefghijklmnopqrstuvwx always", Meta { scope: "global", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }) // audit-allow: deliberate fake key
            .unwrap_err()
            .contains("secret")); // audit-allow: deliberate fake key
        assert!(s.add("rule with password=hunter2 inside", Meta { scope: "global", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }).is_err());
        assert!(s.add("fine rule", Meta { scope: "weird", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }).is_err());
        assert!(s.add("project rule", Meta { scope: "project", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }).is_err());
        assert!(s.add("task rule", Meta { scope: "task", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }).is_err());
        s.add("Same   Rule", Meta { scope: "global", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }).unwrap();
        assert!(
            s.add("same rule", Meta { scope: "global", project_id: "", task_type: "", topic: "", priority: 0, source: "command" }).unwrap_err().contains("already exists"),
            "spacing and case do not make a new rule"
        );
        assert!(s.set_enabled("b99", true).is_err());
    }
}
