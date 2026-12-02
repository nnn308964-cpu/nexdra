//! `nexdra-host resource|secrets|intent …`: management and observability for the Resource Abstraction Layer and the
//! Unified Intent & Routing Engine. Local only: no model is started and no network is used. The command line builds an
//! adapter registry with NO adapters (none ships yet: see docs/FEATURES.md), so a resource can be registered, specified and
//! reviewed here but reaches READY only in a host that registers an adapter for its type; that is reported, not hidden.
//! Secret VALUES are never accepted or shown by any command.

use nexdra_kernel::json::{self, Value};
use nexdra_resources::adapter::AdapterRegistry;
use nexdra_resources::registry::{NewResource, Registry};
use nexdra_resources::usage::{draft_from_text, from_openapi};
use nexdra_resources::UsageSpec;
use std::io::Read;
use std::path::Path;

pub struct Args<'a> {
    pub sub: &'a str,
    pub rest: Vec<String>,
    pub opt: &'a dyn Fn(&str) -> Option<String>,
}

fn id_of(a: &Args, at: usize) -> Result<String, String> {
    a.rest.get(at).cloned().ok_or_else(|| "a resource id is required".to_string())
}

fn line(r: &nexdra_resources::Resource) -> String {
    format!("{:<24} {:<22} {:<12} {}", r.id, r.status.name(), r.rtype, r.name)
}

pub fn resource(state: &Path, a: &Args) -> Result<String, String> {
    let mut reg = Registry::open(state)?;
    let adapters = AdapterRegistry::new();
    let mut o = String::new();
    match a.sub {
        "" | "list" => {
            if reg.list().is_empty() {
                o.push_str("No resources registered. Register one with: resource register <name> --type <type> --auth <method>\n");
            }
            for r in reg.list() {
                o.push_str(&line(r));
                o.push('\n');
            }
        }
        "register" => {
            let name = a.rest.join(" ");
            let alias = (a.opt)("alias").map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
            let id = reg.register(NewResource {
                name,
                aliases: alias,
                rtype: (a.opt)("type").ok_or("--type is required (e.g. mailbox, repository, api, database, or a custom type)")?,
                provider: (a.opt)("provider").unwrap_or_default(),
                description: (a.opt)("description").unwrap_or_default(),
                sensitivity: (a.opt)("sensitivity").unwrap_or_else(|| "internal".into()),
                auth_method: (a.opt)("auth").unwrap_or_else(|| "none".into()),
                scope: (a.opt)("scope").unwrap_or_else(|| "user".into()),
                adapter: (a.opt)("adapter"),
                secret_alias: (a.opt)("secret"),
            })?;
            o.push_str(&format!("Registered `{}` (SPECIFICATION_REQUIRED). It cannot be used until it has a validated, reviewed usage specification: resource usage draft|set|discover {} …\n", id, id));
        }
        "inspect" | "show" => {
            let id = id_of(a, 0)?;
            let r = reg.get(&id).ok_or_else(|| format!("no resource `{}`", id))?;
            o.push_str(&json::to_string(&r.public_json()));
            o.push('\n');
            if reg.spec(&id).is_none() {
                o.push_str("usage specification: MISSING (execution blocked)\n");
            }
        }
        "usage" => {
            let verb = a.rest.first().cloned().unwrap_or_default();
            let id = id_of(a, 1)?;
            match verb.as_str() {
                "show" | "inspect" => match reg.spec(&id) {
                    Some(s) => {
                        o.push_str(&json::to_string(&s.to_json()));
                        o.push('\n');
                    }
                    None => o.push_str("no usage specification (execution blocked)\n"),
                },
                "history" => {
                    for s in reg.spec_history(&id) {
                        o.push_str(&format!("v{} source={} validation={} reviewed={}\n", s.version, s.source_type, s.validation, s.user_reviewed));
                    }
                }
                "set" => {
                    let f = (a.opt)("file").ok_or("--file <spec.json> is required")?;
                    let text = std::fs::read_to_string(&f).map_err(|e| format!("cannot read {}: {}", f, e))?;
                    let spec = UsageSpec::from_json(&json::parse(&text).map_err(|e| format!("not valid JSON: {}", e))?)?;
                    let st = reg.set_spec(&id, spec)?;
                    o.push_str(&format!("specification stored; status {}. Inspect it, then: resource usage review {}\n", st.name(), id));
                }
                "draft" => {
                    let r = reg.get(&id).ok_or_else(|| format!("no resource `{}`", id))?.clone();
                    let text = (a.opt)("text").ok_or("--text \"- operation per line …\" is required")?;
                    let man = match &r.adapter {
                        Some(ad) => adapters.manifest(ad),
                        None => adapters.for_type(&r.rtype).into_iter().next(),
                    };
                    let Some(man) = man else { return Err(format!("no adapter exists for type `{}` in this command line, so a natural-language draft cannot be mapped to real operations; supply a structured specification with `usage set` instead", r.rtype)) };
                    let spec = draft_from_text(&id, &r.description, &r.auth_method, &text, &man);
                    let n = spec.assumptions.len();
                    let st = reg.set_spec(&id, spec)?;
                    o.push_str(&format!("draft stored; status {}; {} statement(s) could not be mapped (see usage show). Review it before it can be used.\n", st.name(), n));
                }
                "discover" => {
                    let f = (a.opt)("file").ok_or("--file <openapi.json> is required (documentation is read as untrusted data)")?;
                    let text = std::fs::read_to_string(&f).map_err(|e| format!("cannot read {}: {}", f, e))?;
                    let r = reg.get(&id).ok_or_else(|| format!("no resource `{}`", id))?.clone();
                    let spec = from_openapi(&id, &json::parse(&text).map_err(|e| format!("not valid JSON: {}", e))?, &f, &r.auth_method)?;
                    let st = reg.set_spec(&id, spec)?;
                    o.push_str(&format!("discovered specification stored; status {}. A discovered specification is not a verified integration; review it.\n", st.name()));
                }
                "review" => {
                    reg.review(&id)?;
                    o.push_str(&format!("reviewed. Next: resource advance {}\n", id));
                }
                other => return Err(format!("unknown usage command `{}`: use show, history, set, draft, discover, review", other)),
            }
        }
        "advance" | "activate" | "enable" | "disable" | "revoke" | "remove" => {
            let id = id_of(a, 0)?;
            match a.sub {
                "advance" => {
                    let st = reg.advance(&id, &adapters)?;
                    o.push_str(&format!("{} — {}\n", st.name(), reg.get(&id).map(|r| r.status_reason.clone()).unwrap_or_default()));
                }
                "activate" => {
                    reg.activate(&id)?;
                    o.push_str("ACTIVE. Every call is still authorized by the rules and permissions.\n");
                }
                "enable" => {
                    let st = reg.enable(&id, &adapters)?;
                    o.push_str(&format!("{}\n", st.name()));
                }
                "disable" => {
                    reg.disable(&id)?;
                    o.push_str("DISABLED. Calls are refused.\n");
                }
                "revoke" => {
                    reg.revoke(&id, &a.rest[1..].join(" "))?;
                    o.push_str("REVOKED. Loaded handles are refused at call time.\n");
                }
                _ => {
                    reg.remove(&id)?;
                    o.push_str("removed. Stored secrets are untouched (revoke them explicitly).\n");
                }
            }
        }
        "audit" => {
            let all = reg.audit_log();
            for v in all.iter().skip(all.len().saturating_sub(40)) {
                o.push_str(&json::to_string(v));
                o.push('\n');
            }
        }
        "adapters" => o.push_str("No adapters are registered in this command line (none ships yet). Adapters are registered by the host that embeds them; see docs/FEATURES.md.\n"),
        "rules" => o.push_str("Resource rules are ordinary rules: category `execute`, pattern `resource:<id>/<capability>` (globs allowed), e.g.\n  nexdra-host rules add --action deny --category execute --pattern 'resource:work-mail/send_message' --reason \"never send mail unattended\"\nExplicit DENY is final.\n"),
        other => return Err(format!("unknown resource command `{}`: use list, register, inspect, usage, advance, activate, enable, disable, revoke, remove, audit, adapters, rules", other)),
    }
    Ok(o)
}

/// Secrets: values are read from STANDARD INPUT only (never from arguments: shell history and process lists), stored
/// encrypted (see resources::secrets::FileVault) and never printed. `list` shows aliases.
pub fn secrets(state: &Path, a: &Args) -> Result<String, String> {
    let vault = nexdra_resources::FileVault::open(state)?;
    use nexdra_resources::SecretStore;
    match a.sub {
        "" | "list" => {
            let al = vault.aliases();
            Ok(if al.is_empty() {
                "No secrets stored. Add one: printf %s \"$VALUE\" | nexdra-host secrets set <alias>\n".to_string()
            } else {
                format!("{}\n(values are never shown)\n", al.join("\n"))
            })
        }
        "set" | "add" => {
            let alias = a.rest.first().ok_or("an alias is required: secrets set <alias> (the value is read from standard input)")?;
            let mut v = String::new();
            std::io::stdin().take(8192).read_to_string(&mut v).map_err(|e| e.to_string())?;
            let v = v.trim_end_matches(['\r', '\n']);
            vault.put(alias, v)?;
            Ok(format!("stored `{}` encrypted. The value was not echoed.\n", alias))
        }
        "revoke" | "remove" => {
            let alias = a.rest.first().ok_or("an alias is required")?;
            Ok(if vault.revoke(alias) { format!("`{}` removed from the vault.\n", alias) } else { format!("no secret `{}`.\n", alias) })
        }
        other => Err(format!("unknown secrets command `{}`: use list, set, revoke", other)),
    }
}

pub fn intent(state: &Path, a: &Args) -> Result<String, String> {
    let conv = match (a.opt)("conversation") {
        Some(c) => c,
        None => nexdra_kernel::tracelog::newest(&nexdra_uire::log::dir(state), &[]).unwrap_or_default(),
    };
    if conv.is_empty() {
        return Ok("No routing decisions recorded yet. Explicit /commands are routed without a model; the intent log fills when the router handles a request.\n".into());
    }
    let events = nexdra_uire::log::read(state, &conv);
    if events.is_empty() {
        return Ok("No routing decisions recorded for this conversation.\n".into());
    }
    let mut o = String::new();
    for e in events.iter().skip(events.len().saturating_sub(40)) {
        o.push_str(&format!(
            "{} {} {}\n",
            e.get("correlation_id").and_then(|v| v.as_str()).unwrap_or("-"),
            e.get("event").and_then(|v| v.as_str()).unwrap_or("?"),
            json::to_string(e.get("data").unwrap_or(&Value::Null))
        ));
    }
    Ok(o)
}
