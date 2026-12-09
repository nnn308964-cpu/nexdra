//! Shell tool (Unix `sh -c`). The command string and working directory come from the
//! permission engine's grant. Commands are never translated between shells; Windows is
//! declared unsupported until a PowerShell adapter exists.

use crate::output::{ArtifactTarget, Sink, Summary};
use crate::platform_adapter;
use crate::schema;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;
/// Marks a command that uses `{{secret:NAME}}` so the command classifier treats it as an unknown program (approval required).
const SECRET_USE_PREFIX: &str = "nexdra-secret-use ";
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
/// What a shell command inherits. Build tools need HOME (rustup, pip, node caches) and the Termux PREFIX; anything else, in
/// particular every credential-bearing variable, is dropped.
const ENV_ALLOWLIST: [&str; 9] = ["PATH", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "HOME", "CARGO_HOME", "RUSTUP_HOME", "PREFIX"];

/// Which interpreter a shell-style tool drives. Commands are never translated between them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flavor {
    Sh,
    PowerShell,
}

pub struct ShellTool {
    spec: ToolSpec,
    artifacts: Option<ArtifactTarget>,
    flavor: Flavor,
}

/// First executable called `name` (or `name.exe`) on PATH. No `which`, no shell.
pub fn find_on_path(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for cand in [name.to_string(), format!("{}.exe", name)] {
            let p = dir.join(&cand);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// `pwsh` (PowerShell 7+, any OS) is preferred over Windows PowerShell's `powershell`.
pub fn find_powershell() -> Option<std::path::PathBuf> {
    find_on_path("pwsh").or_else(|| find_on_path("powershell"))
}

impl Default for ShellTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellTool {
    pub fn new() -> ShellTool {
        Self::build(None, Flavor::Sh)
    }

    /// The PowerShell tool. It needs `pwsh` (or Windows PowerShell) to be installed; without it every call says so.
    pub fn powershell() -> ShellTool {
        Self::build(None, Flavor::PowerShell)
    }

    pub fn powershell_with_artifacts(target: ArtifactTarget) -> ShellTool {
        Self::build(Some(target), Flavor::PowerShell)
    }

    /// Large output is stored as artifacts of `session` and returned as summary + reference.
    pub fn with_artifacts(target: ArtifactTarget) -> ShellTool {
        Self::build(Some(target), Flavor::Sh)
    }

    fn build(artifacts: Option<ArtifactTarget>, flavor: Flavor) -> ShellTool {
        let ps = flavor == Flavor::PowerShell;
        ShellTool {
            artifacts,
            flavor,
            spec: ToolSpec {
                id: if ps { "powershell" } else { "shell" }.into(),
                name: if ps { "PowerShell" } else { "Shell" }.into(),
                description: if ps {
                    "Run a PowerShell command (pwsh -NoProfile -NonInteractive) inside the authorized workspace; captures stdout, stderr and exit code. Needs PowerShell installed."
                } else {
                    "Run a command with sh -c inside the authorized workspace; captures stdout, stderr and exit code."
                }
                .into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["command"],"additionalProperties":false,"properties":{
                        "command":{"type":"string","minLength":1,"maxLength":8192},
                        "cwd":{"type":"string","minLength":1,"maxLength":4096},
                        "timeout_ms":{"type":"integer","minimum":1,"maximum":600000}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["exit_code","stdout","stderr","stdout_truncated","stderr_truncated"]}"#),
                permissions: vec![Category::Execute],
                platforms: if ps {
                    vec![
                        ("linux", Support::SupportedWithLimitations("needs pwsh installed; exercised only with a stand-in interpreter, never with real PowerShell")),
                        ("android", Support::SupportedWithLimitations("needs pwsh installed (pkg install powershell); untested")),
                        ("macos", Support::SupportedWithLimitations("needs pwsh installed; untested")),
                        ("windows", Support::SupportedWithLimitations("uses pwsh or Windows PowerShell; untested; the process-tree stop is not implemented on Windows")),
                    ]
                } else {
                    vec![
                        ("linux", Support::Supported),
                        ("android", Support::SupportedWithLimitations("not yet tested on Termux; relies on sh and kill from PATH")),
                        ("macos", Support::SupportedWithLimitations("not tested")),
                        ("windows", Support::Unsupported("no cmd adapter; use the powershell tool; commands are never translated between shells")),
                    ]
                },
                timeout: Duration::from_millis(MAX_TIMEOUT_MS),
                classification: Classification::EXECUTE,
            },
        }
    }
}

/// Feeds the stream into a Sink chunk by chunk; the child can never block on a full pipe and memory stays bounded.
///
/// Stored secret values are removed from the stream on the way (see `secrets_bridge`): the model, the screen and the artifact files only
/// ever see `[redacted]`.
fn capture<R: Read + Send + 'static>(mut r: R, target: Option<ArtifactTarget>, mut redactor: Option<crate::secrets_bridge::Redactor>) -> mpsc::Receiver<Summary> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut sink = Sink::new(target);
        let mut chunk = [0u8; 8192];
        while let Ok(n) = r.read(&mut chunk) {
            if n == 0 {
                break;
            }
            match redactor.as_mut() {
                Some(red) => sink.push(&red.filter(&chunk[..n])),
                None => sink.push(&chunk[..n]),
            }
        }
        if let Some(red) = redactor.as_mut() {
            sink.push(&red.finish());
        }
        let _ = tx.send(sink.finish());
    });
    rx
}

fn empty_summary() -> Summary {
    Sink::new(None).finish()
}

fn collect(rx: mpsc::Receiver<Summary>) -> Summary {
    rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| empty_summary())
}

impl Tool for ShellTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        let body = if self.flavor == Flavor::PowerShell { include_str!("../skills/powershell.md") } else { include_str!("../skills/shell.md") };
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: body.to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let cmd = input.get("command").and_then(|c| c.as_str()).ok_or("missing command")?;
        let cwd = input.get("cwd").and_then(|c| c.as_str()).map(|s| s.into());
        // PowerShell syntax cannot be analysed by the sh-based command classifier. Prefixing the interpreter makes the program
        // unknown to it, so nothing is auto-approved as "read-only" on a guess; the real command is read from the input.
        let secrets = crate::secrets_bridge::placeholders(cmd)?;
        if !secrets.is_empty() && self.flavor == Flavor::PowerShell {
            return Err("{{secret:NAME}} works only in the sh shell tool".into());
        }
        // A command that uses a stored secret is never auto-approved as a known program: the prefix makes it unknown to the classifier, so
        // the person sees the whole command (with the placeholder, never the value) and decides.
        let target = if self.flavor == Flavor::PowerShell {
            format!("pwsh -Command {}", cmd)
        } else if secrets.is_empty() {
            cmd.to_string()
        } else {
            format!("{}{}", SECRET_USE_PREFIX, cmd)
        };
        Ok(vec![Need { category: Category::Execute, target: Target::Command(target), cwd }])
    }

    fn execute(&self, ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        // Note which files the command changes, so rollback can say it saw them but cannot undo them.
        let watch = grants.first().and_then(|g| g.cwd()).and_then(crate::journal::watch_begin);
        let r = self.run_shell(ctx, grants, input);
        crate::journal::watch_end(watch);
        r
    }
}

impl ShellTool {
    fn run_shell(&self, ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let grant = grants.first().ok_or_else(|| ToolError::Failed("missing grant".into()))?;
        let granted = grant.command().ok_or_else(|| ToolError::Failed("grant has no command".into()))?;
        let command = if self.flavor == Flavor::PowerShell { input.get("command").and_then(|c| c.as_str()).unwrap_or(granted) } else { granted.strip_prefix(SECRET_USE_PREFIX).unwrap_or(granted) };
        // `{{secret:NAME}}` becomes an environment variable of the command; the value is never part of the command text.
        let expanded;
        let (command, secret_env): (&str, Vec<(String, String)>) = if self.flavor == Flavor::Sh {
            let (text, env) = crate::secrets_bridge::expand(command).map_err(ToolError::Failed)?;
            expanded = text;
            (&expanded, env)
        } else {
            (command, Vec::new())
        };
        let cwd = grant.cwd().ok_or_else(|| ToolError::Failed("grant has no working directory".into()))?;

        let requested = input.get("timeout_ms").and_then(|v| v.as_i64()).map(|n| n as u64).unwrap_or(DEFAULT_TIMEOUT_MS);
        let until_deadline = ctx.deadline.saturating_duration_since(Instant::now());
        let budget = Duration::from_millis(requested.min(MAX_TIMEOUT_MS)).min(until_deadline);

        let mut isolation = "none";
        let mut cmd = match self.flavor {
            Flavor::Sh => {
                // Plain `sh`, or `bwrap ... sh` when NEXDRA_SANDBOX=bwrap. If the sandbox was asked for and cannot be used the command is
                // refused, never run unisolated (see sandbox.rs).
                let (mut c, iso) = crate::sandbox::shell_command(cwd, command).map_err(ToolError::Failed)?;
                isolation = iso;
                c.arg("-c").arg(command);
                c
            }
            Flavor::PowerShell => {
                if crate::sandbox::Config::from_env().map_err(ToolError::Failed)?.mode != crate::sandbox::Mode::Off {
                    return Err(ToolError::Failed(
                        "the sandbox (NEXDRA_SANDBOX) covers the sh shell tool only; PowerShell is not sandboxed, so the command was NOT run. Use the shell tool or turn the sandbox off".into(),
                    ));
                }
                let exe = find_powershell().ok_or_else(|| ToolError::Failed("PowerShell is not installed (neither pwsh nor powershell is on PATH); install it or use the shell tool".into()))?;
                let mut c = Command::new(exe);
                c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"]).arg(command);
                c
            }
        };
        cmd.current_dir(cwd).env_clear().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for key in ENV_ALLOWLIST {
            if let Ok(v) = std::env::var(key) {
                cmd.env(key, v);
            }
        }
        for (k, v) in &secret_env {
            cmd.env(k, v);
        }
        platform_adapter::configure(&mut cmd);

        let started = Instant::now();
        let mut child = cmd.spawn().map_err(|e| ToolError::Failed(format!("cannot start shell: {}", e)))?;
        let out_rx = capture(child.stdout.take().ok_or_else(|| ToolError::Failed("no stdout".into()))?, self.artifacts.clone(), crate::secrets_bridge::Redactor::current());
        let err_rx = capture(child.stderr.take().ok_or_else(|| ToolError::Failed("no stderr".into()))?, self.artifacts.clone(), crate::secrets_bridge::Redactor::current());

        let deadline = started + budget;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => {}
                Err(e) => {
                    platform_adapter::kill_tree(&mut child);
                    let _ = child.wait();
                    return Err(ToolError::Failed(format!("wait failed: {}", e)));
                }
            }
            let cancelled = ctx.cancel.load(std::sync::atomic::Ordering::SeqCst);
            if cancelled || Instant::now() >= deadline {
                platform_adapter::kill_tree(&mut child);
                let _ = child.wait();
                if self.artifacts.is_none() {
                    return Err(if cancelled { ToolError::Cancelled } else { ToolError::Timeout });
                }
                // With an output manager the partial output is kept and returned by reference.
                let partial = Value::obj().with("duration_ms", Value::Num(started.elapsed().as_millis() as f64));
                let partial = collect(out_rx).add_to(partial, "stdout");
                let partial = collect(err_rx).add_to(partial, "stderr");
                let reason = if cancelled { "cancelled" } else { "timeout" };
                return Err(ToolError::Interrupted { reason: reason.into(), partial });
            }
            thread::sleep(Duration::from_millis(10));
        };
        // Stop anything the command left running in the background.
        platform_adapter::kill_tree(&mut child);

        let out = collect(out_rx);
        let err = collect(err_rx);
        let result = Value::obj()
            .with("exit_code", Value::Num(status.code().unwrap_or(-1) as f64))
            .with("signaled", Value::Bool(status.code().is_none()))
            .with("isolation", Value::str(isolation))
            .with("duration_ms", Value::Num(started.elapsed().as_millis() as f64));
        let result = out.add_to(result, "stdout");
        Ok(err.add_to(result, "stderr"))
    }
}
