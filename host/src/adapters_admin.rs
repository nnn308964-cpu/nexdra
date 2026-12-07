//! `nexdra-host adapters list|show|add|edit|remove`: managing adapter declarations without editing files by hand.
//!
//! Two kinds of adapter are listed:
//! - **compiled**: trusted Rust code registered in the host's `AdapterRegistry`. None ships yet (see docs/FEATURES.md), so in
//!   a stock host this list is empty; that is reported, not hidden.
//! - **declared**: a JSON declaration the person (or a model-prepared draft the person accepted) keeps in the user area
//!   `<config>/adapters/<id>.json`. A declaration is DATA only. It names the resource types, operations and their effects,
//!   the hosts it may contact and the ALIASES of the secrets it needs (never a value). There is no runtime for declared
//!   adapters yet, so a declaration is always `DRAFT`: it can never reach ACTIVE by itself, and nothing here grants a
//!   permission, contacts a host or reads a secret.
//!
//! Every add, edit and removal is appended to `<config>/adapters/audit.jsonl` (id, action, changed fields, reason; never a
//! secret value). Edits show the difference first and are written only with `--confirm`. The adapters folder is in the
//! configuration directory, outside the installed program, so `nexdra update` never reads, changes or deletes it.

use nexdra_kernel::json::{self, Value};
use nexdra_resources::adapter::AdapterRegistry;
use nexdra_resources::model::{valid_cap_id, valid_id, Effect, AUTH_METHODS};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Version of the declaration file format. A future format change migrates older files on first use.
pub const FORMAT_VERSION: i64 = 1;

#[derive(Default, Clone)]
pub struct AdapterInput {
    pub id: Option<String>,
    pub description: Option<String>,
    pub resource_types: Option<String>,
    pub auth: Option<String>,
    pub secrets: Option<String>,
    pub hosts: Option<String>,
    pub operations: Option<String>,
    pub timeout_ms: Option<String>,
    pub reason: Option<String>,
    pub origin: Option<String>,
    pub confirm: bool,
}

fn dir(config: &Path) -> PathBuf {
    config.join("adapters")
}

fn file(config: &Path, id: &str) -> PathBuf {
    dir(config).join(format!("{}.json", id))
}

fn list_of(s: &str) -> Vec<String> {
    s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

fn arr(xs: &[String]) -> Value {
    Value::Arr(xs.iter().map(|x| Value::str(x)).collect())
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// A secret alias: upper-case letters, digits and underscores (an alias, never a value).
pub fn valid_alias(a: &str) -> bool {
    !a.is_empty() && a.len() <= 64 && a.starts_with(|c: char| c.is_ascii_uppercase()) && a.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// An exact host name (no scheme, port, path or wildcard).
pub fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.contains('.')
        && h.split('.').all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
}

/// Parses `op:effect[:idempotent]` items, e.g. `repo_read:read_only:idempotent,issue_create:external_side_effect`.
fn parse_ops(s: &str) -> Result<Value, String> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for item in list_of(s) {
        let parts: Vec<&str> = item.split(':').collect();
        let id = parts[0];
        if !valid_cap_id(id) || !seen.insert(id.to_string()) {
            return Err(format!("operation id `{}` is invalid or repeated", id.chars().take(40).collect::<String>()));
        }
        let effect = parts.get(1).copied().unwrap_or("read_only");
        if Effect::parse(effect).is_none() {
            return Err(format!("operation `{}`: effect must be read_only, write, external_side_effect or destructive", id));
        }
        let idem = match parts.get(2).copied() {
            None => effect == "read_only",
            Some("idempotent") => true,
            Some("once") => false,
            Some(x) => return Err(format!("operation `{}`: `{}` is not idempotent or once", id, x)),
        };
        out.push(Value::obj().with("id", Value::str(id)).with("effect", Value::str(effect)).with("idempotent", Value::Bool(idem)));
    }
    if out.is_empty() {
        return Err("at least one operation is required (--operations id:effect, e.g. repo_read:read_only)".into());
    }
    Ok(Value::Arr(out))
}

/// Checks a whole declaration. Returns the reasons it is not valid (empty: valid).
pub fn validate(v: &Value) -> Vec<String> {
    let mut e = Vec::new();
    let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
    if !valid_id(id) {
        e.push("id: 1-24 characters, lower-case letters, digits and '-'".into());
    }
    if v.get("format_version").and_then(|x| x.as_i64()) != Some(FORMAT_VERSION) {
        e.push(format!("format_version must be {}", FORMAT_VERSION));
    }
    if strings(v.get("resource_types")).is_empty() {
        e.push("resource_types: at least one (e.g. repository, mailbox, api)".into());
    }
    for a in strings(v.get("auth_methods")) {
        if !AUTH_METHODS.contains(&a.as_str()) {
            e.push(format!("auth method `{}` is not one of {}", a, AUTH_METHODS.join(", ")));
        }
    }
    for s in strings(v.get("secret_aliases")) {
        if !valid_alias(&s) {
            e.push(format!("secret alias `{}` must be UPPER_CASE letters, digits and '_' (an alias, never a value)", s.chars().take(20).collect::<String>()));
        }
    }
    for h in strings(v.get("allowed_hosts")) {
        if !valid_host(&h) {
            e.push(format!("host `{}` must be an exact lower-case host name (no scheme, port, path or wildcard)", h.chars().take(60).collect::<String>()));
        }
    }
    match v.get("operations").and_then(|x| x.as_array()) {
        Some(ops) if !ops.is_empty() => {
            for o in ops {
                let oid = o.get("id").and_then(|x| x.as_str()).unwrap_or("");
                if !valid_cap_id(oid) || o.get("effect").and_then(|x| x.as_str()).and_then(Effect::parse).is_none() {
                    e.push(format!("operation `{}` needs a valid id and effect", oid));
                }
            }
        }
        _ => e.push("operations: at least one".into()),
    }
    let t = v.get("timeout_ms").and_then(|x| x.as_i64()).unwrap_or(0);
    if !(1..=600_000).contains(&t) {
        e.push("timeout_ms must be between 1 and 600000".into());
    }
    e
}

fn read(config: &Path, id: &str) -> Result<Value, String> {
    if !valid_id(id) {
        return Err(format!("`{}` is not a valid adapter id", id.chars().take(40).collect::<String>()));
    }
    let t = std::fs::read_to_string(file(config, id)).map_err(|_| format!("no declared adapter `{}` (adapters list shows them)", id))?;
    json::parse(&t).map_err(|e| format!("adapters/{}.json is not valid JSON: {} (not changing anything)", id, e))
}

fn declared(config: &Path) -> Vec<(String, Result<Value, String>)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir(config)) else { return out };
    let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".json")).collect();
    names.sort();
    for n in names {
        let id = n.trim_end_matches(".json").to_string();
        out.push((id.clone(), read(config, &id)));
    }
    out
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {}", p.display(), e))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {}", path.display(), e))
}

fn audit(config: &Path, action: &str, id: &str, changed: &[String], reason: &str, origin: &str) -> Result<(), String> {
    use std::io::Write;
    let rec = Value::obj()
        .with("at", Value::Num(nexdra_resources::registry::now() as f64))
        .with("action", Value::str(action))
        .with("id", Value::str(id))
        .with("changed", arr(changed))
        .with("reason", Value::str(&reason.chars().take(300).collect::<String>()))
        .with("origin", Value::str(origin));
    std::fs::create_dir_all(dir(config)).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir(config).join("audit.jsonl")).map_err(|e| e.to_string())?;
    writeln!(f, "{}", json::to_string(&rec)).map_err(|e| e.to_string())
}

fn need_reason(i: &AdapterInput) -> Result<String, String> {
    let r = i.reason.clone().unwrap_or_default();
    if r.trim().len() < 3 {
        return Err("--reason is required (a few words on why; it goes to the adapters audit log)".into());
    }
    Ok(r)
}

fn origin(i: &AdapterInput) -> Result<String, String> {
    let o = i.origin.clone().unwrap_or_else(|| "user".into());
    if o != "user" && o != "model-draft" {
        return Err("--origin is user or model-draft".into());
    }
    Ok(o)
}

/// The fields of `next` that differ from `prev`, as `field: old -> new` lines (values are declarations: no secret is ever in one).
pub fn diff(prev: &Value, next: &Value) -> Vec<(String, String, String)> {
    let empty = BTreeMap::new();
    let a = prev.as_object().unwrap_or(&empty);
    let b = next.as_object().unwrap_or(&empty);
    let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|k| a.get(*k) != b.get(*k))
        .map(|k| (k.clone(), a.get(k).map(json::to_string).unwrap_or_else(|| "(none)".into()), b.get(k).map(json::to_string).unwrap_or_else(|| "(none)".into())))
        .collect()
}

fn apply(mut v: Value, i: &AdapterInput) -> Result<Value, String> {
    if let Some(d) = &i.description {
        v = v.with("description", Value::str(&d.chars().take(200).collect::<String>()));
    }
    if let Some(s) = &i.resource_types {
        v = v.with("resource_types", arr(&list_of(s)));
    }
    if let Some(s) = &i.auth {
        v = v.with("auth_methods", arr(&list_of(s)));
    }
    if let Some(s) = &i.secrets {
        v = v.with("secret_aliases", arr(&list_of(s)));
    }
    if let Some(s) = &i.hosts {
        v = v.with("allowed_hosts", arr(&list_of(&s.to_ascii_lowercase())));
    }
    if let Some(s) = &i.operations {
        v = v.with("operations", parse_ops(s)?);
    }
    if let Some(s) = &i.timeout_ms {
        v = v.with("timeout_ms", Value::Num(s.trim().parse::<u64>().map_err(|_| "--timeout-ms must be a whole number")? as f64));
    }
    Ok(v)
}

fn summary(v: &Value) -> String {
    let ops = v
        .get("operations")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().map(|o| format!("{} ({})", o.get("id").and_then(|x| x.as_str()).unwrap_or(""), o.get("effect").and_then(|x| x.as_str()).unwrap_or(""))).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    let none = |xs: Vec<String>| if xs.is_empty() { "none".to_string() } else { xs.join(", ") };
    format!(
        "id:            {}\nkind:          declared (user area; no runtime yet, so it stays DRAFT)\ndescription:   {}\nresource types: {}\nauth:          {}\nsecrets:       {} (names only; values are never shown)\nhosts:         {}\noperations:    {}\ntimeout:       {} ms\norigin:        {}\nlast test:     {}\n",
        v.get("id").and_then(|x| x.as_str()).unwrap_or(""),
        v.get("description").and_then(|x| x.as_str()).unwrap_or(""),
        none(strings(v.get("resource_types"))),
        none(strings(v.get("auth_methods"))),
        none(strings(v.get("secret_aliases"))),
        none(strings(v.get("allowed_hosts"))),
        ops,
        v.get("timeout_ms").and_then(|x| x.as_i64()).unwrap_or(0),
        v.get("origin").and_then(|x| x.as_str()).unwrap_or("user"),
        v.get("last_test").and_then(|x| x.as_str()).unwrap_or("never (connection tests need the adapter runtime, not available yet)"),
    )
}

/// One row per adapter, for `list` and for argument completion.
pub fn rows(config: &Path, compiled: &AdapterRegistry) -> Vec<Value> {
    let mut out = Vec::new();
    for (m, enabled) in compiled.list() {
        out.push(
            Value::obj()
                .with("id", Value::str(&m.id))
                .with("kind", Value::str("compiled"))
                .with("status", Value::str(if enabled { "ACTIVE" } else { "DISABLED" }))
                .with("description", Value::str(&m.resource_types.join(", "))),
        );
    }
    for (id, r) in declared(config) {
        let (status, desc) = match &r {
            Ok(v) if validate(v).is_empty() => ("DRAFT".to_string(), v.get("description").and_then(|x| x.as_str()).unwrap_or("").to_string()),
            Ok(v) => ("INVALID".to_string(), validate(v).join("; ")),
            Err(e) => ("INVALID".to_string(), e.clone()),
        };
        out.push(Value::obj().with("id", Value::str(&id)).with("kind", Value::str("declared")).with("status", Value::str(&status)).with("description", Value::str(&desc)));
    }
    out
}

pub fn adapters_command(sub: &str, config: &Path, i: &AdapterInput) -> Result<Value, String> {
    let compiled = AdapterRegistry::new();
    let reply = |text: String| Value::obj().with("type", Value::str("adapters")).with("text", Value::str(&text));
    match sub {
        "" | "list" => {
            let rows = rows(config, &compiled);
            let mut t = String::new();
            if rows.is_empty() {
                t.push_str("No adapters. None is compiled into this host yet, and no adapter is declared.\nDeclare one with: /adapters add (it stays DRAFT: declared adapters have no runtime yet).\n");
            }
            for r in &rows {
                t.push_str(&format!(
                    "{:<24} {:<9} {:<8} {}\n",
                    r.get("id").and_then(|x| x.as_str()).unwrap_or(""),
                    r.get("kind").and_then(|x| x.as_str()).unwrap_or(""),
                    r.get("status").and_then(|x| x.as_str()).unwrap_or(""),
                    r.get("description").and_then(|x| x.as_str()).unwrap_or("")
                ));
            }
            Ok(reply(t).with("adapters", Value::Arr(rows)))
        }
        "show" => {
            let id = i.id.clone().ok_or("adapters show needs an id")?;
            if let Some(m) = compiled.manifest(&id) {
                return Ok(reply(json::to_string(&m.to_json())).with("adapter", m.to_json()));
            }
            let v = read(config, &id)?;
            let problems = validate(&v);
            let mut t = summary(&v);
            if !problems.is_empty() {
                t.push_str(&format!("INVALID: {}\n", problems.join("; ")));
            }
            Ok(reply(t).with("adapter", v))
        }
        "add" => {
            let id = i.id.clone().ok_or("adapters add needs --id")?;
            let origin = origin(i)?;
            if file(config, &id).exists() || compiled.manifest(&id).is_some() {
                return Err(format!("an adapter `{}` already exists: use adapters edit", id));
            }
            let base = Value::obj()
                .with("format_version", Value::Num(FORMAT_VERSION as f64))
                .with("id", Value::str(&id))
                .with("kind", Value::str("declared"))
                .with("version", Value::str("0.1.0"))
                .with("description", Value::str(""))
                .with("resource_types", Value::Arr(vec![]))
                .with("auth_methods", arr(&["none".to_string()]))
                .with("secret_aliases", Value::Arr(vec![]))
                .with("allowed_hosts", Value::Arr(vec![]))
                .with("timeout_ms", Value::Num(30_000.0))
                .with("platforms", arr(&["any".to_string()]))
                .with("origin", Value::str(&origin));
            let v = apply(base, i)?;
            let problems = validate(&v);
            if !problems.is_empty() {
                return Err(format!("not saved: {}", problems.join("; ")));
            }
            if !i.confirm {
                return Ok(reply(format!("Would declare this adapter (nothing written yet; add --confirm to save):\n{}", summary(&v))).with("preview", Value::Bool(true)));
            }
            let reason = need_reason(i)?;
            write_atomic(&file(config, &id), &json::to_string(&v))?;
            audit(config, "add", &id, &[], &reason, &origin)?;
            Ok(reply(format!("Declared `{}` (DRAFT). It grants nothing and contacts nothing; declared adapters have no runtime yet.\n{}", id, summary(&v))))
        }
        "edit" => {
            let id = i.id.clone().ok_or("adapters edit needs --id")?;
            let prev = read(config, &id)?;
            let next = apply(prev.clone(), i)?;
            let d = diff(&prev, &next);
            if d.is_empty() {
                return Ok(reply("Nothing would change.".into()));
            }
            let problems = validate(&next);
            if !problems.is_empty() {
                return Err(format!("not saved: {}", problems.join("; ")));
            }
            let mut t = String::from("Changes:\n");
            for (k, a, b) in &d {
                t.push_str(&format!("  {}: {} -> {}\n", k, a, b));
            }
            if !i.confirm {
                t.push_str("Nothing written yet: run again with --confirm and --reason to save.\n");
                return Ok(reply(t).with("preview", Value::Bool(true)));
            }
            let reason = need_reason(i)?;
            write_atomic(&file(config, &id), &json::to_string(&next))?;
            audit(config, "edit", &id, &d.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), &reason, &origin(i)?)?;
            t.push_str("Saved.\n");
            Ok(reply(t))
        }
        "remove" => {
            let id = i.id.clone().ok_or("adapters remove needs --id")?;
            read(config, &id)?;
            if !i.confirm {
                return Ok(reply(format!("Would remove the declaration `{}` (add --confirm to remove).", id)).with("preview", Value::Bool(true)));
            }
            let reason = need_reason(i)?;
            std::fs::remove_file(file(config, &id)).map_err(|e| e.to_string())?;
            audit(config, "remove", &id, &[], &reason, "user")?;
            Ok(reply(format!("Removed the declaration `{}`.", id)))
        }
        other => Err(format!("unknown adapters command `{}` (list, show, add, edit, remove)", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nx-adapters-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn input(id: &str) -> AdapterInput {
        AdapterInput {
            id: Some(id.into()),
            description: Some("GitHub repositories".into()),
            resource_types: Some("repository".into()),
            auth: Some("api_key".into()),
            secrets: Some("GITHUB_TOKEN".into()),
            hosts: Some("api.github.com".into()),
            operations: Some("repo_read:read_only,issue_create:external_side_effect".into()),
            reason: Some("manage my repos".into()),
            ..Default::default()
        }
    }
    fn text(v: &Value) -> String {
        v.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string()
    }

    #[test]
    fn add_previews_then_saves_a_draft_and_audits_it() {
        let c = tmp("add");
        let p = adapters_command("add", &c, &input("github")).unwrap();
        assert!(text(&p).contains("nothing written yet"));
        assert!(!file(&c, "github").exists());
        let mut i = input("github");
        i.confirm = true;
        adapters_command("add", &c, &i).unwrap();
        let l = adapters_command("list", &c, &AdapterInput::default()).unwrap();
        assert!(text(&l).contains("github") && text(&l).contains("DRAFT"), "{}", text(&l));
        let audit = std::fs::read_to_string(dir(&c).join("audit.jsonl")).unwrap();
        assert!(audit.contains("\"add\"") && audit.contains("manage my repos"));
        assert!(adapters_command("add", &c, &i).unwrap_err().contains("already exists"));
        let _ = std::fs::remove_dir_all(&c);
    }

    #[test]
    fn invalid_aliases_hosts_and_operations_are_refused() {
        let c = tmp("bad");
        let mut i = input("x");
        i.confirm = true;
        i.secrets = Some("ghp_realvalue123".into());
        assert!(adapters_command("add", &c, &i).unwrap_err().contains("secret alias"));
        let mut i = input("x");
        i.hosts = Some("https://*.github.com".into());
        assert!(adapters_command("add", &c, &i).unwrap_err().contains("host"));
        let mut i = input("x");
        i.operations = Some("read:delete_everything".into());
        assert!(adapters_command("add", &c, &i).unwrap_err().contains("effect"));
        let mut i = input("x");
        i.reason = None;
        assert!(adapters_command("add", &c, &i).is_ok(), "a preview needs no reason");
        i.confirm = true;
        assert!(adapters_command("add", &c, &i).unwrap_err().contains("--reason"));
        let _ = std::fs::remove_dir_all(&c);
    }

    #[test]
    fn edit_shows_the_difference_and_writes_only_when_confirmed() {
        let c = tmp("edit");
        let mut i = input("mail");
        i.confirm = true;
        adapters_command("add", &c, &i).unwrap();
        let e = AdapterInput { id: Some("mail".into()), hosts: Some("api.github.com,uploads.github.com".into()), ..Default::default() };
        let p = adapters_command("edit", &c, &e).unwrap();
        assert!(text(&p).contains("allowed_hosts") && text(&p).contains("uploads.github.com"), "{}", text(&p));
        assert!(!std::fs::read_to_string(file(&c, "mail")).unwrap().contains("uploads"));
        let e2 = AdapterInput { confirm: true, reason: Some("uploads too".into()), ..e };
        adapters_command("edit", &c, &e2).unwrap();
        assert!(std::fs::read_to_string(file(&c, "mail")).unwrap().contains("uploads"));
        let show = adapters_command("show", &c, &AdapterInput { id: Some("mail".into()), ..Default::default() }).unwrap();
        assert!(text(&show).contains("GITHUB_TOKEN") && text(&show).contains("DRAFT"));
        let _ = std::fs::remove_dir_all(&c);
    }
}
