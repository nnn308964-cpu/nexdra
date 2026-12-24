//! Interactive terminal sessions for the Managed Terminal: pty_start, pty_read, pty_write, pty_resize, pty_stop, pty_list.
//!
//! These reuse the background-command machinery (`background::Registry`: bounded buffer, cursor reads, reaper, process
//! accounting, limits, stop-on-drop); only the process being started differs. A pseudo-terminal needs system calls Rust's
//! standard library does not expose, and this project has no unsafe code and no third-party crates, so a small Python
//! standard-library helper (`pty_helper.py`) owns the terminal and relays bytes. If Python or its `pty` module is missing
//! (Windows, for example) `probe` fails and the tools are not registered: the terminal then says "not available" instead of
//! pretending. Registered only by the terminal mode of the host; the model-facing tool set does not include them.

use crate::background::{self, Registry, ENV_ALLOWLIST};
use crate::search::platforms;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_PTY: usize = 4;
const MAX_WRITE: usize = 64 * 1024;

/// How a terminal is created. Tried in this order; the first that passes a real check is used.
///  * `Python`: the helper script (full: resize, clean stop of the whole group).
///  * `Script`: the `script` program from util-linux/BSD (fallback: no resize after start, stop ends the process tree).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Backend {
    Python,
    Script,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Backend::Python => "python helper",
            Backend::Script => "script program",
        }
    }
}

fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(name)).find(|c| c.is_file()))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Start,
    Read,
    Write,
    Resize,
    Stop,
    List,
}

pub struct PtyTool {
    spec: ToolSpec,
    kind: Kind,
    reg: Arc<Registry>,
    python: PathBuf,
    helper: PathBuf,
    backend: Backend,
}

/// `script -q -f -e -c COMMAND /dev/null` (util-linux): runs COMMAND on a new terminal, forwards bytes, returns its exit code.
fn script_command(command: &str, rows: u64, cols: u64) -> Option<Command> {
    let exe = which("script")?;
    let mut c = Command::new(exe);
    c.args(["-q", "-f", "-e", "-c", &format!("stty rows {} cols {} 2>/dev/null; {}", rows, cols, command), "/dev/null"]);
    Some(c)
}

fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(5 + payload.len());
    f.push(kind);
    f.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    f.extend_from_slice(payload);
    f
}

fn send(j: &background::Job, bytes: &[u8]) -> Result<(), ToolError> {
    let mut g = j.stdin.lock().unwrap_or_else(|p| p.into_inner());
    match g.as_mut() {
        Some(w) => w.write_all(bytes).and_then(|_| w.flush()).map_err(|_| ToolError::Failed("the session has ended".into())),
        None => Err(ToolError::Failed("the session has ended".into())),
    }
}

fn running(j: &background::Job) -> bool {
    j.buf.lock().map(|b| b.exit.is_none()).unwrap_or(false)
}

fn size(input: &Value, k: &str, default: u64) -> u64 {
    background::n(input, k).unwrap_or(default).clamp(2, 500)
}

impl PtyTool {
    fn command(&self, command: &str, cwd: &Path, rows: u64, cols: u64) -> Command {
        let mut c = match self.backend {
            Backend::Python => {
                let mut c = Command::new(&self.python);
                c.arg("-I").arg(&self.helper).arg(command).arg(cwd).arg(rows.to_string()).arg(cols.to_string());
                c
            }
            Backend::Script => script_command(command, rows, cols).unwrap_or_else(|| Command::new("false")),
        };
        c.current_dir(cwd).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for k in ENV_ALLOWLIST {
            if let Ok(v) = std::env::var(k) {
                c.env(k, v);
            }
        }
        c.env("TERM", "xterm-256color");
        c
    }
}

impl Tool for PtyTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/pty.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        match self.kind {
            Kind::Start => {
                let cmd = background::s(input, "command").filter(|c| !c.trim().is_empty()).ok_or("missing command")?;
                Ok(vec![Need { category: Category::Execute, target: Target::Command(cmd.to_string()), cwd: background::s(input, "cwd").map(|c| c.into()) }])
            }
            // Input to a session is the user's own typing into a command that was already approved when it started.
            Kind::Read | Kind::Write | Kind::Resize | Kind::Stop if background::s(input, "id").is_none() => Err("missing id".into()),
            Kind::Write if background::s(input, "text").is_none() => Err("missing text".into()),
            Kind::Write if background::s(input, "text").map(|t| t.len() > MAX_WRITE).unwrap_or(false) => Err("text is too long".into()),
            _ => Ok(vec![]),
        }
    }
    fn execute(&self, _ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let id = background::s(input, "id").unwrap_or("");
        match self.kind {
            Kind::Start => {
                let g = grants.first().ok_or_else(|| ToolError::Failed("missing grant".into()))?;
                let (cmd, cwd) = (g.command().ok_or_else(|| ToolError::Failed("grant has no command".into()))?, g.cwd().ok_or_else(|| ToolError::Failed("grant has no working directory".into()))?);
                let j = self.reg.launch(self.command(cmd, cwd, size(input, "rows", 24), size(input, "cols", 80)), cmd)?;
                Ok(background::state(&j).with("cursor", Value::Num(0.0)).with("io_mode", Value::str("pty")))
            }
            Kind::List => {
                let jobs = self.reg.jobs.lock().unwrap_or_else(|p| p.into_inner());
                Ok(Value::obj().with("commands", Value::Arr(jobs.values().map(|j| background::state(j)).collect())))
            }
            Kind::Read => {
                let j = self.reg.get(id)?;
                let (text, cursor, lost, _) = background::read_since(&j, background::n(input, "cursor"), background::n(input, "max_bytes").unwrap_or(65536).clamp(1, 1 << 20) as usize);
                Ok(background::state(&j).with("output", Value::str(&text)).with("cursor", Value::Num(cursor as f64)).with("bytes_dropped", Value::Num(lost as f64)))
            }
            Kind::Write => {
                let j = self.reg.get(id)?;
                let text = background::s(input, "text").unwrap_or("").as_bytes();
                send(&j, &if self.backend == Backend::Python { frame(b'D', text) } else { text.to_vec() })?;
                Ok(background::state(&j))
            }
            Kind::Resize => {
                if self.backend != Backend::Python {
                    return Err(ToolError::Failed(format!("resizing is not supported with the {} backend", self.backend.name())));
                }
                let j = self.reg.get(id)?;
                send(&j, &frame(b'R', format!("{} {}", size(input, "rows", 24), size(input, "cols", 80)).as_bytes()))?;
                Ok(background::state(&j))
            }
            Kind::Stop => {
                let j = self.reg.get(id)?;
                let was_running = running(&j);
                if was_running {
                    // Ask the helper to end the command's whole group (TERM, then KILL); fall back to killing the helper tree.
                    if self.backend == Backend::Python {
                        let _ = send(&j, &frame(b'K', b"TERM"));
                        let t = Instant::now();
                        while t.elapsed() < Duration::from_secs(4) && running(&j) {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                    if running(&j) {
                        background::kill(&j);
                        let t = Instant::now();
                        while t.elapsed() < Duration::from_secs(2) && running(&j) {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                }
                Ok(background::state(&j).with("was_running", Value::Bool(was_running)))
            }
        }
    }
}

/// Checks that a terminal can really be created here: runs a short command through the helper and looks for its output
/// and exit code. Returns the evidence string, or why it is not available.
pub fn probe(python: &Path, helper: &Path) -> Result<String, String> {
    if !helper.is_file() {
        return Err("the terminal helper file is missing".into());
    }
    let mut c = Command::new(python);
    c.arg("-I").arg(helper).arg("echo nexdra-pty-probe; exit 7").arg(".").arg("24").arg("80").env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Ok(p) = std::env::var("PATH") {
        c.env("PATH", p);
    }
    let mut child = c.spawn().map_err(|e| format!("cannot run {}: {}", python.display(), e))?;
    let _stdin = child.stdin.take(); // kept open until the end so the helper does not see the host leave
    let mut out = child.stdout.take().ok_or("no output pipe")?;
    let reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut s);
        s
    });
    let t = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if t.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                return Err("the terminal helper did not finish in time".into());
            }
        }
    };
    let text = String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned();
    if status.code() == Some(7) && text.contains("nexdra-pty-probe") {
        Ok("created a pseudo-terminal, ran a command on it and read its output and exit code".into())
    } else {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut e, &mut err);
        }
        Err(format!("the helper could not create a terminal ({}){}", status, if err.trim().is_empty() { String::new() } else { format!(": {}", err.trim().lines().last().unwrap_or("")) }))
    }
}

fn probe_script() -> Result<String, String> {
    let mut c = script_command("echo nexdra-pty-probe; exit 7", 24, 80).ok_or("the `script` program was not found")?;
    c.env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Ok(p) = std::env::var("PATH") {
        c.env("PATH", p);
    }
    let mut child = c.spawn().map_err(|e| format!("cannot run `script`: {}", e))?;
    let _stdin = child.stdin.take();
    let mut out = child.stdout.take().ok_or("no output pipe")?;
    let reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut s);
        s
    });
    let t = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if t.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                return Err("`script` did not finish in time".into());
            }
        }
    };
    let text = String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned();
    if status.code() == Some(7) && text.contains("nexdra-pty-probe") {
        Ok("created a pseudo-terminal with the `script` program, ran a command on it and read its output and exit code".into())
    } else {
        Err(format!("`script` could not create a terminal here ({})", status))
    }
}

/// The fallback chain: the Python helper, then the `script` program, then nothing (with both reasons). Returns the backend that passed a real check.
pub fn detect(python: &Path, helper: &Path) -> Result<(Backend, String), String> {
    match probe(python, helper) {
        Ok(ev) => Ok((Backend::Python, ev)),
        Err(py) => match probe_script() {
            Ok(ev) => Ok((Backend::Script, format!("{} (limited: no resize after start; the Python helper is not usable: {})", ev, py))),
            Err(sc) => Err(format!("no way to create a terminal here. Python helper: {}. script program: {}", py, sc)),
        },
    }
}

/// Registers the pty_* tools if (and only if) `detect` succeeds. Returns the probe result either way, so the caller can
/// report it truthfully.
pub fn register(exec: &Executor, python: &Path, helper: &Path) -> Result<Result<String, String>, String> {
    let (backend, evidence) = match detect(python, helper) {
        Ok(x) => x,
        Err(why) => return Ok(Err(why)),
    };
    let result: Result<String, String> = Ok(evidence);
    let reg = Arc::new(Registry::with_limits("pty", MAX_PTY));
    let id = r#""id":{"type":"string","minLength":1,"maxLength":20}"#;
    let dims = r#""rows":{"type":"integer","minimum":2,"maximum":500},"cols":{"type":"integer","minimum":2,"maximum":500}"#;
    let defs = vec![
        (
            Kind::Start,
            background::mk(
                "pty_start",
                "TerminalStart",
                "Start a command on a pseudo-terminal (interactive session).",
                &format!(r#""command":{{"type":"string","minLength":1,"maxLength":65536}},"cwd":{{"type":"string","maxLength":4096}},{}"#, dims),
                r#""command""#,
                Classification::EXECUTE,
                vec![Category::Execute],
            ),
        ),
        (
            Kind::Read,
            background::mk(
                "pty_read",
                "TerminalRead",
                "Read new terminal output since a cursor.",
                &format!(r#"{},"cursor":{{"type":"integer","minimum":0}},"max_bytes":{{"type":"integer","minimum":1,"maximum":1048576}}"#, id),
                r#""id""#,
                Classification::READ_ONLY,
                vec![],
            ),
        ),
        (
            Kind::Write,
            background::mk(
                "pty_write",
                "TerminalWrite",
                "Send keystrokes to an interactive session.",
                &format!(r#"{},"text":{{"type":"string","maxLength":65536}}"#, id),
                r#""id","text""#,
                Classification::WRITE,
                vec![],
            ),
        ),
        (Kind::Resize, background::mk("pty_resize", "TerminalResize", "Change an interactive session's size.", &format!("{},{}", id, dims), r#""id""#, Classification::WRITE, vec![])),
        (Kind::Stop, background::mk("pty_stop", "TerminalStop", "Stop an interactive session and everything it started.", id, r#""id""#, Classification::WRITE, vec![])),
        (Kind::List, background::mk("pty_list", "TerminalList", "List interactive sessions and their status.", "", "", Classification::READ_ONLY, vec![])),
    ];
    for (kind, spec) in defs {
        exec.register(Arc::new(PtyTool { spec, kind, reg: reg.clone(), python: python.to_path_buf(), helper: helper.to_path_buf(), backend }))?;
    }
    let _ = platforms; // platform list comes from background::mk
    Ok(result)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn helper() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("pty_helper.py")
    }
    fn python() -> PathBuf {
        let p = std::env::var("PATH").unwrap_or_default();
        p.split(':').map(|d| Path::new(d).join("python3")).find(|c| c.is_file()).unwrap_or_else(|| "python3".into())
    }
    fn tool(kind: Kind, reg: &Arc<Registry>) -> PtyTool {
        PtyTool { spec: background::mk("t", "t", "t", "", "", Classification::READ_ONLY, vec![]), kind, reg: reg.clone(), python: python(), helper: helper(), backend: Backend::Python }
    }
    fn start(reg: &Arc<Registry>, cmd: &str) -> Arc<background::Job> {
        let t = tool(Kind::Start, reg);
        reg.launch(t.command(cmd, Path::new("."), 24, 80), cmd).unwrap()
    }
    fn wait_end(j: &background::Job) {
        let t = Instant::now();
        while running(j) && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn frames_have_type_length_and_payload() {
        assert_eq!(frame(b'D', b"ab"), vec![b'D', 0, 0, 0, 2, b'a', b'b']);
    }

    #[test]
    fn probe_reports_real_evidence_on_this_platform() {
        let r = probe(&python(), &helper());
        assert!(r.is_ok(), "{:?}", r);
        assert!(probe(&python(), Path::new("/nonexistent/helper.py")).is_err());
    }

    #[test]
    fn a_command_sees_a_terminal_and_its_exit_code_is_reported() {
        let reg = Arc::new(Registry::with_limits("pty", 4));
        let j = start(&reg, "test -t 0 && test -t 1 && echo is-a-tty; exit 3");
        wait_end(&j);
        let (text, _, _, exit) = background::read_since(&j, None, 4096);
        assert!(text.contains("is-a-tty"), "{:?}", text);
        assert_eq!(exit.as_deref(), Some("exited 3"));
    }

    #[test]
    fn typed_input_reaches_the_command_and_resize_changes_the_size() {
        let reg = Arc::new(Registry::with_limits("pty", 4));
        let j = start(&reg, "read x; echo got:$x; stty size");
        send(&j, &frame(b'R', b"30 100")).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        send(&j, &frame(b'D', b"hello\n")).unwrap();
        wait_end(&j);
        let (text, _, _, exit) = background::read_since(&j, None, 4096);
        assert!(text.contains("got:hello"), "{:?}", text);
        assert!(text.contains("30 100"), "{:?}", text);
        assert_eq!(exit.as_deref(), Some("exited 0"));
    }

    #[test]
    fn stop_ends_the_command_and_what_it_started_and_the_limit_is_enforced() {
        let reg = Arc::new(Registry::with_limits("pty", 2));
        let a = start(&reg, "sleep 300 & wait");
        let _b = start(&reg, "sleep 300");
        {
            let t = tool(Kind::Start, &reg);
            assert!(reg.launch(t.command("true", Path::new("."), 24, 80), "true").is_err(), "third session must be refused");
        }
        send(&a, &frame(b'K', b"TERM")).unwrap();
        wait_end(&a);
        assert!(!running(&a));
        // Dropping the registry stops the rest: no session outlives the host.
        let b = _b;
        drop(reg); // the last owner: its Drop stops every session
        wait_end(&b);
        assert!(!running(&b));
    }

    fn script_tool(reg: &Arc<Registry>) -> PtyTool {
        PtyTool { backend: Backend::Script, ..tool(Kind::Start, reg) }
    }

    #[test]
    fn the_fallback_backend_gives_a_real_terminal_typed_input_and_an_exit_code_when_script_exists() {
        if which("script").is_none() {
            eprintln!("SKIPPED: the script program is not installed");
            return;
        }
        assert!(probe_script().is_ok(), "{:?}", probe_script());
        let reg = Arc::new(Registry::with_limits("pty", 4));
        let t = script_tool(&reg);
        let j = reg.launch(t.command("test -t 0 && echo is-a-tty; read x; echo got:$x; exit 5", Path::new("."), 24, 80), "x").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        send(&j, b"abc\n").unwrap();
        wait_end(&j);
        let (text, _, _, exit) = background::read_since(&j, None, 4096);
        assert!(text.contains("is-a-tty") && text.contains("got:abc"), "{:?}", text);
        assert_eq!(exit.as_deref(), Some("exited 5"));
        // The fallback says plainly what it cannot do.
        let ctx = ExecContext {
            principal: nexdra_kernel::permissions::Principal::root("t", &[], &[], &[]).unwrap(),
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            deadline: Instant::now() + Duration::from_secs(5),
            correlation_id: "t".into(),
        };
        let r = PtyTool { kind: Kind::Resize, ..script_tool(&reg) }.execute(&ctx, &[], &nexdra_kernel::json::parse(r#"{"id":"pty1","rows":30,"cols":90}"#).unwrap());
        assert!(format!("{:?}", r).contains("not supported"), "{:?}", r);
    }

    #[test]
    fn with_neither_python_nor_script_the_terminal_says_so_and_registers_nothing() {
        let r = detect(Path::new("/nonexistent/python"), Path::new("/nonexistent/h.py"));
        if which("script").is_none() {
            assert!(r.unwrap_err().contains("no way to create a terminal"));
        } else {
            assert_eq!(r.unwrap().0, Backend::Script, "falls back to script when the Python helper is unusable");
        }
    }

    #[test]
    fn a_missing_directory_fails_visibly() {
        let reg = Arc::new(Registry::with_limits("pty", 4));
        let t = tool(Kind::Start, &reg);
        let j = reg.launch(t.command("true", Path::new("/nonexistent-dir-xyz"), 24, 80), "true");
        assert!(j.is_err());
    }
}
