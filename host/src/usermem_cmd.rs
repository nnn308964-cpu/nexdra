//! `nexdra-host usermem ...`: the person's view of the persistent memory (status, list, search, add, update, forget,
//! clear, export, import, on, off). It works on the same files the agent run uses; nothing here calls a model.

use nexdra_kernel::json::Value;
use nexdra_memory::user_memory::{looks_secret, Fact, Scope, Status, UserMemory};
use std::path::Path;

#[derive(Default)]
pub struct UserMemInput {
    pub text: Option<String>,
    pub id: Option<String>,
    pub query: Option<String>,
    pub scope: Option<String>,
    pub project: Option<String>,
    pub file: Option<String>,
    pub confirm: bool,
}

fn fact_json(f: &Fact) -> Value {
    Value::obj()
        .with("id", Value::str(&f.id))
        .with("scope", Value::str(f.scope.name()))
        .with("key", Value::str(&f.key))
        .with("value", Value::str(&f.value))
        .with("source", Value::str(&f.source))
        .with("updated_ms", Value::Num(f.updated_ms as f64))
}

fn status_json(op: &str, st: &Status, id: Option<String>) -> Value {
    let mut v = Value::obj().with("type", Value::str("usermem")).with("op", Value::str(op)).with("status", Value::str(st.label())).with("durable", Value::Bool(st.is_durable()));
    if let Status::Failed(m) | Status::Refused(m) = st {
        v = v.with("reason", Value::str(m));
    }
    if let Some(id) = id {
        v = v.with("id", Value::str(&id));
    }
    v
}

pub fn usermem_command(sub: &str, state_dir: &Path, i: &UserMemInput) -> Result<Value, String> {
    let dir = state_dir.join("user_memory");
    let mut mem = UserMemory::open_in(&dir);
    let scope = match i.scope.as_deref() {
        Some(s) => Some(Scope::parse(s).ok_or_else(|| format!("unknown scope '{}': use user, project or episodic", s))?),
        None => None,
    };
    let project = i.project.clone();
    match sub {
        "" | "status" => {
            let count = |s: Scope| mem.all().iter().filter(|f| f.scope == s).count() as f64;
            Ok(Value::obj()
                .with("type", Value::str("usermem"))
                .with("op", Value::str("status"))
                .with("enabled", Value::Bool(mem.enabled))
                .with("file", Value::str(&mem.path().display().to_string()))
                .with("user", Value::Num(count(Scope::User)))
                .with("project", Value::Num(count(Scope::Project)))
                .with("episodic", Value::Num(count(Scope::Episodic)))
                .with("rejected_on_load", Value::Num(mem.rejected_on_load as f64)))
        }
        "list" => {
            Ok(Value::obj().with("type", Value::str("usermem")).with("op", Value::str("list")).with("facts", Value::Arr(mem.list(scope, project.as_deref()).into_iter().map(fact_json).collect())))
        }
        "search" => {
            let q = i.query.clone().ok_or("--query is required")?;
            Ok(Value::obj()
                .with("type", Value::str("usermem"))
                .with("op", Value::str("search"))
                .with("facts", Value::Arr(mem.search(&q, scope, project.as_deref()).into_iter().map(fact_json).collect())))
        }
        "add" => {
            let text = i.text.clone().ok_or("--text is required")?;
            let (sc, key, value) = nexdra_memory::user_memory::detect_explicit(&format!("remember {}", text)).unwrap_or((Scope::User, "note".into(), text.clone()));
            let sc = scope.unwrap_or(sc);
            let proj = if sc == Scope::Project { project.as_deref() } else { None };
            let (st, id) = mem.save(sc, proj, &key, &value, "explicit_user_instruction");
            Ok(status_json("add", &st, id))
        }
        "update" => {
            let id = i.id.clone().ok_or("--id is required")?;
            let text = i.text.clone().ok_or("--text is required")?;
            let f = mem.all().iter().find(|f| f.id == id).cloned().ok_or_else(|| format!("no memory with id {}", id))?;
            if looks_secret(&text) {
                return Ok(status_json("update", &Status::Refused("it looks like a password, key or token".into()), None));
            }
            let (st, id) = mem.save(f.scope, f.project.as_deref(), &f.key, &text, "explicit_user_instruction");
            Ok(status_json("update", &st, id))
        }
        "forget" => {
            let id = i.id.clone().ok_or("--id is required")?;
            let st = mem.forget(&id);
            Ok(status_json("forget", &st, Some(id)))
        }
        "clear" => {
            if !i.confirm {
                return Err("clear removes every saved memory and cannot be undone; repeat with --confirm to do it".into());
            }
            let st = mem.clear();
            Ok(status_json("clear", &st, None))
        }
        "export" => {
            let body = mem.export();
            match &i.file {
                Some(f) => {
                    std::fs::write(f, &body).map_err(|e| format!("cannot write {}: {}", f, e))?;
                    Ok(Value::obj().with("type", Value::str("usermem")).with("op", Value::str("export")).with("file", Value::str(f)))
                }
                None => Ok(Value::obj().with("type", Value::str("usermem")).with("op", Value::str("export")).with("data", Value::str(&body))),
            }
        }
        "import" => {
            let f = i.file.clone().ok_or("--file is required")?;
            let text = std::fs::read_to_string(&f).map_err(|e| format!("cannot read {}: {}", f, e))?;
            let (added, skipped) = mem.import(&text, i.confirm)?;
            Ok(Value::obj().with("type", Value::str("usermem")).with("op", Value::str("import")).with("added", Value::Num(added as f64)).with("skipped", Value::Num(skipped as f64)))
        }
        "on" | "off" => {
            UserMemory::set_enabled_in(&dir, sub == "on")?;
            Ok(Value::obj().with("type", Value::str("usermem")).with("op", Value::str(sub)).with("enabled", Value::Bool(sub == "on")))
        }
        other => Err(format!("unknown memory command '{}': use status, list, search, add, update, forget, clear, export, import, on or off", other)),
    }
}
