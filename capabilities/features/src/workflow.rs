//! Workflows: named, versioned, ordered procedures an agent may follow. A workflow is TEXT: loading it shows the steps
//! and starts nothing. A step may name a capability it uses (`kind:id`); those become the workflow's dependencies, so a
//! workflow that relies on something missing is reported `invalid` rather than followed half-way.
//! Layout: `<dir>/<id>/workflow.json`. Keys that look like authority or code make the workflow invalid.

use nexdra_kernel::json::{self, Value};
use nexdra_tool_runtime::catalog::{Bundle, CapabilitySource, Descriptor, Status};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const MAX_FILE: u64 = 32 * 1024;
const FORBIDDEN: [&str; 9] = ["permissions", "grants", "grant", "allow", "tools_allowed", "principal", "command", "entrypoint", "script"];

#[derive(Debug, Clone)]
pub struct Step {
    pub title: String,
    pub instruction: String,
    pub uses: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Workflow {
    pub id: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub steps: Vec<Step>,
    pub requires: Vec<String>,
}

fn id_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn kind_id(s: &str) -> bool {
    s.split_once(':').is_some_and(|(k, i)| id_ok(k) && !i.is_empty() && i.len() <= 80)
}

impl Workflow {
    pub fn parse(v: &Value) -> Result<Workflow, String> {
        let obj = v.as_object().ok_or("a workflow must be a JSON object")?;
        for k in obj.keys() {
            if FORBIDDEN.contains(&k.as_str()) {
                return Err(format!("'{}' is not allowed: a workflow is text, it grants nothing and runs nothing", k));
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
        if !id_ok(&id) {
            return Err("'id' may only use a-z, 0-9, '-' and '_'".into());
        }
        let version = text("version", 20)?;
        crate::version::Version::parse(&version)?;
        let list = |k: &str, max: usize| -> Result<Vec<String>, String> {
            match v.get(k) {
                None => Ok(vec![]),
                Some(a) => {
                    let arr = a.as_array().ok_or_else(|| format!("'{}' must be a list of strings", k))?;
                    let out: Vec<String> = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                    if out.len() != arr.len() || out.len() > max || out.iter().any(|s| s.is_empty() || s.len() > 120) {
                        return Err(format!("'{}' must be at most {} non-empty strings", k, max));
                    }
                    Ok(out)
                }
            }
        };
        let steps_v = v.get("steps").and_then(|s| s.as_array()).ok_or("'steps' is required")?;
        if steps_v.is_empty() || steps_v.len() > 30 {
            return Err("'steps' must have 1..30 entries".into());
        }
        let mut steps = Vec::new();
        for (i, st) in steps_v.iter().enumerate() {
            let t = st.get("title").and_then(|x| x.as_str()).filter(|s| !s.trim().is_empty() && s.len() <= 120).ok_or_else(|| format!("step {}: 'title' is required (max 120)", i + 1))?;
            let ins =
                st.get("instruction").and_then(|x| x.as_str()).filter(|s| !s.trim().is_empty() && s.len() <= 1000).ok_or_else(|| format!("step {}: 'instruction' is required (max 1000)", i + 1))?;
            let uses = match st.get("uses") {
                None => None,
                Some(u) => Some(u.as_str().filter(|s| kind_id(s)).ok_or_else(|| format!("step {}: 'uses' must look like kind:id", i + 1))?.to_string()),
            };
            steps.push(Step { title: t.to_string(), instruction: ins.to_string(), uses });
        }
        let mut requires = list("requires", 20)?;
        if let Some(bad) = requires.iter().find(|r| !kind_id(r)) {
            return Err(format!("requires entry '{}' must look like kind:id", bad));
        }
        for s in &steps {
            if let Some(u) = &s.uses {
                if !requires.contains(u) {
                    requires.push(u.clone());
                }
            }
        }
        Ok(Workflow { id, name: text("name", 80)?, version, summary: text("summary", 600)?, tags: list("tags", 20)?, steps, requires })
    }

    pub fn guidance(&self) -> String {
        let mut out = format!("Workflow {} v{}: {}\n\nThis is a procedure to follow, not permission to act: every tool call still needs authorization.\n", self.id, self.version, self.summary);
        for (i, s) in self.steps.iter().enumerate() {
            out.push_str(&format!("\n{}. {}\n   {}", i + 1, s.title, s.instruction));
            if let Some(u) = &s.uses {
                out.push_str(&format!("\n   uses: {}", u));
            }
        }
        out
    }

    fn details(&self) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("name", Value::str(&self.name))
            .with("version", Value::str(&self.version))
            .with("summary", Value::str(&self.summary))
            .with("steps", Value::Num(self.steps.len() as f64))
            .with("requires", Value::Arr(self.requires.iter().map(|r| Value::str(r)).collect()))
            .with("authority", Value::str("none: a workflow is guidance text"))
    }
}

/// Reads every workflow below `dir`; invalid ones are returned with the reason.
pub fn scan(dir: &Path) -> (Vec<Workflow>, Vec<(String, String)>) {
    let (mut ok, mut bad) = (Vec::new(), Vec::new());
    let Ok(rd) = std::fs::read_dir(dir) else { return (ok, bad) };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        let file = d.join("workflow.json");
        let label = d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let Ok(meta) = std::fs::metadata(&file) else { continue };
        if meta.len() > MAX_FILE {
            bad.push((label, "workflow.json is larger than 32 KiB".into()));
            continue;
        }
        let parsed = std::fs::read_to_string(&file).map_err(|e| e.to_string()).and_then(|t| json::parse(&t).map_err(|e| format!("not valid JSON: {}", e))).and_then(|v| Workflow::parse(&v));
        match parsed {
            Ok(w) if w.id == label => ok.push(w),
            Ok(w) => bad.push((label, format!("workflow id '{}' must equal its directory name", w.id))),
            Err(e) => bad.push((label, e)),
        }
    }
    (ok, bad)
}

pub struct WorkflowSource {
    dirs: nexdra_orchestration::cards::DirsFn,
}

impl WorkflowSource {
    pub fn new(dirs: nexdra_orchestration::cards::DirsFn) -> WorkflowSource {
        WorkflowSource { dirs }
    }

    pub fn fixed(dir: PathBuf) -> WorkflowSource {
        WorkflowSource { dirs: Arc::new(move || vec![(dir.clone(), "workflow-dir".to_string())]) }
    }

    #[allow(clippy::type_complexity)]
    fn all(&self) -> (Vec<(Workflow, String)>, Vec<(String, String, String)>) {
        let (mut ok, mut bad) = (Vec::new(), Vec::new());
        for (d, label) in (self.dirs)() {
            let (o, b) = scan(&d);
            ok.extend(o.into_iter().map(|w| (w, label.clone())));
            bad.extend(b.into_iter().map(|(l, w)| (l, w, label.clone())));
        }
        (ok, bad)
    }
}

impl CapabilitySource for WorkflowSource {
    fn kind(&self) -> &str {
        "workflow"
    }

    fn list(&self) -> Vec<Descriptor> {
        let (ok, bad) = self.all();
        let mut out: Vec<Descriptor> = ok
            .into_iter()
            .map(|(w, src)| Descriptor {
                id: w.id.clone(),
                kind: "workflow".into(),
                name: w.name.clone(),
                version: w.version.clone(),
                summary: w.summary.clone(),
                tags: w.tags.clone(),
                source: src,
                status: Status::Available,
                requires: w.requires.clone(),
            })
            .collect();
        for (label, why, src) in bad {
            out.push(Descriptor {
                id: label.clone(),
                kind: "workflow".into(),
                name: label,
                version: String::new(),
                summary: "invalid workflow".into(),
                tags: vec![],
                source: src,
                status: Status::Invalid(why),
                requires: vec![],
            });
        }
        out
    }

    fn inspect(&self, id: &str) -> Result<Value, String> {
        self.all().0.into_iter().find(|(w, _)| w.id == id).map(|(w, _)| w.details()).ok_or_else(|| format!("no valid workflow '{}'", id))
    }

    fn load(&self, id: &str) -> Result<Bundle, String> {
        let (w, _) = self.all().0.into_iter().find(|(w, _)| w.id == id).ok_or_else(|| format!("workflow '{}' was not loaded: no valid workflow", id))?;
        Ok(Bundle { id: w.id.clone(), kind: "workflow".into(), details: w.details(), guidance: w.guidance(), activates: vec![] })
    }
}
