//! Trusted GitHub sources (`nexdra trust`, `/trust`): which repositories Nexdra may install or update from.
//!
//! The default is ONE source, the official repository named in `release.conf`. Anything else is untrusted until the person adds it
//! (`nexdra trust add owner/name`), and removing it takes it away again. The official repository cannot be removed (the update system
//! is built on it), and it is not stored in the list: it comes from `release.conf`, so a copy of the program that points somewhere else
//! says so (see `nexdra update status`, which prints UNOFFICIAL SOURCE).
//!
//! This is the list the installer from a GitHub link consults before it downloads anything; trust here means "the person said this
//! repository may be used", NOT "the code in it is safe": installing still inspects and quarantines, and the sandbox still applies.
//! Only github.com repositories can be trusted (`owner/name`, or a github.com URL which is reduced to that).

use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};

pub const FILE: &str = "trust.json";

#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub repo: String,
    pub added: u64,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    Official,
    Trusted,
    Untrusted,
}

impl Trust {
    pub fn word(self) -> &'static str {
        match self {
            Trust::Official => "official",
            Trust::Trusted => "trusted",
            Trust::Untrusted => "untrusted",
        }
    }
}

/// `owner/name` from `owner/name`, `https://github.com/owner/name`, `.../name.git` or with a trailing path. Lower-cased for comparison
/// (GitHub names are case-insensitive). Anything else is an error: only github.com is supported.
pub fn parse_repo(input: &str) -> Result<String, String> {
    let s = input.trim();
    let tail = match s.strip_prefix("https://github.com/").or_else(|| s.strip_prefix("http://github.com/")) {
        Some(t) => t,
        None if s.contains("://") || s.contains('@') || s.starts_with("git:") => return Err("only github.com repositories can be trusted: use owner/name or https://github.com/owner/name".into()),
        None => s,
    };
    let mut parts = tail.trim_matches('/').split('/');
    let (owner, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let name = name.strip_suffix(".git").unwrap_or(name);
    let owner_ok = !owner.is_empty() && owner.len() <= 39 && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !owner.starts_with('-') && !owner.ends_with('-');
    let name_ok = !name.is_empty() && name.len() <= 100 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.') && name != "." && name != "..";
    if !owner_ok || !name_ok {
        return Err(format!("'{}' is not a GitHub repository: use owner/name", input.chars().take(80).collect::<String>()));
    }
    Ok(format!("{}/{}", owner.to_ascii_lowercase(), name.to_ascii_lowercase()))
}

/// The official repository of this installation: `repository=` in `release.conf`.
pub fn official(repo_root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(repo_root.join("release.conf")).ok()?;
    let line = text.lines().map(str::trim).find(|l| l.starts_with("repository="))?;
    parse_repo(line.trim_start_matches("repository=")).ok()
}

pub fn load(config: &Path) -> Vec<Source> {
    let Ok(text) = std::fs::read_to_string(config.join(FILE)) else { return Vec::new() };
    let Ok(v) = json::parse(&text) else { return Vec::new() };
    v.get("sources")
        .and_then(|s| s.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    let repo = parse_repo(e.get("repo")?.as_str()?).ok()?;
                    Some(Source { repo, added: e.get("added").and_then(|n| n.as_i64()).unwrap_or(0).max(0) as u64, note: e.get("note").and_then(|n| n.as_str()).unwrap_or("").to_string() })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn save(config: &Path, list: &[Source]) -> Result<(), String> {
    std::fs::create_dir_all(config).map_err(|e| e.to_string())?;
    let doc = Value::obj()
        .with("version", Value::Num(1.0))
        .with("sources", Value::Arr(list.iter().map(|s| Value::obj().with("repo", Value::str(&s.repo)).with("added", Value::Num(s.added as f64)).with("note", Value::str(&s.note))).collect()));
    let path = config.join(FILE);
    let tmp: PathBuf = path.with_extension("tmp");
    std::fs::write(&tmp, json::to_string(&doc)).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {}", path.display(), e))
}

pub fn add(config: &Path, official_repo: Option<&str>, repo: &str, note: &str, now: u64) -> Result<Source, String> {
    let repo = parse_repo(repo)?;
    if Some(repo.as_str()) == official_repo {
        return Err("that is the official repository: it is always trusted and needs no entry".into());
    }
    let mut list = load(config);
    list.retain(|s| s.repo != repo);
    let s = Source { repo, added: now, note: note.chars().take(200).collect() };
    list.push(s.clone());
    save(config, &list)?;
    Ok(s)
}

pub fn remove(config: &Path, official_repo: Option<&str>, repo: &str) -> Result<bool, String> {
    let repo = parse_repo(repo)?;
    if Some(repo.as_str()) == official_repo {
        return Err("the official repository cannot be removed from the trusted sources".into());
    }
    let mut list = load(config);
    let before = list.len();
    list.retain(|s| s.repo != repo);
    save(config, &list)?;
    Ok(list.len() != before)
}

pub fn classify(official_repo: Option<&str>, config: &Path, repo: &str) -> Result<Trust, String> {
    let repo = parse_repo(repo)?;
    if Some(repo.as_str()) == official_repo {
        return Ok(Trust::Official);
    }
    Ok(if load(config).iter().any(|s| s.repo == repo) { Trust::Trusted } else { Trust::Untrusted })
}

pub fn list_value(official_repo: Option<&str>, config: &Path) -> Value {
    let mut rows = Vec::new();
    if let Some(o) = official_repo {
        rows.push(Value::obj().with("repo", Value::str(o)).with("trust", Value::str("official")).with("note", Value::str("from release.conf; always trusted; cannot be removed")));
    }
    for s in load(config) {
        rows.push(Value::obj().with("repo", Value::str(&s.repo)).with("trust", Value::str("trusted")).with("added", Value::Num(s.added as f64)).with("note", Value::str(&s.note)));
    }
    Value::obj().with("type", Value::str("trust")).with("sources", Value::Arr(rows)).with("file", Value::str(&config.join(FILE).display().to_string())).with(
        "note",
        Value::str("Trust means the person allowed this repository as a source, not that its code is safe: installing still inspects and quarantines it. Only github.com repositories can be added."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-trust-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn repositories_are_reduced_to_owner_slash_name_and_anything_else_is_refused() {
        for (input, want) in [
            ("Owner/Repo", "owner/repo"),
            ("https://github.com/Owner/Repo", "owner/repo"),
            ("https://github.com/owner/repo.git", "owner/repo"),
            ("https://github.com/owner/repo/tree/main/x", "owner/repo"),
            (" owner/repo/ ", "owner/repo"),
        ] {
            assert_eq!(parse_repo(input).unwrap(), want, "{}", input);
        }
        for bad in ["", "owner", "https://gitlab.com/a/b", "git@github.com:a/b.git", "ssh://github.com/a/b", "a/b c", "-a/b", "a-/b", "a/..", "a//b", "https://evil.com/github.com/a/b", "file:///etc"]
        {
            assert!(parse_repo(bad).is_err(), "{} must be refused", bad);
        }
    }

    #[test]
    fn the_official_repository_comes_from_release_conf_and_is_the_only_default() {
        let root = temp("root");
        std::fs::write(root.join("release.conf"), "# c\nproduct=X\nrepository=Some-Owner/Some-Repo\n").unwrap();
        assert_eq!(official(&root).as_deref(), Some("some-owner/some-repo"));
        let cfg = temp("cfg");
        let off = official(&root);
        assert_eq!(classify(off.as_deref(), &cfg, "some-owner/some-repo").unwrap(), Trust::Official);
        assert_eq!(classify(off.as_deref(), &cfg, "https://github.com/other/fork").unwrap(), Trust::Untrusted, "nothing else is trusted by default");
        assert!(official(&temp("empty")).is_none());
    }

    #[test]
    fn a_source_is_trusted_only_after_it_is_added_and_not_after_it_is_removed() {
        let cfg = temp("add");
        let off = Some("me/nexdra");
        assert!(add(&cfg, off, "me/nexdra", "", 1).unwrap_err().contains("official"));
        let s = add(&cfg, off, "https://github.com/Friend/Tool.git", "a friend's helper", 5).unwrap();
        assert_eq!((s.repo.as_str(), s.added), ("friend/tool", 5));
        assert_eq!(classify(off, &cfg, "friend/TOOL").unwrap(), Trust::Trusted, "names are case-insensitive");
        assert_eq!(classify(off, &cfg, "friend/other").unwrap(), Trust::Untrusted);
        add(&cfg, off, "friend/tool", "again", 9).unwrap();
        assert_eq!(load(&cfg).len(), 1, "adding twice keeps one entry");
        assert!(remove(&cfg, off, "friend/tool").unwrap());
        assert!(!remove(&cfg, off, "friend/tool").unwrap());
        assert_eq!(classify(off, &cfg, "friend/tool").unwrap(), Trust::Untrusted);
        assert!(remove(&cfg, off, "me/nexdra").unwrap_err().contains("official"));
    }

    #[test]
    fn a_damaged_file_trusts_nothing_extra() {
        let cfg = temp("bad");
        std::fs::write(cfg.join(FILE), "{broken").unwrap();
        assert!(load(&cfg).is_empty());
        std::fs::write(cfg.join(FILE), r#"{"sources":[{"repo":"https://evil.com/a/b"},{"repo":"ok/repo"},{"nope":1}]}"#).unwrap();
        let l = load(&cfg);
        assert_eq!(l.len(), 1, "an entry that is not a GitHub repository is dropped: {:?}", l);
        assert_eq!(l[0].repo, "ok/repo");
    }
}
