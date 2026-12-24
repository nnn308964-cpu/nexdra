//! Extension manager: loads, unloads and reloads extensions while the runtime is running.
//! Starting an extension process requires an EXECUTE decision from the permission engine (so an
//! interpreter start is never silent); the tools it registers go through the normal Executor, so
//! every call is authorized by the kernel. Nothing here changes the kernel's rules.

use crate::hooks::{ExternalHook, HookEvent, HookRegistry};
use crate::host::{ExtensionHost, ExternalTool, ToolGovernance};
use crate::mcp_policy::{now_secs, Changes, Inventory, McpGovernance, ToolRecord};
use crate::manifest::{ExtensionManifest, ToolDecl};
use nexdra_kernel::acs::CapabilityKind;
use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{PermissionEngine, Principal};
use nexdra_kernel::process::{ModuleProcess, SpawnSpec};
use nexdra_kernel::registry::ModuleRegistry;
use nexdra_tool_runtime::Executor;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Loaded {
    host: Arc<ExtensionHost>,
    manifest: ExtensionManifest,
    tool_ids: Vec<String>,
    /// The ACS capability kind this extension offers (`service.<id>`), if it was registered.
    acs_kind: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LoadReport {
    pub module_id: String,
    pub tools: Vec<String>,
    /// Tools the extension offered but that were not registered, with the reason.
    pub skipped: Vec<(String, String)>,
    pub hooks: usize,
    /// MCP servers: what the stored tool inventory gained, lost or changed with this listing, and whether the listing was complete.
    pub inventory: Option<(bool, Changes)>,
}

/// Variables passed to every MCP server process so that `npx`, `uvx` and similar launchers can find their caches and
/// the system. No credentials are in this list: a server's own secrets come only from its manifest's `env` names.
const MCP_RUNTIME_ENV: [&str; 14] =
    ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "ComSpec", "PATHEXT", "windir", "SystemDrive", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "LANG"];

pub struct ExtensionManager {
    exec: Arc<Executor>,
    engine: Arc<PermissionEngine>,
    bus: Arc<EventBus>,
    registry: Arc<ModuleRegistry>,
    hooks: Arc<HookRegistry>,
    mcp_adapter: Option<PathBuf>,
    loaded: Mutex<HashMap<String, Loaded>>,
    governance: Mutex<Option<Arc<McpGovernance>>>,
}

fn sanitize(name: &str) -> String {
    crate::mcp_policy::local_name(name)
}

impl ExtensionManager {
    pub fn new(exec: Arc<Executor>, engine: Arc<PermissionEngine>, bus: Arc<EventBus>, registry: Arc<ModuleRegistry>, hooks: Arc<HookRegistry>, mcp_adapter: Option<PathBuf>) -> ExtensionManager {
        ExtensionManager { exec, engine, bus, registry, hooks, mcp_adapter, loaded: Mutex::new(HashMap::new()), governance: Mutex::new(None) }
    }

    /// Turns on the per-tool policy and the stored tool inventory for MCP servers loaded from now on.
    pub fn set_governance(&self, g: Arc<McpGovernance>) {
        *lock(&self.governance) = Some(g);
    }

    fn emit(&self, t: &str, id: &str, extra: Option<(&str, &str)>) {
        let mut p = Value::obj().with("module_id", Value::str(id));
        if let Some((k, v)) = extra {
            p = p.with(k, Value::str(v));
        }
        let _ = self.bus.publish(Event::new(t, "extension-manager", p));
    }

    pub fn loaded_ids(&self) -> Vec<String> {
        let mut v: Vec<String> = lock(&self.loaded).keys().cloned().collect();
        v.sort();
        v
    }

    pub fn tools_of(&self, id: &str) -> Vec<String> {
        lock(&self.loaded).get(id).map(|l| l.tool_ids.clone()).unwrap_or_default()
    }

    /// (module id, process alive). A dead extension keeps its tools registered but they fail with a clear error until reloaded.
    pub fn health(&self) -> Vec<(String, bool)> {
        let mut v: Vec<(String, bool)> = lock(&self.loaded).iter().map(|(k, l)| (k.clone(), l.host.is_alive())).collect();
        v.sort();
        v
    }

    fn spawn_spec(&self, m: &ExtensionManifest) -> Result<SpawnSpec, String> {
        let ep = m.dir.join(&m.base.entrypoint);
        let canon_dir = m.dir.canonicalize().map_err(|e| format!("extension dir: {}", e))?;
        if m.base.module_type == "mcp" {
            let adapter = self.mcp_adapter.clone().ok_or("no MCP adapter configured")?;
            let d = m.mcp.as_ref().ok_or("missing mcp section")?;
            let mut args = vec![adapter.to_string_lossy().to_string(), "--id".into(), m.base.module_id.clone()];
            if let Some(url) = &d.url {
                args.extend(["--url".into(), url.clone()]);
                if let Some(b) = &d.bearer_env {
                    args.extend(["--bearer-env".into(), b.clone()]); // the NAME only; the adapter reads the value from its environment
                }
                if d.oauth {
                    // the sign-in's token file is <config>/oauth/<id>.token.json; the extension folder is <config>/extensions/<id>
                    let cfg = m.dir.parent().and_then(|p| p.parent()).ok_or("cannot find the config folder for the OAuth sign-in")?;
                    args.extend(["--oauth-dir".into(), cfg.to_string_lossy().to_string(), "--oauth-id".into(), m.base.module_id.clone()]);
                }
            } else {
                args.extend(["--".into(), d.command.clone()]);
                args.extend(d.args.iter().cloned());
            }
            // The server's own variables (named in the manifest) come from the host's environment; a few variables every
            // Node/uv based server needs just to start (home folder, Windows system paths) are passed as well.
            let mut env: Vec<(String, String)> = Vec::new();
            for name in d.env.iter().map(String::as_str).chain(MCP_RUNTIME_ENV.iter().copied()) {
                if let Ok(v) = std::env::var(name) {
                    if !env.iter().any(|(k, _)| k == name) {
                        env.push((name.to_string(), v));
                    }
                }
            }
            return Ok(SpawnSpec { program: nexdra_kernel::pyfind::find_python(None), args, cwd: Some(canon_dir), env });
        }
        let canon_ep = ep.canonicalize().map_err(|e| format!("entrypoint '{}': {}", m.base.entrypoint, e))?;
        if !canon_ep.starts_with(&canon_dir) || !canon_ep.is_file() {
            return Err(format!("entrypoint '{}' is not a file inside the extension directory", m.base.entrypoint));
        }
        let (program, args) = match m.base.runtime.as_str() {
            "python" => (nexdra_kernel::pyfind::find_python(None), vec![canon_ep.to_string_lossy().to_string()]),
            "typescript" => ("node".to_string(), vec![canon_ep.to_string_lossy().to_string()]),
            _ => (canon_ep.to_string_lossy().to_string(), vec![]),
        };
        Ok(SpawnSpec { program, args, cwd: Some(canon_dir), env: vec![] })
    }

    /// Loads an extension. `launcher` is the principal on whose authority the process is started.
    pub fn load(&self, m: &ExtensionManifest, launcher: &Principal) -> Result<LoadReport, String> {
        let id = m.base.module_id.clone();
        if lock(&self.loaded).contains_key(&id) {
            return Err(format!("extension '{}' is already loaded", id));
        }
        let result = self.load_inner(m, launcher);
        if let Err(e) = &result {
            self.emit("extension.load_failed", &id, Some(("error", e)));
        }
        result
    }

    fn load_inner(&self, m: &ExtensionManifest, launcher: &Principal) -> Result<LoadReport, String> {
        let id = m.base.module_id.clone();
        let spec = self.spawn_spec(m)?;
        let mut proc = ModuleProcess::spawn_authorized(&self.engine, launcher, &spec, None).map_err(|e| e.to_string())?;
        let info = proc.handshake(Some(&id), Duration::from_secs(10)).map_err(|e| e.to_string())?;
        let host = ExtensionHost::new(&id, proc);
        let fail = |host: &Arc<ExtensionHost>, msg: String| -> Result<LoadReport, String> {
            host.stop();
            Err(msg)
        };
        let need_method = |name: &str| info.methods.iter().any(|x| x == name);
        if m.base.module_type != "hook" && !need_method("tool.call") {
            return fail(&host, "extension does not implement 'tool.call'".into());
        }
        if !m.hooks.is_empty() && !need_method("hook.run") {
            return fail(&host, "extension declares hooks but does not implement 'hook.run'".into());
        }
        // Tool declarations: from the manifest, or (MCP) from the server, always with the user's permissions.
        let gov = lock(&self.governance).clone();
        let mut inv_result: Option<(bool, Changes)> = None;
        let mut records: HashMap<String, ToolRecord> = HashMap::new();
        let mut decls: Vec<ToolDecl> = m.tools.clone();
        let mut skipped: Vec<(String, String)> = Vec::new();
        if m.base.module_type == "mcp" {
            let d = m.mcp.as_ref().ok_or("missing mcp section")?;
            if !need_method("tools.list") {
                return fail(&host, "MCP adapter does not implement 'tools.list'".into());
            }
            let listed = match host.call("tools.list", Value::obj(), Duration::from_secs(30)) {
                Ok(v) => v,
                Err(e) => return fail(&host, format!("tools.list failed: {}", e)),
            };
            if let Some(g) = &gov {
                let inv = Inventory::from_listing(&id, &listed, "not reported", if d.url.is_some() { "streamable-http" } else { "stdio" }, now_secs());
                let complete = inv.complete;
                match g.inventory.save(&inv) {
                    Ok(changes) => inv_result = Some((complete, changes)),
                    Err(e) => skipped.push(("(inventory)".into(), format!("the tool inventory could not be saved: {}", e))),
                }
                for t in &inv.tools {
                    records.insert(t.name.clone(), t.clone());
                }
            }
            for t in listed.get("tools").and_then(|t| t.as_array()).cloned().unwrap_or_default() {
                let raw_name = t.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
                let name = sanitize(&raw_name);
                if name.is_empty() {
                    skipped.push((raw_name, "invalid name".into()));
                    continue;
                }
                let desc: String = t.get("description").and_then(|x| x.as_str()).unwrap_or("").chars().take(500).collect();
                let Some(schema) = t.get("input_schema").cloned() else {
                    skipped.push((raw_name, "no input schema".into()));
                    continue;
                };
                let skill = d.skills.iter().find(|(n, _)| *n == raw_name || *n == name).map(|(_, p)| p.clone());
                decls.push(ToolDecl {
                    name,
                    description: if desc.is_empty() { raw_name.clone() } else { desc },
                    input_schema: schema,
                    // Unknown effect: assume the worst. Never trust the server's own annotations.
                    read_only: false,
                    paths: vec![],
                    network: d.permissions.iter().any(|p| p == "NETWORK"),
                    side_effects: true,
                    timeout_ms: 30_000,
                    skill,
                    remote_name: if raw_name != sanitize(&raw_name) { Some(raw_name.clone()) } else { None },
                });
            }
        }
        let mut registered: Vec<String> = Vec::new();
        for d in &decls {
            let mut et = ExternalTool::new(m, d, host.clone());
            if let (Some(g), Some(r)) = (&gov, records.get(d.remote_name.as_deref().unwrap_or(&d.name))) {
                et = et.with_governance(ToolGovernance { gov: g.clone(), schema_hash: r.schema_hash.clone(), effect_hint: r.effect_hint.clone() });
            }
            let tool = Arc::new(et);
            let tid = m.tool_id(&d.name);
            let wrapped = self.hooks.wrap(tool);
            match self.exec.register(wrapped) {
                Ok(()) => {
                    self.hooks.mark_wrapped(&tid);
                    registered.push(tid);
                }
                Err(e) => {
                    if m.base.module_type == "mcp" {
                        skipped.push((d.name.clone(), e));
                    } else {
                        for t in &registered {
                            self.exec.unregister(t);
                            self.hooks.forget_wrapped(t);
                        }
                        return fail(&host, format!("cannot register tool '{}': {}", d.name, e));
                    }
                }
            }
        }
        let mut nhooks = 0;
        let mut probes: Vec<Arc<ExternalHook>> = Vec::new();
        for h in &m.hooks {
            let hook = Arc::new(ExternalHook {
                owner: id.clone(),
                event: if h.event == "pre_tool_use" { HookEvent::Pre } else { HookEvent::Post },
                tools: h.tools.clone(),
                host: host.clone(),
                name: h.name.clone(),
                description: h.description.clone(),
                version: m.base.version.clone(),
                skill: h.skill.as_ref().and_then(|rel| crate::host::read_skill(&m.dir, rel, &m.base.version)),
            });
            probes.push(hook.clone());
            self.hooks.add(hook);
            nhooks += 1;
        }
        let rollback = |why: String| -> Result<LoadReport, String> {
            for t in &registered {
                self.exec.unregister(t);
                self.hooks.forget_wrapped(t);
            }
            self.hooks.remove_owner(&id);
            host.stop();
            Err(why)
        };
        // A hook that does not even answer the protocol would block every matching call (fail closed): refuse the whole
        // extension now instead of discovering that on the first tool call.
        for h in &probes {
            if let Err(e) = h.probe() {
                return rollback(e);
            }
        }
        if let Err(e) = self.registry.register_json(&m.raw) {
            return rollback(e);
        }
        if let Err(e) = self.registry.activate(&id) {
            let _ = self.registry.remove(&id);
            return rollback(e);
        }
        let acs_kind = self.register_acs_kind(&id, "", &registered);
        lock(&self.loaded).insert(id.clone(), Loaded { host, manifest: m.clone(), tool_ids: registered.clone(), acs_kind });
        self.emit("extension.loaded", &id, None);
        Ok(LoadReport { module_id: id, tools: registered, skipped, hooks: nhooks, inventory: inv_result })
    }

    /// Offers the extension to ACS as the capability `service.<id>`: category EXTERNAL_SIDE_EFFECT (the person is asked,
    /// since the engine cannot know what an extension does), valid only through this extension's own tools. A failure to
    /// register is not a failure to load: the extension then simply cannot be requested by name.
    fn register_acs_kind(&self, id: &str, description: &str, tools: &[String]) -> Option<String> {
        if tools.is_empty() {
            return None;
        }
        let name = format!("service.{}", sanitize(id).replace('-', "_"));
        let kind = CapabilityKind {
            name: name.clone(),
            category: Some(nexdra_kernel::permissions::Category::ExternalSideEffect),
            bundle: vec![],
            description: format!("Use the tools of the extension '{}'{}", id, if description.is_empty() { String::new() } else { format!(": {}", description) }),
            tools: tools.to_vec(),
        };
        match self.engine.acs_register_kind(kind) {
            Ok(()) => Some(name),
            Err(e) => {
                self.emit("extension.acs_kind_skipped", id, Some(("reason", &e)));
                None
            }
        }
    }

    pub fn unload(&self, id: &str) -> Result<(), String> {
        let l = lock(&self.loaded).remove(id).ok_or_else(|| format!("extension '{}' is not loaded", id))?;
        for t in &l.tool_ids {
            self.exec.unregister(t);
            self.hooks.forget_wrapped(t);
        }
        self.hooks.remove_owner(id);
        if let Some(k) = &l.acs_kind {
            let _ = self.engine.acs_unregister_kind(k);
        }
        l.host.stop();
        let _ = self.registry.deactivate(id);
        let _ = self.registry.remove(id);
        self.emit("extension.unloaded", id, None);
        Ok(())
    }

    /// Unload, re-read the manifest from disk, load again.
    pub fn reload(&self, id: &str, launcher: &Principal) -> Result<LoadReport, String> {
        let dir = lock(&self.loaded).get(id).map(|l| l.manifest.dir.clone()).ok_or_else(|| format!("extension '{}' is not loaded", id))?;
        let fresh = ExtensionManifest::load(&dir)?;
        if fresh.base.module_id != id {
            return Err("manifest module_id changed; unload and load explicitly".into());
        }
        self.unload(id)?;
        self.load(&fresh, launcher)
    }

    pub fn unload_all(&self) {
        for id in self.loaded_ids() {
            let _ = self.unload(&id);
        }
    }
}
