//! Background commands: bg_start, bg_output, bg_wait (monitor), bg_kill, bg_list. A command keeps running between tool
//! calls; its combined stdout/stderr is kept in a bounded buffer that is read by cursor, so nothing is lost or repeated.

use crate::regex::Regex;
use crate::search::{platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(not(unix))]
use crate::platform_other as platform_adapter;
#[cfg(unix)]
use crate::platform_unix as platform_adapter;

const MAX_RUNNING: usize = 16;
const MAX_KEPT: usize = 64;
const BUFFER_CAP: usize = 1 << 20; // 1 MiB kept per command; older bytes are dropped and reported
pub(crate) const ENV_ALLOWLIST: [&str; 9] = ["PATH", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "HOME", "CARGO_HOME", "RUSTUP_HOME", "PREFIX"];

pub(crate) struct Buf {
    pub(crate) data: Vec<u8>,
    pub(crate) dropped: u64, // bytes discarded from the front so far; cursor = dropped + data.len() at the end
    pub(crate) exit: Option<String>,
}

pub(crate) struct Job {
    pub(crate) id: String,
    pub(crate) command: String,
    pub(crate) started: Instant,
    pub(crate) buf: Mutex<Buf>,
    pub(crate) cv: Condvar,
    pub(crate) child: Mutex<Option<Child>>,
    /// The command's standard input when it was started with one (a PTY session); background commands have none (closed).
    pub(crate) stdin: Mutex<Option<std::process::ChildStdin>>,
}

pub struct Registry {
    pub(crate) jobs: Mutex<BTreeMap<String, Arc<Job>>>,
    next: Mutex<u64>,
    prefix: &'static str,
    max_running: usize,
}

impl Default for Registry {
    fn default() -> Registry {
        Registry::with_limits("bg", MAX_RUNNING)
    }
}

fn pump<R: Read + Send + 'static>(mut r: R, job: Arc<Job>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = r.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut b = job.buf.lock().unwrap_or_else(|p| p.into_inner());
            b.data.extend_from_slice(&chunk[..n]);
            if b.data.len() > BUFFER_CAP {
                let cut = b.data.len() - BUFFER_CAP;
                b.data.drain(..cut);
                b.dropped += cut as u64;
            }
            job.cv.notify_all();
        }
    })
}

impl Registry {
    /// A registry with its own id prefix and running limit (the PTY tools use one; the logic below is shared, not copied).
    pub(crate) fn with_limits(prefix: &'static str, max_running: usize) -> Registry {
        Registry { jobs: Mutex::new(BTreeMap::new()), next: Mutex::new(0), prefix, max_running }
    }
    fn start(&self, command: &str, cwd: &std::path::Path) -> Result<Arc<Job>, ToolError> {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command).current_dir(cwd).env_clear().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for k in ENV_ALLOWLIST {
            if let Ok(v) = std::env::var(k) {
                cmd.env(k, v);
            }
        }
        self.launch(cmd, command)
    }
    /// Admission limits, process group, output pumps with the bounded buffer, and the reaper. `cmd` is fully prepared by the caller.
    pub(crate) fn launch(&self, mut cmd: Command, command: &str) -> Result<Arc<Job>, ToolError> {
        let mut jobs = self.jobs.lock().unwrap_or_else(|p| p.into_inner());
        let running = jobs.values().filter(|j| j.buf.lock().map(|b| b.exit.is_none()).unwrap_or(false)).count();
        if running >= self.max_running {
            return Err(ToolError::Failed(format!("{} {} commands are already running; stop one first", self.max_running, if self.prefix == "bg" { "background" } else { "interactive" })));
        }
        if jobs.len() >= MAX_KEPT {
            let done: Vec<String> = jobs.iter().filter(|(_, j)| j.buf.lock().map(|b| b.exit.is_some()).unwrap_or(false)).map(|(k, _)| k.clone()).take(jobs.len() - MAX_KEPT + 1).collect();
            for k in done {
                jobs.remove(&k);
            }
        }
        platform_adapter::configure(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| ToolError::Failed(format!("cannot start command: {}", e)))?;
        let (out, err, sin) = (child.stdout.take(), child.stderr.take(), child.stdin.take());
        let id = {
            let mut n = self.next.lock().unwrap_or_else(|p| p.into_inner());
            *n += 1;
            format!("{}{}", self.prefix, *n)
        };
        let job = Arc::new(Job {
            id: id.clone(),
            command: command.to_string(),
            started: Instant::now(),
            buf: Mutex::new(Buf { data: vec![], dropped: 0, exit: None }),
            cv: Condvar::new(),
            child: Mutex::new(Some(child)),
            stdin: Mutex::new(sin),
        });
        let handles: Vec<_> = [out.map(|o| pump(o, job.clone())), err.map(|e| pump(e, job.clone()))].into_iter().flatten().collect();
        let j2 = job.clone();
        std::thread::spawn(move || {
            // Reaper: waits for the process, lets the pipes drain, then records how it ended.
            loop {
                let status = {
                    let mut g = j2.child.lock().unwrap_or_else(|p| p.into_inner());
                    match g.as_mut() {
                        Some(c) => c.try_wait().ok().flatten(),
                        None => None,
                    }
                };
                if let Some(s) = status {
                    for h in handles {
                        let _ = h.join();
                    }
                    let mut b = j2.buf.lock().unwrap_or_else(|p| p.into_inner());
                    if b.exit.is_none() {
                        b.exit = Some(match s.code() {
                            Some(c) => format!("exited {}", c),
                            None => "killed by signal".into(),
                        });
                    }
                    j2.cv.notify_all();
                    return;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        });
        jobs.insert(id, job.clone());
        Ok(job)
    }
    pub(crate) fn get(&self, id: &str) -> Result<Arc<Job>, ToolError> {
        self.jobs.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned().ok_or_else(|| ToolError::Failed(format!("no background command '{}'", id)))
    }
    /// Stops every command that is still running.
    pub fn stop_all(&self) {
        for j in self.jobs.lock().unwrap_or_else(|p| p.into_inner()).values() {
            kill(j);
        }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.stop_all(); // no command outlives the session that started it
    }
}

pub(crate) fn kill(j: &Job) {
    if let Some(c) = j.child.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        platform_adapter::kill_tree(c);
    }
}

pub(crate) fn read_since(j: &Job, since: Option<u64>, max: usize) -> (String, u64, u64, Option<String>) {
    let b = j.buf.lock().unwrap_or_else(|p| p.into_inner());
    let want = since.unwrap_or(0);
    let from = want.max(b.dropped);
    let lost = from - want; // bytes the caller asked for that were already discarded
    let start = (from - b.dropped) as usize;
    let mut take = (b.data.len() - start).min(max);
    let text = loop {
        match std::str::from_utf8(&b.data[start..start + take]) {
            Ok(s) => break s.to_string(),
            // A character cut at the end of the available bytes stays for the next read.
            Err(e) if e.error_len().is_none() && take > 0 => take -= 1,
            Err(_) => break String::from_utf8_lossy(&b.data[start..start + take]).into_owned(),
        }
    };
    (text, from + take as u64, lost, b.exit.clone())
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Start,
    Output,
    Wait,
    Kill,
    List,
}

pub struct BgTool {
    spec: ToolSpec,
    kind: Kind,
    reg: Arc<Registry>,
}

pub(crate) fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}
pub(crate) fn n(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(|x| x.as_i64()).filter(|x| *x >= 0).map(|x| x as u64)
}

pub(crate) fn mk(id: &str, name: &str, desc: &str, props: &str, required: &str, class: Classification, perms: Vec<Category>) -> ToolSpec {
    ToolSpec {
        id: id.into(),
        name: name.into(),
        description: desc.into(),
        version: "1.0.0".into(),
        input_schema: schema(&format!(r#"{{"type":"object","required":[{}],"additionalProperties":false,"properties":{{{}}}}}"#, required, props)),
        output_schema: schema(r#"{"type":"object"}"#),
        permissions: perms,
        platforms: platforms(),
        timeout: Duration::from_secs(130),
        classification: class,
    }
}

pub(crate) fn state(j: &Job) -> Value {
    let b = j.buf.lock().unwrap_or_else(|p| p.into_inner());
    Value::obj()
        .with("id", Value::str(&j.id))
        .with("command", Value::str(&j.command))
        .with("running", Value::Bool(b.exit.is_none()))
        .with("status", Value::str(b.exit.as_deref().unwrap_or("running")))
        .with("seconds", Value::Num(j.started.elapsed().as_secs() as f64))
}

impl Tool for BgTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/background.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        match self.kind {
            Kind::Start => {
                let cmd = s(input, "command").filter(|c| !c.trim().is_empty()).ok_or("missing command")?;
                Ok(vec![Need { category: Category::Execute, target: Target::Command(cmd.to_string()), cwd: s(input, "cwd").map(|c| c.into()) }])
            }
            Kind::Output | Kind::Wait | Kind::Kill if s(input, "id").is_none() => Err("missing id".into()),
            Kind::Wait if s(input, "pattern").map(|p| Regex::new(p, false).is_err()).unwrap_or(false) => Err("pattern is not a valid regular expression".into()),
            _ => Ok(vec![]),
        }
    }
    fn execute(&self, ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        match self.kind {
            Kind::Start => {
                let g = grants.first().ok_or_else(|| ToolError::Failed("missing grant".into()))?;
                let (cmd, cwd) = (g.command().ok_or_else(|| ToolError::Failed("grant has no command".into()))?, g.cwd().ok_or_else(|| ToolError::Failed("grant has no working directory".into()))?);
                let j = self.reg.start(cmd, cwd)?;
                Ok(state(&j).with("cursor", Value::Num(0.0)))
            }
            Kind::List => {
                let jobs = self.reg.jobs.lock().unwrap_or_else(|p| p.into_inner());
                Ok(Value::obj().with("commands", Value::Arr(jobs.values().map(|j| state(j)).collect())))
            }
            Kind::Kill => {
                let j = self.reg.get(s(input, "id").unwrap_or(""))?;
                let was_running = j.buf.lock().map(|b| b.exit.is_none()).unwrap_or(false);
                kill(&j);
                let t = Instant::now();
                while t.elapsed() < Duration::from_secs(3) && j.buf.lock().map(|b| b.exit.is_none()).unwrap_or(false) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(state(&j).with("was_running", Value::Bool(was_running)))
            }
            Kind::Output => {
                let j = self.reg.get(s(input, "id").unwrap_or(""))?;
                let (text, cursor, lost, _) = read_since(&j, n(input, "cursor"), n(input, "max_bytes").unwrap_or(65536).clamp(1, 1 << 20) as usize);
                Ok(state(&j).with("output", Value::str(&text)).with("cursor", Value::Num(cursor as f64)).with("bytes_dropped", Value::Num(lost as f64)))
            }
            Kind::Wait => {
                // Wait until new output matches `pattern`, the command ends, or the time is up.
                let j = self.reg.get(s(input, "id").unwrap_or(""))?;
                let re = match s(input, "pattern") {
                    Some(p) => Some(Regex::new(p, false).map_err(|e| ToolError::Failed(format!("bad pattern: {}", e)))?),
                    None => None,
                };
                let wait = Duration::from_millis(n(input, "timeout_ms").unwrap_or(30_000).min(120_000));
                let until = Instant::now() + wait;
                let mut cursor = n(input, "cursor").unwrap_or(0);
                let mut shown = String::new();
                let mut matched: Option<String> = None;
                let mut lost_total = 0;
                loop {
                    let (text, next, lost, exit) = read_since(&j, Some(cursor), 1 << 20);
                    lost_total += lost;
                    cursor = next;
                    shown.push_str(&text);
                    if let Some(re) = &re {
                        for line in text.lines() {
                            if re.is_match(line).map_err(|e| ToolError::Failed(format!("{:?}", e)))? {
                                matched = Some(line.to_string());
                                break;
                            }
                        }
                    }
                    if matched.is_some() || exit.is_some() && text.is_empty() {
                        break;
                    }
                    if ctx.cancel.load(Ordering::SeqCst) {
                        return Err(ToolError::Cancelled);
                    }
                    let now = Instant::now();
                    if now >= until {
                        break;
                    }
                    let b = j.buf.lock().unwrap_or_else(|p| p.into_inner());
                    let _ = j.cv.wait_timeout(b, (until - now).min(Duration::from_millis(100)));
                }
                if shown.len() > 65536 {
                    let cut = shown.len() - 65536;
                    let cut = (cut..shown.len()).find(|i| shown.is_char_boundary(*i)).unwrap_or(shown.len());
                    shown = format!("[earlier output omitted]\n{}", &shown[cut..]);
                }
                let st = state(&j);
                let timed_out = matched.is_none() && st.get("running").and_then(|r| r.as_bool()).unwrap_or(false);
                Ok(st
                    .with("output", Value::str(&shown))
                    .with("cursor", Value::Num(cursor as f64))
                    .with("matched", matched.map(|m| Value::str(&m)).unwrap_or(Value::Null))
                    .with("timed_out", Value::Bool(timed_out))
                    .with("bytes_dropped", Value::Num(lost_total as f64)))
            }
        }
    }
}

pub fn register(exec: &Executor) -> Result<Arc<Registry>, String> {
    let reg = Arc::new(Registry::default());
    let id = r#""id":{"type":"string","minLength":1,"maxLength":20}"#;
    let cur = r#""cursor":{"type":"integer","minimum":0}"#;
    let defs = vec![
        (
            Kind::Start,
            mk(
                "bg_start",
                "BashBackground",
                "Start a shell command in the background and return its id.",
                r#""command":{"type":"string","minLength":1,"maxLength":65536},"cwd":{"type":"string","maxLength":4096}"#,
                r#""command""#,
                Classification::EXECUTE,
                vec![Category::Execute],
            ),
        ),
        (
            Kind::Output,
            mk(
                "bg_output",
                "BashOutput",
                "Read new output of a background command since a cursor.",
                &format!(r#"{},{},"max_bytes":{{"type":"integer","minimum":1,"maximum":1048576}}"#, id, cur),
                r#""id""#,
                Classification::READ_ONLY,
                vec![],
            ),
        ),
        (
            Kind::Wait,
            mk(
                "bg_wait",
                "Monitor",
                "Wait for a background command's output to match a pattern, for it to end, or for a timeout.",
                &format!(r#"{},{},"pattern":{{"type":"string","maxLength":1000}},"timeout_ms":{{"type":"integer","minimum":0,"maximum":120000}}"#, id, cur),
                r#""id""#,
                Classification::READ_ONLY,
                vec![],
            ),
        ),
        (Kind::Kill, mk("bg_kill", "KillShell", "Stop a background command and everything it started.", id, r#""id""#, Classification::WRITE, vec![])),
        (Kind::List, mk("bg_list", "ListBackground", "List background commands and their status.", "", "", Classification::READ_ONLY, vec![])),
    ];
    for (kind, spec) in defs {
        exec.register(Arc::new(BgTool { spec, kind, reg: reg.clone() }))?;
    }
    Ok(reg)
}
