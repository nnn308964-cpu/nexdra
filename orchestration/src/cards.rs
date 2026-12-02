//! Agent Cards: optional specialist agents, discovered through the same catalogue as tools. Nothing is built in:
//! with no card installed the Orchestrator is the only agent. A card describes a capability; it cannot grant any.
//!
//! Layout: `<dir>/<id>/agent.json` (+ an optional prompt file named inside it). Required fields: `id`, `name`,
//! `version`, `summary`, `strengths` (strings), `not_for` (strings). Optional: `tags`, `needs_tools`,
//! `may_speak_to_user` (default false), `prompt` (relative file, <= 16 KiB), `platforms`.
//! Keys that look like authority (`permissions`, `grants`, `allow`, `tools_allowed`, `principal`) make the card invalid.

use nexdra_kernel::json::{self, Value};
use nexdra_tool_runtime::catalog::{Bundle, CapabilitySource, Descriptor, Status};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where cards live right now: `(directory, source label)` pairs, asked again on every call so a feature that is
/// enabled or disabled changes discovery and delegation at once.
pub type DirsFn = Arc<dyn Fn() -> Vec<(PathBuf, String)> + Send + Sync>;

pub const MAX_CARD_BYTES: u64 = 32 * 1024;
pub const MAX_PROMPT_BYTES: u64 = 16 * 1024;
const AUTHORITY_KEYS: [&str; 6] = ["permissions", "grants", "grant", "allow", "tools_allowed", "principal"];

#[derive(Debug, Clone)]
pub struct AgentCard {
    pub id: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub strengths: Vec<String>,
    pub not_for: Vec<String>,
    pub tags: Vec<String>,
    pub needs_tools: Vec<String>,
    /// Other capabilities (`kind:id`) the card relies on; resolved by the catalogue, grants nothing.
    pub requires: Vec<String>,
    pub may_speak_to_user: bool,
    pub prompt: Option<String>,
    pub dir: PathBuf,
}

fn strings(v: &Value, key: &str, required: bool) -> Result<Vec<String>, String> {
    match v.get(key) {
        None if required => Err(format!("'{}' is required", key)),
        None => Ok(vec![]),
        Some(a) => {
            let arr = a.as_array().ok_or_else(|| format!("'{}' must be a list of strings", key))?;
            let out: Vec<String> = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
            if out.len() != arr.len() || (required && out.is_empty()) || out.len() > 20 || out.iter().any(|s| s.is_empty() || s.len() > 300) {
                return Err(format!("'{}' must be 1..20 non-empty strings of at most 300 characters", key));
            }
            Ok(out)
        }
    }
}

/// `MAJOR.MINOR.PATCH`, digits only (an optional `-suffix` is allowed).
pub fn is_semver(v: &str) -> bool {
    let core = v.split('-').next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.chars().all(|c| c.is_ascii_digit()))
}

/// The valid card `id` below `dir`, with its prompt text. Used by delegation, which therefore applies exactly the same
/// validation as discovery: an invalid, renamed or oversized card cannot be run.
pub fn load_card(dir: &Path, id: &str) -> Result<(AgentCard, Option<String>), String> {
    load_card_in(&[dir.to_path_buf()], id)
}

/// Like `load_card` over several directories; the first valid card with that id wins, exactly as in discovery.
pub fn load_card_in(dirs: &[PathBuf], id: &str) -> Result<(AgentCard, Option<String>), String> {
    let (mut ok, mut bad) = (Vec::new(), Vec::new());
    for d in dirs {
        let (o, b) = scan(d);
        ok.extend(o);
        bad.extend(b);
    }
    if let Some((_, why)) = bad.iter().find(|(l, _)| l == id) {
        return Err(format!("agent card '{}' is invalid: {}", id, why));
    }
    let card = ok.into_iter().find(|c| c.id == id).ok_or_else(|| format!("no agent card '{}'", id))?;
    let prompt = card.prompt_text()?;
    Ok((card, prompt))
}

impl AgentCard {
    pub fn parse(v: &Value, dir: &Path) -> Result<AgentCard, String> {
        let obj = v.as_object().ok_or("an agent card must be a JSON object")?;
        for k in obj.keys() {
            if AUTHORITY_KEYS.contains(&k.as_str()) {
                return Err(format!("'{}' is not allowed: a card describes an agent, it cannot grant authority", k));
            }
        }
        let text = |k: &str, max: usize| -> Result<String, String> {
            let s = v.get(k).and_then(|x| x.as_str()).ok_or_else(|| format!("'{}' is required", k))?;
            if s.trim().is_empty() || s.len() > max {
                return Err(format!("'{}' must be 1..{} characters", k, max));
            }
            Ok(s.to_string())
        };
        let id = text("id", 40)?;
        if !id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
            return Err("'id' may only use a-z, 0-9, '-' and '_'".into());
        }
        let prompt = match v.get("prompt") {
            None => None,
            Some(p) => {
                let rel = p.as_str().ok_or("'prompt' must be a relative file path")?;
                if rel.is_empty() || Path::new(rel).is_absolute() || Path::new(rel).components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
                    return Err("'prompt' must be a plain relative path inside the card directory".into());
                }
                Some(rel.to_string())
            }
        };
        let version = text("version", 20)?;
        if !is_semver(&version) {
            return Err("'version' must look like 1.2.3 (three numbers separated by dots)".into());
        }
        Ok(AgentCard {
            id,
            name: text("name", 80)?,
            version,
            summary: text("summary", 600)?,
            strengths: strings(v, "strengths", true)?,
            not_for: strings(v, "not_for", true)?,
            tags: strings(v, "tags", false)?,
            needs_tools: strings(v, "needs_tools", false)?,
            requires: strings(v, "requires", false)?,
            may_speak_to_user: v.get("may_speak_to_user").and_then(|b| b.as_bool()).unwrap_or(false),
            prompt,
            dir: dir.to_path_buf(),
        })
    }

    fn prompt_text(&self) -> Result<Option<String>, String> {
        let Some(rel) = &self.prompt else { return Ok(None) };
        let canon = std::fs::canonicalize(self.dir.join(rel)).map_err(|e| format!("prompt file: {}", e))?;
        let base = std::fs::canonicalize(&self.dir).map_err(|e| e.to_string())?;
        if !canon.starts_with(&base) {
            return Err("prompt file escapes the card directory".into());
        }
        let meta = std::fs::metadata(&canon).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > MAX_PROMPT_BYTES {
            return Err("prompt file is not a regular file of at most 16 KiB".into());
        }
        std::fs::read_to_string(&canon).map(Some).map_err(|e| e.to_string())
    }

    fn details(&self) -> Value {
        let list = |v: &Vec<String>| Value::Arr(v.iter().map(|s| Value::str(s)).collect());
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("name", Value::str(&self.name))
            .with("version", Value::str(&self.version))
            .with("summary", Value::str(&self.summary))
            .with("strengths", list(&self.strengths))
            .with("not_for", list(&self.not_for))
            .with("needs_tools", list(&self.needs_tools))
            .with("may_speak_to_user", Value::Bool(self.may_speak_to_user))
            .with("authority", Value::str("none: a delegated task runs with the Orchestrator's permissions at most, narrowed by the task's tool list"))
    }
}

/// Reads every card below `dir`. Invalid cards are returned with the reason and are listed as `invalid`, never loaded.
pub fn scan(dir: &Path) -> (Vec<AgentCard>, Vec<(String, String)>) {
    let (mut ok, mut bad) = (Vec::new(), Vec::new());
    let Ok(rd) = std::fs::read_dir(dir) else { return (ok, bad) };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        let file = d.join("agent.json");
        let label = d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let Ok(meta) = std::fs::metadata(&file) else { continue };
        if meta.len() > MAX_CARD_BYTES {
            bad.push((label, "agent.json is larger than 32 KiB".into()));
            continue;
        }
        let parsed = std::fs::read_to_string(&file).map_err(|e| e.to_string()).and_then(|t| json::parse(&t).map_err(|e| format!("not valid JSON: {:?}", e))).and_then(|v| AgentCard::parse(&v, &d));
        match parsed {
            Ok(c) if c.id == label => ok.push(c),
            Ok(c) => bad.push((label, format!("card id '{}' must equal its directory name", c.id))),
            Err(e) => bad.push((label, e)),
        }
    }
    (ok, bad)
}

/// The `agent` capability kind. Reads the directories on every call so an added or removed card is seen at once.
pub struct AgentCardSource {
    dirs: DirsFn,
}

impl AgentCardSource {
    pub fn new(dir: PathBuf) -> AgentCardSource {
        AgentCardSource { dirs: Arc::new(move || vec![(dir.clone(), "agent-card".to_string())]) }
    }

    pub fn from_fn(dirs: DirsFn) -> AgentCardSource {
        AgentCardSource { dirs }
    }

    #[allow(clippy::type_complexity)]
    fn all(&self) -> (Vec<(AgentCard, String)>, Vec<(String, String, String)>) {
        let (mut ok, mut bad) = (Vec::new(), Vec::new());
        for (d, label) in (self.dirs)() {
            let (o, b) = scan(&d);
            ok.extend(o.into_iter().map(|c| (c, label.clone())));
            bad.extend(b.into_iter().map(|(l, w)| (l, w, label.clone())));
        }
        (ok, bad)
    }
}

impl CapabilitySource for AgentCardSource {
    fn kind(&self) -> &str {
        "agent"
    }

    fn list(&self) -> Vec<Descriptor> {
        let (ok, bad) = self.all();
        let mut out: Vec<Descriptor> = ok
            .into_iter()
            .map(|(c, src)| Descriptor {
                id: c.id.clone(),
                kind: "agent".into(),
                name: c.name.clone(),
                version: c.version.clone(),
                summary: c.summary.clone(),
                tags: c.tags.clone(),
                source: src,
                status: Status::Available,
                requires: c.requires.clone(),
            })
            .collect();
        for (label, why, src) in bad {
            out.push(Descriptor {
                id: label.clone(),
                kind: "agent".into(),
                name: label,
                version: String::new(),
                summary: "invalid agent card".into(),
                tags: vec![],
                source: src,
                status: Status::Invalid(why),
                requires: vec![],
            });
        }
        out
    }

    fn inspect(&self, id: &str) -> Result<Value, String> {
        self.all().0.into_iter().find(|(c, _)| c.id == id).map(|(c, _)| c.details()).ok_or_else(|| format!("no valid agent card '{}'", id))
    }

    /// Loading a card yields its description and prompt text. It starts nothing and activates no tool: delegation still
    /// goes through the `task` tool and the permission engine.
    fn load(&self, id: &str) -> Result<Bundle, String> {
        let (card, _) = self.all().0.into_iter().find(|(c, _)| c.id == id).ok_or_else(|| format!("agent '{}' was not loaded: no valid agent card", id))?;
        let guidance = card.prompt_text()?.unwrap_or_else(|| "This agent has no extra prompt; give it a precise objective, deliverable and acceptance conditions.".into());
        Ok(Bundle { id: card.id.clone(), kind: "agent".into(), details: card.details(), guidance, activates: vec![] })
    }
}
