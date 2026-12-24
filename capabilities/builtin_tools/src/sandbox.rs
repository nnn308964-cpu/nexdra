//! Optional OS isolation for the Shell tool: Bubblewrap on Linux, Seatbelt (`sandbox-exec`) on macOS.
//!
//! OFF by default (nothing changes until the person turns it on). `NEXDRA_SANDBOX=auto` (or `1`, `on`) picks the backend for this
//! machine; `bwrap` and `seatbelt` name one. Every `sh -c` command of the Shell tool then runs isolated:
//!
//! * the filesystem is READ-ONLY and the home directory is HIDDEN (`~/.ssh`, `~/.aws`, `~/Documents`, `~/Pictures`, other projects, the
//!   Nexdra configuration: none of it is visible). Paths a build needs from it (a Rust toolchain, a package cache) are added with
//!   `NEXDRA_SANDBOX_READABLE` (read-only) or `NEXDRA_SANDBOX_WRITABLE` (read-write), colon-separated;
//! * only the command's working directory (the authorized workspace) is writable, and a `.nexdra` state directory inside it is hidden;
//! * there is NO network unless `NEXDRA_SANDBOX_NET=1`;
//! * the person's files, folders and pictures outside the workspace are shown ONLY through an access grant, which exists only because
//!   the person said yes (see `access.rs`: `nexdra access grant`, the `request_access` tool, or approving a command that names the path).
//!
//! FAIL CLOSED: when the sandbox was asked for but cannot be used (no backend for this platform, the program is missing, user namespaces
//! refused, an unknown mode word), the command is NOT run and the error says why. It never silently runs unisolated.
//!
//! Platforms (be exact about what exists):
//! * Linux: Bubblewrap with unprivileged user namespaces. Implemented, covered by unit tests, and by a live test that runs where it works.
//! * macOS: Seatbelt through `sandbox-exec` (Apple marks the tool deprecated, but it is still shipped). The profile is generated here and
//!   the live test passed on a GitHub Actions macOS runner (one virtual machine, one macOS version): the shell starts, the workspace is
//!   writable, an unshared home folder is invisible, a shared folder is read-only, writes outside are refused and there is no network. Not
//!   tested on other versions or real toolchains. It denies by default, so a missing allowance makes a command fail rather than exposes files.
//! * Windows and Android/Termux: NO sandbox exists. Windows has no unprivileged filesystem sandbox that can be used without native
//!   API code (the project allows no third-party code); Android/Termux has no user namespaces and `proot` is neither read-only nor a
//!   security boundary. `NEXDRA_SANDBOX` on these platforms refuses to run shell commands rather than pretend.
//!
//! Limits: only the `sh` Shell tool is covered (PowerShell is refused while the sandbox is on; the Read and Write tools run in the host
//! process, confined by path grants only); an isolated command can still use the CPU, memory and disk of the user and write anywhere inside
//! the workspace and `/tmp`; permission decisions still record `isolation: none` (they are made before the command runs; the tool
//! result carries the real `isolation` value); a kernel or sandbox-tool flaw defeats it. It reduces what a command can reach; it is not a
//! security boundary against a determined attacker.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    /// The backend of this platform.
    Auto,
    Bubblewrap,
    Seatbelt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Bubblewrap,
    Seatbelt,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Backend::Bubblewrap => "bubblewrap",
            Backend::Seatbelt => "seatbelt",
        }
    }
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
            Some("auto") | Some("on") | Some("1") => Mode::Auto,
            Some("bwrap") | Some("bubblewrap") => Mode::Bubblewrap,
            Some("seatbelt") | Some("sandbox-exec") => Mode::Seatbelt,
            Some(other) => return Err(format!("NEXDRA_SANDBOX='{}' is not a known mode: use off, auto, bwrap or seatbelt. Nothing was run.", other)),
        };
        let network = matches!(get("NEXDRA_SANDBOX_NET").map(|s| s.trim().to_ascii_lowercase()).as_deref(), Some("1") | Some("on") | Some("true") | Some("yes"));
        Ok(Config { mode, network, readable: path_list(get("NEXDRA_SANDBOX_READABLE")), writable: path_list(get("NEXDRA_SANDBOX_WRITABLE")) })
    }

    pub fn from_env() -> Result<Config, String> {
        Self::from_lookup(&|k| std::env::var(k).ok())
    }
}

/// Which backend a mode means on this OS (`os` as `platform_adapter::os_name` says it), or why there is none.
pub fn backend_for(mode: Mode, os: &str) -> Result<Backend, String> {
    match (mode, os) {
        (Mode::Off, _) => Err("the sandbox is off".into()),
        (Mode::Bubblewrap, _) => Ok(Backend::Bubblewrap),
        (Mode::Seatbelt, _) => Ok(Backend::Seatbelt),
        (Mode::Auto, "linux") => Ok(Backend::Bubblewrap),
        (Mode::Auto, "macos") => Ok(Backend::Seatbelt),
        (Mode::Auto, "windows") => Err("there is no sandbox for Windows: it has no unprivileged filesystem sandbox that works without native API code or third-party tools, and shell commands are refused while NEXDRA_SANDBOX is on".into()),
        (Mode::Auto, "android") => Err("there is no sandbox for Android/Termux: it has no user namespaces, and proot is neither read-only nor a security boundary".into()),
        (Mode::Auto, other) => Err(format!("there is no sandbox for this platform ({})", other)),
    }
}

// ---- Bubblewrap (Linux) --------------------------------------------------------------------------------------------------------------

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

// ---- Seatbelt (macOS) ----------------------------------------------------------------------------------------------------------------

/// A string literal in the Seatbelt profile language: quotes and backslashes escaped, control characters replaced.
fn sbpl(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Read access to the system parts a shell and common tools need. The home directory (`/Users`) is deliberately absent.
const SEATBELT_SYSTEM_READ: [&str; 12] =
    ["/usr", "/bin", "/sbin", "/System", "/Library", "/Applications", "/opt", "/private/etc", "/private/var/db", "/private/var/select", "/private/var/folders", "/dev"];
const SEATBELT_TEMP_WRITE: [&str; 2] = ["/private/tmp", "/private/var/folders"];

/// The Seatbelt profile: deny everything, then allow what the module description says. The home directory is hidden simply because it is
/// never allowed; a path equal to `home` is refused even when listed.
pub fn seatbelt_profile(cfg: &Config, cwd: &Path, home: Option<&Path>, exists: &dyn Fn(&Path) -> bool) -> String {
    let sub = |p: &Path| format!("(subpath {})", sbpl(&p.display().to_string()));
    let mut p = String::from("(version 1)\n(deny default)\n");
    p.push_str("(allow process-fork)\n(allow process-exec)\n(allow signal (target self))\n(allow sysctl-read)\n(allow file-read-metadata)\n");
    p.push_str("(allow mach-lookup)\n(allow ipc-posix-shm)\n(allow pseudo-tty)\n");
    p.push_str("(allow file-read* (literal \"/\")");
    for r in SEATBELT_SYSTEM_READ {
        p.push_str(&format!(" (subpath {})", sbpl(r)));
    }
    p.push_str(")\n");
    p.push_str("(allow file-write* (literal \"/dev/null\") (literal \"/dev/tty\") (literal \"/dev/dtracehelper\")");
    for t in SEATBELT_TEMP_WRITE {
        p.push_str(&format!(" (subpath {})", sbpl(t)));
    }
    p.push_str(")\n");
    let open_ok = |q: &Path| home.is_none_or(|h| q != h);
    for q in cfg.readable.iter().filter(|q| exists(q) && open_ok(q)) {
        p.push_str(&format!("(allow file-read* {})\n", sub(q)));
    }
    p.push_str(&format!("(allow file-read* file-write* {})\n", sub(cwd)));
    for q in cfg.writable.iter().filter(|q| exists(q) && open_ok(q)) {
        p.push_str(&format!("(allow file-read* file-write* {})\n", sub(q)));
    }
    // A later rule wins in Seatbelt: the state directory inside the workspace is closed again.
    let state = cwd.join(".nexdra");
    if exists(&state) {
        p.push_str(&format!("(deny file-read* file-write* {})\n", sub(&state)));
    }
    if cfg.network {
        p.push_str("(allow network*)\n");
    }
    p
}

// ---- availability --------------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Availability {
    Ready(PathBuf),
    Unavailable(String),
}

fn probe(exe: &Path, args: &[&str]) -> Result<(), String> {
    let mut child = Command::new(exe).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("cannot start {}: {}", exe.display(), e))?;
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
                return Err(format!("{} cannot create a sandbox here{}", exe.display(), if msg.is_empty() { String::new() } else { format!(": {}", msg) }));
            }
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                return Err(format!("{} did not finish its self-test in 5 seconds", exe.display()));
            }
        }
    }
}

/// Whether a backend can be used on this machine (the self-test runs once per process).
pub fn availability(backend: Backend) -> Availability {
    static BWRAP: OnceLock<Availability> = OnceLock::new();
    static SEATBELT: OnceLock<Availability> = OnceLock::new();
    match backend {
        Backend::Bubblewrap => BWRAP
            .get_or_init(|| {
                if crate::platform_adapter::os_name() != "linux" {
                    return Availability::Unavailable(format!("Bubblewrap is Linux only (this is {})", crate::platform_adapter::os_name()));
                }
                let Some(exe) = crate::shell::find_on_path("bwrap") else {
                    return Availability::Unavailable("bwrap (Bubblewrap) is not installed or not on PATH; install it (for example `apt install bubblewrap`)".into());
                };
                match probe(&exe, &["--unshare-pid", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--", "true"]) {
                    Ok(()) => Availability::Ready(exe),
                    Err(e) => Availability::Unavailable(format!("{} (unprivileged user namespaces may be disabled; on Ubuntu 24.04 an AppArmor profile for bwrap is needed)", e)),
                }
            })
            .clone(),
        Backend::Seatbelt => SEATBELT
            .get_or_init(|| {
                if crate::platform_adapter::os_name() != "macos" {
                    return Availability::Unavailable(format!("Seatbelt is macOS only (this is {})", crate::platform_adapter::os_name()));
                }
                let Some(exe) = crate::shell::find_on_path("sandbox-exec").or_else(|| Some(PathBuf::from("/usr/bin/sandbox-exec")).filter(|p| p.is_file())) else {
                    return Availability::Unavailable("sandbox-exec was not found (it ships with macOS in /usr/bin)".into());
                };
                match probe(&exe, &["-p", "(version 1)(allow default)", "true"]) {
                    Ok(()) => Availability::Ready(exe),
                    Err(e) => Availability::Unavailable(e),
                }
            })
            .clone(),
    }
}

// ---- verification and enforcement state ----------------------------------------------------------------------------------------------

/// Shows the effect, not just the program: a write that the sandbox must refuse is attempted, and the file must not appear.
/// `Ok(evidence)` only when the write was refused. Runs once per process.
pub fn verify_isolation(backend: Backend, exe: &Path) -> Result<String, String> {
    static DONE: OnceLock<Result<String, String>> = OnceLock::new();
    DONE.get_or_init(|| verify_isolation_uncached(backend, exe)).clone()
}

fn verify_isolation_uncached(backend: Backend, exe: &Path) -> Result<String, String> {
    let dir = std::env::temp_dir().join(format!("nexdra-sandbox-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot prepare the check folder: {}", e))?;
    let target = dir.join("must-not-exist");
    // The shell itself must run and report; a failure to start the shell must not count as "the write was refused".
    let script = format!("if echo x > '{}' 2>/dev/null; then echo WROTE; else echo REFUSED; fi", target.display());
    let mut c = Command::new(exe);
    match backend {
        Backend::Bubblewrap => {
            c.args(["--unshare-pid", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--", "sh", "-c", &script]);
        }
        Backend::Seatbelt => {
            c.args(["-p", "(version 1)(allow default)(deny file-write*)", "sh", "-c", &script]);
        }
    }
    let run = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).output().map_err(|e| format!("cannot run the check: {}", e));
    let leaked = target.exists();
    let _ = std::fs::remove_dir_all(&dir);
    let said = run.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())?;
    match said.as_str() {
        _ if leaked || said == "WROTE" => Err("a write the sandbox must refuse succeeded: the sandbox is NOT isolating here".into()),
        "REFUSED" => Ok(format!("a write to a read-only location was attempted under {} and refused", backend.name())),
        other => Err(format!("the check did not run to the end (it said '{}'); the result cannot be trusted", other)),
    }
}

/// The PCC record for the sandbox of this platform (a probe: registered by the host, run on request).
pub fn capability_record() -> nexdra_kernel::capability::Record {
    use nexdra_kernel::capability::{Level, Record, Status};
    let os = crate::platform_adapter::os_name();
    let id = "sandbox.shell";
    let backend = match backend_for(Mode::Auto, os) {
        Ok(b) => b,
        Err(why) => return Record::new(id, Status::Unsupported, Level::Observed, &why, 1, 0).unwrap_or_else(|_| Record::unknown(id, &why)),
    };
    match availability(backend) {
        Availability::Unavailable(why) => Record::new(id, Status::Unsupported, Level::Probed, &why, 1, 3600).unwrap_or_else(|_| Record::unknown(id, &why)),
        Availability::Ready(exe) => match verify_isolation(backend, &exe) {
            Ok(ev) => Record::new(id, Status::Partial, Level::Verified, &format!("{}; covers the sh Shell tool only, off unless NEXDRA_SANDBOX is set", ev), 1, 3600)
                .unwrap_or_else(|e| Record::unknown(id, &e)),
            Err(why) => Record::new(id, Status::Failed, Level::Probed, &why, 1, 3600).unwrap_or_else(|_| Record::unknown(id, &why)),
        },
    }
}

/// Records the outcome of asking for the sandbox in the enforcement state machine. Pure: the caller passes what it found.
pub fn settle(m: &nexdra_kernel::enforcement::Machine, backend: &str, available: Result<(), String>, verified: Result<String, String>) {
    use nexdra_kernel::enforcement::State;
    let id = "sandbox.shell";
    let _ = m.request(id, "sandbox.shell", "NEXDRA_SANDBOX asks for isolation of shell commands");
    if let Err(why) = available {
        let _ = m.to(id, State::Failed, &why, "");
        return;
    }
    let _ = m.to(id, State::Authorized, "requested by configuration; the permission engine decides each command separately", "");
    let _ = m.to(id, State::Applying, &format!("starting commands under {}", backend), "");
    match verified {
        Ok(ev) => {
            let _ = m.to(id, State::Verified, &ev, &format!("the sh Shell tool, {} backend; the check shows write protection only, not network or process limits", backend));
        }
        Err(why) => {
            let _ = m.to(id, State::Failed, &why, "");
        }
    }
}

fn track(backend: Backend, available: &Availability) {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let machine = nexdra_kernel::enforcement::global();
        match available {
            Availability::Unavailable(why) => settle(machine, backend.name(), Err(why.clone()), Err(String::new())),
            Availability::Ready(exe) => settle(machine, backend.name(), Ok(()), verify_isolation(backend, exe)),
        }
    });
}

/// What `nexdra sandbox` shows. Local, no model.
pub fn status_value() -> nexdra_kernel::json::Value {
    use nexdra_kernel::json::Value;
    let os = crate::platform_adapter::os_name();
    let cfg = Config::from_env();
    let mode_word = match &cfg {
        Ok(c) => match c.mode {
            Mode::Off => "off",
            Mode::Auto => "auto",
            Mode::Bubblewrap => "bwrap",
            Mode::Seatbelt => "seatbelt",
        },
        Err(_) => "invalid",
    };
    // Which backend the current mode would use, or (when the sandbox is off) the one this platform would use if turned on.
    let wanted = backend_for(cfg.as_ref().map(|c| if c.mode == Mode::Off { Mode::Auto } else { c.mode }).unwrap_or(Mode::Auto), os);
    let av = wanted.as_ref().ok().map(|b| availability(*b));
    let usable = matches!(av, Some(Availability::Ready(_)));
    let requested = matches!(&cfg, Ok(c) if c.mode != Mode::Off);
    let mut v = Value::obj()
        .with("type", Value::str("sandbox"))
        .with("os", Value::str(os))
        .with("mode", Value::str(mode_word))
        .with("available", Value::Bool(usable))
        .with("active", Value::Bool(requested && usable))
        .with("network", Value::Bool(cfg.as_ref().map(|c| c.network).unwrap_or(false)))
        .with("covers", Value::str("the sh Shell tool only; not PowerShell, not the Read and Write tools, not extensions"))
        .with("how_to_enable", Value::str("export NEXDRA_SANDBOX=auto (add NEXDRA_SANDBOX_NET=1 for network, NEXDRA_SANDBOX_READABLE / NEXDRA_SANDBOX_WRITABLE for toolchain and cache paths); let it see your own folders with: nexdra access grant PATH"));
    match (&wanted, &av) {
        (Ok(b), Some(Availability::Ready(p))) => v = v.with("backend", Value::str(b.name())).with("program", Value::str(&p.display().to_string())),
        (Ok(b), Some(Availability::Unavailable(why))) => v = v.with("backend", Value::str(b.name())).with("unavailable_reason", Value::str(why)),
        (Err(why), _) => v = v.with("unavailable_reason", Value::str(why)),
        _ => {}
    }
    if let Err(e) = &cfg {
        v = v.with("config_error", Value::str(e));
    }
    v
}

/// Paths a command names that lie outside the workspace and may be shown to it read-only: they are the ones the permission engine asked
/// the person about when it approved this very command. Never credential locations, the home directory or a parent of it, or a drive root.
pub fn command_paths(command: &str, cwd: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for a in nexdra_kernel::permissions::analyze_command(command).path_args {
        let Ok(p) = nexdra_kernel::permissions::resolve_path(Path::new(&a), cwd) else { continue };
        if p.starts_with(cwd) || !p.exists() {
            continue;
        }
        if let Ok(ok) = crate::access::check_path(&p.display().to_string(), home, &[]) {
            if !out.contains(&ok) {
                out.push(ok);
            }
        }
    }
    out
}

/// The command to run for `sh -c <command>` in `cwd` under the current configuration: plain `sh`, or the sandbox program with its
/// arguments and then `sh`. `Err` means the sandbox was requested and cannot be used, so the command must not run.
pub fn shell_command(cwd: &Path, command: &str) -> Result<(Command, &'static str), String> {
    let mut cfg = Config::from_env()?;
    if cfg.mode == Mode::Off {
        return Ok((Command::new("sh"), "none"));
    }
    let refuse = |why: &str| format!("the sandbox is on (NEXDRA_SANDBOX) but cannot be used: {}. The command was NOT run. Turn it off with NEXDRA_SANDBOX=off to run without isolation.", why);
    let backend = backend_for(cfg.mode, crate::platform_adapter::os_name()).map_err(|e| refuse(&e))?;
    let av = availability(backend);
    track(backend, &av);
    let exe = match av {
        Availability::Ready(exe) => exe,
        Availability::Unavailable(why) => return Err(refuse(&why)),
    };
    // Fail closed: a sandbox that was asked for and does not isolate is not used.
    if let Err(why) = verify_isolation(backend, &exe) {
        return Err(refuse(&why));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute() && h != Path::new("/"));
    // What the person has let the sandbox see: their grants, and the paths of this very (approved) command, read-only.
    let (ro, rw) = crate::access::active_paths();
    cfg.readable.extend(ro);
    cfg.readable.extend(command_paths(command, cwd, home.as_deref()));
    cfg.writable.extend(rw);
    let exists = |p: &Path| p.exists();
    let mut c = Command::new(exe);
    match backend {
        Backend::Bubblewrap => {
            c.args(bwrap_args(&cfg, cwd, home.as_deref(), &exists)).arg("sh");
        }
        Backend::Seatbelt => {
            c.arg("-p").arg(seatbelt_profile(&cfg, cwd, home.as_deref(), &exists)).arg("sh");
        }
    }
    Ok((c, backend.name()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(vars: &[(&str, &str)]) -> Result<Config, String> {
        let v: Vec<(String, String)> = vars.iter().map(|(k, x)| (k.to_string(), x.to_string())).collect();
        Config::from_lookup(&|k| v.iter().find(|(n, _)| n == k).map(|(_, x)| x.clone()))
    }

    fn plain(mode: Mode) -> Config {
        Config { mode, network: false, readable: vec![], writable: vec![] }
    }

    fn bwrap_exe() -> Option<PathBuf> {
        match availability(Backend::Bubblewrap) {
            Availability::Ready(exe) => Some(exe),
            Availability::Unavailable(_) => None,
        }
    }

    /// Live: a command really runs under Bubblewrap, may write inside the workspace, and a write outside it is refused by the
    /// operating system. Skipped (and says so) where Bubblewrap cannot run; it ran on the machine this was developed on.
    #[test]
    fn live_bubblewrap_allows_the_workspace_and_refuses_a_write_outside_it() {
        let Some(exe) = bwrap_exe() else {
            eprintln!("SKIPPED: Bubblewrap is not usable here");
            return;
        };
        let ws = std::env::temp_dir().join(format!("nexdra-sbx-live-{}", std::process::id()));
        std::fs::create_dir_all(&ws).unwrap();
        let outside = Path::new(env!("CARGO_MANIFEST_DIR")).join("sandbox-live-must-not-exist");
        let mut c = Command::new(exe);
        let config = Config { mode: Mode::Auto, network: false, readable: vec![], writable: vec![ws.clone()] };
        c.args(bwrap_args(&config, &ws, None, &|p| p.exists())).arg("sh");
        let script = format!("echo in > '{}/inside' && echo ok-inside; if echo out > '{}' 2>/dev/null; then echo WROTE-OUTSIDE; else echo REFUSED-OUTSIDE; fi", ws.display(), outside.display());
        let o = c.args(["-c", &script]).current_dir(&ws).output().unwrap();
        let said = String::from_utf8_lossy(&o.stdout).to_string();
        let wrote_outside = outside.exists();
        let wrote_inside = ws.join("inside").exists();
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&ws);
        assert!(said.contains("ok-inside") && wrote_inside, "workspace write: {:?}", said);
        assert!(said.contains("REFUSED-OUTSIDE") && !wrote_outside, "outside write: {:?}", said);
    }

    /// Fail closed: when the sandbox program disappears (or never worked) the check fails, the enforcement state is not VERIFIED,
    /// and the record is never AVAILABLE; `shell_command` refuses on a failed check instead of running unisolated.
    #[test]
    fn a_vanished_sandbox_program_fails_the_check_and_is_never_reported_as_enforced() {
        use nexdra_kernel::enforcement::{Machine, State};
        let gone = Path::new("/nonexistent/bwrap");
        let r = verify_isolation_uncached(Backend::Bubblewrap, gone);
        assert!(r.is_err(), "{:?}", r);
        let m = Machine::new();
        settle(&m, "bubblewrap", Ok(()), r);
        assert_eq!(m.state("sandbox.shell"), Some(State::Failed));
        assert!(!m.state("sandbox.shell").unwrap().is_enforced());
    }

    /// A program that exits quietly without isolating (here `true`) must not pass for a working sandbox.
    #[test]
    #[cfg(unix)]
    fn a_program_that_does_not_isolate_does_not_pass_the_check() {
        let r = verify_isolation_uncached(Backend::Bubblewrap, Path::new("/bin/true"));
        assert!(r.is_err(), "{:?}", r);
    }

    #[test]
    fn settle_follows_the_state_machine_and_only_reaches_verified_with_evidence() {
        use nexdra_kernel::enforcement::{Machine, State};
        let m = Machine::new();
        settle(&m, "bubblewrap", Ok(()), Ok("write refused".into()));
        assert_eq!(m.state("sandbox.shell"), Some(State::Verified));
        let m = Machine::new();
        settle(&m, "bubblewrap", Ok(()), Err("write succeeded".into()));
        assert_eq!(m.state("sandbox.shell"), Some(State::Failed));
        let m = Machine::new();
        settle(&m, "bubblewrap", Err("bwrap missing".into()), Err(String::new()));
        assert_eq!(m.state("sandbox.shell"), Some(State::Failed));
        assert!(!m.state("sandbox.shell").unwrap().is_enforced());
    }

    #[test]
    fn the_capability_record_is_never_available_without_a_real_check() {
        use nexdra_kernel::capability::Status;
        let r = capability_record();
        // On a machine without a working backend this is UNSUPPORTED; with one, PARTIAL (shell only). Never a bare AVAILABLE.
        assert_ne!(r.status, Status::Available);
        assert!(!r.evidence.is_empty());
    }

    #[test]
    fn it_is_off_by_default_and_an_unknown_word_is_an_error_not_a_silent_off() {
        assert_eq!(cfg(&[]).unwrap().mode, Mode::Off);
        assert_eq!(cfg(&[("NEXDRA_SANDBOX", "off")]).unwrap().mode, Mode::Off);
        assert_eq!(cfg(&[("NEXDRA_SANDBOX", "BWRAP")]).unwrap().mode, Mode::Bubblewrap);
        assert_eq!(cfg(&[("NEXDRA_SANDBOX", "seatbelt")]).unwrap().mode, Mode::Seatbelt);
        assert_eq!(cfg(&[("NEXDRA_SANDBOX", "auto")]).unwrap().mode, Mode::Auto);
        assert_eq!(cfg(&[("NEXDRA_SANDBOX", "1")]).unwrap().mode, Mode::Auto);
        assert!(cfg(&[("NEXDRA_SANDBOX", "docker")]).unwrap_err().contains("Nothing was run"));
        assert!(!cfg(&[("NEXDRA_SANDBOX", "bwrap")]).unwrap().network, "no network unless asked");
        assert!(cfg(&[("NEXDRA_SANDBOX", "bwrap"), ("NEXDRA_SANDBOX_NET", "1")]).unwrap().network);
    }

    #[test]
    fn auto_picks_the_backend_of_the_platform_and_says_plainly_when_there_is_none() {
        assert_eq!(backend_for(Mode::Auto, "linux"), Ok(Backend::Bubblewrap));
        assert_eq!(backend_for(Mode::Auto, "macos"), Ok(Backend::Seatbelt));
        assert!(backend_for(Mode::Auto, "windows").unwrap_err().contains("no sandbox for Windows"));
        assert!(backend_for(Mode::Auto, "android").unwrap_err().contains("Termux"));
        assert!(backend_for(Mode::Auto, "freebsd").unwrap_err().contains("freebsd"));
        // naming a backend is honoured everywhere; availability then decides
        assert_eq!(backend_for(Mode::Seatbelt, "linux"), Ok(Backend::Seatbelt));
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
        let c = plain(Mode::Bubblewrap);
        let state = Path::new("/w").join(".nexdra"); // built with join so the test also holds where the separator differs
        let st = state.display().to_string();
        let a = bwrap_args(&c, Path::new("/w"), None, &|p| p == state);
        let pos = |needle: &[&str]| a.windows(needle.len()).position(|w| w == needle);
        assert!(pos(&["--tmpfs", st.as_str()]).unwrap() > pos(&["--bind", "/w", "/w"]).unwrap(), "hidden AFTER the workspace is mounted: {:?}", a);
        assert!(bwrap_args(&c, Path::new("/w"), None, &|_| false).iter().all(|x| *x != st));
    }

    #[test]
    fn the_seatbelt_profile_denies_by_default_and_never_lists_the_home_directory() {
        let c = Config { mode: Mode::Seatbelt, network: false, readable: vec![PathBuf::from("/Users/u/Pictures"), PathBuf::from("/Users/u")], writable: vec![PathBuf::from("/Users/u/Notes")] };
        let p = seatbelt_profile(&c, Path::new("/Users/u/proj"), Some(Path::new("/Users/u")), &|_| true);
        assert!(p.starts_with("(version 1)\n(deny default)\n"), "{}", p);
        assert!(p.contains("(allow file-read* (subpath \"/Users/u/Pictures\"))") || p.contains("(allow file-read* (subpath \"/Users/u\\\\Pictures\"))"));
        assert!(p.contains("(allow file-read* file-write* (subpath \"/Users/u/proj\"))") || p.contains("proj\"))"));
        assert!(!p.contains("(subpath \"/Users/u\")"), "the home directory itself is never opened, even when listed: {}", p);
        assert!(!p.contains("(allow network"), "no network unless asked");
        assert!(!p.contains("(subpath \"/Users\")") && !p.contains("(subpath \"/\")"));
        let net = seatbelt_profile(&Config { network: true, ..c }, Path::new("/Users/u/proj"), None, &|_| true);
        assert!(net.contains("(allow network*)"));
    }

    #[test]
    fn seatbelt_strings_are_escaped_so_a_path_cannot_inject_rules() {
        let evil = PathBuf::from("/Users/u/x\") (allow file-write* (subpath \"/\")");
        let c = Config { mode: Mode::Seatbelt, network: false, readable: vec![evil], writable: vec![] };
        let p = seatbelt_profile(&c, Path::new("/w"), None, &|_| true);
        assert!(!p.contains("(allow file-write* (subpath \"/\"))"), "the injected rule must stay inside the string: {}", p);
        assert!(p.contains("\\\""), "quotes inside a path are escaped: {}", p);
    }

    #[test]
    fn the_state_directory_is_closed_again_after_the_workspace_is_opened_in_seatbelt() {
        let state = Path::new("/w").join(".nexdra");
        let p = seatbelt_profile(&plain(Mode::Seatbelt), Path::new("/w"), None, &|q| q == state);
        let open = p.find("(allow file-read* file-write* (subpath").unwrap();
        let shut = p.find("(deny file-read* file-write* (subpath").unwrap();
        assert!(shut > open, "a later rule wins in Seatbelt: {}", p);
    }

    // Unix only: the command analysis reads `sh` syntax, where a backslash is an escape (a Windows path is not a shell argument).
    #[cfg(unix)]
    #[test]
    fn a_command_that_names_a_folder_outside_the_workspace_may_see_that_folder_read_only() {
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-sbx-cp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (ws, home) = (base.join("ws"), base.join("home"));
        let pics = home.join("Pictures");
        let ssh = home.join(".ssh");
        for d in [&ws, &pics, &ssh] {
            std::fs::create_dir_all(d).unwrap();
        }
        let ws = std::fs::canonicalize(&ws).unwrap();
        let cmd = format!("ls {} {} {} {}", pics.display(), ssh.display(), home.display(), base.join("missing").display());
        let got = command_paths(&cmd, &ws, Some(&home));
        assert_eq!(got, vec![std::fs::canonicalize(&pics).unwrap()], "only the picture folder: not .ssh, not home itself, not a missing path");
        assert!(command_paths("ls inside", &ws, Some(&home)).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn when_the_sandbox_cannot_be_used_the_command_is_refused_not_run_unisolated() {
        // Only meaningful where no backend is usable (Windows, a Linux without bwrap, ...): the refusal must name the reason.
        let os = crate::platform_adapter::os_name();
        if let Ok(b) = backend_for(Mode::Auto, os) {
            if matches!(availability(b), Availability::Ready(_)) {
                return;
            }
        }
        std::env::set_var("NEXDRA_SANDBOX", "auto");
        let r = shell_command(Path::new("."), "true");
        std::env::remove_var("NEXDRA_SANDBOX");
        let err = r.expect_err("must refuse");
        assert!(err.contains("NOT run"), "{}", err);
    }

    #[test]
    fn the_status_says_why_when_unavailable() {
        let v = status_value();
        assert_eq!(v.get("type").and_then(|x| x.as_str()), Some("sandbox"));
        assert!(v.get("os").and_then(|x| x.as_str()).is_some());
        if v.get("available").and_then(|x| x.as_bool()) == Some(false) {
            assert!(v.get("unavailable_reason").and_then(|x| x.as_str()).is_some_and(|s| !s.is_empty()));
        }
    }

    /// Runs real commands in a real Seatbelt sandbox. Skipped (with a note) off macOS. It runs in the macOS CI job (informational).
    #[test]
    fn a_real_seatbelt_sandbox_hides_home_blocks_writes_outside_and_cuts_the_network() {
        let Availability::Ready(exe) = availability(Backend::Seatbelt) else {
            eprintln!("skipped: sandbox-exec is not usable here (or this is not macOS)");
            return;
        };
        // The test folders live in the home directory (the profile deliberately lets a command read the system temp area).
        let home = std::env::var_os("HOME").map(PathBuf::from).expect("HOME");
        let base = std::fs::canonicalize(&home).unwrap().join(format!(".nexdra-sbx-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (ws, other, shared) = (base.join("ws"), base.join("other"), base.join("shared"));
        for d in [&ws, &other, &shared] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(other.join("secret.txt"), "TOP-SECRET").unwrap();
        std::fs::write(shared.join("cat.txt"), "A-CAT").unwrap();
        let run_with = |c: &Config, script: &str| {
            let mut cmd = Command::new(&exe);
            // The command runs in the workspace, as the Shell tool does: a working directory outside the profile cannot even be read.
            cmd.arg("-p").arg(seatbelt_profile(c, &ws, Some(&home), &|p| p.exists())).args(["sh", "-c", script]).current_dir(&ws);
            let out = cmd.output().unwrap();
            // One line per run that the CI annotation collector picks up (it greps for "panicked"), so a failure is readable without a login.
            println!(
                "seatbelt panicked-detail: script={:?} status={} stderr={:?} stdout={:?}",
                script,
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stderr).replace('\n', " | "),
                String::from_utf8_lossy(&out.stdout).replace('\n', " | ")
            );
            out
        };
        let c = plain(Mode::Seatbelt);
        let o = run_with(&c, "echo ok > inside.txt && cat inside.txt");
        assert!(o.status.success(), "the shell must start and write in the workspace: {}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(std::fs::read_to_string(ws.join("inside.txt")).unwrap().trim(), "ok");
        let secret = run_with(&c, &format!("cat {}/secret.txt", other.display()));
        assert!(!String::from_utf8_lossy(&secret.stdout).contains("TOP-SECRET"), "a folder in home that was not shared is invisible: {:?}", secret);
        let shared_cfg = Config { readable: vec![shared.clone()], ..plain(Mode::Seatbelt) };
        let seen = run_with(&shared_cfg, &format!("cat {}/cat.txt", shared.display()));
        assert!(String::from_utf8_lossy(&seen.stdout).contains("A-CAT"), "a shared folder is visible: {:?}", seen);
        let _ = run_with(&shared_cfg, &format!("echo x > {}/new.txt", shared.display()));
        assert!(!shared.join("new.txt").exists(), "a read-only share cannot be written");
        let outside = home.join(format!(".nexdra-sbx-outside-{}", std::process::id()));
        let _ = run_with(&c, &format!("echo x > {}", outside.display()));
        assert!(!outside.exists(), "writing outside the workspace is refused");
        let net = run_with(&c, "/usr/bin/curl -s -m 5 -o /dev/null https://example.com; echo $?");
        assert_ne!(String::from_utf8_lossy(&net.stdout).trim(), "0", "no network unless asked: {:?}", net);
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_file(&outside);
    }

    /// Runs real commands in a real sandbox. Skipped (with a note) where Bubblewrap cannot run.
    #[test]
    fn a_real_sandbox_hides_home_blocks_writes_outside_the_workspace_and_cuts_the_network() {
        let Availability::Ready(exe) = availability(Backend::Bubblewrap) else {
            eprintln!("skipped: bubblewrap is not usable here (or this is not Linux)");
            return;
        };
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-sbx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (ws, home, pics) = (base.join("ws"), base.join("home"), base.join("home").join("Pictures"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&pics).unwrap();
        std::fs::write(home.join("secret.txt"), "TOP-SECRET").unwrap();
        std::fs::write(pics.join("cat.txt"), "A-CAT").unwrap();
        let c = plain(Mode::Bubblewrap);
        let run_with = |c: &Config, script: &str| {
            let mut cmd = Command::new(&exe);
            cmd.args(bwrap_args(c, &ws, Some(&home), &|p| p.exists())).args(["sh", "-c", script]);
            cmd.output().unwrap()
        };
        let run = |script: &str| run_with(&c, script);
        let o = run("echo ok > inside.txt && cat inside.txt");
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(std::fs::read_to_string(ws.join("inside.txt")).unwrap().trim(), "ok", "the workspace is writable");
        let secret = run(&format!("cat {}/secret.txt", home.display()));
        assert!(!String::from_utf8_lossy(&secret.stdout).contains("TOP-SECRET"), "home must be hidden");
        let hidden = run(&format!("cat {}/cat.txt", pics.display()));
        assert!(!String::from_utf8_lossy(&hidden.stdout).contains("A-CAT"), "a folder the person has not shared is invisible");
        // the person shares the Pictures folder read-only: now it is visible, but still not writable
        let shared = Config { readable: vec![pics.clone()], ..plain(Mode::Bubblewrap) };
        let seen = run_with(&shared, &format!("cat {}/cat.txt", pics.display()));
        assert!(String::from_utf8_lossy(&seen.stdout).contains("A-CAT"), "a granted folder is visible: {:?}", seen);
        let _ = run_with(&shared, &format!("echo x > {}/new.txt", pics.display()));
        assert!(!pics.join("new.txt").exists(), "a read-only grant cannot be written");
        assert!(!String::from_utf8_lossy(&run_with(&shared, &format!("cat {}/secret.txt", home.display())).stdout).contains("TOP-SECRET"), "sharing one folder does not open the rest of home");
        let outside = run("echo x > /etc/nexdra-sandbox-test 2>&1; echo $?");
        assert!(!std::path::Path::new("/etc/nexdra-sandbox-test").exists() && !String::from_utf8_lossy(&outside.stdout).trim().ends_with('0'), "the rest of the filesystem is read-only");
        // /proc is mounted fresh inside the sandbox, so /proc/net/dev lists the interfaces of the sandbox's own network namespace.
        let net = run("tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d ' ' | tr '\\n' ,");
        assert_eq!(String::from_utf8_lossy(&net.stdout).trim(), "lo,", "no network interface except loopback: {:?}", net);
        let _ = std::fs::remove_dir_all(&base);
    }
}
