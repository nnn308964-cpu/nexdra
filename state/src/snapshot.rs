//! Snapshots: atomic, checksummed JSON documents tied to an event-log sequence number. If the
//! newest snapshot is damaged the previous valid one is used and the damage is reported.

use nexdra_kernel::checksum::crc32;
use nexdra_kernel::json::{self, Value};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub log_seq: u64,
    pub data: Value,
    /// Newer snapshot files that were unreadable or failed their checksum.
    pub skipped_corrupt: Vec<String>,
}

pub struct SnapshotStore {
    dir: PathBuf,
    keep: usize,
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl SnapshotStore {
    pub fn open(dir: &Path, keep: usize) -> Result<SnapshotStore, String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        Ok(SnapshotStore { dir: dir.to_path_buf(), keep: keep.max(1) })
    }

    fn files(&self, name: &str) -> Vec<(u64, PathBuf)> {
        let prefix = format!("{}.", name);
        let mut v: Vec<(u64, PathBuf)> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let f = e.file_name().to_string_lossy().into_owned();
                let seq = f.strip_prefix(&prefix)?.strip_suffix(".snap")?.parse::<u64>().ok()?;
                Some((seq, e.path()))
            })
            .collect();
        v.sort();
        v
    }

    pub fn save(&self, name: &str, log_seq: u64, data: &Value) -> Result<PathBuf, String> {
        if !valid_name(name) {
            return Err(format!("invalid snapshot name '{}'", name));
        }
        // Credentials are removed BEFORE anything is written: a snapshot holds the prompt and the transcript on purpose, and
        // a pasted key or token must not be kept on disk (or in a backup of it). The checksum covers the cleaned data.
        let (clean, _) = nexdra_kernel::redact::redact_value(data);
        let data = &clean;
        let body = json::to_string(data);
        let env = Value::obj()
            .with("version", Value::Num(1.0))
            .with("name", Value::str(name))
            .with("log_seq", Value::Num(log_seq as f64))
            .with("created", Value::Num(crate::now_secs() as f64))
            .with("crc32", Value::str(&format!("{:08x}", crc32(body.as_bytes()))))
            .with("data", data.clone());
        let path = self.dir.join(format!("{}.{:010}.snap", name, log_seq));
        let tmp = path.with_extension("snap.tmp");
        fs::write(&tmp, json::to_string(&env)).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        let all = self.files(name);
        for (_, old) in all.iter().take(all.len().saturating_sub(self.keep)) {
            let _ = fs::remove_file(old);
        }
        Ok(path)
    }

    fn read_one(path: &Path, name: &str) -> Result<(u64, Value), String> {
        let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let v = json::parse(&text).map_err(|e| e.to_string())?;
        if v.get("name").and_then(|n| n.as_str()) != Some(name) {
            return Err("snapshot name mismatch".into());
        }
        let data = v.get("data").ok_or("no data")?.clone();
        let want = v.get("crc32").and_then(|c| c.as_str()).and_then(|c| u32::from_str_radix(c, 16).ok()).ok_or("no checksum")?;
        if crc32(json::to_string(&data).as_bytes()) != want {
            return Err("checksum mismatch".into());
        }
        let seq = v.get("log_seq").and_then(|s| s.as_i64()).ok_or("no log_seq")? as u64;
        Ok((seq, data))
    }

    pub fn load_latest(&self, name: &str) -> Result<Option<Loaded>, String> {
        if !valid_name(name) {
            return Err(format!("invalid snapshot name '{}'", name));
        }
        let mut skipped = Vec::new();
        for (_, path) in self.files(name).into_iter().rev() {
            match Self::read_one(&path, name) {
                Ok((log_seq, data)) => return Ok(Some(Loaded { log_seq, data, skipped_corrupt: skipped })),
                Err(e) => skipped.push(format!("{}: {}", path.display(), e)),
            }
        }
        Ok(None)
    }
}
