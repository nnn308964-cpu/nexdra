//! MCP server lifecycle and per-tool permissions, as operations by id (see kernel/src/operations.rs, `mcp.*`).
//!
//! Everything here is a thin layer over code that already exists: installing and removing use the MCP manager
//! (capabilities/mcp/mcp_manager.py), starting and stopping use `ExtensionManager`, and per-tool decisions use the policy store
//! in `nexdra_extensions::mcp_policy`, which `ExternalTool` enforces before every call. Each handler re-reads the real state
//! afterwards and reports THAT, never the call's own return value.
//!
//! Independent state dimensions (one does not imply another): installed, configured, authenticated, active, healthy, mode.
//! Secrets are never handled: a server's credentials are NAMES of environment variables; this module only checks whether they are set.

use nexdra_extensions::mcp_policy::{now_secs, Constraints, Decision, Lifetime, McpGovernance, Provenance, Rule, Scope, Verdict};
use nexdra_extensions::{discover, ExtensionManager};
use nexdra_kernel::dispatch::Dispatcher;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::Principal;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct McpControl {
    pub gov: Arc<McpGovernance>,
    cfg_dir: PathBuf,
    manager_py: PathBuf,
    python: String,
    attached: Mutex<Option<(Arc<ExtensionManager>, Principal)>>,
}

fn text(p: &Value, k: &str) -> String {
    p.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
}
fn strings(p: &Value, k: &str) -> Vec<String> {
    p.get(k).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default()
}
fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars().next().map(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).unwrap_or(false)
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}
fn arr(v: Vec<Value>) -> Value {
    Value::Arr(v)
}
fn strs(v: &[String]) -> Value {
    Value::Arr(v.iter().map(|s| Value::str(s)).collect())
}

impl McpControl {
    pub fn new(gov: Arc<McpGovernance>, cfg_dir: &Path, repo_root: &Path, python: &str) -> Arc<McpControl> {
        Arc::new(McpControl { gov, cfg_dir: cfg_dir.to_path_buf(), manager_py: repo_root.join("capabilities/mcp/mcp_manager.py"), python: python.to_string(), attached: Mutex::new(None) })
    }

    /// Called once the session's extension manager exists.
    pub fn attach(&self, mgr: Arc<ExtensionManager>, launcher: Principal) {
        *self.attached.lock().unwrap_or_else(|e| e.into_inner()) = Some((mgr, launcher));
    }

    fn mgr(&self) -> Result<(Arc<ExtensionManager>, Principal), String> {
        self.attached.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or_else(|| "the extension manager is not running in this session".to_string())
    }

    fn ext_dir(&self) -> PathBuf {
        self.cfg_dir.join("extensions")
    }

    /// Runs the MCP manager (the one implementation) and returns its JSON answer.
    fn manager(&self, args: &[&str]) -> Result<Value, String> {
        let out = std::process::Command::new(&self.python)
            .arg(&self.manager_py)
            .args(args)
            .env("NEXDRA_CONFIG_DIR", &self.cfg_dir)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("cannot run the MCP manager: {}", e))?;
        let v = json::parse(String::from_utf8_lossy(&out.stdout).trim())
            .map_err(|_| format!("the MCP manager gave no answer ({})", String::from_utf8_lossy(&out.stderr).chars().take(200).collect::<String>()))?;
        if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
            return Err(e.to_string());
        }
        Ok(v)
    }

    // ---------------------------------------------------------------- lifecycle record (mode, pending sign-in)

    fn record_path(&self) -> PathBuf {
        self.cfg_dir.join("mcp-servers.json")
    }
    fn records(&self) -> std::collections::BTreeMap<String, Value> {
        std::fs::read_to_string(self.record_path())
            .ok()
            .and_then(|t| json::parse(&t).ok())
            .and_then(|v| v.get("servers").and_then(|s| s.as_object().cloned()))
            .unwrap_or_default()
            .into_iter()
            .collect()
    }
    fn set_record(&self, server: &str, f: impl FnOnce(Value) -> Option<Value>) -> Result<(), String> {
        let _lock = nexdra_kernel::pending::FileLock::take(&self.record_path());
        let mut all = self.records();
        match f(all.get(server).cloned().unwrap_or_else(Value::obj)) {
            Some(v) => {
                all.insert(server.to_string(), v);
            }
            None => {
                all.remove(server);
            }
        }
        let body = json::to_string(&Value::obj().with("servers", Value::Obj(all.into_iter().collect())));
        std::fs::create_dir_all(&self.cfg_dir).map_err(|e| e.to_string())?;
        let tmp = self.record_path().with_extension("tmp");
        std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, self.record_path()).map_err(|e| e.to_string())
    }
    /// How a server starts: persistent (the default for a server with no record) or on demand.
    pub fn mode_of(&self, server: &str) -> String {
        self.records().get(server).and_then(|r| r.get("mode").and_then(|m| m.as_str()).map(|s| s.to_string())).unwrap_or_else(|| "persistent".into())
    }

    // ---------------------------------------------------------------- state (re-read every time)

    fn manifest(&self, server: &str) -> Option<nexdra_extensions::ExtensionManifest> {
        discover(&self.ext_dir()).0.into_iter().find(|m| m.base.module_id == server && m.base.module_type == "mcp")
    }

    fn oauth_py(&self) -> PathBuf {
        self.manager_py.with_file_name("mcp_oauth.py")
    }
    /// Runs the OAuth helper (the one implementation) and returns its JSON answer.
    fn oauth(&self, args: &[&str]) -> Result<Value, String> {
        let out = std::process::Command::new(&self.python)
            .arg(self.oauth_py())
            .args(args)
            .env("NEXDRA_CONFIG_DIR", &self.cfg_dir)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("cannot run the OAuth helper: {}", e))?;
        let v = json::parse(String::from_utf8_lossy(&out.stdout).trim()).map_err(|_| "the OAuth helper gave no answer".to_string())?;
        match v.get("error").and_then(|e| e.as_str()) {
            Some(e) => Err(e.to_string()),
            None => Ok(v),
        }
    }
    fn is_oauth(m: &nexdra_extensions::ExtensionManifest) -> bool {
        m.mcp.as_ref().map(|d| d.oauth).unwrap_or(false)
    }
    fn oauth_state(&self, server: &str) -> String {
        self.oauth(&["status", server]).ok().and_then(|v| v.get("state").and_then(|s| s.as_str()).map(|s| s.to_string())).unwrap_or_else(|| "none".into())
    }

    fn credential_names(m: &nexdra_extensions::ExtensionManifest) -> Vec<String> {
        let mut v = m.mcp.as_ref().map(|d| d.env.clone()).unwrap_or_default();
        if let Some(b) = m.mcp.as_ref().and_then(|d| d.bearer_env.clone()) {
            if !v.contains(&b) {
                v.push(b);
            }
        }
        v
    }

    fn state_of(&self, server: &str, principal: &str) -> Value {
        let Some(m) = self.manifest(server) else {
            return Value::obj().with("server", Value::str(server)).with("installed", Value::Bool(false));
        };
        let names = Self::credential_names(&m);
        let missing: Vec<String> = names.iter().filter(|n| std::env::var(n).map(|v| v.is_empty()).unwrap_or(true)).cloned().collect();
        let (active, healthy) = match self.mgr() {
            Ok((mg, _)) => (mg.loaded_ids().contains(&server.to_string()), mg.health().iter().find(|(i, _)| i == server).map(|(_, h)| *h)),
            Err(_) => (false, None),
        };
        let rec = self.records().get(server).cloned();
        let pending = rec.as_ref().and_then(|r| r.get("pending_sign_in")).is_some();
        let oauth = Self::is_oauth(&m);
        let oauth_st = if oauth { self.oauth_state(server) } else { String::new() };
        let auth = if oauth {
            match (oauth_st.as_str(), active && healthy == Some(true)) {
                ("signed_in", true) => "verified_this_session",
                ("signed_in", false) => "signed_in_not_verified",
                ("pending", _) => "oauth_waiting_for_the_browser",
                _ => "oauth_not_signed_in",
            }
        } else if names.is_empty() {
            "not_required"
        } else if !missing.is_empty() {
            "credentials_missing"
        } else if active && healthy == Some(true) {
            "verified_this_session"
        } else {
            "credentials_present_not_verified"
        };
        let inv = self.gov.inventory.load(server);
        let rules = self.gov.policy.rules().into_iter().filter(|r| r.server == server && r.revoked_at.is_none()).count();
        let mut v = Value::obj()
            .with("server", Value::str(server))
            .with("installed", Value::Bool(true))
            .with("transport", Value::str(if m.mcp.as_ref().and_then(|d| d.url.as_ref()).is_some() { "streamable-http" } else { "stdio" }))
            .with("configured", Value::Bool(true))
            .with("credential_names", strs(&names))
            .with("credentials_missing", strs(&missing))
            .with("authentication", Value::str(auth))
            .with("active", Value::Bool(active))
            .with("healthy", healthy.map(Value::Bool).unwrap_or(Value::Null))
            .with("mode", Value::str(&self.mode_of(server)))
            .with("sign_in_pending", Value::Bool(pending))
            .with("policy_rules", Value::Num(rules as f64));
        if let Some(i) = inv {
            v = v.with("tool_count", Value::Num(i.tools.len() as f64)).with("inventory_complete", Value::Bool(i.complete)).with("inventory_taken_at", Value::Num(i.discovered_at as f64));
            if let Some(r) = i.incomplete_reason {
                v = v.with("inventory_incomplete_reason", Value::str(&r));
            }
        } else {
            v = v.with("tool_count", Value::Null);
        }
        let _ = principal;
        v
    }

    fn installed_ids(&self) -> Vec<String> {
        let mut v: Vec<String> = discover(&self.ext_dir()).0.into_iter().filter(|m| m.base.module_type == "mcp").map(|m| m.base.module_id).collect();
        v.sort();
        v
    }

    fn targets(&self, p: &Value) -> Result<Vec<String>, String> {
        let named = strings(p, "servers");
        let mut out: Vec<String> = if p.get("all").and_then(|a| a.as_bool()) == Some(true) { self.installed_ids() } else { named };
        let except = strings(p, "except");
        out.retain(|s| !except.contains(s));
        if out.is_empty() {
            return Err("say which servers (servers: [...], or all: true with an optional except: [...])".into());
        }
        for s in &out {
            if !valid_id(s) {
                return Err(format!("'{}' is not a server id", s));
            }
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- operations

    pub fn status(&self, principal: &Principal, p: &Value) -> Result<Value, String> {
        let want = text(p, "server");
        let ids = if want.is_empty() { self.installed_ids() } else { vec![want.clone()] };
        let with_tools = p.get("tools").and_then(|t| t.as_bool()).unwrap_or(false);
        let mut servers = vec![];
        for id in &ids {
            let mut st = self.state_of(id, principal.id());
            if with_tools && st.get("installed").and_then(|i| i.as_bool()) == Some(true) {
                if let Some(inv) = self.gov.inventory.load(id) {
                    let ctx = self.gov.context(principal.id());
                    let tools: Vec<Value> = inv
                        .tools
                        .iter()
                        .map(|t| {
                            let v = self.gov.policy.evaluate_before_call(id, &t.name, &t.schema_hash, &t.effect_hint, &ctx, now_secs());
                            let (decision, rule) = match v {
                                Verdict::Allow { rule } => ("allow", rule),
                                Verdict::Deny { rule, .. } => ("deny", rule),
                                Verdict::Ask { rule } => ("ask", rule),
                                Verdict::NoRule => ("ask (no rule: the person is asked at each call)", String::new()),
                            };
                            let mut j = t.to_json();
                            // The description is the server's own text: shown as data, never as an instruction.
                            if let Value::Obj(m) = &mut j {
                                m.insert("description".into(), Value::str(&t.description.chars().take(300).collect::<String>()));
                                m.insert("description_is_untrusted_server_text".into(), Value::Bool(true));
                                m.remove("input_schema");
                            }
                            j.with("policy", Value::str(decision)).with("policy_rule", Value::str(&rule))
                        })
                        .collect();
                    st = st.with("tools", arr(tools));
                }
            }
            servers.push(st);
        }
        if !want.is_empty() && servers.first().and_then(|s| s.get("installed")).and_then(|i| i.as_bool()) == Some(false) {
            return Err(format!("'{}' is not installed", want));
        }
        Ok(Value::obj().with("servers", arr(servers)).with("verified", Value::Bool(true)).with("note", Value::str("each field is read from the live state now")))
    }

    /// Searches the 500 integration targets (and says honestly which can be installed now). Read-only; nothing is contacted.
    pub fn discover(&self, p: &Value) -> Result<Value, String> {
        let query = text(p, "query");
        let cat = text(p, "category");
        let limit = p.get("limit").and_then(|l| l.as_i64()).unwrap_or(10).clamp(1, 50).to_string();
        let mut a: Vec<String> = vec!["targets".into()];
        if p.get("first_wave").and_then(|f| f.as_bool()) == Some(true) {
            a.push("--first-wave".into());
        }
        if !cat.is_empty() {
            a.extend(["--category".into(), cat]);
        }
        if p.get("registry").and_then(|f| f.as_bool()) == Some(true) {
            a.push("--registry".into());
        }
        a.extend(["--limit".into(), limit]);
        a.extend(query.split_whitespace().map(|w| w.to_string()));
        let refs: Vec<&str> = a.iter().map(|x| x.as_str()).collect();
        let found = self.manager(&refs)?;
        Ok(found.with("verified", Value::Bool(true)))
    }

    pub fn install(&self, p: &Value) -> Result<Value, String> {
        let server = text(p, "server");
        if !valid_id(&server) {
            return Err("give the server id (lowercase letters, digits, - or _)".into());
        }
        let url = text(p, "url");
        let bearer = text(p, "bearer_env");
        let res = if !url.is_empty() {
            let mut a = vec!["add-url", server.as_str(), url.as_str()];
            if !bearer.is_empty() {
                a.extend(["--bearer-env", bearer.as_str()]);
            }
            if p.get("oauth").and_then(|o| o.as_bool()) == Some(true) {
                a.push("--oauth");
            }
            self.manager(&a)?
        } else {
            let mut kv: Vec<String> = vec![];
            if let Some(o) = p.get("params").and_then(|o| o.as_object()) {
                for (k, v) in o {
                    kv.push(format!("{}={}", k, v.as_str().unwrap_or("")));
                }
            }
            let mut a: Vec<&str> = vec!["add", server.as_str()];
            for k in &kv {
                a.extend(["--param", k.as_str()]);
            }
            self.manager(&a)?
        };
        let st = self.state_of(&server, "");
        if st.get("installed").and_then(|i| i.as_bool()) != Some(true) {
            return Err("the manager said it installed the server but it is not found on disk".into());
        }
        let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.install", &server, "installed (not started)", "dispatcher");
        Ok(Value::obj()
            .with("state", st)
            .with("setup", res.get("setup").cloned().unwrap_or(Value::Null))
            .with("caution", res.get("caution").cloned().unwrap_or(Value::Null))
            .with("note", Value::str("installed only: not started, and none of its tools is allowed"))
            .with("verified", Value::Bool(true)))
    }

    pub fn configure(&self, p: &Value) -> Result<Value, String> {
        let server = text(p, "server");
        let name = text(p, "bearer_env");
        if !valid_id(&server) || name.is_empty() {
            return Err("give the server and bearer_env (the NAME of the variable that holds its token, never the token)".into());
        }
        self.manager(&["configure", &server, "--bearer-env", &name])?;
        let m = self.manifest(&server).ok_or("the server is no longer found")?;
        if m.mcp.as_ref().and_then(|d| d.bearer_env.clone()).as_deref() != Some(name.as_str()) {
            return Err("the change was written but reading it back did not show it".into());
        }
        let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.configure", &server, &format!("token variable name set to {}", name), "dispatcher");
        Ok(Value::obj().with("state", self.state_of(&server, "")).with("verified", Value::Bool(true)))
    }

    fn start(&self, server: &str, keep: bool) -> Result<Value, String> {
        let (mgr, launcher) = self.mgr()?;
        let m = self.manifest(server).ok_or_else(|| format!("'{}' is not installed", server))?;
        if Self::is_oauth(&m) && self.oauth_state(server) != "signed_in" {
            return Err(format!("'{}' needs you to sign in first (ask me to open its sign-in)", server));
        }
        let missing: Vec<String> = Self::credential_names(&m).into_iter().filter(|n| std::env::var(n).map(|v| v.is_empty()).unwrap_or(true)).collect();
        if !missing.is_empty() {
            return Err(format!(
                "'{}' needs its credentials first: these variables are not set where Nexdra runs: {}. Set them there (never in the chat), then sign in again",
                server,
                missing.join(", ")
            ));
        }
        if mgr.loaded_ids().contains(&server.to_string()) {
            return if keep { Ok(Value::obj().with("already_active", Value::Bool(true))) } else { Ok(Value::obj().with("already_active", Value::Bool(true)).with("probe_only", Value::Bool(true))) };
        }
        let report = {
            let _g = self.gov.authorize_start(server);
            mgr.load(&m, &launcher)?
        };
        let mut out = Value::obj()
            .with("tools_registered", Value::Num(report.tools.len() as f64))
            .with("tools_skipped", arr(report.skipped.iter().map(|(n, w)| Value::obj().with("tool", Value::str(n)).with("why", Value::str(w))).collect()));
        if let Some((complete, ch)) = &report.inventory {
            out = out.with("inventory_complete", Value::Bool(*complete)).with("inventory_changes", ch.to_json());
        }
        if !report.skipped.is_empty() {
            out = out.with(
                "warning",
                Value::str(&format!("{} of the server's tools cannot be used by Nexdra and were left out (see tools_skipped); they are still in its tool list", report.skipped.len())),
            );
        }
        if !keep {
            mgr.unload(server)?;
        }
        Ok(out)
    }

    pub fn activate(&self, p: &Value) -> Result<Value, String> {
        let servers = self.targets(p)?;
        let (mgr, _) = self.mgr()?;
        let mut results = vec![];
        let mut ok = 0;
        for s in &servers {
            let r = self.start(s, true);
            let live = mgr.loaded_ids().contains(s) && mgr.health().iter().any(|(i, h)| i == s && *h);
            match r {
                Ok(detail) if live => {
                    ok += 1;
                    let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.activate", s, "started; no tool is allowed by this", "dispatcher");
                    results.push(Value::obj().with("server", Value::str(s)).with("active", Value::Bool(true)).with("detail", detail).with("state", self.state_of(s, "")));
                }
                Ok(_) => results.push(Value::obj().with("server", Value::str(s)).with("active", Value::Bool(false)).with("error", Value::str("it started but is not healthy when read back"))),
                Err(e) => results.push(Value::obj().with("server", Value::str(s)).with("active", Value::Bool(false)).with("error", Value::str(&e))),
            }
        }
        if ok == 0 {
            return Err(format!("nothing was activated: {}", json::to_string(&arr(results))));
        }
        Ok(Value::obj()
            .with("results", arr(results))
            .with("activated", Value::Num(ok as f64))
            .with("failed", Value::Num((servers.len() - ok) as f64))
            .with("note", Value::str("activating a server does not allow any of its tools; each tool is still asked about unless the person allowed it"))
            .with("verified", Value::Bool(true)))
    }

    /// Re-reads a running server's tool list now (it restarts the server's connection): reports tools added, removed or changed, and which
    /// earlier allowances no longer apply. A server cannot make this happen on its own; it is run when the person asks.
    pub fn refresh(&self, p: &Value) -> Result<Value, String> {
        let server = text(p, "server");
        let (mgr, launcher) = self.mgr()?;
        if !mgr.loaded_ids().contains(&server) {
            return Err(format!("'{}' is not running; activate it first (starting it also re-reads its tools)", server));
        }
        let m = self.manifest(&server).ok_or_else(|| format!("'{}' is not installed", server))?;
        let before = self.gov.inventory.load(&server);
        mgr.unload(&server)?;
        let report = {
            let _g = self.gov.authorize_start(&server);
            mgr.load(&m, &launcher)?
        };
        let (complete, changes) = report.inventory.clone().ok_or("the server's tool list could not be stored")?;
        let after = self.gov.inventory.load(&server).ok_or("the stored tool list cannot be read back")?;
        // allowances whose tool changed or vanished no longer apply: say which
        let stale: Vec<String> = self
            .gov
            .policy
            .rules()
            .into_iter()
            .filter(|r| r.server == server && r.revoked_at.is_none() && r.decision == Decision::Allow)
            .filter_map(|r| {
                let t = r.tool.clone()?;
                match after.tools.iter().find(|x| x.name == t) {
                    None => Some(format!("{} (tool no longer exists)", t)),
                    Some(x) if r.schema_hash.as_deref().map(|h| h != x.schema_hash).unwrap_or(false) => Some(format!("{} (its description or schema changed)", t)),
                    _ => None,
                }
            })
            .collect();
        let _ = before;
        let _ = nexdra_kernel::acs::audit(
            &self.gov.audit_dir,
            "mcp.refresh",
            &server,
            &format!("added {} removed {} changed {}", changes.added.len(), changes.removed.len(), changes.schema_changed.len()),
            "dispatcher",
        );
        Ok(Value::obj()
            .with("changes", changes.to_json())
            .with("inventory_complete", Value::Bool(complete))
            .with("tool_count", Value::Num(after.tools.len() as f64))
            .with("allowances_no_longer_applying", strs(&stale))
            .with("state", self.state_of(&server, ""))
            .with("verified", Value::Bool(true)))
    }

    pub fn deactivate(&self, p: &Value) -> Result<Value, String> {
        let servers = self.targets(p)?;
        let (mgr, _) = self.mgr()?;
        let mut results = vec![];
        for s in &servers {
            let was = mgr.loaded_ids().contains(s);
            let r = if was { mgr.unload(s) } else { Ok(()) };
            let still = mgr.loaded_ids().contains(s);
            results.push(
                Value::obj()
                    .with("server", Value::str(s))
                    .with("was_active", Value::Bool(was))
                    .with("active_now", Value::Bool(still))
                    .with("error", r.err().map(|e| Value::str(&e)).unwrap_or(Value::Null)),
            );
            if was && !still {
                let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.deactivate", s, "stopped; still installed, permissions kept", "dispatcher");
            }
        }
        let bad = results.iter().filter(|r| r.get("active_now").and_then(|a| a.as_bool()) == Some(true)).count();
        if bad == results.len() {
            return Err(format!("none could be stopped: {}", json::to_string(&arr(results))));
        }
        Ok(Value::obj()
            .with("results", arr(results))
            .with("verified", Value::Bool(true))
            .with("note", Value::str("deactivating keeps the server installed and keeps the per-tool decisions; it only stops it")))
    }

    pub fn set_mode(&self, p: &Value) -> Result<Value, String> {
        let server = text(p, "server");
        let mode = text(p, "mode");
        if !valid_id(&server) || self.manifest(&server).is_none() {
            return Err(format!("'{}' is not installed", server));
        }
        if mode != "persistent" && mode != "on_demand" {
            return Err("mode must be persistent (starts with every session) or on_demand (installed, started only when asked)".into());
        }
        self.set_record(&server, |r| Some(r.with("mode", Value::str(&mode))))?;
        if self.mode_of(&server) != mode {
            return Err("the mode was written but reading it back did not show it".into());
        }
        let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.set_mode", &server, &mode, "dispatcher");
        Ok(Value::obj()
            .with("state", self.state_of(&server, ""))
            .with("verified", Value::Bool(true))
            .with("note", Value::str("the mode changes when the server starts, not what any tool is allowed to do")))
    }

    /// Sign-in for servers whose credentials are environment-variable names. `step` = begin | check. OAuth/PKCE is not built.
    pub fn sign_in(&self, p: &Value) -> Result<Value, String> {
        let server = text(p, "server");
        let m = self.manifest(&server).ok_or_else(|| format!("'{}' is not installed", server))?;
        let names = Self::credential_names(&m);
        if Self::is_oauth(&m) {
            return self.sign_in_oauth(&server, &m, p);
        }
        if names.is_empty() {
            return Ok(Value::obj()
                .with("authentication", Value::str("not_required"))
                .with("note", Value::str("this server declares no credentials. If it needs an account sign-in (OAuth), that is not supported here yet"))
                .with("verified", Value::Bool(true)));
        }
        match text(p, "step").as_str() {
            "begin" => {
                let then = p.get("then_activate").and_then(|t| t.as_bool()).unwrap_or(false);
                self.set_record(&server, |r| Some(r.with("pending_sign_in", Value::obj().with("then_activate", Value::Bool(then)).with("since", Value::Num(now_secs() as f64)))))?;
                let st = self.state_of(&server, "");
                Ok(Value::obj()
                    .with("state", st)
                    .with(
                        "instructions",
                        Value::str(&format!(
                            "Put the credential in the environment variable(s) {} where Nexdra runs, then ask me to check the sign-in. Do not paste it in this chat.",
                            names.join(", ")
                        )),
                    )
                    .with("will_activate_after_check", Value::Bool(then))
                    .with("verified", Value::Bool(true)))
            }
            "check" => {
                let pending = self.records().get(&server).and_then(|r| r.get("pending_sign_in").cloned());
                let then = pending.as_ref().and_then(|p| p.get("then_activate")).and_then(|t| t.as_bool()).unwrap_or(false);
                let probe = self.start(&server, then);
                match probe {
                    Err(e) => Ok(Value::obj()
                        .with("authentication", Value::str("not_verified"))
                        .with("reason", Value::str(&e))
                        .with("still_pending", Value::Bool(pending.is_some()))
                        .with("state", self.state_of(&server, ""))
                        .with("verified", Value::Bool(true))),
                    Ok(detail) => {
                        self.set_record(&server, |r| {
                            let mut r = r;
                            if let Value::Obj(o) = &mut r {
                                o.remove("pending_sign_in");
                            }
                            Some(r)
                        })?;
                        let _ = nexdra_kernel::acs::audit(
                            &self.gov.audit_dir,
                            "mcp.sign_in_verified",
                            &server,
                            if then { "verified; activated as asked" } else { "verified; left inactive as asked" },
                            "dispatcher",
                        );
                        Ok(Value::obj()
                            .with("authentication", Value::str("verified"))
                            .with("activated", Value::Bool(then))
                            .with("detail", detail)
                            .with("state", self.state_of(&server, ""))
                            .with("verified", Value::Bool(true)))
                    }
                }
            }
            _ => Err("step must be begin or check".into()),
        }
    }

    /// OAuth: `begin` returns the address the person opens (a one-shot listener on this computer receives the redirect); `check` verifies for real.
    fn sign_in_oauth(&self, server: &str, m: &nexdra_extensions::ExtensionManifest, p: &Value) -> Result<Value, String> {
        let url = m.mcp.as_ref().and_then(|d| d.url.clone()).ok_or("this server has no address")?;
        match text(p, "step").as_str() {
            "begin" => {
                let then = p.get("then_activate").and_then(|t| t.as_bool()).unwrap_or(false);
                let r = self.oauth(&["begin", server, &url])?;
                self.set_record(server, |rec| Some(rec.with("pending_sign_in", Value::obj().with("then_activate", Value::Bool(then)).with("since", Value::Num(now_secs() as f64)))))?;
                let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.sign_in_begin", server, "OAuth sign-in started; the address was given to the person", "dispatcher");
                Ok(Value::obj()
                    .with("authorize_url", r.get("authorize_url").cloned().unwrap_or(Value::Null))
                    .with("instructions", Value::str("Open this address in your browser, sign in and approve. The page that opens afterwards says when it is done; then ask me to check the sign-in. Nothing needs to be pasted here."))
                    .with("expires_in_seconds", r.get("expires_in").cloned().unwrap_or(Value::Null))
                    .with("will_activate_after_check", Value::Bool(then))
                    .with("state", self.state_of(server, ""))
                    .with("verified", Value::Bool(true)))
            }
            "check" => {
                let pending = self.records().get(server).and_then(|r| r.get("pending_sign_in").cloned());
                let then = pending.as_ref().and_then(|p| p.get("then_activate")).and_then(|t| t.as_bool()).unwrap_or(false);
                match self.start(server, then) {
                    Err(e) => Ok(Value::obj()
                        .with("authentication", Value::str("not_verified"))
                        .with("reason", Value::str(&e))
                        .with("still_pending", Value::Bool(pending.is_some()))
                        .with("state", self.state_of(server, ""))
                        .with("verified", Value::Bool(true))),
                    Ok(detail) => {
                        self.set_record(server, |r| {
                            let mut r = r;
                            if let Value::Obj(o) = &mut r {
                                o.remove("pending_sign_in");
                            }
                            Some(r)
                        })?;
                        let _ = nexdra_kernel::acs::audit(
                            &self.gov.audit_dir,
                            "mcp.sign_in_verified",
                            server,
                            if then { "OAuth verified; activated as asked" } else { "OAuth verified; left inactive as asked" },
                            "dispatcher",
                        );
                        Ok(Value::obj()
                            .with("authentication", Value::str("verified"))
                            .with("activated", Value::Bool(then))
                            .with("detail", detail)
                            .with("state", self.state_of(server, ""))
                            .with("verified", Value::Bool(true)))
                    }
                }
            }
            _ => Err("step must be begin or check".into()),
        }
    }

    pub fn disconnect(&self, p: &Value) -> Result<Value, String> {
        let server = text(p, "server");
        if self.manifest(&server).is_none() {
            return Err(format!("'{}' is not installed", server));
        }
        self.deactivate(&Value::obj().with("servers", strs(std::slice::from_ref(&server))))?;
        let mut provider = Value::Null;
        if self.manifest(&server).as_ref().map(Self::is_oauth).unwrap_or(false) {
            provider = self.oauth(&["forget", &server])?;
            if self.oauth_state(&server) != "none" {
                return Err("the sign-in was forgotten but it still reads as present".into());
            }
        }
        self.set_record(&server, |r| {
            let mut r = r;
            if let Value::Obj(o) = &mut r {
                o.remove("pending_sign_in");
            }
            Some(r)
        })?;
        let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.disconnect", &server, "stopped and sign-in forgotten; still installed", "dispatcher");
        let note = Value::str(if matches!(provider, Value::Null) {
            "Nexdra never stored the credential, so there is nothing to delete here; to revoke it fully, remove it where you created it (and unset the variable)"
        } else {
            "the stored sign-in was deleted from this computer (and revoked at the provider when it offers that); the server stays installed"
        });
        Ok(Value::obj().with("oauth", provider).with("state", self.state_of(&server, "")).with("note", note).with("verified", Value::Bool(true)))
    }

    pub fn uninstall(&self, p: &Value) -> Result<Value, String> {
        let server = text(p, "server");
        if !valid_id(&server) || self.manifest(&server).is_none() {
            return Err(format!("'{}' is not installed", server));
        }
        if let Ok((mgr, _)) = self.mgr() {
            if mgr.loaded_ids().contains(&server) {
                mgr.unload(&server)?;
            }
        }
        self.manager(&["remove", &server])?;
        if self.manifest(&server).is_some() {
            return Err("it was removed but is still found on disk".into());
        }
        // Nothing stale may survive: the stored tool list, every decision about its tools, and the lifecycle record.
        self.gov.inventory.remove(&server);
        let revoked = self.gov.policy.revoke(None, Some(&server), None, now_secs())?.len();
        self.set_record(&server, |_| None)?;
        let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.uninstall", &server, &format!("removed; {} decision(s) about its tools revoked", revoked), "dispatcher");
        Ok(Value::obj().with("uninstalled", Value::str(&server)).with("rules_revoked", Value::Num(revoked as f64)).with("verified", Value::Bool(true)))
    }

    // ---------------------------------------------------------------- per-tool decisions

    fn scope_from(&self, p: &Value, principal: &Principal) -> Result<Scope, String> {
        match text(p, "scope").as_str() {
            "" | "project" => Ok(Scope::Project(self.gov.project.clone())),
            "global" => Ok(Scope::Global),
            "session" => Ok(Scope::Session(self.gov.session.clone())),
            "task" => Ok(Scope::Principal(principal.id().to_string())),
            o => Err(format!("scope '{}' is not one of project, session, task, global", o)),
        }
    }
    fn lifetime_from(p: &Value) -> Result<Lifetime, String> {
        if p.get("once").and_then(|o| o.as_bool()) == Some(true) {
            return Ok(Lifetime::Once { used: false });
        }
        match p.get("duration_seconds").and_then(|d| d.as_i64()) {
            Some(s) if s > 0 && s <= 90 * 86400 => Ok(Lifetime::Until(now_secs() + s as u64)),
            Some(_) => Err("duration_seconds must be between 1 and 90 days".into()),
            None => Ok(Lifetime::Persistent),
        }
    }
    fn constraints_from(p: &Value) -> Constraints {
        let c = p.get("constraints");
        Constraints {
            resources: c
                .and_then(|c| c.get("resources"))
                .and_then(|r| r.as_object())
                .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default())).collect())
                .unwrap_or_default(),
            forbid_args: c.map(|c| strings(c, "forbid_args")).unwrap_or_default(),
        }
    }

    pub fn tool_allow(&self, principal: &Principal, p: &Value) -> Result<Value, String> {
        let server = text(p, "server");
        let tools = strings(p, "tools");
        if tools.is_empty() {
            return Err("name the exact tools to allow (tools: [...]); allowing a server or a kind of tool is not possible".into());
        }
        let inv = self.gov.inventory.load(&server).ok_or_else(|| format!("no tool list is stored for '{}': activate it once first so its tools can be listed", server))?;
        let (scope, life, cons) = (self.scope_from(p, principal)?, Self::lifetime_from(p)?, Self::constraints_from(p));
        let instruction: String = text(p, "instruction").chars().take(300).collect();
        let mut made = vec![];
        for t in &tools {
            let rec = inv.tools.iter().find(|r| &r.name == t).ok_or_else(|| format!("'{}' is not a tool of '{}' in its stored list", t, server))?;
            let rule = Rule {
                id: String::new(),
                server: server.clone(),
                tool: Some(t.clone()),
                effect_group: None,
                decision: Decision::Allow,
                scope: scope.clone(),
                lifetime: life.clone(),
                constraints: cons.clone(),
                schema_hash: Some(rec.schema_hash.clone()),
                provenance: Provenance { by: "person (approved in chat)".into(), at: now_secs(), instruction: instruction.clone() },
                revoked_at: None,
            };
            made.push(self.gov.policy.add(rule)?);
        }
        let live = self.gov.policy.rules();
        if !made.iter().all(|m| live.iter().any(|r| r.id == m.id && r.revoked_at.is_none())) {
            return Err("the rules were written but reading them back did not show them all".into());
        }
        for m in &made {
            let _ = nexdra_kernel::acs::audit(
                &self.gov.audit_dir,
                "mcp.tool_allow",
                &format!("{}::{}", server, m.tool.clone().unwrap_or_default()),
                &format!("rule {} scope {}", m.id, m.scope.label()),
                "dispatcher",
            );
        }
        Ok(Value::obj()
            .with("rules", arr(made.iter().map(|r| r.to_json()).collect()))
            .with("applies_to", Value::str(&scope.label()))
            .with("note", Value::str("this removes only the per-call question for these tools; it never goes beyond what the permission system and the server's own account allow, and it stops applying if a tool's description or schema changes"))
            .with("verified", Value::Bool(true)))
    }

    pub fn tool_restrict(&self, principal: &Principal, p: &Value) -> Result<Value, String> {
        let server = text(p, "server");
        let decision = Decision::parse(&text(p, "decision")).filter(|d| *d != Decision::Allow).ok_or("decision must be deny or ask")?;
        let tools = strings(p, "tools");
        let group = text(p, "effect_group");
        let whole = p.get("all_tools").and_then(|a| a.as_bool()) == Some(true);
        if tools.is_empty() && group.is_empty() && !whole {
            return Err("say which tools (tools: [...]), a group (effect_group: read|destructive|unknown) or all_tools: true".into());
        }
        if self.gov.inventory.load(&server).is_none() && self.manifest(&server).is_none() {
            return Err(format!("'{}' is not installed", server));
        }
        let (scope, life, cons) = (self.scope_from(p, principal)?, Self::lifetime_from(p)?, Self::constraints_from(p));
        let instruction: String = text(p, "instruction").chars().take(300).collect();
        let mk = |tool: Option<String>, g: Option<String>| Rule {
            id: String::new(),
            server: server.clone(),
            tool,
            effect_group: g,
            decision,
            scope: scope.clone(),
            lifetime: life.clone(),
            constraints: cons.clone(),
            schema_hash: None,
            provenance: Provenance { by: "person (approved in chat)".into(), at: now_secs(), instruction: instruction.clone() },
            revoked_at: None,
        };
        let mut made = vec![];
        if whole {
            made.push(self.gov.policy.add(mk(None, None))?);
        }
        if !group.is_empty() {
            if !["read", "destructive", "unknown"].contains(&group.as_str()) {
                return Err("effect_group must be read, destructive or unknown".into());
            }
            made.push(self.gov.policy.add(mk(None, Some(group)))?);
        }
        for t in &tools {
            made.push(self.gov.policy.add(mk(Some(t.clone()), None))?);
        }
        let live = self.gov.policy.rules();
        if !made.iter().all(|m| live.iter().any(|r| r.id == m.id && r.revoked_at.is_none())) {
            return Err("the rules were written but reading them back did not show them all".into());
        }
        let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.tool_restrict", &server, &format!("{} rule(s) {}", made.len(), decision.name()), "dispatcher");
        Ok(Value::obj().with("rules", arr(made.iter().map(|r| r.to_json()).collect())).with("verified", Value::Bool(true)))
    }

    /// Removes allow and ask rules (reducing what is pre-approved). Denials are kept: lifting a denial widens authority and is the person's own command.
    pub fn tool_revoke(&self, p: &Value) -> Result<Value, String> {
        let id = text(p, "rule_id");
        let server = text(p, "server");
        let tool = text(p, "tool");
        if id.is_empty() && server.is_empty() {
            return Err("give a rule_id, or the server (and tool) whose allowances to take back".into());
        }
        let live: Vec<Rule> = self
            .gov
            .policy
            .rules()
            .into_iter()
            .filter(|r| r.revoked_at.is_none() && (if id.is_empty() { r.server == server && (tool.is_empty() || r.tool.as_deref() == Some(tool.as_str())) } else { r.id == id }))
            .collect();
        let (deny, rest): (Vec<Rule>, Vec<Rule>) = live.into_iter().partition(|r| r.decision == Decision::Deny);
        let mut done = vec![];
        for r in &rest {
            done.extend(self.gov.policy.revoke(Some(&r.id), None, None, now_secs())?);
        }
        let after = self.gov.policy.rules();
        if done.iter().any(|d| after.iter().any(|r| &r.id == d && r.revoked_at.is_none())) {
            return Err("a rule was revoked but reading it back shows it still active".into());
        }
        if !done.is_empty() {
            let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.tool_revoke", if server.is_empty() { &id } else { &server }, &format!("{} rule(s) revoked", done.len()), "dispatcher");
        }
        if done.is_empty() && deny.is_empty() {
            return Err("no active rule matches".into());
        }
        Ok(Value::obj()
            .with("revoked", strs(&done))
            .with("denials_kept", strs(&deny.iter().map(|r| r.id.clone()).collect::<Vec<_>>()))
            .with("note", Value::str("denials are kept here; to lift one use mcp.tool_unrestrict, which asks the person again"))
            .with("verified", Value::Bool(true)))
    }
}

impl McpControl {
    /// Lifts denials (and ask rules) by rule id, or every denial of a server / tool. The tool does NOT become allowed: it goes back to being
    /// asked about, unless another denial still covers it, which is reported. The result is re-read from the policy, not assumed.
    pub fn tool_unrestrict(&self, principal: &Principal, p: &Value) -> Result<Value, String> {
        let id = text(p, "rule_id");
        let server = text(p, "server");
        let tool = text(p, "tool");
        if id.is_empty() && server.is_empty() {
            return Err("give a rule_id, or the server (and tool) whose denial to lift".into());
        }
        let hit: Vec<Rule> = self
            .gov
            .policy
            .rules()
            .into_iter()
            .filter(|r| {
                r.revoked_at.is_none()
                    && r.decision != Decision::Allow
                    && (if id.is_empty() { r.server == server && (tool.is_empty() || r.tool.as_deref() == Some(tool.as_str())) } else { r.id == id })
            })
            .collect();
        if hit.is_empty() {
            return Err("no active denial or ask rule matches".into());
        }
        let mut lifted = vec![];
        for r in &hit {
            lifted.extend(self.gov.policy.revoke(Some(&r.id), None, None, now_secs())?);
        }
        let after = self.gov.policy.rules();
        if lifted.iter().any(|l| after.iter().any(|r| &r.id == l && r.revoked_at.is_none())) {
            return Err("a denial was lifted but reading it back shows it still active".into());
        }
        let mut now = vec![];
        let mut seen = std::collections::BTreeSet::new();
        for r in &hit {
            let srv = r.server.clone();
            let names: Vec<String> = match &r.tool {
                Some(t) => vec![t.clone()],
                None => self.gov.inventory.load(&srv).map(|i| i.tools.iter().map(|t| t.name.clone()).collect()).unwrap_or_default(),
            };
            for n in names {
                if !seen.insert(format!("{}::{}", srv, n)) {
                    continue;
                }
                let rec = self.gov.inventory.load(&srv).and_then(|i| i.tools.into_iter().find(|t| t.name == n));
                let (h, e) = rec.map(|t| (t.schema_hash, t.effect_hint)).unwrap_or_default();
                let v = self.gov.policy.evaluate_before_call(&srv, &n, &h, &e, &self.gov.context(principal.id()), now_secs());
                let (d, why) = match v {
                    Verdict::Deny { rule, .. } => ("still denied", rule),
                    Verdict::Allow { rule } => ("allowed", rule),
                    Verdict::Ask { rule } => ("ask", rule),
                    Verdict::NoRule => ("ask (no rule: the person is asked at each call)", String::new()),
                };
                now.push(Value::obj().with("tool", Value::str(&format!("{}::{}", srv, n))).with("now", Value::str(d)).with("rule", Value::str(&why)));
            }
        }
        let _ = nexdra_kernel::acs::audit(&self.gov.audit_dir, "mcp.tool_unrestrict", if server.is_empty() { &id } else { &server }, &format!("{} rule(s) lifted", lifted.len()), "dispatcher");
        Ok(Value::obj()
            .with("lifted", strs(&lifted))
            .with("tools_now", arr(now))
            .with("note", Value::str("lifting a denial does not allow the tool: it is asked about again unless you also allow it"))
            .with("verified", Value::Bool(true)))
    }
}

pub fn register(d: &Dispatcher, c: &Arc<McpControl>) -> Result<Vec<&'static str>, String> {
    macro_rules! reg {
        ($id:expr, $c:ident, |$p:ident, $v:ident| $body:expr) => {{
            let $c = c.clone();
            d.register($id, Box::new(move |$p, $v| $body))?;
        }};
    }
    reg!("mcp.discover", c, |_pr, v| c.discover(v));
    reg!("mcp.status", c, |pr, v| c.status(pr, v));
    reg!("mcp.install", c, |_pr, v| c.install(v));
    reg!("mcp.configure", c, |_pr, v| c.configure(v));
    reg!("mcp.sign_in", c, |_pr, v| c.sign_in(v));
    reg!("mcp.activate", c, |_pr, v| c.activate(v));
    reg!("mcp.refresh", c, |_pr, v| c.refresh(v));
    reg!("mcp.deactivate", c, |_pr, v| c.deactivate(v));
    reg!("mcp.set_mode", c, |_pr, v| c.set_mode(v));
    reg!("mcp.disconnect", c, |_pr, v| c.disconnect(v));
    reg!("mcp.uninstall", c, |_pr, v| c.uninstall(v));
    reg!("mcp.tool_allow", c, |pr, v| c.tool_allow(pr, v));
    reg!("mcp.tool_restrict", c, |pr, v| c.tool_restrict(pr, v));
    reg!("mcp.tool_unrestrict", c, |pr, v| c.tool_unrestrict(pr, v));
    reg!("mcp.tool_revoke", c, |_pr, v| c.tool_revoke(v));
    Ok(vec![
        "mcp.discover",
        "mcp.status",
        "mcp.install",
        "mcp.configure",
        "mcp.sign_in",
        "mcp.activate",
        "mcp.refresh",
        "mcp.deactivate",
        "mcp.set_mode",
        "mcp.disconnect",
        "mcp.uninstall",
        "mcp.tool_allow",
        "mcp.tool_restrict",
        "mcp.tool_unrestrict",
        "mcp.tool_revoke",
    ])
}
