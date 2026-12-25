//! Restrictions the person sets by talking: "lock this project", "allow only the tests folder", "unlock it".
//!
//! They are ordinary policy rules in the existing `rules.json`, enforced by the permission engine and picked up by running sessions.
//! Nothing here can allow what the engine would otherwise refuse or ask about: it writes DENY and PROMPT rules, and lifts only the
//! rules it wrote itself (ids starting `chat-`). Who is asked, and how often, is decided by the operation registry.

use nexdra_kernel::json::Value;
use nexdra_kernel::pending::FileLock;
use nexdra_kernel::permissions::Category;
use nexdra_kernel::rules::{self, Action, Exception, Rule, RuleSet, Source};
use std::path::{Component, Path};

const PREFIX: &str = "chat-";

fn text<'a>(p: &'a Value, k: &str) -> &'a str {
    p.get(k).and_then(|v| v.as_str()).unwrap_or("").trim()
}

/// Only these keys, and only text: what the person was shown is exactly what is read.
fn only(p: &Value, keys: &[&str]) -> Result<(), String> {
    let Value::Obj(map) = p else { return Err("the parameters must be an object".into()) };
    match map.iter().find(|(k, v)| !keys.contains(&k.as_str()) || v.as_str().is_none()) {
        Some((k, _)) => Err(format!("'{}' is not an accepted parameter here (accepted, as text: {})", k, keys.join(", "))),
        None => Ok(()),
    }
}

/// Where a path really leads, also when its last parts do not exist yet (the engine matches resolved paths).
fn real_path(p: &Path) -> std::path::PathBuf {
    let mut rest = vec![];
    let mut at = p;
    loop {
        if let Ok(mut real) = std::fs::canonicalize(at) {
            real.extend(rest.iter().rev());
            return real;
        }
        match (at.parent(), at.file_name()) {
            (Some(up), Some(name)) => {
                rest.push(name);
                at = up;
            }
            _ => return p.to_path_buf(),
        }
    }
}

/// For widening: the path the person was shown must be the real one, not a link that leads somewhere else.
fn shown_path(raw: &str) -> Result<String, String> {
    let real = literal_path(raw)?;
    if real != raw.trim_end_matches(std::path::is_separator) {
        return Err(format!("'{}' is really '{}'; ask again with that path, so the person sees what is meant", raw, real));
    }
    Ok(real)
}

/// An absolute folder or file, taken literally: no wildcards and no `..`, so what the person was shown is what is covered.
fn literal_path(raw: &str) -> Result<String, String> {
    let p = Path::new(raw);
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) || raw.contains(['*', '?']) {
        return Err(format!("'{}' must be an absolute path without '..' or wildcards", raw));
    }
    let real = real_path(p);
    Ok(real.to_string_lossy().trim_end_matches(std::path::is_separator).to_string())
}

fn group_of(id: &str) -> &str {
    id.rsplit_once('-').map(|(g, _)| g).unwrap_or(id)
}

fn current(dir: &Path) -> Result<RuleSet, String> {
    let loaded = rules::load(dir);
    // Editing a fallback copy would silently drop whatever the broken file held.
    if loaded.from == rules::LoadedFrom::LastGood || !loaded.warnings.is_empty() {
        return Err(format!("the rules file has a problem, fix it first: {}", loaded.warnings.join("; ")));
    }
    Ok(loaded.set)
}

fn rule(id: String, action: Action, category: Category, pattern: String, reason: &str) -> Rule {
    // The highest priority, so that no earlier ALLOW rule outranks the question this asks.
    Rule { id, action, category, pattern, priority: 1000, enabled: true, reason: reason.to_string(), source: Source::User }
}

/// `{path, level: "deny"|"ask", reason}`: no writing or deleting under `path` (or ask each time), and commands are asked about,
/// because a command can change files without naming them.
pub fn restrict(dir: &Path, p: &Value) -> Result<Value, String> {
    only(p, &["path", "level", "reason"])?;
    let path = literal_path(text(p, "path"))?;
    let action = match text(p, "level") {
        "" | "deny" => Action::Deny,
        "ask" => Action::Prompt,
        other => return Err(format!("level '{}' is not 'deny' or 'ask'", other)),
    };
    let reason = text(p, "reason");
    rules::check_reason(reason)?;
    let _one_writer = FileLock::take(&rules::rules_path(dir));
    let mut set = current(dir)?;
    // Never reused: a confirmation to lift one restriction can never apply to a later one.
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros()).unwrap_or(0);
    let group = format!("{}{:x}", PREFIX, stamp);
    let under = format!("{}{}*", path, std::path::MAIN_SEPARATOR);
    let mut new = vec![];
    for (tag, category) in [("w", Category::Write), ("d", Category::Delete)] {
        new.push(rule(format!("{}-{}", group, tag), action, category, under.clone(), reason));
        new.push(rule(format!("{}-{}self", group, tag), action, category, path.clone(), reason));
    }
    new.push(rule(format!("{}-exec", group), Action::Prompt, Category::Execute, "*".into(), reason));
    for r in new {
        set.add(r)?;
    }
    rules::save(dir, &set)?;
    rules::audit(dir, "chat-restrict", &group, reason)?;
    if !current(dir)?.rules.iter().any(|r| group_of(&r.id) == group) {
        return Err("the restriction was written but reading it back did not show it".into());
    }
    Ok(Value::obj()
        .with("restriction", Value::str(&group))
        .with("path", Value::str(&path))
        .with("level", Value::str(action.name()))
        .with("note", Value::str("In force from the next action. While it is active, every shell command is asked about, in all projects."))
        .with("verified", Value::Bool(true)))
}

/// `{restriction, path}`: removes one restriction made by [`restrict`]. Rules the person wrote with the rules command are not touched.
pub fn lift(dir: &Path, p: &Value) -> Result<Value, String> {
    only(p, &["restriction", "path", "reason"])?;
    let group = text(p, "restriction").to_string();
    if !group.starts_with(PREFIX) {
        return Err("only restrictions made in chat (ids starting chat-) can be lifted here; use the rules command for the others".into());
    }
    let path = shown_path(text(p, "path"))?;
    let _one_writer = FileLock::take(&rules::rules_path(dir));
    let mut set = current(dir)?;
    // The person was shown the path; it has to be the one this restriction covers.
    if set.rules.iter().any(|r| group_of(&r.id) == group) && !set.rules.iter().any(|r| group_of(&r.id) == group && r.pattern == path) {
        return Err(format!("restriction '{}' does not cover '{}'", group, path));
    }
    let before = set.rules.len();
    set.exceptions.retain(|e| e.restriction != group);
    set.rules.retain(|r| group_of(&r.id) != group);
    if set.rules.len() == before {
        return Err(format!("there is no restriction '{}'", group));
    }
    rules::save(dir, &set)?;
    rules::audit(dir, "chat-lift", &group, "the person confirmed lifting this restriction in chat")?;
    Ok(Value::obj().with("lifted", Value::str(&group)).with("verified", Value::Bool(true)))
}

/// `{restriction, path, agent?, reason}`: lets files under `path`, inside one restriction, be changed again, by everyone or by
/// one agent (its card id). It widens what may happen, so the registry has the person asked every time.
pub fn allow_exception(dir: &Path, p: &Value) -> Result<Value, String> {
    only(p, &["restriction", "path", "agent", "reason"])?;
    let group = text(p, "restriction").to_string();
    let path = shown_path(text(p, "path"))?;
    let agent = Some(text(p, "agent")).filter(|a| !a.is_empty());
    if agent.is_some_and(|a| a.len() > 64 || !a.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))) {
        return Err("the agent must be the id of an agent card".into());
    }
    let reason = text(p, "reason");
    rules::check_reason(reason)?;
    let _one_writer = FileLock::take(&rules::rules_path(dir));
    let mut set = current(dir)?;
    // It has to be inside what the restriction covers; an exception outside it would mean nothing.
    let inside = set.rules.iter().any(|r| group_of(&r.id) == group && r.id.starts_with(PREFIX) && r.category == Category::Write && Path::new(&path).starts_with(&r.pattern));
    if !inside {
        return Err(format!("there is no restriction '{}' covering '{}'", group, path));
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros()).unwrap_or(0);
    let id = format!("exc-{:x}", stamp);
    set.exceptions.push(Exception { id: id.clone(), restriction: group.clone(), agent: agent.map(String::from), under: path.clone(), reason: reason.to_string() });
    rules::save(dir, &set)?;
    rules::audit(dir, "chat-exception", &id, reason)?;
    if !current(dir)?.exceptions.iter().any(|e| e.id == id) {
        return Err("the exception was written but reading it back did not show it".into());
    }
    Ok(Value::obj()
        .with("exception", Value::str(&id))
        .with("path", Value::str(&path))
        .with("agent", Value::str(agent.unwrap_or("everyone")))
        .with("note", Value::str("Only file tools use this. Shell commands are still asked about. A named agent is matched by its agent card id."))
        .with("verified", Value::Bool(true)))
}

/// `{exception}`: takes an exception back, so the restriction applies there again.
pub fn remove_exception(dir: &Path, p: &Value) -> Result<Value, String> {
    only(p, &["exception"])?;
    let id = text(p, "exception").to_string();
    let _one_writer = FileLock::take(&rules::rules_path(dir));
    let mut set = current(dir)?;
    let before = set.exceptions.len();
    set.exceptions.retain(|e| e.id != id);
    if set.exceptions.len() == before {
        return Err(format!("there is no exception '{}'", id));
    }
    rules::save(dir, &set)?;
    rules::audit(dir, "chat-exception-removed", &id, "the exception was taken back in chat")?;
    Ok(Value::obj().with("removed", Value::str(&id)).with("verified", Value::Bool(true)))
}

/// What is restricted, and which process locks are held. Read-only: a lock held by a running process is never released from chat.
pub fn inspect(dir: &Path, state: &Path) -> Result<Value, String> {
    let set = current(dir)?;
    let restrictions = set.rules.iter().filter(|r| r.id.starts_with(PREFIX)).map(|r| r.to_json()).collect();
    let exceptions = set.exceptions.iter().map(|e| e.to_json()).collect();
    let locks = ["LOCK", "SERVE.LOCK"]
        .iter()
        .map(|name| {
            let (held, owner) = crate::lock::held_by(&state.join(name));
            let v = Value::obj().with("lock", Value::str(name)).with("held", Value::Bool(held));
            match owner.filter(|_| held) {
                Some(pid) => v.with("owner_pid", Value::Num(pid as f64)),
                None => v,
            }
        })
        .collect();
    Ok(Value::obj().with("restrictions", Value::Arr(restrictions)).with("exceptions", Value::Arr(exceptions)).with("process_locks", Value::Arr(locks)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_kernel::event_bus::EventBus;
    use nexdra_kernel::permissions::{PermissionEngine, Principal, Target, ALL_CATEGORIES};

    fn tmp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nx-policy-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(&d).unwrap()
    }

    fn args(path: &Path) -> Value {
        Value::obj().with("path", Value::str(path.to_str().unwrap())).with("reason", Value::str("the person asked to lock this project"))
    }

    #[test]
    fn a_restriction_denies_edits_until_lifted_and_survives_a_reload() {
        let (cfg, ws) = (tmp("cfg"), tmp("ws"));
        let made = restrict(&cfg, &args(&ws)).unwrap();
        let id = made.get("restriction").and_then(|v| v.as_str()).unwrap().to_string();
        let set = rules::load(&cfg).set;
        for cat in [Category::Write, Category::Delete] {
            assert_eq!(set.best_match(cat, &format!("{}/src/a.rs", ws.display())).unwrap().action, Action::Deny);
        }
        assert!(set.best_match(Category::Write, &format!("{}-other/a", ws.display())).is_none_or(|r| r.action != Action::Deny), "a sibling folder is not covered");
        let shown = inspect(&cfg, &ws).unwrap();
        assert_eq!(shown.get("restrictions").and_then(|v| v.as_array()).unwrap().len(), 5);
        lift(&cfg, &args(&ws).with("restriction", Value::str(&id))).unwrap();
        assert_eq!(rules::load(&cfg).set.rules, RuleSet::defaults().rules);
    }

    #[test]
    fn lifting_needs_the_covered_path_and_an_earlier_allow_does_not_outrank_the_question() {
        let (cfg, ws) = (tmp("cfg2"), tmp("ws2"));
        let mut set = rules::load(&cfg).set;
        set.rules.push(Rule {
            id: "mine".into(),
            action: Action::Allow,
            category: Category::Execute,
            pattern: "*".into(),
            priority: 500,
            reason: "an earlier broad allow made by the person".into(),
            enabled: true,
            source: nexdra_kernel::rules::Source::Default,
        });
        rules::save(&cfg, &set).unwrap();
        let first = restrict(&cfg, &args(&ws)).unwrap().get("restriction").and_then(|v| v.as_str()).unwrap().to_string();
        assert_eq!(rules::load(&cfg).set.best_match(Category::Execute, "ls").unwrap().action, Action::Prompt);
        assert!(lift(&cfg, &args(Path::new("/tmp")).with("restriction", Value::str(&first))).is_err(), "another path was shown to the person");
        lift(&cfg, &args(&ws).with("restriction", Value::str(&first))).unwrap();
        let second = restrict(&cfg, &args(&ws)).unwrap().get("restriction").and_then(|v| v.as_str()).unwrap().to_string();
        assert_ne!(first, second, "an old confirmation never names a new restriction");
    }

    #[test]
    fn only_literal_paths_and_only_chat_rules() {
        let cfg = tmp("bad");
        for p in ["rel/path", "/a/../b", "/a/*"] {
            assert!(restrict(&cfg, &args(Path::new(p))).is_err(), "{}", p);
        }
        for id in ["default-write-workspace", "chat-99", ""] {
            assert!(lift(&cfg, &args(Path::new("/tmp")).with("restriction", Value::str(id))).is_err(), "{}", id);
        }
    }

    #[test]
    fn an_exception_opens_one_folder_to_one_agent_and_nothing_else() {
        let (cfg, ws) = (tmp("exc-cfg"), tmp("exc-ws"));
        std::fs::create_dir_all(ws.join("tests")).unwrap();
        let group = restrict(&cfg, &args(&ws)).unwrap().get("restriction").and_then(|v| v.as_str()).unwrap().to_string();
        let ask = |path: &Path| args(path).with("restriction", Value::str(&group)).with("agent", Value::str("tester"));
        assert!(allow_exception(&cfg, &ask(Path::new("/etc"))).is_err(), "outside the restriction");
        let made = allow_exception(&cfg, &ask(&ws.join("tests"))).unwrap();
        let engine = PermissionEngine::new(std::sync::Arc::new(EventBus::new()));
        engine.watch_rules(&cfg);
        engine.set_rules(rules::load(&cfg).set, true).unwrap();
        let w = std::slice::from_ref(&ws);
        let child = Principal::root("main.task-1", &ALL_CATEGORIES, w, w).unwrap();
        let other = Principal::root("main.task-2", &ALL_CATEGORIES, w, w).unwrap();
        engine.tag_agent("main.task-1", Some("tester"));
        engine.tag_agent("main.task-2", Some("writer"));
        let write = |p: &Principal, file: &str| engine.authorize(p, Category::Write, &Target::Path(ws.join(file)), None, None).is_ok();
        assert!(write(&child, "tests/a.rs"));
        assert!(!write(&child, "src/a.rs"), "only the named folder");
        assert!(!write(&child, "tests-old/a.rs"), "a sibling is not inside it");
        assert!(!write(&other, "tests/a.rs"), "only the named agent");
        remove_exception(&cfg, &Value::obj().with("exception", made.get("exception").unwrap().clone())).unwrap();
        engine.set_rules(rules::load(&cfg).set, true).unwrap(); // a running session does this when the file changes
        assert!(!write(&child, "tests/a.rs"), "taken back");
    }

    #[test]
    fn what_is_shown_is_what_is_done() {
        let (cfg, ws) = (tmp("shown-cfg"), tmp("shown-ws"));
        std::fs::create_dir_all(ws.join("src")).unwrap();
        let group = restrict(&cfg, &args(&ws)).unwrap().get("restriction").and_then(|v| v.as_str()).unwrap().to_string();
        let ask = |path: &Path| args(path).with("restriction", Value::str(&group));
        assert!(allow_exception(&cfg, &ask(&ws.join("src")).with("agent_id", Value::str("tester"))).is_err(), "a misspelled key must not mean everyone");
        assert!(allow_exception(&cfg, &ask(&ws.join("src")).with("agent", Value::Arr(vec![Value::str("tester")]))).is_err());
        assert!(lift(&cfg, &ask(&ws).with("a", Value::str("padding"))).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(ws.join("src"), ws.join("tests")).unwrap();
            assert!(allow_exception(&cfg, &ask(&ws.join("tests"))).is_err(), "a link is not what it looks like");
            let (cfg2, other) = (tmp("link-cfg"), tmp("link-ws"));
            std::os::unix::fs::symlink(&ws, other.join("to")).unwrap();
            let made = restrict(&cfg2, &args(&other.join("to").join("later"))).unwrap();
            assert_eq!(made.get("path").and_then(|v| v.as_str()), ws.join("later").to_str(), "the real place is restricted and reported");
        }
        assert!(rules::load(&cfg).set.exceptions.is_empty());
    }

    /// A restriction added while the person was still deciding about an action stops that action, even if they then say yes.
    #[test]
    fn a_restriction_made_while_an_approval_waits_beats_the_yes() {
        let (cfg, ws) = (tmp("race-cfg"), tmp("race-ws"));
        let engine = PermissionEngine::new(std::sync::Arc::new(EventBus::new()));
        engine.watch_rules(&cfg);
        let mut ask = RuleSet::defaults();
        ask.add(rule("u-ask".into(), Action::Prompt, Category::Write, "*".into(), "always ask before writing here")).unwrap();
        engine.set_rules(ask, true).unwrap();
        let w = std::slice::from_ref(&ws);
        let user = Principal::root("u", &ALL_CATEGORIES, w, w).unwrap();
        let (c2, w2) = (cfg.clone(), ws.clone());
        engine.set_approver(Some(std::sync::Arc::new(move |_| {
            restrict(&c2, &args(&w2)).unwrap();
            true
        })));
        let got = engine.authorize(&user, Category::Write, &Target::Path(ws.join("a.txt")), None, None);
        assert!(got.is_err_and(|d| d.reason.starts_with("rule chat-") && !d.approval_declined));
    }
}
