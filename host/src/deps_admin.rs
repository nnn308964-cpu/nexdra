//! `nexdra-host deps status|plan|verify|install`: the command-line face of the Dependency Manager
//! (`nexdra_kernel::deps`). `install` runs only with `--approve`, which the terminal interface passes after the user
//! said yes to the exact command shown by `plan`.

use nexdra_kernel::deps::{self, Dependency};
use nexdra_kernel::json::Value;

fn one(id: Option<&str>) -> Result<Dependency, String> {
    let id = id.ok_or("--id is required")?;
    deps::find(id).ok_or_else(|| format!("unknown dependency '{}'", id))
}

pub fn deps_command(sub: &str, id: Option<&str>, approve: bool) -> Result<Value, String> {
    match sub {
        "status" | "" => {
            let items: Vec<Value> = deps::registry().iter().filter(|d| id.is_none_or(|i| i == d.id)).map(|d| deps::status_json(d, &deps::verify(d))).collect();
            Ok(Value::obj().with("type", Value::str("deps")).with("dependencies", Value::Arr(items)))
        }
        "verify" => {
            let d = one(id)?;
            Ok(Value::obj().with("type", Value::str("deps_verify")).with("dependency", deps::status_json(&d, &deps::verify(&d))))
        }
        "plan" => {
            let d = one(id)?;
            let p = deps::plan(&d);
            let mut o = Value::obj().with("type", Value::str("deps_plan")).with("id", Value::str(d.id)).with("affects", Value::str(d.affects)).with("still_works", Value::str(d.still_works));
            o = match p {
                Some(p) => o.with("manager", Value::str(&p.manager)).with("command", Value::str(&p.manual)).with("needs_root", Value::Bool(p.needs_root)).with("automatic", Value::Bool(!p.needs_root)),
                None => o
                    .with("manager", Value::str("none"))
                    .with("command", Value::str(&format!("install '{}' with your system's package manager", d.name)))
                    .with("needs_root", Value::Bool(false))
                    .with("automatic", Value::Bool(false)),
            };
            Ok(o)
        }
        "install" => {
            let d = one(id)?;
            let p = deps::plan(&d).ok_or_else(|| format!("no known package manager here; install '{}' manually", d.name))?;
            let r = deps::install(&d, &p, approve)?;
            Ok(Value::obj()
                .with("type", Value::str("deps_install"))
                .with("ran", Value::str(&r.ran.join(" ")))
                .with("command_ok", Value::Bool(r.exit_ok))
                .with("output_tail", Value::str(&r.output_tail))
                .with("dependency", deps::status_json(&d, &r.verification)))
        }
        _ => Err("usage: nexdra-host deps status|plan|verify|install [--id ID] [--approve]".into()),
    }
}
