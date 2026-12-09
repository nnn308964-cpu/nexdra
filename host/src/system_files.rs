//! Which files are Nexdra's own (system files) and which are the person's, so an agent never edits the program by mistake.
//!
//! The authority is the same one the updater uses: `update/ownership.json` inside an installation (a folder with `VERSION` and
//! `update/ownership.json`). It lists the USER zones (`local/**`, `target/**`, `.git/**`, `.env*`, ...) and says "anything not matched
//! is a system file". Ownership is therefore never guessed from a file's name or folder; it comes from that profile.
//!
//! What it protects: Nexdra's system files can be READ but not written or deleted through the Write tool, an ACS write grant, or a shell
//! command whose analysed arguments name them. The guard is installed in the permission engine by the host, so the model cannot remove
//! it, and a refusal tells the model and the person how to authorize an edit on purpose: start the run with `--allow-system-edit`
//! (or set NEXDRA_ALLOW_SYSTEM_EDIT=1). That is the person's decision only; no tool can pass it.
//!
//! Where the person's own project lives inside the installation folder (a project under `<install>/myproj`), that project is theirs and is
//! not guarded. When the workspace IS the installation (developing Nexdra itself), the system files are guarded until the person allows
//! editing them. Limits: a shell command that writes through a script or a redirect the analysis cannot see is not caught by this guard
//! (the journal records it and the approval rules apply); only the paths the guard sees are refused.

use nexdra_kernel::rules::glob_match;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct SystemFiles {
    /// The installation folder (canonical).
    pub root: PathBuf,
    user_zones: Vec<String>,
    not_installed: Vec<String>,
    /// A folder inside the installation that is the person's own project: nothing in it is a system file.
    own_project: Option<PathBuf>,
}

impl SystemFiles {
    /// Reads the ownership profile of the installation at `root`; None when `root` is not an installation (no VERSION or no profile).
    pub fn load(root: &Path, workspace: &Path) -> Option<SystemFiles> {
        let root = std::fs::canonicalize(root).ok()?;
        if !root.join("VERSION").is_file() {
            return None;
        }
        let text = std::fs::read_to_string(root.join("update").join("ownership.json")).ok()?;
        let v = nexdra_kernel::json::parse(&text).ok()?;
        let list = |k: &str| v.get(k).and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>());
        let user_zones = list("user_zones")?;
        let ws = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
        let own_project = if ws != root && ws.starts_with(&root) { Some(ws) } else { None };
        Some(SystemFiles { root, user_zones, not_installed: list("not_installed").unwrap_or_default(), own_project })
    }

    fn rel(&self, p: &Path) -> Option<String> {
        p.strip_prefix(&self.root).ok().map(|r| r.to_string_lossy().replace('\\', "/")).filter(|r| !r.is_empty())
    }

    /// True when `p` (resolved) is one of Nexdra's own system files.
    pub fn is_system(&self, p: &Path) -> bool {
        if let Some(own) = &self.own_project {
            if p.starts_with(own) {
                return false;
            }
        }
        let Some(rel) = self.rel(p) else { return false };
        !self.user_zones.iter().chain(self.not_installed.iter()).any(|pat| zone_match(pat, &rel))
    }
}

/// Matches an ownership pattern against a relative path: `**` spans folders, a pattern without a slash also matches any file name.
fn zone_match(pattern: &str, rel: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix("/**") {
        if !prefix.contains('*') {
            return rel == prefix || rel.starts_with(&format!("{}/", prefix));
        }
        if let Some(inner) = prefix.strip_prefix("**/") {
            // "**/node_modules/**": the folder name appears anywhere in the path
            return rel.split('/').any(|seg| glob_match(inner, seg));
        }
    }
    if !pattern.contains('/') {
        return rel.rsplit('/').next().map(|name| glob_match(pattern, name)).unwrap_or(false);
    }
    glob_match(&pattern.replace("**/", "*"), rel)
}

/// The refusal text: what the file is, and the person's way to allow the edit.
pub fn refusal(p: &Path) -> String {
    format!(
        "{} is a Nexdra system file (part of the installation, replaced by updates). It can be read but not changed, so the agent does not break the program. If the person really wants it changed, they start the run with --allow-system-edit.",
        p.display()
    )
}

/// The guard the permission engine uses: Some(reason) for a system file, None otherwise.
pub fn guard(sys: SystemFiles) -> nexdra_kernel::permissions::WriteGuard {
    Arc::new(move |p: &Path| if sys.is_system(p) { Some(refusal(p)) } else { None })
}

/// True when the person authorized system edits for this run (the flag or the environment variable; never a tool).
pub fn edit_allowed(flag: bool, env: Option<&str>) -> bool {
    flag || env == Some("1")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(tag: &str) -> PathBuf {
        let p = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-sys-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("update")).unwrap();
        std::fs::write(p.join("VERSION"), "1.0.0\n").unwrap();
        std::fs::write(
            p.join("update").join("ownership.json"),
            r#"{"format":1,"user_zones":["local/**","target/**","**/node_modules/**",".git/**","*.pyc",".env",".env.*"],"not_installed":[".github/**",".gitignore"]}"#,
        )
        .unwrap();
        p
    }

    #[test]
    fn the_ownership_profile_decides_not_the_file_name() {
        let root = install("zones");
        let s = SystemFiles::load(&root, &root).unwrap();
        for sys in ["VERSION", "host/src/session.rs", "update/ownership.json", "prompts/system.md", "release.conf"] {
            assert!(s.is_system(&root.join(sys)), "{} is a system file", sys);
        }
        for user in ["local/notes.md", "target/debug/x", "web/node_modules/a/b.js", "node_modules/a.js", ".git/config", "mod.pyc", ".env", ".env.local", ".github/workflows/ci.yml", ".gitignore"] {
            assert!(!s.is_system(&root.join(user)), "{} is not a system file", user);
        }
        assert!(!s.is_system(&root.parent().unwrap().join("elsewhere.txt")), "outside the installation nothing is system");
        assert!(!s.is_system(&root), "the folder itself is not a file");
    }

    #[test]
    fn a_folder_that_is_not_an_installation_has_no_system_files() {
        let p = std::env::temp_dir().join(format!("nexdra-sys-none-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        assert!(SystemFiles::load(&p, &p).is_none());
        std::fs::write(p.join("VERSION"), "1").unwrap();
        assert!(SystemFiles::load(&p, &p).is_none(), "VERSION alone is not enough: the ownership profile is required");
    }

    #[test]
    fn the_persons_own_project_inside_the_installation_is_theirs() {
        let root = install("own");
        std::fs::create_dir_all(root.join("myproj")).unwrap();
        let s = SystemFiles::load(&root, &root.join("myproj")).unwrap();
        assert!(!s.is_system(&root.join("myproj").join("main.py")));
        assert!(s.is_system(&root.join("host").join("a.rs")), "the rest of the installation is still guarded");
    }

    #[test]
    fn the_flag_or_the_variable_allows_edits_and_a_refusal_says_how() {
        assert!(edit_allowed(true, None) && edit_allowed(false, Some("1")));
        assert!(!edit_allowed(false, None) && !edit_allowed(false, Some("0")));
        assert!(refusal(Path::new("/x/VERSION")).contains("--allow-system-edit"));
    }
}
