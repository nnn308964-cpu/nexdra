//! Cleaning what was saved BEFORE redaction existed (or before a pattern was added): conversation snapshots
//! (`snapshots/*.snap`), plan checkpoints (`checkpoints/*.json`) and suspended-task records (`tasks/*.json`) are read,
//! their credentials replaced with `[REDACTED]`, and written back atomically. A snapshot's checksum is recomputed.
//! Without `apply` nothing is written: the report only says what would change. Files that cannot be read as JSON are
//! reported and left alone. See `nexdra_kernel::redact` for what is and is not recognised.

use nexdra_kernel::checksum::crc32;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::redact::redact_value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScrubReport {
    pub files_scanned: usize,
    /// (file, number of secrets) for every file that holds at least one.
    pub changed: Vec<(PathBuf, usize)>,
    pub unreadable: Vec<String>,
    pub applied: bool,
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("scrub.tmp");
    fs::write(&tmp, text).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {}", path.display(), e))
}

fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|x| x.to_str()) == Some(ext)).collect();
    v.sort();
    v
}

/// Scrubs one snapshot file. Returns the number of secrets found.
fn scrub_snapshot(path: &Path, apply: bool) -> Result<usize, String> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let env = json::parse(&text).map_err(|e| e.to_string())?;
    let data = env.get("data").ok_or("no data")?;
    let (clean, n) = redact_value(data);
    if n > 0 && apply {
        let mut o = env.as_object().cloned().ok_or("not an object")?;
        o.insert("crc32".into(), Value::str(&format!("{:08x}", crc32(json::to_string(&clean).as_bytes()))));
        o.insert("data".into(), clean);
        write_atomic(path, &json::to_string(&Value::Obj(o)))?;
    }
    Ok(n)
}

fn scrub_plain_json(path: &Path, apply: bool) -> Result<usize, String> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let v = json::parse(&text).map_err(|e| e.to_string())?;
    let (clean, n) = redact_value(&v);
    if n > 0 && apply {
        write_atomic(path, &json::to_string(&clean))?;
    }
    Ok(n)
}

pub fn scrub_state_dir(state: &Path, apply: bool) -> ScrubReport {
    let mut r = ScrubReport { applied: apply, ..ScrubReport::default() };
    let mut visit = |path: PathBuf, res: Result<usize, String>| {
        r.files_scanned += 1;
        match res {
            Ok(0) => {}
            Ok(n) => r.changed.push((path, n)),
            Err(e) => r.unreadable.push(format!("{}: {}", path.display(), e)),
        }
    };
    for p in files_with_ext(&state.join("snapshots"), "snap") {
        let res = scrub_snapshot(&p, apply);
        visit(p, res);
    }
    for dir in ["checkpoints", "tasks"] {
        for p in files_with_ext(&state.join(dir), "json") {
            let res = scrub_plain_json(&p, apply);
            visit(p, res);
        }
    }
    r
}
