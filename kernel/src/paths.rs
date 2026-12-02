//! Central, working-directory-independent locations (`NexdraPaths`).
//!
//! Nothing here reads the current directory except the explicit legacy fallback. Every location is absolute, comes from the
//! person's choice (`--state`, `NEXDRA_DATA_DIR`) or from the platform's convention for per-user data:
//! Linux/BSD `$XDG_DATA_HOME/nexdra` (else `~/.local/share/nexdra`; this is also Termux's layout, where `$HOME` is the
//! Termux home), macOS `~/Library/Application Support/Nexdra`, Windows `%LOCALAPPDATA%\Nexdra` (else the profile).
//! The resolver is a pure function of an environment snapshot so every platform's rule is testable on any host.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    pub fn current() -> Platform {
        match crate::platform::os_family() {
            "windows" => Platform::Windows,
            "macos" => Platform::MacOs,
            _ => Platform::Linux,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `--state DIR` given by the person.
    Flag,
    /// `NEXDRA_DATA_DIR` or `NEXDRA_STATE_DIR`.
    Env,
    /// The platform's per-user data directory.
    Platform,
    /// An older `./.nexdra` found in the current directory while no central directory exists yet (kept, never copied or deleted).
    Legacy,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Flag => "flag",
            Source::Env => "environment",
            Source::Platform => "platform-default",
            Source::Legacy => "legacy-current-directory",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NexdraPaths {
    pub root: PathBuf,
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub env: BTreeMap<String, String>,
    pub platform: Platform,
    /// The current directory, consulted ONLY for the legacy fallback.
    pub cwd: Option<PathBuf>,
}

impl Snapshot {
    pub fn capture() -> Snapshot {
        Snapshot { env: std::env::vars().collect(), platform: Platform::current(), cwd: std::env::current_dir().ok() }
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.env.get(k).map(|s| s.as_str()).filter(|s| !s.is_empty())
    }
}

fn absolute(p: &Path) -> Result<PathBuf, String> {
    if p.is_absolute() {
        Ok(p.to_path_buf())
    } else {
        Err(format!("'{}' is not an absolute path; Nexdra data locations never depend on the current directory", p.display()))
    }
}

/// The per-user data directory for a platform, from an environment snapshot. Never relative.
pub fn platform_default(snap: &Snapshot) -> Result<PathBuf, String> {
    let home = || snap.get("HOME").or_else(|| snap.get("USERPROFILE")).map(PathBuf::from).ok_or_else(|| "cannot find the home directory (HOME is not set); set NEXDRA_DATA_DIR".to_string());
    let p = match snap.platform {
        Platform::Windows => match snap.get("LOCALAPPDATA") {
            Some(l) => PathBuf::from(l).join("Nexdra"),
            None => snap
                .get("USERPROFILE")
                .map(PathBuf::from)
                .ok_or("cannot find the Windows profile (LOCALAPPDATA and USERPROFILE are not set); set NEXDRA_DATA_DIR")?
                .join("AppData")
                .join("Local")
                .join("Nexdra"),
        },
        Platform::MacOs => home()?.join("Library").join("Application Support").join("Nexdra"),
        Platform::Linux => match snap.get("XDG_DATA_HOME") {
            Some(x) if Path::new(x).is_absolute() => PathBuf::from(x).join("nexdra"),
            _ => home()?.join(".local").join("share").join("nexdra"),
        },
    };
    absolute(&p)
}

/// Resolution order: `--state`, `NEXDRA_STATE_DIR`/`NEXDRA_DATA_DIR`, an existing central directory, a legacy `./.nexdra`
/// (only while no central directory exists), the platform default. A relative flag or variable is made absolute against the
/// current directory ONCE, here, so nothing later depends on where the process is.
pub fn resolve(flag: Option<&str>, snap: &Snapshot) -> Result<NexdraPaths, String> {
    let make_abs = |s: &str| -> Result<PathBuf, String> {
        let p = PathBuf::from(s);
        if p.is_absolute() {
            return Ok(p);
        }
        let cwd = snap.cwd.clone().ok_or("the current directory is unavailable; give an absolute path")?;
        Ok(cwd.join(p))
    };
    if let Some(f) = flag {
        return Ok(NexdraPaths { root: make_abs(f)?, source: Source::Flag });
    }
    if let Some(e) = snap.get("NEXDRA_STATE_DIR").or_else(|| snap.get("NEXDRA_DATA_DIR")) {
        return Ok(NexdraPaths { root: make_abs(e)?, source: Source::Env });
    }
    let central = platform_default(snap)?;
    if !central.exists() {
        if let Some(c) = &snap.cwd {
            let legacy = c.join(".nexdra");
            if legacy.is_dir() {
                return Ok(NexdraPaths { root: legacy, source: Source::Legacy });
            }
        }
    }
    Ok(NexdraPaths { root: central, source: Source::Platform })
}

/// The named sub-locations. All live under `root`; none is created here.
impl NexdraPaths {
    pub const NAMES: [&'static str; 13] = ["config", "data", "state", "cache", "logs", "sessions", "conversations", "memory", "credentials", "plugins", "skills", "databases", "backups"];
    pub fn sub(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    pub fn temp(&self) -> PathBuf {
        self.root.join("temp")
    }
    pub fn all(&self) -> Vec<(String, PathBuf)> {
        let mut v: Vec<(String, PathBuf)> = Self::NAMES.iter().map(|n| (n.to_string(), self.sub(n))).collect();
        v.push(("temp".into(), self.temp()));
        v
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub files: u64,
    pub bytes: u64,
    pub skipped_links: Vec<String>,
    pub dry_run: bool,
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>, links: &mut Vec<String>) -> Result<(), String> {
    for e in std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {}", dir.display(), e))? {
        let e = e.map_err(|e| e.to_string())?;
        let p = e.path();
        let ft = e.file_type().map_err(|e| e.to_string())?;
        if ft.is_symlink() {
            links.push(p.strip_prefix(root).unwrap_or(&p).display().to_string());
        } else if ft.is_dir() {
            walk_files(root, &p, out, links)?;
        } else if ft.is_file() {
            out.push(p);
        }
    }
    Ok(())
}

/// Copy an older state directory into the central location. Never moves or deletes the original; copies into a temporary
/// sibling, verifies every file byte for byte, then renames it into place (so an interruption leaves no half-filled central
/// directory), and leaves a marker on both sides. Refuses when the central directory already has content. Symbolic links
/// are not followed or copied (reported).
pub fn migrate(legacy: &Path, central: &Path, dry_run: bool) -> Result<MigrationReport, String> {
    if !legacy.is_dir() {
        return Err(format!("{} is not a directory; nothing to migrate", legacy.display()));
    }
    if central.exists() && std::fs::read_dir(central).map(|mut d| d.next().is_some()).unwrap_or(true) {
        return Err(format!("the central directory {} already has content; refusing to merge two histories", central.display()));
    }
    if central.starts_with(legacy) || legacy.starts_with(central) {
        return Err("the old and the central directory contain one another".into());
    }
    let mut files = vec![];
    let mut report = MigrationReport { dry_run, ..Default::default() };
    walk_files(legacy, legacy, &mut files, &mut report.skipped_links)?;
    files.retain(|f| f.file_name().map(|n| n != "MIGRATED_TO").unwrap_or(true));
    if dry_run {
        for f in &files {
            report.files += 1;
            report.bytes += std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        }
        return Ok(report);
    }
    let parent = central.parent().ok_or("the central directory has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
    let tmp = parent.join(format!(".nexdra-migrating-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let result = (|| -> Result<(), String> {
        for f in &files {
            let rel = f.strip_prefix(legacy).map_err(|e| e.to_string())?;
            let to = tmp.join(rel);
            if let Some(d) = to.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::copy(f, &to).map_err(|e| format!("cannot copy {}: {}", f.display(), e))?;
            let (a, b) = (std::fs::read(f).map_err(|e| e.to_string())?, std::fs::read(&to).map_err(|e| e.to_string())?);
            if a != b {
                return Err(format!("verification failed for {}", rel.display()));
            }
            report.files += 1;
            report.bytes += a.len() as u64;
        }
        std::fs::write(tmp.join("MIGRATED_FROM"), format!("{}\n", legacy.display())).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if central.exists() {
        let _ = std::fs::remove_dir(central); // empty, checked above
    }
    std::fs::rename(&tmp, central).map_err(|e| {
        let _ = std::fs::remove_dir_all(&tmp);
        format!("cannot put the copy in place: {}", e)
    })?;
    let _ = std::fs::write(legacy.join("MIGRATED_TO"), format!("{}\n", central.display()));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(p: Platform, kv: &[(&str, &str)], cwd: &str) -> Snapshot {
        Snapshot { env: kv.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), platform: p, cwd: Some(PathBuf::from(cwd)) }
    }

    #[test]
    fn each_platform_follows_its_own_convention() {
        assert_eq!(platform_default(&snap(Platform::Linux, &[("HOME", "/home/u")], "/x")).unwrap(), PathBuf::from("/home/u/.local/share/nexdra"));
        assert_eq!(platform_default(&snap(Platform::Linux, &[("HOME", "/home/u"), ("XDG_DATA_HOME", "/data")], "/x")).unwrap(), PathBuf::from("/data/nexdra"));
        assert_eq!(
            platform_default(&snap(Platform::Linux, &[("HOME", "/home/u"), ("XDG_DATA_HOME", "relative")], "/x")).unwrap(),
            PathBuf::from("/home/u/.local/share/nexdra"),
            "a relative XDG value is ignored, as the spec says"
        );
        // Termux: HOME is the Termux home; the Linux rule applies and stays inside it
        let t = "/data/data/com.termux/files/home";
        assert_eq!(platform_default(&snap(Platform::Linux, &[("HOME", t), ("PREFIX", "/data/data/com.termux/files/usr")], "/sdcard")).unwrap(), PathBuf::from(format!("{}/.local/share/nexdra", t)));
        assert_eq!(platform_default(&snap(Platform::MacOs, &[("HOME", "/Users/u")], "/x")).unwrap(), PathBuf::from("/Users/u/Library/Application Support/Nexdra"));
        assert_eq!(
            platform_default(&snap(Platform::Windows, &[("LOCALAPPDATA", "C:\\Users\\u\\AppData\\Local")], "C:\\x")).is_ok(),
            crate::platform::os_family() == "windows",
            "absolute-ness is judged by the host OS"
        );
    }

    #[test]
    fn a_missing_home_is_an_error_not_a_relative_path() {
        assert!(platform_default(&snap(Platform::Linux, &[], "/x")).unwrap_err().contains("NEXDRA_DATA_DIR"));
    }

    #[test]
    fn the_result_does_not_depend_on_the_current_directory() {
        let kv = [("HOME", "/home/u")];
        let a = resolve(None, &snap(Platform::Linux, &kv, "/nonexistent-a")).unwrap();
        let b = resolve(None, &snap(Platform::Linux, &kv, "/nonexistent-b")).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.source, Source::Platform);
    }

    #[test]
    fn flag_beats_environment_beats_default_and_relative_input_is_fixed_once() {
        let s = snap(Platform::Linux, &[("HOME", "/home/u"), ("NEXDRA_DATA_DIR", "/env")], "/work");
        assert_eq!(resolve(Some("/flag"), &s).unwrap(), NexdraPaths { root: "/flag".into(), source: Source::Flag });
        assert_eq!(resolve(None, &s).unwrap(), NexdraPaths { root: "/env".into(), source: Source::Env });
        assert_eq!(resolve(Some("rel/state"), &s).unwrap().root, PathBuf::from("/work/rel/state"));
    }

    #[test]
    fn a_legacy_directory_is_used_only_until_a_central_one_exists_and_is_never_copied() {
        let base = std::env::temp_dir().join(format!("nexdra-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (home, cwd) = (base.join("home"), base.join("cwd"));
        std::fs::create_dir_all(cwd.join(".nexdra")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let s = Snapshot { env: [("HOME".to_string(), home.display().to_string())].into(), platform: Platform::Linux, cwd: Some(cwd.clone()) };
        let r = resolve(None, &s).unwrap();
        assert_eq!((r.source, r.root.clone()), (Source::Legacy, cwd.join(".nexdra")));
        std::fs::create_dir_all(home.join(".local/share/nexdra")).unwrap();
        assert_eq!(resolve(None, &s).unwrap().source, Source::Platform, "once the central directory exists it wins");
        assert!(cwd.join(".nexdra").is_dir(), "the old directory is left alone");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn migration_copies_verifies_marks_and_never_touches_the_original() {
        let base = std::env::temp_dir().join(format!("nexdra-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (old, new) = (base.join("old/.nexdra"), base.join("home/central"));
        std::fs::create_dir_all(old.join("sessions/a")).unwrap();
        std::fs::write(old.join("sessions/a/log.json"), "{\"x\":1}").unwrap();
        std::fs::write(old.join("journal"), "j").unwrap();
        let dry = migrate(&old, &new, true).unwrap();
        assert_eq!((dry.files, dry.dry_run, new.exists()), (2, true, false), "a dry run changes nothing");
        let r = migrate(&old, &new, false).unwrap();
        assert_eq!(r.files, 2);
        assert_eq!(std::fs::read_to_string(new.join("sessions/a/log.json")).unwrap(), "{\"x\":1}");
        assert!(new.join("MIGRATED_FROM").is_file() && old.join("MIGRATED_TO").is_file());
        assert_eq!(std::fs::read_to_string(old.join("journal")).unwrap(), "j", "the original is untouched");
        assert!(migrate(&old, &new, false).unwrap_err().contains("already has content"), "a second run refuses to merge");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_link_is_reported_not_followed_and_nested_directories_are_refused() {
        let base = std::env::temp_dir().join(format!("nexdra-mig2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let old = base.join("old");
        std::fs::create_dir_all(&old).unwrap();
        if crate::platform::create_symlink(Path::new("/etc/passwd"), &old.join("link")).is_ok() {
            let r = migrate(&old, &base.join("c"), false).unwrap();
            assert_eq!((r.files, r.skipped_links.clone()), (0, vec!["link".to_string()]));
            assert!(!base.join("c/link").exists());
        }
        assert!(migrate(&old, &old.join("inside"), false).unwrap_err().contains("contain"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn every_named_location_is_absolute_and_inside_the_root() {
        let p = NexdraPaths { root: "/r".into(), source: Source::Flag };
        for (n, d) in p.all() {
            assert!(d.is_absolute() && d.starts_with("/r"), "{} {:?}", n, d);
        }
        for want in ["config", "state", "cache", "logs", "sessions", "conversations", "memory", "credentials", "plugins", "skills", "databases", "backups", "temp"] {
            assert!(p.all().iter().any(|(n, _)| n == want), "{}", want);
        }
    }
}
