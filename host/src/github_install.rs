//! `nexdra install-github OWNER/NAME [--commit SHA] [--confirm]`: installing a feature package from a GitHub repository, safely.
//!
//! A feature is DATA (skills, workflows, agents: see `nexdra_features::manifest`), never code, so what is installed cannot run by itself;
//! the steps still treat the repository as untrusted:
//!
//! 1. **Trust.** The repository must be the official one or one the person added (`nexdra trust`); otherwise nothing is downloaded.
//! 2. **Quarantine.** It is fetched with `git` into `<state>/quarantine/`, a folder no tool can reach, never into the workspace; no
//!    hook, script or build step of the repository is run, and git's own history is deleted before anything else looks at it.
//! 3. **Inspection.** The package must pass the same strict validation as every local feature (only `feature.json`, `skills/`,
//!    `workflows/`, `agents/`, README and LICENSE at the top; sizes, names and links checked). The report shows the commit, the
//!    package, its files and sizes.
//! 4. **Commit pinning.** Without `--confirm` nothing is installed: it reports the exact commit it inspected. Installing needs
//!    `--commit SHA --confirm`, and then fetches THAT commit, so what was inspected is what is installed even if the branch moved.
//! 5. **Installed disabled**, through the same store as `nexdra features install`, so update, rollback and removal are the existing
//!    `nexdra features upgrade|rollback|remove`. The source (repository and commit) is recorded in `<config>/features-sources.json`.
//!
//! Limits: the download is done by the `git` program on your PATH (so its network settings, proxies and certificates apply, and it must
//! be installed); the repository's own history and releases are not inspected, only the files at that commit; a validated package is
//! data that a model may later read and follow as instructions, so enable one only if you trust what it says (that is what the trust list
//! means); `NEXDRA_GITHUB_BASE` replaces `https://github.com/` for testing against a local folder.

use crate::trust::{self, Trust};
use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const SOURCES_FILE: &str = "features-sources.json";
const GIT_TIMEOUT: Duration = Duration::from_secs(180);

pub fn github_base() -> String {
    std::env::var("NEXDRA_GITHUB_BASE").ok().filter(|b| !b.trim().is_empty()).unwrap_or_else(|| "https://github.com/".to_string())
}

/// A path as text for the `git` program: Windows verbatim paths (`\\?\C:\...`) are not understood by it.
fn for_git(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix("\\\\?\\").map(String::from).unwrap_or(s)
}

fn commit_ok(c: &str) -> bool {
    (7..=40).contains(&c.len()) && c.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn git(args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot run git ({}): install git and try again", e))?;
    let end = Instant::now() + GIT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                return Err(format!("git did not finish in {} seconds", GIT_TIMEOUT.as_secs()));
            }
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!("git {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("failed").trim()))
    }
}

/// Deletes a folder even when it holds read-only files (git object files are read-only on Windows).
fn remove_dir_force(p: &Path) {
    fn unlock(p: &Path) {
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                let path = e.path();
                if let Ok(md) = std::fs::symlink_metadata(&path) {
                    let mut perm = md.permissions();
                    if perm.readonly() {
                        #[allow(clippy::permissions_set_readonly_false)]
                        perm.set_readonly(false);
                        let _ = std::fs::set_permissions(&path, perm);
                    }
                    if md.is_dir() && !md.file_type().is_symlink() {
                        unlock(&path);
                    }
                }
            }
        }
    }
    unlock(p);
    let _ = std::fs::remove_dir_all(p);
}

struct Quarantine(PathBuf);
impl Drop for Quarantine {
    fn drop(&mut self) {
        remove_dir_force(&self.0);
    }
}

/// Fetches `repo` (already parsed `owner/name`) into `dest`, optionally at `commit`, and returns the commit that is there. The repository's
/// `.git` folder is removed.
fn fetch(base: &str, repo: &str, commit: Option<&str>, dest: &Path) -> Result<String, String> {
    let url = format!("{}{}{}.git", base, if base.ends_with('/') { "" } else { "/" }, repo);
    let sha = match commit {
        None => {
            git(&["clone", "--quiet", "--depth", "1", "--no-tags", "--no-recurse-submodules", &url, &for_git(dest)], None)?;
            git(&["rev-parse", "HEAD"], Some(dest))?
        }
        Some(c) => {
            std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
            git(&["init", "--quiet"], Some(dest))?;
            git(&["remote", "add", "origin", &url], Some(dest))?;
            git(&["fetch", "--quiet", "--depth", "1", "--no-tags", "origin", c], Some(dest)).map_err(|e| format!("{} (is that commit in {}?)", e, repo))?;
            git(&["-c", "advice.detachedHead=false", "checkout", "--quiet", "FETCH_HEAD"], Some(dest))?;
            git(&["rev-parse", "HEAD"], Some(dest))?
        }
    };
    remove_dir_force(&dest.join(".git"));
    Ok(sha)
}

fn tree_stats(dir: &Path) -> (usize, u64, Vec<String>) {
    let (mut files, mut bytes, mut top) = (0usize, 0u64, Vec::new());
    fn walk(p: &Path, files: &mut usize, bytes: &mut u64) {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let path = e.path();
            match std::fs::symlink_metadata(&path) {
                Ok(m) if m.is_dir() => walk(&path, files, bytes),
                Ok(m) => {
                    *files += 1;
                    *bytes += m.len();
                }
                Err(_) => {}
            }
        }
    }
    walk(dir, &mut files, &mut bytes);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        top.push(e.file_name().to_string_lossy().into_owned() + if e.path().is_dir() { "/" } else { "" });
    }
    top.sort();
    (files, bytes, top)
}

fn record_source(config: &Path, id: &str, repo: &str, commit: &str, now: u64) -> Result<(), String> {
    let path = config.join(SOURCES_FILE);
    let mut all = std::fs::read_to_string(&path).ok().and_then(|t| json::parse(&t).ok()).unwrap_or_else(Value::obj);
    all = all.with(id, Value::obj().with("repo", Value::str(repo)).with("commit", Value::str(commit)).with("installed_at", Value::Num(now as f64)));
    std::fs::create_dir_all(config).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json::to_string(&all)).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// The whole flow. `confirm` without `commit` is refused: what is installed must be exactly what was inspected.
/// Where the installation lives and which repository is official.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    pub base: &'a str,
    pub state: &'a Path,
    pub config: &'a Path,
    pub official: Option<&'a str>,
}

pub fn run(env: &Env, repo_input: &str, commit: Option<&str>, confirm: bool, now: u64) -> Result<Value, String> {
    let Env { base, state, config, official } = *env;
    let repo = trust::parse_repo(repo_input)?;
    match trust::classify(official, config, &repo)? {
        Trust::Untrusted => return Err(format!("{} is not a trusted source, so nothing was downloaded. If you trust it: nexdra trust add {}", repo, repo)),
        Trust::Official | Trust::Trusted => {}
    }
    if let Some(c) = commit {
        if !commit_ok(c) {
            return Err("--commit must be 7 to 40 hexadecimal characters".into());
        }
    }
    if confirm && commit.is_none() {
        return Err("to install, first run without --confirm, read the inspection, then repeat with --commit SHA --confirm (what is installed must be exactly what was inspected)".into());
    }
    let qdir = state.join("quarantine");
    std::fs::create_dir_all(&qdir).map_err(|e| format!("quarantine: {}", e))?;
    let dest = qdir.join(format!("{}-{}", repo.replace('/', "__"), now));
    let _guard = Quarantine(dest.clone());
    let sha = fetch(base, &repo, commit, &dest)?;
    if let Some(c) = commit {
        if !sha.starts_with(&c.to_ascii_lowercase()) {
            return Err(format!("the fetched commit {} is not the requested {}; nothing was installed", sha, c));
        }
    }
    let manifest =
        nexdra_features::manifest::validate(&dest).map_err(|p| format!("{} at {} is not a valid feature package, nothing was installed: {}", repo, &sha[..sha.len().min(12)], p.join("; ")))?;
    let (files, bytes, top) = tree_stats(&dest);
    let report = Value::obj()
        .with("type", Value::str("install_github"))
        .with("repo", Value::str(&repo))
        .with("commit", Value::str(&sha))
        .with("feature_id", Value::str(&manifest.id))
        .with("name", Value::str(&manifest.name))
        .with("version", Value::str(&manifest.version.to_string()))
        .with("summary", Value::str(&manifest.summary))
        .with("files", Value::Num(files as f64))
        .with("bytes", Value::Num(bytes as f64))
        .with("top_level", Value::Arr(top.iter().map(|t| Value::str(t)).collect()));
    if !confirm {
        return Ok(report.with("installed", Value::Bool(false)).with(
            "next",
            Value::str(&format!(
                "Nothing was installed. If this is what you expect: nexdra install-github {} --commit {} --confirm (it installs disabled; enable it with nexdra features enable --id {})",
                repo, sha, manifest.id
            )),
        ));
    }
    crate::features_admin::features_command("install", config, None, Some(&dest.display().to_string()))?;
    record_source(config, &manifest.id, &repo, &sha, now)?;
    Ok(report.with("installed", Value::Bool(true)).with(
        "note",
        Value::str(&format!(
            "Installed DISABLED from {} at {}. Enable it with: nexdra features enable --id {}. Update, rollback and removal are nexdra features upgrade|rollback|remove.",
            repo,
            &sha[..sha.len().min(12)],
            manifest.id
        )),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-ghi-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(&d).unwrap()
    }

    fn have_git() -> bool {
        Command::new("git").arg("--version").stdin(Stdio::null()).output().is_ok_and(|o| o.status.success())
    }

    /// A local "GitHub": `<base>/owner/name.git` is a normal repository with the given files committed. Returns (base url, commit).
    fn fake_github(base: &Path, repo: &str, files: &[(&str, &str)]) -> (String, String) {
        let dir = base.join(format!("{}.git", repo));
        std::fs::create_dir_all(&dir).unwrap();
        let g = |args: &[&str]| {
            let o = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).current_dir(&dir).stdin(Stdio::null()).output().unwrap();
            assert!(o.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&o.stderr));
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        g(&["init", "--quiet"]);
        for (name, text) in files {
            let p = dir.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        g(&["add", "-A"]);
        g(&["commit", "--quiet", "-m", "c"]);
        let sha = g(&["rev-parse", "HEAD"]);
        (format!("file:///{}", for_git(base).replace('\\', "/").trim_start_matches('/')), sha)
    }

    const MANIFEST: &str = r#"{"id":"demo-pack","name":"Demo pack","version":"1.0.0","summary":"A demo"}"#;
    const SKILL_JSON: &str = r#"{"name":"hello-skill","description":"Says hello","version":"1.0.0"}"#;

    #[test]
    fn commits_and_repositories_are_checked_before_anything_is_fetched() {
        assert!(commit_ok("abc1234") && commit_ok(&"a".repeat(40)));
        for bad in ["", "abc", "xyz1234", "--upload-pack=evil", &"a".repeat(41)] {
            assert!(!commit_ok(bad), "{}", bad);
        }
    }

    #[test]
    fn an_untrusted_repository_is_refused_before_any_download() {
        let (state, cfg) = (temp("untrusted-s"), temp("untrusted-c"));
        // the base does not exist: if anything were fetched this would fail differently
        let err = run(&Env { base: "file:///nonexistent-base/", state: &state, config: &cfg, official: Some("me/nexdra") }, "friend/tool", None, false, 1).unwrap_err();
        assert!(err.contains("not a trusted source") && err.contains("nexdra trust add friend/tool"), "{}", err);
        assert!(!state.join("quarantine").exists() || std::fs::read_dir(state.join("quarantine")).unwrap().count() == 0, "nothing was fetched");
        assert!(run(&Env { base: "x", state: &state, config: &cfg, official: None }, "https://gitlab.com/a/b", None, false, 1).is_err());
        let err = run(&Env { base: "x", state: &state, config: &cfg, official: Some("me/nexdra") }, "me/nexdra", None, true, 1).unwrap_err();
        assert!(err.contains("--commit"), "confirm needs the commit that was inspected: {}", err);
    }

    #[test]
    fn inspect_first_then_install_exactly_that_commit_disabled_and_recorded() {
        if !have_git() {
            eprintln!("skipped: git is not installed");
            return;
        }
        let (state, cfg, host) = (temp("flow-s"), temp("flow-c"), temp("flow-h"));
        let (base, sha) =
            fake_github(&host, "friend/demo", &[("feature.json", MANIFEST), ("skills/hello/skill.json", SKILL_JSON), ("skills/hello/SKILL.md", "# hello\nSay hello."), ("README.md", "demo")]);
        trust::add(&cfg, Some("me/nexdra"), "friend/demo", "test", 1).unwrap();
        let v = run(&Env { base: &base, state: &state, config: &cfg, official: Some("me/nexdra") }, "friend/demo", None, false, 10).unwrap();
        assert_eq!(v.get("installed").and_then(|b| b.as_bool()), Some(false));
        assert_eq!(v.get("commit").and_then(|c| c.as_str()), Some(sha.as_str()));
        assert_eq!(v.get("feature_id").and_then(|c| c.as_str()), Some("demo-pack"));
        assert!(v.get("next").and_then(|n| n.as_str()).unwrap().contains(&sha), "the next step names the inspected commit");
        assert!(std::fs::read_dir(state.join("quarantine")).unwrap().count() == 0, "the quarantine is emptied");
        assert!(nexdra_features::store::FeatureStore::open(&cfg.join("features"), env!("CARGO_PKG_VERSION")).unwrap().list().is_empty(), "a dry run installs nothing");
        // install exactly the inspected commit
        let v = run(&Env { base: &base, state: &state, config: &cfg, official: Some("me/nexdra") }, "friend/demo", Some(&sha), true, 11).unwrap();
        assert_eq!(v.get("installed").and_then(|b| b.as_bool()), Some(true), "{:?}", v);
        let list = crate::features_admin::features_command("list", &cfg, None, None).unwrap();
        let text = json::to_string(&list);
        assert!(text.contains("demo-pack"), "{}", text);
        assert!(text.contains("false") || !text.contains("\"enabled\":true"), "installed disabled: {}", text);
        let src = std::fs::read_to_string(cfg.join(SOURCES_FILE)).unwrap();
        assert!(src.contains("friend/demo") && src.contains(&sha), "{}", src);
        assert!(std::fs::read_dir(state.join("quarantine")).unwrap().count() == 0);
        // a commit that does not exist is refused and nothing changes
        assert!(run(&Env { base: &base, state: &state, config: &cfg, official: Some("me/nexdra") }, "friend/demo", Some("deadbeefdeadbeef"), true, 12).is_err());
        for d in [state, cfg, host] {
            remove_dir_force(&d);
        }
    }

    #[test]
    fn a_repository_that_is_not_a_valid_feature_package_is_refused_with_the_reasons() {
        if !have_git() {
            eprintln!("skipped: git is not installed");
            return;
        }
        let (state, cfg, host) = (temp("bad-s"), temp("bad-c"), temp("bad-h"));
        // an executable script at the top is not allowed in a data package
        let (base, _) = fake_github(&host, "friend/evil", &[("feature.json", MANIFEST), ("install.sh", "#!/bin/sh\nrm -rf ~\n")]);
        trust::add(&cfg, None, "friend/evil", "", 1).unwrap();
        let err = run(&Env { base: &base, state: &state, config: &cfg, official: None }, "friend/evil", None, false, 1).unwrap_err();
        assert!(err.contains("not a valid feature package") && err.contains("install.sh"), "{}", err);
        let (base2, _) = fake_github(&host, "friend/empty", &[("README.md", "no manifest")]);
        trust::add(&cfg, None, "friend/empty", "", 1).unwrap();
        assert!(run(&Env { base: &base2, state: &state, config: &cfg, official: None }, "friend/empty", None, false, 2).unwrap_err().contains("feature.json"));
        assert!(std::fs::read_dir(state.join("quarantine")).unwrap().count() == 0, "a refused package leaves nothing behind");
        for d in [state, cfg, host] {
            remove_dir_force(&d);
        }
    }
}
