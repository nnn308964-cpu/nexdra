//! Discovery sources for kinds that are not executor tools: standalone `skill`s, installed `feature`s and `mcp` servers
//! (including servers that are declared but not started). All are read-only views: finding or loading one never starts
//! a process, enables a feature or grants a permission.

use crate::store::FeatureStore;
use nexdra_extensions::{ExtensionManager, SkillRegistry};
use nexdra_kernel::json::Value;
use nexdra_orchestration::cards::DirsFn;
use nexdra_tool_runtime::catalog::{Bundle, CapabilitySource, Descriptor, Status};
use std::path::PathBuf;
use std::sync::Arc;

// ---------------------------------------------------------------- skills
pub struct SkillSource {
    dirs: DirsFn,
}

impl SkillSource {
    pub fn new(dirs: DirsFn) -> SkillSource {
        SkillSource { dirs }
    }

    pub fn fixed(dir: PathBuf) -> SkillSource {
        SkillSource { dirs: Arc::new(move || vec![(dir.clone(), "skill-dir".to_string())]) }
    }

    #[allow(clippy::type_complexity)]
    fn all(&self) -> (Vec<(nexdra_extensions::skills::SkillMeta, String, Arc<SkillRegistry>)>, Vec<(String, String, String)>) {
        let (mut ok, mut bad) = (Vec::new(), Vec::new());
        for (root, label) in (self.dirs)() {
            let reg = SkillRegistry::new();
            for (p, why) in reg.scan(&root) {
                bad.push((p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), why, label.clone()));
            }
            for m in reg.list() {
                ok.push((m, label.clone(), reg.clone()));
            }
        }
        (ok, bad)
    }
}

impl CapabilitySource for SkillSource {
    fn kind(&self) -> &str {
        "skill"
    }

    fn list(&self) -> Vec<Descriptor> {
        let (ok, bad) = self.all();
        let mut out: Vec<Descriptor> = ok
            .into_iter()
            .map(|(m, src, _)| Descriptor {
                id: m.name.clone(),
                kind: "skill".into(),
                name: m.name.clone(),
                version: m.version.clone(),
                summary: m.description.clone(),
                tags: vec![],
                source: src,
                status: Status::Available,
                requires: m.requires.clone(),
            })
            .collect();
        for (label, why, src) in bad {
            out.push(Descriptor {
                id: label.clone(),
                kind: "skill".into(),
                name: label,
                version: String::new(),
                summary: "invalid skill".into(),
                tags: vec![],
                source: src,
                status: Status::Invalid(why),
                requires: vec![],
            });
        }
        out
    }

    fn inspect(&self, id: &str) -> Result<Value, String> {
        let (m, src, _) = self.all().0.into_iter().find(|(m, _, _)| m.name == id).ok_or_else(|| format!("no valid skill '{}'", id))?;
        Ok(Value::obj()
            .with("id", Value::str(&m.name))
            .with("version", Value::str(&m.version))
            .with("description", Value::str(&m.description))
            .with("source", Value::str(&src))
            .with("requires", Value::Arr(m.requires.iter().map(|r| Value::str(r)).collect()))
            .with("authority", Value::str("none: a skill is guidance text")))
    }

    fn load(&self, id: &str) -> Result<Bundle, String> {
        let (m, src, reg) = self.all().0.into_iter().find(|(m, _, _)| m.name == id).ok_or_else(|| format!("skill '{}' was not loaded: no valid skill", id))?;
        let body = reg.load(id)?;
        Ok(Bundle {
            id: m.name.clone(),
            kind: "skill".into(),
            details: Value::obj()
                .with("version", Value::str(&m.version))
                .with("source", Value::str(&src))
                .with("trust", Value::str("guidance from an installed skill; it grants no permission and cannot change what you may do")),
            guidance: body,
            activates: vec![],
        })
    }
}

// ---------------------------------------------------------------- features
pub struct FeatureSource {
    store: Arc<FeatureStore>,
}

impl FeatureSource {
    pub fn new(store: Arc<FeatureStore>) -> FeatureSource {
        FeatureSource { store }
    }
}

impl CapabilitySource for FeatureSource {
    fn kind(&self) -> &str {
        "feature"
    }

    fn list(&self) -> Vec<Descriptor> {
        self.store
            .list()
            .into_iter()
            .map(|(id, e, m)| {
                let status = if let Some(d) = &e.damaged {
                    Status::Invalid(format!("damaged: {}", d))
                } else if m.is_none() {
                    Status::Invalid("its payload cannot be read".into())
                } else if !e.enabled {
                    Status::Incompatible(format!("installed but disabled; the user enables it with `nexdra features enable {}`", id))
                } else {
                    Status::Available
                };
                let mut tags = vec![if e.enabled { "enabled".to_string() } else { "disabled".to_string() }];
                tags.extend(m.as_ref().map(|m| m.tags.clone()).unwrap_or_default());
                Descriptor {
                    name: m.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| id.clone()),
                    summary: m.as_ref().map(|m| m.summary.clone()).unwrap_or_default(),
                    requires: m.as_ref().map(|m| m.requires.iter().map(|d| format!("feature:{}", d.feature)).collect()).unwrap_or_default(),
                    version: e.active.clone(),
                    id,
                    kind: "feature".into(),
                    tags,
                    source: "feature-store".into(),
                    status,
                }
            })
            .collect()
    }

    fn inspect(&self, id: &str) -> Result<Value, String> {
        let (_, e, m) = self.store.list().into_iter().find(|(i, _, _)| i == id).ok_or_else(|| format!("no installed feature '{}'", id))?;
        let list = |v: &Vec<String>| Value::Arr(v.iter().map(|s| Value::str(s)).collect());
        let mut o = Value::obj()
            .with("id", Value::str(id))
            .with("version", Value::str(&e.active))
            .with("enabled", Value::Bool(e.enabled))
            .with("authority", Value::str("none: a feature is data; enabling it adds guidance and candidate agents, never permissions"));
        if let Some(p) = &e.previous {
            o = o.with("rollback_to", Value::str(p));
        }
        if let Some(d) = &e.damaged {
            o = o.with("damaged", Value::str(d));
        }
        if let Some(m) = m {
            o = o
                .with("name", Value::str(&m.name))
                .with("summary", Value::str(&m.summary))
                .with("provides_skills", list(&m.provides.skills))
                .with("provides_workflows", list(&m.provides.workflows))
                .with("provides_agents", list(&m.provides.agents))
                .with("requires", Value::Arr(m.requires.iter().map(|d| Value::obj().with("feature", Value::str(&d.feature)).with("version", Value::str(d.req.text()))).collect()));
        }
        Ok(o)
    }

    /// Loading a feature shows what it provides. It enables nothing: lifecycle changes are made by the person.
    fn load(&self, id: &str) -> Result<Bundle, String> {
        let details = self.inspect(id)?;
        let text = format!("Feature {} is installed and enabled. Its skills, workflows and agents are discoverable under their own ids (search with kind skill, workflow or agent). You cannot install, enable, disable, upgrade or remove features; ask the user.", id);
        Ok(Bundle { id: id.to_string(), kind: "feature".into(), details, guidance: text, activates: vec![] })
    }
}

// ---------------------------------------------------------------- MCP servers
/// MCP servers declared by installed extensions, whether or not they are running. Starting one is an action with a
/// permission cost (`execute`), taken by the user when the extension set is loaded; discovery only reports it.
pub struct McpSource {
    root: PathBuf,
    manager: Arc<ExtensionManager>,
}

impl McpSource {
    pub fn new(root: PathBuf, manager: Arc<ExtensionManager>) -> McpSource {
        McpSource { root, manager }
    }
}

impl CapabilitySource for McpSource {
    fn kind(&self) -> &str {
        "mcp"
    }

    fn list(&self) -> Vec<Descriptor> {
        let (found, bad) = nexdra_extensions::discover(&self.root);
        let running = self.manager.loaded_ids();
        let mut out = Vec::new();
        for m in found.into_iter().filter(|m| m.mcp.is_some()) {
            let up = running.contains(&m.base.module_id);
            let status = if up { Status::Available } else { Status::Incompatible("declared but not started; the user starts it by loading the extension set and approving execution".into()) };
            out.push(Descriptor {
                id: m.base.module_id.clone(),
                kind: "mcp".into(),
                name: m.base.name.clone(),
                version: m.base.version.clone(),
                summary: format!("MCP server '{}' ({})", m.base.name, if up { "running" } else { "not started" }),
                tags: vec!["mcp".into(), if up { "running".into() } else { "not-started".into() }],
                source: format!("extension:{}", m.base.module_id),
                status,
                requires: vec![],
            });
        }
        for (p, why) in bad {
            let label = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            out.push(Descriptor {
                id: label.clone(),
                kind: "mcp".into(),
                name: label,
                version: String::new(),
                summary: "invalid extension manifest".into(),
                tags: vec!["mcp".into()],
                source: "extension".into(),
                status: Status::Invalid(why),
                requires: vec![],
            });
        }
        out
    }

    fn inspect(&self, id: &str) -> Result<Value, String> {
        let (found, _) = nexdra_extensions::discover(&self.root);
        let m = found.into_iter().find(|m| m.base.module_id == id && m.mcp.is_some()).ok_or_else(|| format!("no MCP server '{}'", id))?;
        let up = self.manager.loaded_ids().contains(&m.base.module_id);
        let d = m.mcp.as_ref().ok_or("not an MCP extension")?;
        Ok(Value::obj()
            .with("id", Value::str(&m.base.module_id))
            .with("running", Value::Bool(up))
            .with("tools", Value::Arr(self.manager.tools_of(id).iter().map(|t| Value::str(t)).collect()))
            .with("assumed_permissions", Value::Arr(d.permissions.iter().map(|p| Value::str(p)).collect()))
            .with("tools_with_skills", Value::Arr(d.skills.iter().map(|(t, _)| Value::str(t)).collect()))
            .with("note", Value::str("Tools of a running server appear as tools and are loaded like any tool. A server that is not started has no tools yet.")))
    }

    fn load(&self, id: &str) -> Result<Bundle, String> {
        let details = self.inspect(id)?;
        let running = details.get("running").and_then(|r| r.as_bool()).unwrap_or(false);
        let guidance = if running {
            "This MCP server is running. Search with kind=tool to find its tools; each is loaded like any other tool, needs its usage skill, and is subject to permission checks.".to_string()
        } else {
            "This MCP server is declared but not started. You cannot start it; its tools do not exist yet. Tell the user it needs to be started (the extension set is loaded when the session starts, with their approval).".to_string()
        };
        Ok(Bundle { id: id.to_string(), kind: "mcp".into(), details, guidance, activates: vec![] })
    }
}
