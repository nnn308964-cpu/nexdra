//! The Dependency Manager: one place that knows what Nexdra can use, whether it is present and usable, what it
//! enables, and how to install it on this platform. Modules ask it; none of them installs anything on its own.
//!
//! Rules it enforces:
//! * nothing is installed without an explicit approval passed by the caller (`install` refuses otherwise);
//! * nothing is installed with privilege escalation: a plan that needs root is shown for the user to run themselves;
//! * "installed" is never taken as "working": after an install the version is read again and, where the capability
//!   has a functional check (OpenSSL: a real seal/unseal round trip), that check must pass before the capability is
//!   reported active;
//! * a missing dependency degrades only the capability that needs it.
//!
//! Probes cover system executables, Python packages and Node packages. The other kinds (Rust crates, AI models,
//! provider capabilities) are modelled so a registry entry can name them, but report "no probe for this kind" instead
//! of guessing; the provider and model checks live with the provider code.

use crate::json::Value;
use crate::ossl;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    SystemExecutable,
    PythonPackage,
    NodePackage,
    RustCrate,
    ExternalTool,
    AiModel,
    ProviderCapability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Without it a specific operation cannot work (only that operation is blocked).
    Required,
    /// Enables extra functionality; the runtime continues without it.
    Optional,
    /// Improves performance or reliability; the user is informed, never forced.
    Recommended,
}

#[derive(Debug, Clone)]
pub struct Dependency {
    pub id: &'static str,
    pub kind: Kind,
    /// Executable name, or package/module name for packages.
    pub name: &'static str,
    pub class: Class,
    /// Capability id this dependency activates.
    pub capability: &'static str,
    /// What the user loses without it, in one sentence.
    pub affects: &'static str,
    /// What still works.
    pub still_works: &'static str,
    pub min_major: u32,
    /// Package name per package manager (the manager ids are those of `managers()`).
    pub packages: &'static [(&'static str, &'static str)],
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Present { version: String },
    Missing { reason: String },
    Unsupported { found: String, needed: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstallPlan {
    pub manager: String,
    pub argv: Vec<String>,
    pub needs_root: bool,
    /// What to run by hand when automatic installation is not possible.
    pub manual: String,
}

pub fn registry() -> Vec<Dependency> {
    vec![
        Dependency {
            id: "openssl",
            kind: Kind::SystemExecutable,
            name: "openssl",
            class: Class::Optional,
            capability: "encrypted_storage",
            affects: "Encrypted persistent storage for waiting sub-agent sessions (and signed, sealed local files)",
            still_works: "Everything else; waiting sub-agents are kept in memory for this session only and are lost when it ends",
            min_major: 3,
            packages: &[("pkg", "openssl-tool"), ("apt", "openssl"), ("dnf", "openssl"), ("apk", "openssl"), ("pacman", "openssl"), ("brew", "openssl@3")],
        },
        Dependency {
            id: "python3",
            kind: Kind::SystemExecutable,
            name: "python3",
            class: Class::Optional,
            capability: "python_modules",
            affects: "Python-based modules and the project's Python tests",
            still_works: "The Rust host and the terminal interface",
            min_major: 3,
            packages: &[("pkg", "python"), ("apt", "python3"), ("dnf", "python3"), ("apk", "python3"), ("pacman", "python"), ("brew", "python")],
        },
        Dependency {
            id: "git",
            kind: Kind::SystemExecutable,
            name: "git",
            class: Class::Recommended,
            capability: "version_control",
            affects: "Working with git repositories from agent tools",
            still_works: "Everything else",
            min_major: 2,
            packages: &[("pkg", "git"), ("apt", "git"), ("dnf", "git"), ("apk", "git"), ("pacman", "git"), ("brew", "git")],
        },
        Dependency {
            id: "ripgrep",
            kind: Kind::SystemExecutable,
            name: "rg",
            class: Class::Recommended,
            capability: "fast_search",
            affects: "Faster content search (the built-in search still works, only slower on large trees)",
            still_works: "Everything, including search",
            min_major: 11,
            packages: &[("pkg", "ripgrep"), ("apt", "ripgrep"), ("dnf", "ripgrep"), ("apk", "ripgrep"), ("pacman", "ripgrep"), ("brew", "ripgrep")],
        },
    ]
}

pub fn find(id: &str) -> Option<Dependency> {
    registry().into_iter().find(|d| d.id == id)
}

fn exe_for(d: &Dependency) -> String {
    if d.id == "openssl" {
        ossl::binary()
    } else {
        d.name.to_string()
    }
}

fn first_number(text: &str) -> Option<(u32, String)> {
    for tok in text.split(|c: char| c.is_whitespace() || c == ',') {
        let t = tok.trim_matches(|c: char| !c.is_ascii_digit() && c != '.');
        if let Some(maj) = t.split('.').next().and_then(|m| m.parse::<u32>().ok()) {
            if t.contains('.') || maj > 0 {
                return Some((maj, t.to_string()));
            }
        }
    }
    None
}

fn run_text(exe: &str, args: &[&str]) -> Result<String, String> {
    let o = Command::new(exe).args(args).stdin(Stdio::null()).output().map_err(|e| format!("cannot run '{}': {}", exe, e))?;
    if !o.status.success() {
        return Err(format!("'{}' exited with {}", exe, o.status));
    }
    let mut t = String::from_utf8_lossy(&o.stdout).to_string();
    if t.trim().is_empty() {
        t = String::from_utf8_lossy(&o.stderr).to_string();
    }
    Ok(t.lines().next().unwrap_or("").trim().to_string())
}

/// Reads the dependency's state. Never installs anything.
pub fn status(d: &Dependency) -> Status {
    match d.kind {
        Kind::SystemExecutable | Kind::ExternalTool => {
            let exe = exe_for(d);
            let args: &[&str] = if d.id == "openssl" { &["version"] } else { &["--version"] };
            let line = match run_text(&exe, args) {
                Ok(l) => l,
                Err(e) => return Status::Missing { reason: e },
            };
            if d.id == "openssl" && !line.starts_with("OpenSSL") {
                return Status::Unsupported { found: line, needed: "OpenSSL 3.x (LibreSSL lacks Ed25519 raw signing)".into() };
            }
            match first_number(&line) {
                Some((maj, v)) if maj >= d.min_major => Status::Present { version: if d.id == "openssl" { line } else { v } },
                Some((_, v)) => Status::Unsupported { found: v, needed: format!("version {}.x or newer", d.min_major) },
                None => Status::Present { version: line },
            }
        }
        Kind::PythonPackage => match run_text("python3", &["-c", &format!("import {0}; print(getattr({0}, '__version__', 'installed'))", d.name)]) {
            Ok(v) => Status::Present { version: v },
            Err(e) => Status::Missing { reason: e },
        },
        Kind::NodePackage => match run_text("node", &["-e", &format!("console.log(require('{}/package.json').version)", d.name)]) {
            Ok(v) => Status::Present { version: v },
            Err(e) => Status::Missing { reason: e },
        },
        Kind::RustCrate | Kind::AiModel | Kind::ProviderCapability => Status::Missing { reason: "no probe for this kind here (checked by the provider and build code)".into() },
    }
}

fn on_path(exe: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(exe).is_file()))
}

fn is_root() -> bool {
    Command::new("id").arg("-u").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0").unwrap_or(false)
}

/// The package manager of this machine, or None. Termux is recognised by its prefix, so `apt` there is not mistaken
/// for a system apt that would need root.
pub fn detect_manager() -> Option<&'static str> {
    if std::env::var("PREFIX").is_ok_and(|p| p.contains("com.termux")) && on_path("pkg") {
        return Some("pkg");
    }
    ["apt", "dnf", "apk", "pacman", "brew"].into_iter().find(|m| on_path(if *m == "apt" { "apt-get" } else { m }))
}

pub fn plan(d: &Dependency) -> Option<InstallPlan> {
    plan_for(d, detect_manager()?)
}

pub fn plan_for(d: &Dependency, manager: &str) -> Option<InstallPlan> {
    let pkg = d.packages.iter().find(|(m, _)| *m == manager)?.1;
    let (argv, root): (Vec<&str>, bool) = match manager {
        "pkg" => (vec!["pkg", "install", "-y", pkg], false),
        "apt" => (vec!["apt-get", "install", "-y", pkg], true),
        "dnf" => (vec!["dnf", "install", "-y", pkg], true),
        "apk" => (vec!["apk", "add", pkg], true),
        "pacman" => (vec!["pacman", "-S", "--noconfirm", pkg], true),
        "brew" => (vec!["brew", "install", pkg], false),
        _ => return None,
    };
    let manual = format!("{}{}", if root { "sudo " } else { "" }, argv.join(" "));
    Some(InstallPlan { manager: manager.into(), argv: argv.into_iter().map(String::from).collect(), needs_root: root, manual })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verification {
    pub status: Status,
    /// None when the capability has no functional check; Some(Err) when the tool is present but does not work.
    pub functional: Option<Result<(), String>>,
}

impl Verification {
    pub fn active(&self) -> bool {
        matches!(self.status, Status::Present { .. }) && !matches!(self.functional, Some(Err(_)))
    }
}

/// Version check plus, where one exists, a real use of the capability (not just "the file exists").
pub fn verify(d: &Dependency) -> Verification {
    let st = status(d);
    let functional = if matches!(st, Status::Present { .. }) && d.id == "openssl" { Some(openssl_round_trip()) } else { None };
    Verification { status: st, functional }
}

fn openssl_round_trip() -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("nx-deps-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
    let r = (|| {
        let s = ossl::Sealer::open(&dir)?;
        let sealed = s.seal(b"nexdra-self-test")?;
        if sealed.windows(16).any(|w| w == b"nexdra-self-test") {
            return Err("sealed data still contains the plaintext".to_string());
        }
        if s.unseal(&sealed)? != b"nexdra-self-test" {
            return Err("unsealed data differs".to_string());
        }
        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        if s.unseal(&tampered).is_ok() {
            return Err("a changed file was accepted".to_string());
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    r
}

#[derive(Debug, Clone)]
pub struct InstallReport {
    pub ran: Vec<String>,
    pub exit_ok: bool,
    pub output_tail: String,
    pub verification: Verification,
}

/// Runs the plan. `approved` must be true: the caller obtained an explicit yes for exactly this command. A plan that
/// needs root is refused (the user runs it by hand); nothing here prompts for or uses privileges.
pub fn install(d: &Dependency, plan: &InstallPlan, approved: bool) -> Result<InstallReport, String> {
    if !approved {
        return Err("installation needs explicit approval; nothing was run".into());
    }
    if plan.needs_root && !is_root() {
        return Err(format!("this needs administrator rights, which Nexdra never requests. Run it yourself: {}", plan.manual));
    }
    let out = Command::new(&plan.argv[0]).args(&plan.argv[1..]).stdin(Stdio::null()).output().map_err(|e| format!("cannot run {}: {}", plan.argv[0], e))?;
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    let tail: Vec<&str> = text.lines().rev().take(6).collect();
    Ok(InstallReport { ran: plan.argv.clone(), exit_ok: out.status.success(), output_tail: tail.into_iter().rev().collect::<Vec<_>>().join("\n"), verification: verify(d) })
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::SystemExecutable => "system_executable",
        Kind::PythonPackage => "python_package",
        Kind::NodePackage => "node_package",
        Kind::RustCrate => "rust_crate",
        Kind::ExternalTool => "external_tool",
        Kind::AiModel => "ai_model",
        Kind::ProviderCapability => "provider_capability",
    }
}

pub fn status_json(d: &Dependency, v: &Verification) -> Value {
    let (state, detail) = match &v.status {
        Status::Present { version } => ("present", version.clone()),
        Status::Missing { reason } => ("missing", reason.clone()),
        Status::Unsupported { found, needed } => ("unsupported", format!("found {}, needs {}", found, needed)),
    };
    let broken = matches!(v.functional, Some(Err(_)));
    let mut o = Value::obj()
        .with("id", Value::str(d.id))
        .with("kind", Value::str(kind_name(d.kind)))
        .with(
            "class",
            Value::str(match d.class {
                Class::Required => "required",
                Class::Optional => "optional",
                Class::Recommended => "recommended",
            }),
        )
        .with("capability", Value::str(d.capability))
        .with("state", Value::str(if broken { "broken" } else { state }))
        .with("detail", Value::str(&detail))
        .with("active", Value::Bool(v.active()))
        .with("affects", Value::str(d.affects))
        .with("still_works", Value::str(d.still_works));
    if let Some(Err(e)) = &v.functional {
        o = o.with("functional_error", Value::str(e));
    }
    if !v.active() {
        match plan(d) {
            Some(p) => o = o.with("install", Value::obj().with("manager", Value::str(&p.manager)).with("command", Value::str(&p.manual)).with("needs_root", Value::Bool(p.needs_root))),
            None => {
                o = o.with(
                    "install",
                    Value::obj()
                        .with("manager", Value::str("none"))
                        .with("command", Value::str(&format!("install '{}' with your system's package manager", d.name)))
                        .with("needs_root", Value::Bool(false)),
                )
            }
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_per_manager_never_escalate() {
        let d = find("openssl").unwrap();
        let t = plan_for(&d, "pkg").unwrap();
        assert_eq!(t.argv, ["pkg", "install", "-y", "openssl-tool"]);
        assert!(!t.needs_root);
        let a = plan_for(&d, "apt").unwrap();
        assert!(a.needs_root && a.manual.starts_with("sudo "));
        assert!(!a.argv.iter().any(|x| x == "sudo"));
        assert!(plan_for(&d, "unknown").is_none());
    }

    #[test]
    fn install_requires_approval_and_refuses_root_plans() {
        let d = find("git").unwrap();
        let p = plan_for(&d, "apt").unwrap();
        assert!(install(&d, &p, false).unwrap_err().contains("approval"));
        if !is_root() {
            assert!(install(&d, &p, true).unwrap_err().contains("never requests"));
        }
    }

    #[test]
    fn version_parsing() {
        assert_eq!(first_number("OpenSSL 3.0.13 30 Jan 2024").unwrap().0, 3);
        assert_eq!(first_number("git version 2.43.0").unwrap().1, "2.43.0");
        assert_eq!(first_number("ripgrep 14.1.0").unwrap().0, 14);
        assert!(first_number("no digits").is_none());
    }
}
