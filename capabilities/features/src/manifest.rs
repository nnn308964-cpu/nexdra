//! A feature is DATA: a directory with `feature.json` plus any of `skills/`, `workflows/`, `agents/` (and README/LICENSE
//! text). It contains no code, no extension, no permission declaration and nothing that runs. Validation checks the
//! manifest, the layout, and every contained skill, workflow and agent card with the same validators discovery uses.

use crate::version::{Req, Version};
use nexdra_extensions::SkillRegistry;
use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};

pub const MAX_FILES: usize = 500;
pub const MAX_BYTES: u64 = 4 << 20;
const FORBIDDEN: [&str; 11] = ["permissions", "grants", "grant", "allow", "tools_allowed", "principal", "command", "entrypoint", "extension", "mcp", "hooks"];
const TOP_FILES: [&str; 4] = ["feature.json", "README.md", "LICENSE", "CHECKSUMS"];
const TOP_DIRS: [&str; 3] = ["skills", "workflows", "agents"];

#[derive(Debug, Clone)]
pub struct Dep {
    pub feature: String,
    pub req: Req,
}

#[derive(Debug, Clone, Default)]
pub struct Provides {
    pub skills: Vec<String>,
    pub workflows: Vec<String>,
    pub agents: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct FeatureManifest {
    pub id: String,
    pub name: String,
    pub version: Version,
    pub summary: String,
    pub tags: Vec<String>,
    pub requires: Vec<Dep>,
    /// Required Nexdra version (`nexdra` key); `*` when absent.
    pub nexdra: Req,
    pub provides: Provides,
    pub dir: PathBuf,
}

pub fn id_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn text(v: &Value, k: &str, max: usize) -> Result<String, String> {
    let s = v.get(k).and_then(|x| x.as_str()).ok_or_else(|| format!("'{}' is required", k))?;
    if s.trim().is_empty() || s.len() > max {
        return Err(format!("'{}' must be 1..{} characters", k, max));
    }
    Ok(s.to_string())
}

/// Parses `feature.json` only (no payload checks).
pub fn parse_manifest(v: &Value, dir: &Path) -> Result<FeatureManifest, String> {
    let obj = v.as_object().ok_or("feature.json must be a JSON object")?;
    for k in obj.keys() {
        if FORBIDDEN.contains(&k.as_str()) {
            return Err(format!("'{}' is not allowed: a feature is data and cannot carry authority, code or extensions", k));
        }
    }
    let id = text(v, "id", 40)?;
    if !id_ok(&id) {
        return Err("'id' may only use a-z, 0-9, '-' and '_'".into());
    }
    let version = Version::parse(&text(v, "version", 20)?)?;
    let mut requires = Vec::new();
    if let Some(r) = v.get("requires") {
        let arr = r.as_array().ok_or("'requires' must be a list")?;
        if arr.len() > 20 {
            return Err("'requires' has more than 20 entries".into());
        }
        for e in arr {
            let f = e.get("feature").and_then(|x| x.as_str()).filter(|s| id_ok(s)).ok_or("each 'requires' entry needs a valid 'feature' id")?;
            if f == id {
                return Err("a feature cannot require itself".into());
            }
            let req = Req::parse(e.get("version").and_then(|x| x.as_str()).unwrap_or("*"))?;
            if requires.iter().any(|d: &Dep| d.feature == f) {
                return Err(format!("'requires' names '{}' twice", f));
            }
            requires.push(Dep { feature: f.to_string(), req });
        }
    }
    let tags = match v.get("tags") {
        None => vec![],
        Some(t) => {
            let a = t.as_array().ok_or("'tags' must be a list of strings")?;
            let out: Vec<String> = a.iter().filter_map(|x| x.as_str().map(String::from)).collect();
            if out.len() != a.len() || out.len() > 20 || out.iter().any(|s| s.is_empty() || s.len() > 40) {
                return Err("'tags' must be at most 20 short strings".into());
            }
            out
        }
    };
    let nexdra = Req::parse(v.get("nexdra").and_then(|x| x.as_str()).unwrap_or("*"))?;
    Ok(FeatureManifest { id, name: text(v, "name", 80)?, version, summary: text(v, "summary", 600)?, tags, requires, nexdra, provides: Provides::default(), dir: dir.to_path_buf() })
}

/// Every regular file under `dir` (relative path, size). Symlinks, special files, deep trees and big trees are errors.
pub fn walk(dir: &Path) -> Result<Vec<(String, u64)>, String> {
    fn rec(base: &Path, cur: &Path, depth: usize, out: &mut Vec<(String, u64)>, total: &mut u64) -> Result<(), String> {
        if depth > 6 {
            return Err("directories are nested too deeply".into());
        }
        let mut entries: Vec<_> = std::fs::read_dir(cur).map_err(|e| e.to_string())?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let rel = p.strip_prefix(base).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            let md = std::fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
            if md.file_type().is_symlink() {
                return Err(format!("'{}' is a symbolic link; features may not contain links", rel));
            }
            if md.is_dir() {
                rec(base, &p, depth + 1, out, total)?;
            } else if md.is_file() {
                *total += md.len();
                out.push((rel, md.len()));
                if out.len() > MAX_FILES || *total > MAX_BYTES {
                    return Err("the feature is too large (at most 500 files and 4 MiB)".into());
                }
            } else {
                return Err(format!("'{}' is not a regular file", rel));
            }
        }
        Ok(())
    }
    let (mut out, mut total) = (Vec::new(), 0);
    rec(dir, dir, 0, &mut out, &mut total)?;
    Ok(out)
}

/// Full validation of a feature directory. Returns every problem found, not just the first.
pub fn validate(dir: &Path) -> Result<FeatureManifest, Vec<String>> {
    let mut problems = Vec::new();
    let file = dir.join("feature.json");
    let md = std::fs::symlink_metadata(&file).map_err(|_| vec!["feature.json is missing".to_string()])?;
    if !md.is_file() || md.len() > 32 * 1024 {
        return Err(vec!["feature.json must be a regular file of at most 32 KiB".into()]);
    }
    let parsed =
        std::fs::read_to_string(&file).map_err(|e| e.to_string()).and_then(|t| json::parse(&t).map_err(|e| format!("feature.json is not valid JSON: {}", e))).and_then(|v| parse_manifest(&v, dir));
    let mut m = match parsed {
        Ok(m) => m,
        Err(e) => return Err(vec![e]),
    };
    if let Err(e) = walk(dir) {
        return Err(vec![e]);
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let is_dir = e.path().is_dir();
            if (is_dir && !TOP_DIRS.contains(&n.as_str())) || (!is_dir && !TOP_FILES.contains(&n.as_str())) {
                problems.push(format!("'{}' is not allowed at the top of a feature (only feature.json, skills/, workflows/, agents/, README.md, LICENSE)", n));
            }
        }
    }
    let subdirs = |name: &str| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir.join(name)).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
        v.sort();
        v
    };
    for d in subdirs("skills") {
        match SkillRegistry::validate_dir(&d) {
            Ok(s) => m.provides.skills.push(s.name),
            Err(e) => problems.push(format!("skills/{}: {}", d.file_name().unwrap_or_default().to_string_lossy(), e)),
        }
    }
    let (wf, wf_bad) = crate::workflow::scan(&dir.join("workflows"));
    m.provides.workflows = wf.into_iter().map(|w| w.id).collect();
    problems.extend(wf_bad.into_iter().map(|(l, w)| format!("workflows/{}: {}", l, w)));
    let (cards, cards_bad) = nexdra_orchestration::cards::scan(&dir.join("agents"));
    m.provides.agents = cards.into_iter().map(|c| c.id).collect();
    problems.extend(cards_bad.into_iter().map(|(l, w)| format!("agents/{}: {}", l, w)));
    for (kind, list) in [("skill", &m.provides.skills), ("workflow", &m.provides.workflows), ("agent", &m.provides.agents)] {
        let mut seen = std::collections::BTreeSet::new();
        for i in list {
            if !seen.insert(i) {
                problems.push(format!("duplicate {} '{}' inside the feature", kind, i));
            }
        }
    }
    if m.provides.skills.is_empty() && m.provides.workflows.is_empty() && m.provides.agents.is_empty() && problems.is_empty() {
        problems.push("a feature must provide at least one skill, workflow or agent card".into());
    }
    if problems.is_empty() {
        Ok(m)
    } else {
        Err(problems)
    }
}
