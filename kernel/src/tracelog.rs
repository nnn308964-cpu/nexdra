//! Small bounded JSON-lines files for observability data (execution traces, memory-retrieval logs).
//! Not a source of truth for anything: losing or damaging one never affects a run. Bounded in lines and bytes, and
//! whole files older than `max_age_secs` are removed by `prune`, so execution data is not retained indefinitely.

use crate::json::{self, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MAX_LINE_BYTES: usize = 8 * 1024;

pub fn file_for(dir: &Path, key: &str) -> PathBuf {
    let safe: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(96).collect();
    dir.join(format!("{}.jsonl", if safe.is_empty() { "unnamed".to_string() } else { safe }))
}

/// Appends one line (dropped, not truncated mid-way, when over `MAX_LINE_BYTES`). When the file passes `max_bytes`, the
/// oldest lines are dropped so that at most `keep_lines` remain.
pub fn append(path: &Path, v: &Value, keep_lines: usize, max_bytes: u64) -> std::io::Result<()> {
    let line = json::to_string(v);
    if line.len() > MAX_LINE_BYTES {
        return Ok(());
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", line)?;
    drop(f);
    if std::fs::metadata(path).map(|m| m.len() > max_bytes).unwrap_or(false) {
        let all = read(path);
        if all.len() > keep_lines {
            let text: String = all[all.len() - keep_lines..].iter().map(|x| json::to_string(x) + "\n").collect();
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, text)?;
            std::fs::rename(tmp, path)?;
        }
    }
    Ok(())
}

/// Unreadable lines are skipped.
pub fn read(path: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines().filter_map(|l| json::parse(l).ok()).collect()
}

/// Removes `.jsonl` files in `dir` not modified for `max_age_secs`, then the oldest beyond `max_files`. Returns how many went.
pub fn prune(dir: &Path, max_age_secs: u64, max_files: usize) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let now = std::time::SystemTime::now();
    let mut files: Vec<(std::time::SystemTime, PathBuf)> =
        rd.flatten().filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl")).filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    files.sort_by_key(|b| std::cmp::Reverse(b.0));
    let mut removed = 0;
    for (i, (t, p)) in files.iter().enumerate() {
        let old = now.duration_since(*t).map(|d| d.as_secs() > max_age_secs).unwrap_or(false);
        if (old || i >= max_files) && std::fs::remove_file(p).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// The newest `.jsonl` file stem in `dir`, skipping names in `skip`.
pub fn newest(dir: &Path, skip: &[&str]) -> Option<String> {
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
            continue;
        }
        let name = p.file_stem()?.to_string_lossy().to_string();
        if skip.contains(&name.as_str()) {
            continue;
        }
        let t = e.metadata().ok()?.modified().ok()?;
        if best.as_ref().map(|(bt, _)| t > *bt).unwrap_or(true) {
            best = Some((t, name));
        }
    }
    best.map(|(_, n)| n)
}
