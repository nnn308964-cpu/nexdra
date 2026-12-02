//! `nexdra-host features ...`: lifecycle of data-only feature packages. These are administrative commands run by the
//! person; there is deliberately no tool for them, so a model can discover features but cannot install, enable,
//! disable, upgrade, roll back or remove one. Every state change is appended to `features/audit.log`.

use nexdra_features::store::FeatureStore;
use nexdra_kernel::json::{self, Value};
use std::io::Write;
use std::path::Path;

fn arr(v: &[String]) -> Value {
    Value::Arr(v.iter().map(|s| Value::str(s)).collect())
}

fn audit(dir: &Path, action: &str, target: &str, outcome: &str) {
    let line = Value::obj()
        .with("at", Value::Num(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as f64).unwrap_or(0.0)))
        .with("action", Value::str(action))
        .with("target", Value::str(target))
        .with("outcome", Value::str(outcome));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("audit.log")) {
        let _ = writeln!(f, "{}", json::to_string(&line));
    }
}

pub fn features_command(sub: &str, config_dir: &Path, id: Option<&str>, path: Option<&str>) -> Result<Value, String> {
    let root = config_dir.join("features");
    let store = FeatureStore::open(&root, env!("CARGO_PKG_VERSION"))?;
    let need_id = || id.ok_or_else(|| "--id is required".to_string());
    let need_path = || path.map(Path::new).ok_or_else(|| "--path is required".to_string());
    let changed = |action: &str, target: &str, r: Result<Vec<String>, String>| -> Result<Value, String> {
        match r {
            Ok(notes) => {
                audit(&root, action, target, "ok");
                Ok(Value::obj().with("type", Value::str("features_changed")).with("action", Value::str(action)).with("target", Value::str(target)).with("notes", arr(&notes)))
            }
            Err(e) => {
                audit(&root, action, target, &format!("refused: {}", e));
                Err(e)
            }
        }
    };
    match sub {
        "list" | "" => {
            let rows: Vec<Value> = store
                .list()
                .into_iter()
                .map(|(id, e, m)| {
                    let mut v = Value::obj().with("id", Value::str(&id)).with("version", Value::str(&e.active)).with("enabled", Value::Bool(e.enabled));
                    if let Some(p) = &e.previous {
                        v = v.with("rollback_to", Value::str(p));
                    }
                    if let Some(d) = &e.damaged {
                        v = v.with("damaged", Value::str(d));
                    }
                    if let Some(m) = m {
                        v = v.with("summary", Value::str(&m.summary)).with("requires", arr(&m.requires.iter().map(|d| format!("{} {}", d.feature, d.req.text())).collect::<Vec<_>>()));
                    }
                    v
                })
                .collect();
            Ok(Value::obj().with("type", Value::str("features")).with("features", Value::Arr(rows)))
        }
        "validate" => match store.validate(need_path()?) {
            Ok(m) => Ok(Value::obj()
                .with("type", Value::str("feature_valid"))
                .with("id", Value::str(&m.id))
                .with("version", Value::str(&m.version.to_string()))
                .with("provides_skills", arr(&m.provides.skills))
                .with("provides_workflows", arr(&m.provides.workflows))
                .with("provides_agents", arr(&m.provides.agents))
                .with("requires", arr(&m.requires.iter().map(|d| format!("{} {}", d.feature, d.req.text())).collect::<Vec<_>>()))),
            Err(p) => Err(format!("invalid feature: {}", p.join("; "))),
        },
        "install" => {
            let p = need_path()?;
            changed("install", &p.display().to_string(), store.install(p))
        }
        "upgrade" => {
            let p = need_path()?;
            changed("upgrade", &p.display().to_string(), store.upgrade(p))
        }
        "enable" => changed("enable", need_id()?, store.enable(need_id()?)),
        "disable" => changed("disable", need_id()?, store.disable(need_id()?)),
        "rollback" => changed("rollback", need_id()?, store.rollback(need_id()?)),
        "remove" => changed("remove", need_id()?, store.remove(need_id()?)),
        "recover" => changed("recover", "store", store.recover()),
        other => Err(format!("unknown features command '{}': use list, validate, install, enable, disable, upgrade, rollback, remove, recover, registry-add, registry-remove, registry-list, registry-index, registry-keygen, search or get", other)),
    }
}

/// Registry commands (local registries only; see `nexdra_features::registry`). `name` is `--id`, `query` is `--query`,
/// `version` is `--version` (a requirement such as `^1.2`), `enable` is `--enable`.
/// `key` is `--key` (a registry's public key PEM), `sign_key` is `--sign-key` (a private key used when publishing an
/// index) and `allow_unsigned` is `--allow-unsigned`.
#[allow(clippy::too_many_arguments)]
pub fn registry_command(
    sub: &str,
    config_dir: &Path,
    name: Option<&str>,
    path: Option<&str>,
    query: Option<&str>,
    version: Option<&str>,
    enable: bool,
    key: Option<&str>,
    sign_key: Option<&str>,
    allow_unsigned: bool,
) -> Result<Value, String> {
    use nexdra_features::registry as reg;
    let root = config_dir.join("features");
    let need_name = || name.ok_or_else(|| "--id is required".to_string());
    let note = |action: &str, target: &str, r: Result<Vec<String>, String>| -> Result<Value, String> {
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        match r {
            Ok(n) => {
                audit(&root, action, target, "ok");
                Ok(Value::obj().with("type", Value::str("features_changed")).with("action", Value::str(action)).with("target", Value::str(target)).with("notes", arr(&n)))
            }
            Err(e) => {
                audit(&root, action, target, &format!("refused: {}", e));
                Err(e)
            }
        }
    };
    match sub {
        "registry-add" => {
            let p = path.ok_or("--path is required")?;
            let n = need_name()?;
            if key.is_none() && !allow_unsigned {
                let e = "a registry needs --key PUBLIC_KEY.pem (its publisher's signing key) so its index can be authenticated; pass --allow-unsigned only for a registry you have inspected yourself (its digests then catch changes but not a malicious publisher)".to_string();
                audit(&root, "registry-add", n, &format!("refused: {}", e));
                return Err(e);
            }
            let r = reg::add_registry_with(&root, n, p, key.map(Path::new)).map(|_| {
                vec![match reg::key_fingerprint(&root, n) {
                    Some(f) => format!("registry '{}' added; index signature verified; key fingerprint {} (compare it with the publisher's)", n, f),
                    None => format!("registry '{}' added as UNSIGNED: its publisher is not authenticated", n),
                }]
            });
            note("registry-add", n, r)
        }
        "registry-remove" => note("registry-remove", need_name()?, reg::remove_registry(&root, need_name()?).map(|_| vec!["registry removed (installed features are unchanged)".to_string()])),
        "registry-list" => {
            let rows: Vec<Value> = reg::load_config(&root)?
                .into_iter()
                .map(|(n, p)| {
                    let k = reg::key_path(&root, &n);
                    let state = match reg::Registry::load_trusted(&n, &p, k.exists().then_some(k.as_path())) {
                        Ok(r) => Value::str(&format!("ok, {} packages, {}", r.entries.len(), if r.signed { "signed" } else { "UNSIGNED" })),
                        Err(e) => Value::str(&format!("unusable: {}", e)),
                    };
                    let mut row = Value::obj().with("name", Value::str(&n)).with("path", Value::str(&p.to_string_lossy())).with("status", state);
                    if let Some(f) = reg::key_fingerprint(&root, &n) {
                        row = row.with("key_fingerprint", Value::str(&f));
                    }
                    row
                })
                .collect();
            Ok(Value::obj().with("type", Value::str("registries")).with("registries", Value::Arr(rows)))
        }
        "registry-index" => {
            let dir = Path::new(path.ok_or("--path is required (a directory of feature directories)")?);
            let v = reg::publish_index(dir, sign_key.map(Path::new))?;
            Ok(Value::obj()
                .with("type", Value::str("registry_index"))
                .with("path", Value::str(&dir.join("index.json").to_string_lossy()))
                .with("signed", Value::Bool(sign_key.is_some()))
                .with("features", v.get("features").cloned().unwrap_or(Value::Arr(vec![]))))
        }
        "registry-keygen" => {
            let (k, p) = reg::keygen(Path::new(path.ok_or("--path is required (a file name prefix, for example ./mykey)")?))?;
            Ok(Value::obj()
                .with("type", Value::str("registry_keypair"))
                .with("private_key", Value::str(&k.to_string_lossy()))
                .with("public_key", Value::str(&p.to_string_lossy()))
                .with("note", Value::str("keep the private key secret (mode 0600); give the public key to the people who add your registry")))
        }
        "search" => {
            let regs = reg::load_all(&root)?;
            let rows: Vec<Value> = reg::search(&regs, query.unwrap_or(""))
                .into_iter()
                .map(|(id, v, from)| Value::obj().with("id", Value::str(&id)).with("version", Value::str(&v.to_string())).with("from", Value::str(&from)))
                .collect();
            Ok(Value::obj().with("type", Value::str("registry_search")).with("results", Value::Arr(rows)))
        }
        "get" => {
            let id = need_name()?;
            let req = nexdra_features::version::Req::parse(version.unwrap_or("*")).map_err(|e| format!("--version: {}", e))?;
            let store = FeatureStore::open(&root, env!("CARGO_PKG_VERSION"))?;
            let regs = reg::load_all(&root)?;
            note(if enable { "get+enable" } else { "get" }, id, reg::install(&store, &regs, id, &req, enable))
        }
        other => Err(format!("unknown registry command '{}'", other)),
    }
}
