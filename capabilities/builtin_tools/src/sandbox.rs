//! Optional OS isolation for the Shell tool: Bubblewrap (`bwrap`) on Linux.
//!
//! OFF by default (nothing changes until the person turns it on). `NEXDRA_SANDBOX=bwrap` runs every `sh -c` command of the Shell
//! tool inside a Bubblewrap sandbox:
//!
//! * the whole filesystem is mounted READ-ONLY, `/tmp` is a fresh private tmpfs, `/dev` and `/proc` are minimal;
//! * the home directory is hidden (an empty tmpfs): `~/.ssh`, `~/.aws`, `~/.config/nexdra`, other projects and every other file
//!   in it are invisible. Paths that a build needs from it (a Rust toolchain, a package cache) are added back with
//!   `NEXDRA_SANDBOX_READABLE` (read-only) or `NEXDRA_SANDBOX_WRITABLE` (read-write), colon-separated on Unix;
//! * only the command's working directory (the authorized workspace) is writable, and a `.nexdra` state directory inside it is
//!   hidden again;
//! * there is NO network unless `NEXDRA_SANDBOX_NET=1`; process, IPC and hostname namespaces are separate; the sandbox dies with
//!   the host, and a new session blocks terminal-injection (`TIOCSTI`).
//!
//! FAIL CLOSED: when the sandbox was asked for but cannot be used (not Linux, `bwrap` missing, user namespaces refused, an unknown
//! mode word), the command is NOT run and the error says why. It never silently falls back to running unisolated.
//!
//! Limits (read before relying on it): only the `sh` Shell tool is covered (PowerShell is refused while the sandbox is on; the Read
//! and Write tools run in the host process, confined by path grants only); only Linux with Bubblewrap and unprivileged user
//! namespaces (Termux/Android usually has neither; macOS and Windows are not supported); an isolated command can still use the CPU,
//! memory and disk space of the user and can write anywhere inside the workspace; permission decisions still record
//! `isolation: none` because they are made before the command runs (the tool result carries the real `isolation` value); a
//! kernel or Bubblewrap flaw defeats it. It reduces what a command can reach, it is not a security boundary against a determined attacker.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Bubblewrap,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub mode: Mode,
    /// Network inside the sandbox (default: none).
    pub network: bool,
    pub readable: Vec<PathBuf>,
    pub writable: Vec<PathBuf>,
}

fn path_list(v: Option<String>) -> Vec<PathBuf> {
    v.map(|s| std::env::split_paths(&s).filter(|p| !p.as_os_str().is_empty()).collect()).unwrap_or_default()
}

impl Config {
    /// Reads `NEXDRA_SANDBOX`, `NEXDRA_SANDBOX_NET`, `NEXDRA_SANDBOX_READABLE`, `NEXDRA_SANDBOX_WRITABLE`. An unknown mode word is an
    /// error (the person asked for something we do not provide, so nothing runs).
    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> Result<Config, String> {
        let mode = match get("NEXDRA_SANDBOX").map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("off") | Some("0") | Some("none") => Mode::Off,
            Some("bwrap") | Some("bubblewrap") | Some("on") | Some("1") => Mode::Bubblewrap,
            Some(other) => return Err(format!("NEXDRA_SANDBOX='{}' is not a known mode: use off or bwrap. Nothing was run.", other)),
        };
        let network = matches!(get("NEXDRA_SANDBOX_NET").map(|s| s.trim().to_ascii_lowercase()).as_deref(), Some("1") | Some("on") | Some("true") | Some("yes"));
        Ok(Config { mode, network, readable: path_list(get("NEXDRA_SANDBOX_READABLE")), writable: path_list(get("NEXDRA_SANDBOX_WRITABLE")) })
    }

    pub fn from_env() -> Result<Config, String> {
        Self::from_lookup(&|k| std::env::var(k).ok())
    }
}

/// The Bubblewrap arguments (everything before the program to run). `home` is hidden; `exists` says whether an optional path is there.
pub fn bwrap_args(cfg: &Config, cwd: &Path, home: Option<&Path>, exists: &dyn Fn(&Path) -> bool) -> Vec<String> {
    let s = |p: &Path| p.display().to_string();
    let mut a: Vec<String> = ["--die-with-parent", "--new-session", "--unshare-pid", "--unshare-ipc", "--unshare-uts"].map(String::from).to_vec();
    if !cfg.network {
        a.push("--unshare-net".into());
    }
    for x in ["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"] {
        a.push(x.into());
    }
    if let Some(h) = home {
        a.push("--tmpfs".into());
        a.push(s(h));
    }
    for p in cfg.readable.iter().filter(|p| exists(p)) {
        a.extend(["--ro-bind".into(), s(p), s(p)]);
    }
    a.extend(["--bind".into(), s(cwd), s(cwd)]);
    for p in cfg.writable.iter().filter(|p| exists(p)) {
        a.extend(["--bind".into(), s(p), s(p)]);
    }
    // The state directory of a project lives in `./.nexdra` by default: the sandbox must not read or change journals, snapshots or keys.
    let state = cwd.join(".nexdra");
    if exists(&state) {
        a.extend(["--tmpfs".into(), s(&state)]);
    }
    a.extend(["--chdir".into(), s(cwd)]);
    a.push("--".into());
    a
}

#[derive(Debug, Clone, PartialEq)]
pub enum Availability {
    Ready(PathBuf),
    Unavailable(String),
}

fn probe(exe: &Path) -> Result<(), String> {
    let mut child = Command::new(exe)
        .args(["--unshare-pid", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--", "true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {}", exe.display(), e))?;
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(()),
            Ok(Some(_)) => {
                let mut msg = String::new();
                if let Some(mut e) = child.stderr.take() {
                    use std::io::Read;
                    let _ = e.read_to_string(&mut msg);
                }
                let msg = msg.trim();
                return Err(format!("bwrap cannot create a sandbox here{}", if msg.is_empty() { String::new() } else { format!(": {}", msg) }));
            }
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                return Err("bwrap did not finish its self-test in 5 seconds".into());
            }
        }
    }
}

/// Whether Bubblewrap can be used on this machine (the self-test runs once per process).
pub fn availability() -> Availability {
    static CACHE: OnceLock<Availability> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            if !crate::platform_adapter::is_linux() {
                return Availability::Unavailable(format!("the Bubblewrap sandbox is Linux only (this is {})", std::env::consts::OS));
            }
            let Some(exe) = crate::shell::find_on_path("bwrap") else {
                return Availability::Unavailable("bwrap (Bubblewrap) is not installed or not on PATH; install it (for example `apt install bubblewrap`)".into());
            };
            match probe(&exe) {
                Ok(()) => Availability::Ready(exe),
                Err(e) => Availability::Unavailable(format!("{} (unprivileged user namespaces may be disabled; on Ubuntu 24.04 an AppArmor profile for bwrap is needed)", e)),
            }
        })
        .clone()
}

/// What `nexdra sandbox` shows. Local, no model.
pub fn status_value() -> nexdra_kernel::json::Value {
    use nexdra_kernel::json::Value;
    let cfg = Config::from_env();
    let av = availability();
    let (mode, config_error) = match &cfg {
        Ok(c) => (if c.mode == Mode::Bubblewrap { "bwrap" } else { "off" }, None),
        Err(e) => ("invalid", Some(e.clone())),
    };
    let active = matches!(&cfg, Ok(c) if c.mode == Mode::Bubblewrap) && matches!(av, Availability::Ready(_));
    let mut v = Value::obj()
        .with("type", Value::str("sandbox"))
        .with("mode", Value::str(mode))
        .with("available", Value::Bool(matches!(av, Availability::Ready(_))))
        .with("active", Value::Bool(active))
        .with("network", Value::Bool(cfg.as_ref().map(|c| c.network).unwrap_or(false)))
        .with("covers", Value::str("the sh Shell tool only; not PowerShell, not the Read and Write tools, not extensions"))
        .with("how_to_enable", Value::str("export NEXDRA_SANDBOX=bwrap (add NEXDRA_SANDBOX_NET=1 for network, NEXDRA_SANDBOX_READABLE / NEXDRA_SANDBOX_WRITABLE for toolchain and cache paths)"));
    match &av {
        Availability::Ready(p) => v = v.with("bwrap", Value::str(&p.display().to_string())),
        Availability::Unavailable(why) => v = v.with("unavailable_reason", Value::str(why)),
    }
    if let Some(e) = config_error {
        v = v.with("config_error", Value::str(&e));
    }
    v
}

/// The command to run for `sh -c <command>` in `cwd` under the current configuration: plain `sh`, or `bwrap ... sh`.
/// `Err` means the sandbox was requested and cannot be used, so the command must not run.
pub fn shell_command(cwd: &Path) -> Result<(Command, &'static str), String> {
    let cfg = Config::from_env()?;
    if cfg.mode == Mode::Off {
        return Ok((Command::new("sh"), "none"));
    }
    match availability() {
        Availability::Ready(exe) => {
            let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute() && h != Path::new("/"));
            let mut c = Command::new(exe);
            c.args(bwrap_args(&cfg, cwd, home.as_deref(), &|p| p.exists())).arg("sh");
            Ok((c, "bubblewrap"))
        }
        Availability::Unavailable(why) => {
            Err(format!("the sandbox is on (NEXDRA_SANDBOX) but cannot be used: {}. The command was NOT run. Turn it off with NEXDRA_SANDBOX=off to run without isolation.", why))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(vars: &[(&str, &str)]) -> Result<Config, String> {
        let v: Vec<(String, String)> = vars.iter().map(|(k, x)| (k.to_string(), x.to_string())).collect();
        Config::from_lookup(&|k| v.iter().find(|(n, _)| n == k).map(|(_, x)| x.clone()))
    }

    #[test]
    fn it_is_off_by_default_and_an_unknown_word_is_an_error_not_a_silent_off() {
        assert_eq!(cfg(&[]).unwrap().mode, Mode::Off);
        assert_eq!(cfg(&[("NEXDRA_SANDBOX", "off")]).unwrap().mode, Mode::Off);
        assert_eq!(cfg(&[("NEXDRA_SANDBOX", "BWRAP")]).unwrap().mode, Mode::Bubblewrap);
        assert_eq!(cfg(&[("NEXDRA_SANDBOX", "1")]).unwrap().mode, Mode::Bubblewrap);
        assert!(cfg(&[("NEXDRA_SANDBOX", "docker")]).unwrap_err().contains("Nothing was run"));
        assert!(!cfg(&[("NEXDRA_SANDBOX", "bwrap")]).unwrap().network, "no network unless asked");
        assert!(cfg(&[("NEXDRA_SANDBOX", "bwrap"), ("NEXDRA_SANDBOX_NET", "1")]).unwrap().network);
    }

    #[test]
    fn the_arguments_make_everything_read_only_hide_home_and_open_only_the_workspace() {
        let c = Config { mode: Mode::Bubblewrap, network: false, readable: vec![PathBuf::from("/home/u/.cargo"), PathBuf::from("/missing")], writable: vec![PathBuf::from("/home/u/.cache/pip")] };
        let present = |p: &Path| p != Path::new("/missing");
        let a = bwrap_args(&c, Path::new("/work/ws"), Some(Path::new("/home/u")), &present);
        let at = |needle: &[&str]| a.windows(needle.len()).position(|w| w == needle);
        assert!(at(&["--ro-bind", "/", "/"]).is_some());
        assert!(a.contains(&"--unshare-net".to_string()) && a.contains(&"--die-with-parent".to_string()) && a.contains(&"--new-session".to_string()));
        let home = at(&["--tmpfs", "/home/u"]).unwrap();
        let cargo = at(&["--ro-bind", "/home/u/.cargo", "/home/u/.cargo"]).unwrap();
        let ws = at(&["--bind", "/work/ws", "/work/ws"]).unwrap();
        let pip = at(&["--bind", "/home/u/.cache/pip", "/home/u/.cache/pip"]).unwrap();
        assert!(home < cargo && home < ws && home < pip, "home is hidden first, what is added back comes after: {:?}", a);
        assert!(at(&["--ro-bind", "/missing", "/missing"]).is_none(), "an absent optional path is skipped");
        assert!(at(&["--chdir", "/work/ws"]).is_some());
        assert_eq!(a.last().map(String::as_str), Some("--"));
        let with_net = bwrap_args(&Config { network: true, ..c.clone() }, Path::new("/work/ws"), None, &present);
        assert!(!with_net.contains(&"--unshare-net".to_string()) && !with_net.iter().any(|x| x == "/home/u"));
    }

    #[test]
    fn a_state_directory_inside_the_workspace_is_hidden() {
        let c = Config { mode: Mode::Bubblewrap, network: false, readable: vec![], writable: vec![] };
        let state = Path::new("/w").join(".nexdra"); // built with join so the test also holds where the separator differs
        let st = state.display().to_string();
        let a = bwrap_args(&c, Path::new("/w"), None, &|p| p == state);
        let pos = |needle: &[&str]| a.windows(needle.len()).position(|w| w == needle);
        assert!(pos(&["--tmpfs", st.as_str()]).unwrap() > pos(&["--bind", "/w", "/w"]).unwrap(), "hidden AFTER the workspace is mounted: {:?}", a);
        assert!(bwrap_args(&c, Path::new("/w"), None, &|_| false).iter().all(|x| *x != st));
    }

    #[test]
    fn when_the_sandbox_cannot_be_used_the_command_is_refused_not_run_unisolated() {
        // Only meaningful where the sandbox is NOT available (Windows, macOS, a Linux without bwrap): the refusal must name the reason.
        if matches!(availability(), Availability::Ready(_)) {
            return;
        }
        std::env::set_var("NEXDRA_SANDBOX", "bwrap");
        let r = shell_command(Path::new("."));
        std::env::remove_var("NEXDRA_SANDBOX");
        let err = r.expect_err("must refuse");
        assert!(err.contains("NOT run"), "{}", err);
    }

    #[test]
    fn the_status_says_why_when_unavailable() {
        let v = status_value();
        assert_eq!(v.get("type").and_then(|x| x.as_str()), Some("sandbox"));
        if v.get("available").and_then(|x| x.as_bool()) == Some(false) {
            assert!(v.get("unavailable_reason").and_then(|x| x.as_str()).is_some_and(|s| !s.is_empty()));
        }
    }

    /// Runs real commands in a real sandbox. Skipped (with a note) where Bubblewrap cannot run.
    #[test]
    fn a_real_sandbox_hides_home_blocks_writes_outside_the_workspace_and_cuts_the_network() {
        let Availability::Ready(exe) = availability() else {
            eprintln!("skipped: bubblewrap is not usable here (or this is not Linux)");
            return;
        };
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-sbx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (ws, home) = (base.join("ws"), base.join("home"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("secret.txt"), "TOP-SECRET").unwrap();
        let c = Config { mode: Mode::Bubblewrap, network: false, readable: vec![], writable: vec![] };
        let run = |script: &str| {
            let mut cmd = Command::new(&exe);
            cmd.args(bwrap_args(&c, &ws, Some(&home), &|p| p.exists())).args(["sh", "-c", script]);
            cmd.output().unwrap()
        };
        let o = run("echo ok > inside.txt && cat inside.txt");
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(std::fs::read_to_string(ws.join("inside.txt")).unwrap().trim(), "ok", "the workspace is writable");
        let secret = run(&format!("cat {}/secret.txt", home.display()));
        assert!(!String::from_utf8_lossy(&secret.stdout).contains("TOP-SECRET"), "home must be hidden");
        let outside = run("echo x > /etc/nexdra-sandbox-test 2>&1; echo $?");
        assert!(!std::path::Path::new("/etc/nexdra-sandbox-test").exists() && !String::from_utf8_lossy(&outside.stdout).trim().ends_with('0'), "the rest of the filesystem is read-only");
        // /proc is mounted fresh inside the sandbox, so /proc/net/dev lists the interfaces of the sandbox's own network namespace.
        let net = run("tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d ' ' | tr '\\n' ,");
        assert_eq!(String::from_utf8_lossy(&net.stdout).trim(), "lo,", "no network interface except loopback: {:?}", net);
        let _ = std::fs::remove_dir_all(&base);
    }
}
