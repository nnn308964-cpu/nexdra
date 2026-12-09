//! `nexdra doctor` / `/doctor`: a read-only health check of the RUNNING system (providers, keys, secrets at rest, storage, tools it needs,
//! optional protections). It is local: no model, no provider request, no network. It never prints a key (only whether one is
//! available), never changes anything, and every problem comes with the command that fixes it.
//!
//! This is the in-application counterpart of the Bootloader's `doctor`, which checks the build environment before Nexdra starts.
//! A provider check here means "configured and its key is available", NOT "the provider answers": a live test needs a request and
//! stays a separate, explicit step (`nexdra models`).

use crate::storage;
use crate::userconfig::{self, UserConfig};
use nexdra_kernel::json::Value;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Info,
    Warn,
    Fail,
}

impl Status {
    fn word(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Info => "info",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Check {
    pub id: String,
    pub status: Status,
    pub detail: String,
    pub fix: Option<String>,
}

fn check(id: &str, status: Status, detail: impl Into<String>, fix: Option<&str>) -> Check {
    Check { id: id.to_string(), status, detail: detail.into(), fix: fix.map(String::from) }
}

fn version_of(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").trim().to_string())
}

fn human(bytes: u64) -> String {
    const U: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let (mut v, mut i) = (bytes as f64, 0);
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{} B", bytes)
    } else {
        format!("{:.1} {}", v, U[i])
    }
}

fn state_checks(state: &Path, now: SystemTime, out: &mut Vec<Check>) {
    let probe = state.join(format!(".doctor-{}", std::process::id()));
    match std::fs::create_dir_all(state).and_then(|_| std::fs::write(&probe, b"x")) {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            out.push(check("state_dir", Status::Ok, format!("{} is writable", state.display()), None));
        }
        Err(e) => {
            out.push(check("state_dir", Status::Fail, format!("cannot write to {}: {}", state.display(), e), Some("choose another folder with --state DIR or NEXDRA_STATE, or fix its permissions")))
        }
    }
    let areas = storage::usage(state, now);
    let total: u64 = areas.iter().map(|a| a.bytes).sum();
    let policy = storage::load(state);
    let detail = format!("the state directory holds {}{}", human(total), areas.first().map(|a| format!("; the largest area is {} ({})", a.name, human(a.bytes))).unwrap_or_default());
    if let Some(w) = &policy.warning {
        out.push(check("retention", Status::Warn, format!("{}; {}", detail, w), Some("nexdra storage reset, then set the policy again")));
    } else if !policy.any() && total > (512 << 20) {
        out.push(check(
            "retention",
            Status::Warn,
            format!("{}, and no retention policy is set, so nothing is ever removed", detail),
            Some("nexdra storage set snapshots_days 90   (then nexdra storage prune --apply)"),
        ));
    } else {
        out.push(check("retention", Status::Ok, format!("{}; retention policy: {}", detail, if policy.any() { "set" } else { "none (nothing is removed automatically)" }), None));
    }
    let scrub = nexdra_state::scrub::scrub_state_dir(state, false);
    let secrets: usize = scrub.changed.iter().map(|(_, n)| *n).sum();
    if secrets > 0 {
        out.push(check(
            "saved_secrets",
            Status::Warn,
            format!("{} credential-like value(s) in {} saved file(s) (conversations, checkpoints, task records)", secrets, scrub.changed.len()),
            Some("nexdra redact-saved --apply   (and revoke any key that was really pasted)"),
        ));
    } else {
        out.push(check(
            "saved_secrets",
            Status::Ok,
            format!("no credential-like text in the {} saved file(s) scanned (pattern based: an unusual secret would not be found)", scrub.files_scanned),
            None,
        ));
    }
}

fn provider_checks(cfg: &UserConfig, out: &mut Vec<Check>) {
    let providers = match cfg.providers() {
        Ok(p) => p,
        Err(e) => {
            out.push(check("providers", Status::Fail, format!("the provider list cannot be read: {}", e), Some("nexdra config repair")));
            return;
        }
    };
    let selection = cfg.selection().unwrap_or(None);
    let env_provider = std::env::var("NEXDRA_PROVIDER").ok().filter(|s| !s.is_empty());
    if providers.is_empty() && env_provider.is_none() {
        out.push(check(
            "providers",
            Status::Warn,
            "no model provider is configured",
            Some("nexdra provider add --name NAME --kind openrouter|openai|anthropic|gemini|... (see nexdra provider add --help)"),
        ));
        return;
    }
    out.push(check("providers", Status::Ok, format!("{} provider(s) configured: {}", providers.len(), providers.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")), None));
    match (&selection, &env_provider) {
        (Some(s), _) => out.push(check("selection", Status::Ok, format!("selected: {} / {}", s.provider, s.model), None)),
        (None, Some(p)) => out.push(check("selection", Status::Info, format!("the environment selects provider {} (NEXDRA_PROVIDER)", p), None)),
        (None, None) => out.push(check("selection", Status::Warn, "no model is selected", Some("nexdra model select --provider NAME --model ID"))),
    }
    for p in &providers {
        let key = cfg.key_status(p);
        let selected = selection.as_ref().is_some_and(|s| s.provider == p.name);
        let id = format!("provider:{}", p.name);
        if key.ends_with("(not set)") {
            let st = if selected { Status::Fail } else { Status::Warn };
            out.push(check(
                &id,
                st,
                format!("key unavailable: {}", key),
                Some(&format!("export the variable, or store the key with: printf %s \"$KEY\" | nexdra provider add --name {} --kind {} --key-stdin", p.name, p.kind)),
            ));
        } else if key == "none" && !matches!(p.kind.as_str(), "ollama" | "openai_compat" | "ollama-cloud") && !p.base_url.starts_with("http://127.") && !p.base_url.contains("localhost") {
            out.push(check(&id, Status::Warn, format!("no key is configured for a {} provider", p.kind), Some("add one: nexdra provider add (see --key-env / --key-stdin)")));
        } else if let Err(e) = userconfig::check_url(&p.base_url) {
            out.push(check(&id, Status::Fail, format!("the base URL is not usable: {}", e), None));
        } else if p.base_url.starts_with("http://") && !(p.base_url.contains("//127.") || p.base_url.contains("//localhost") || p.base_url.contains("//[::1]")) && key != "none" {
            out.push(check(&id, Status::Fail, "the endpoint is plain http:// and a key is configured: the network guard refuses to send a key over plain http (use https)".to_string(), None));
        } else {
            out.push(check(&id, Status::Ok, format!("key: {}; endpoint: {}", key, if p.base_url.is_empty() { "built-in" } else { &p.base_url }), None));
        }
    }
    if cfg.dir.join("credentials.json").exists() && !cfg.credentials_encrypted() {
        out.push(check("credentials_at_rest", Status::Warn, "stored provider keys are in a plaintext file (owner-only permissions)", Some("nexdra config encrypt-credentials   (needs OpenSSL 3)")));
    } else if cfg.credentials_encrypted() {
        out.push(check("credentials_at_rest", Status::Ok, "stored provider keys are encrypted (credentials.sealed)", None));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in ["credentials.json", "providers.json"] {
            let path = cfg.dir.join(f);
            if let Ok(m) = std::fs::metadata(&path) {
                if m.permissions().mode() & 0o077 != 0 {
                    out.push(check(
                        &format!("permissions:{}", f),
                        Status::Warn,
                        format!("{} is readable by other users (mode {:o})", path.display(), m.permissions().mode() & 0o777),
                        Some(&format!("chmod 600 {}", path.display())),
                    ));
                }
            }
        }
    }
}

fn tool_checks(out: &mut Vec<Check>) {
    let py = nexdra_kernel::pyfind::find_python(None);
    match version_of(&py, &["--version"]) {
        Some(v) => out.push(check("python", Status::Ok, format!("{} ({})", v, py), None)),
        None => out.push(check("python", Status::Fail, format!("no working Python ({}): the model module cannot start", py), Some("install Python 3, or point NEXDRA_PYTHON at it"))),
    }
    match version_of("node", &["--version"]) {
        Some(v) => out.push(check("node", Status::Ok, format!("node {}", v), None)),
        None => out.push(check("node", Status::Warn, "node was not found: the terminal interface (nexdra) needs it; the host works without it", Some("install Node.js 22 or newer"))),
    }
    match nexdra_kernel::ossl::check(&nexdra_kernel::ossl::binary()) {
        Ok(v) => out.push(check("openssl", Status::Ok, v, None)),
        Err(e) => out.push(check("openssl", Status::Warn, format!("{}; the encrypted secret vault and signed packages need it", e), Some("install OpenSSL 3 (Termux: pkg install openssl-tool)"))),
    }
}

fn protection_checks(cfg: &Option<UserConfig>, out: &mut Vec<Check>) {
    let sb = nexdra_builtin_tools::sandbox::status_value();
    let active = sb.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
    let available = sb.get("available").and_then(|v| v.as_bool()).unwrap_or(false);
    if let Some(e) = sb.get("config_error").and_then(|v| v.as_str()) {
        out.push(check("sandbox", Status::Fail, e.to_string(), Some("set NEXDRA_SANDBOX=off or bwrap")));
    } else if active {
        out.push(check("sandbox", Status::Ok, "shell commands run in the Bubblewrap sandbox", None));
    } else if sb.get("mode").and_then(|v| v.as_str()) == Some("bwrap") {
        out.push(check(
            "sandbox",
            Status::Fail,
            format!("the sandbox is requested but unavailable, so shell commands are refused: {}", sb.get("unavailable_reason").and_then(|v| v.as_str()).unwrap_or("")),
            Some("install bubblewrap, or set NEXDRA_SANDBOX=off"),
        ));
    } else {
        out.push(check(
            "sandbox",
            Status::Info,
            format!("shell commands run with your user's rights (no sandbox{})", if available { "; Bubblewrap is available: export NEXDRA_SANDBOX=bwrap" } else { "" }),
            None,
        ));
    }
    if let Ok(h) = std::env::var("NEXDRA_ALLOW_PRIVATE_HOSTS") {
        if !h.trim().is_empty() {
            out.push(check("network_guard", Status::Info, format!("provider host names allowed to resolve to private addresses: {}", h.trim()), None));
        }
    }
    if let Some(cfg) = cfg {
        let lim = cfg.limits();
        out.push(check("limits", Status::Info, if lim.any() { "request limits are set (nexdra limits)" } else { "no request limits are set" }, None));
    }
}

/// All checks, in the order they are shown.
pub fn run(state: &Path, config_dir: Option<&str>, now: SystemTime) -> Vec<Check> {
    let mut out = Vec::new();
    state_checks(state, now, &mut out);
    let cfg = match UserConfig::locate(config_dir) {
        Ok(c) => Some(c),
        Err(e) => {
            out.push(check("config_dir", Status::Fail, format!("the configuration directory cannot be used: {}", e), Some("pass --config DIR or set NEXDRA_CONFIG_DIR")));
            None
        }
    };
    if let Some(c) = &cfg {
        provider_checks(c, &mut out);
    }
    tool_checks(&mut out);
    protection_checks(&cfg, &mut out);
    let waiting = nexdra_builtin_tools::pending::load(&state.join(nexdra_builtin_tools::pending::FILE), nexdra_builtin_tools::access::now_secs());
    if !waiting.is_empty() {
        out.push(check(
            "pending",
            Status::Warn,
            format!("{} request(s) from the agent are waiting for your decision", waiting.len()),
            Some("nexdra pending list   (then nexdra pending approve ID or reject ID)"),
        ));
    }
    let grants = nexdra_builtin_tools::access::load(&state.join(nexdra_builtin_tools::access::FILE), nexdra_builtin_tools::access::now_secs());
    if !grants.is_empty() {
        let writable = grants.iter().filter(|g| g.write).count();
        out.push(check(
            "access_grants",
            if writable > 0 { Status::Warn } else { Status::Info },
            format!("{} folder(s) outside the workspace are open to the sandboxed shell ({} writable)", grants.len(), writable),
            Some("nexdra access list   (nexdra access revoke PATH, or nexdra access clear, closes them)"),
        ));
    }
    out
}

pub fn to_value(checks: &[Check]) -> Value {
    let count = |s: Status| checks.iter().filter(|c| c.status == s).count() as f64;
    Value::obj()
        .with("type", Value::str("doctor"))
        .with("ok", Value::Bool(!checks.iter().any(|c| c.status == Status::Fail)))
        .with(
            "summary",
            Value::obj()
                .with("ok", Value::Num(count(Status::Ok)))
                .with("info", Value::Num(count(Status::Info)))
                .with("warn", Value::Num(count(Status::Warn)))
                .with("fail", Value::Num(count(Status::Fail))),
        )
        .with(
            "checks",
            Value::Arr(
                checks
                    .iter()
                    .map(|c| {
                        let v = Value::obj().with("id", Value::str(&c.id)).with("status", Value::str(c.status.word())).with("detail", Value::str(&c.detail));
                        match &c.fix {
                            Some(f) => v.with("fix", Value::str(f)),
                            None => v,
                        }
                    })
                    .collect(),
            ),
        )
        .with("note", Value::str("Local check: no provider was contacted. `ok` for a provider means its key is available, not that the provider answers."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-doctor-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn find<'a>(c: &'a [Check], id: &str) -> &'a Check {
        c.iter().find(|x| x.id == id).unwrap_or_else(|| panic!("no check {} in {:?}", id, c.iter().map(|x| &x.id).collect::<Vec<_>>()))
    }

    #[test]
    fn a_fresh_install_is_told_what_to_do_and_nothing_is_changed() {
        let (state, cfg) = (temp("fresh-s"), temp("fresh-c"));
        let before = std::fs::read_dir(&state).unwrap().count();
        let c = run(&state, Some(cfg.to_str().unwrap()), SystemTime::now());
        assert_eq!(find(&c, "state_dir").status, Status::Ok);
        assert_eq!(find(&c, "saved_secrets").status, Status::Ok);
        let p = find(&c, "providers");
        assert_eq!(p.status, Status::Warn);
        assert!(p.fix.as_deref().unwrap().contains("nexdra provider add"));
        assert_eq!(std::fs::read_dir(&state).unwrap().count(), before, "the probe file is removed and nothing else is written");
    }

    #[test]
    fn a_missing_key_of_the_selected_provider_is_a_failure_and_the_key_value_is_never_printed() {
        let (state, cfg) = (temp("key-s"), temp("key-c"));
        let uc = UserConfig::locate(Some(cfg.to_str().unwrap())).unwrap();
        uc.add_provider("mine", "openrouter", None, Some("NEXDRA_DOCTOR_TEST_KEY_VAR"), None).unwrap();
        uc.select("mine", "some/model", true).unwrap();
        let c = run(&state, Some(cfg.to_str().unwrap()), SystemTime::now());
        let p = find(&c, "provider:mine");
        assert_eq!(p.status, Status::Fail, "{:?}", p);
        assert!(p.detail.contains("NEXDRA_DOCTOR_TEST_KEY_VAR") && p.fix.is_some());
        // a key taken from the environment is reported by variable name, its value is never shown
        std::env::set_var("NEXDRA_DOCTOR_TEST_KEY_SET", "value-that-must-not-appear-1234567890");
        uc.add_provider("viaenv", "openrouter", None, Some("NEXDRA_DOCTOR_TEST_KEY_SET"), None).unwrap();
        let c = run(&state, Some(cfg.to_str().unwrap()), SystemTime::now());
        std::env::remove_var("NEXDRA_DOCTOR_TEST_KEY_SET");
        assert!(nexdra_kernel::json::to_string(&to_value(&c)).contains("env:NEXDRA_DOCTOR_TEST_KEY_SET"));
        assert!(!nexdra_kernel::json::to_string(&to_value(&c)).contains("must-not-appear"));
        // a stored key (Unix only: the project refuses to store keys without file permissions) is reported as stored, never shown
        #[cfg(unix)]
        {
            uc.add_provider("other", "openrouter", None, None, Some("sk-test-VALUE-that-must-not-appear-1234567890")).unwrap(); // audit-allow: deliberate fake value
            let c = run(&state, Some(cfg.to_str().unwrap()), SystemTime::now());
            assert!(!nexdra_kernel::json::to_string(&to_value(&c)).contains("must-not-appear"));
            assert!(find(&c, "provider:other").detail.contains("stored"));
        }
    }

    #[test]
    fn a_saved_conversation_with_a_credential_is_flagged_with_the_fix() {
        let (state, cfg) = (temp("sec-s"), temp("sec-c"));
        std::fs::create_dir_all(state.join("checkpoints")).unwrap();
        std::fs::write(state.join("checkpoints").join("c.json"), r#"{"goal":"password=hunter2hunter"}"#).unwrap();
        let c = run(&state, Some(cfg.to_str().unwrap()), SystemTime::now());
        let s = find(&c, "saved_secrets");
        assert_eq!(s.status, Status::Warn);
        assert!(s.fix.as_deref().unwrap().contains("redact-saved"));
        assert!(!s.detail.contains("hunter2"), "the finding is counted, not quoted");
    }

    #[test]
    fn the_summary_counts_and_ok_is_false_only_when_something_failed() {
        let c = vec![check("a", Status::Ok, "x", None), check("b", Status::Warn, "y", Some("do z")), check("c", Status::Info, "z", None)];
        let v = to_value(&c);
        assert_eq!(v.get("ok").and_then(|b| b.as_bool()), Some(true));
        assert_eq!(v.get("summary").and_then(|s| s.get("warn")).and_then(|n| n.as_i64()), Some(1));
        let v = to_value(&[check("a", Status::Fail, "x", None)]);
        assert_eq!(v.get("ok").and_then(|b| b.as_bool()), Some(false));
    }
}
