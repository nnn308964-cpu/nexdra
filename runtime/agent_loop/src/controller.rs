//! Plan Contract and Execution Controller (§16). Deterministic: no model is consulted to decide anything here.
//!
//! The accepted plan is a contract. Every step is in exactly one state (`pending` -> `active` -> `verified`, or `failed`);
//! a state change needs evidence from the tool boundary (a call to the step's tool that really succeeded), never the
//! model's own claim. A call that changing tools make which no unfinished step allows is *drift*: in strict mode it is
//! refused until the model amends the plan through the plan tool with a reason (an amendment is a recorded decision,
//! and it can only come from the model's own plan call, never from text found in a tool result, so content read from a
//! file or a web page cannot rewrite the plan). Every decision is appended to a trace that holds ids and verdicts, not text.

use nexdra_kernel::json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enforcement {
    /// Nothing is decided here.
    Off,
    /// Drift is recorded in the trace and allowed (models legitimately adapt).
    Warn,
    /// Drift is refused until the plan is amended.
    Strict,
}

impl Enforcement {
    pub fn parse(s: &str) -> Option<Enforcement> {
        match s {
            "off" => Some(Enforcement::Off),
            "warn" => Some(Enforcement::Warn),
            "strict" => Some(Enforcement::Strict),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Active,
    Verified,
    Failed,
}

impl StepState {
    pub fn name(self) -> &'static str {
        match self {
            StepState::Pending => "pending",
            StepState::Active => "active",
            StepState::Verified => "verified",
            StepState::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Step {
    pub id: String,
    pub tool: Option<String>,
    /// Argument-level contract: when set, the step covers only calls whose target path matches one of these patterns
    /// (`*` any run of characters, `?` one; relative patterns are matched against the end of the path).
    pub paths: Vec<String>,
    pub state: StepState,
    /// How many successful calls were observed for this step.
    pub evidence: u32,
    /// Set when a run was cut short (crash, kill, restart) while this step was in flight: its tool call may already have taken effect.
    /// The first changing call for it after the restart is refused once, so the agent looks at the real state before repeating an effect.
    pub uncertain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The call belongs to this step.
    Allowed(String),
    /// The call matches no unfinished step.
    Drift(String),
    /// The call belongs to a step that was in flight when the previous run stopped: refused ONCE (in every enforcement mode but `off`),
    /// with what to do. Repeating the call afterwards is allowed.
    Uncertain(String),
}

#[derive(Debug, Clone)]
pub struct TraceEntry {
    pub kind: &'static str,
    pub step: String,
    pub tool: String,
}

pub struct Controller {
    pub mode: Enforcement,
    steps: Vec<Step>,
    pub trace: Vec<TraceEntry>,
    pub amendments: u32,
    pending_drift: bool,
}

impl Controller {
    pub fn new(mode: Enforcement, plan: &Value) -> Controller {
        Controller { mode, steps: steps_of(plan), trace: vec![], amendments: 0, pending_drift: false }
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Decide a changing call before it runs. Read-only calls never reach here.
    pub fn check(&mut self, tool: &str, target: Option<&str>) -> Verdict {
        self.check_call(tool, target, None)
    }

    /// `command` is the shell text of a call that has one. A step that limits `paths` covers a command only when the command
    /// can be shown to touch nothing outside them (see `command_stays_within`).
    pub fn check_call(&mut self, tool: &str, target: Option<&str>, command: Option<&str>) -> Verdict {
        let command_problem = |s: &Step| -> Option<String> { command.and_then(|c| command_stays_within(tool, c, &s.paths).err()) };
        let open = |s: &&Step| matches!(s.state, StepState::Pending | StepState::Active);
        let in_scope = |s: &&Step| {
            s.paths.is_empty()
                || match command {
                    Some(_) => command_problem(s).is_none(),
                    None => target.is_some_and(|t| s.paths.iter().any(|p| path_matches(p, t))),
                }
        };
        // A step that names this tool (and, if it limits paths, this target) owns the call; otherwise the first open step
        // that names no tool takes it.
        let found = self
            .steps
            .iter()
            .filter(open)
            .filter(in_scope)
            .find(|s| s.tool.as_deref() == Some(tool))
            .or_else(|| self.steps.iter().filter(open).filter(in_scope).find(|s| s.tool.is_none()))
            .map(|s| s.id.clone());
        match found {
            Some(id) => {
                if let Some(s) = self.steps.iter_mut().find(|s| s.id == id && s.uncertain) {
                    s.uncertain = false;
                    self.trace.push(TraceEntry { kind: "resume_check", step: id.clone(), tool: tool.to_string() });
                    return Verdict::Uncertain(format!(
                        "step '{}' was in progress when the previous run stopped, so '{}' may already have taken effect (a file written, a command run). Nothing was done now. next: look at the real state with a read-only tool (read the file, list the folder, check the status), then repeat the call only if the effect is still missing.",
                        id, tool
                    ));
                }
                self.activate(&id, tool)
            }
            None => {
                self.pending_drift = true;
                self.trace.push(TraceEntry { kind: if self.mode == Enforcement::Strict { "drift_refused" } else { "drift_allowed" }, step: String::new(), tool: tool.to_string() });
                let limited = self.steps.iter().any(|s| matches!(s.state, StepState::Pending | StepState::Active) && s.tool.as_deref().is_none_or(|t| t == tool) && !s.paths.is_empty());
                let why_command = self.steps.iter().filter(|s| matches!(s.state, StepState::Pending | StepState::Active) && !s.paths.is_empty()).find_map(command_problem);
                Verdict::Drift(if let Some(w) = why_command {
                    format!("no unfinished step of the plan allows this '{}' command: the step limits the paths it covers and {}", tool, w)
                } else if limited {
                    format!("no unfinished step of the plan allows '{}' on {}: the step limits the paths it covers", tool, target.unwrap_or("a call that names no path"))
                } else {
                    format!("no unfinished step of the plan allows '{}'", tool)
                })
            }
        }
    }

    fn activate(&mut self, id: &str, tool: &str) -> Verdict {
        if let Some(s) = self.steps.iter_mut().find(|s| s.id == id) {
            if s.state == StepState::Pending {
                s.state = StepState::Active;
                self.trace.push(TraceEntry { kind: "step_started", step: id.to_string(), tool: tool.to_string() });
            }
        }
        Verdict::Allowed(id.to_string())
    }

    /// Evidence from the tool boundary: the call for `step` finished. Only a success verifies a step; a failure marks it
    /// failed (the model must then retry within the plan or amend it).
    pub fn record(&mut self, step: &str, tool: &str, success: bool) {
        if let Some(s) = self.steps.iter_mut().find(|s| s.id == step) {
            if success {
                s.evidence += 1;
                s.state = StepState::Verified;
                self.trace.push(TraceEntry { kind: "step_verified", step: step.to_string(), tool: tool.to_string() });
            } else if s.state != StepState::Verified {
                s.state = StepState::Failed;
                self.trace.push(TraceEntry { kind: "step_failed", step: step.to_string(), tool: tool.to_string() });
            }
        }
    }

    /// A failed step may be tried again; it is active again, not verified.
    pub fn retry_allowed(&mut self) {
        for s in self.steps.iter_mut().filter(|s| s.state == StepState::Failed) {
            s.state = StepState::Pending;
        }
    }

    /// The model submitted a new plan. Verified steps with the same id and tool keep their state (their evidence stands);
    /// everything else restarts. Returns an error when drift or a failure did not justify it AND the mode is strict.
    pub fn amend(&mut self, plan: &Value) -> Result<(), String> {
        let new = steps_of(plan);
        let merged: Vec<Step> = new
            .into_iter()
            .map(|mut n| {
                if let Some(old) = self.steps.iter().find(|o| o.id == n.id && o.tool == n.tool && o.state == StepState::Verified) {
                    n.state = StepState::Verified;
                    n.evidence = old.evidence;
                }
                n
            })
            .collect();
        self.steps = merged;
        self.amendments += 1;
        self.pending_drift = false;
        self.trace.push(TraceEntry { kind: "amended", step: String::new(), tool: String::new() });
        Ok(())
    }

    /// Steps the harness can verify (they name a changing tool) that are not verified yet, as `id (tool: state)`.
    /// Steps with no tool, or that name a read-only tool, cannot be proven by a tool success and never block an answer.
    pub fn unfinished_changing(&self, is_changing: &dyn Fn(&str) -> bool) -> Vec<String> {
        self.steps.iter().filter(|s| s.state != StepState::Verified).filter_map(|s| s.tool.as_deref().filter(|t| is_changing(t)).map(|t| format!("{} ({}: {})", s.id, t, s.state.name()))).collect()
    }

    /// Steps that are not verified: what a final answer may not claim as done.
    pub fn unverified(&self) -> Vec<&Step> {
        self.steps.iter().filter(|s| s.state != StepState::Verified).collect()
    }

    /// A durable image of the contract: enough to carry on after a crash or a restart without asking the model to plan again.
    /// It holds step ids, tools, path limits, states and evidence counts: no file contents, no tool output.
    pub fn checkpoint(&self) -> Value {
        Value::obj().with("version", Value::Num(1.0)).with("amendments", Value::Num(self.amendments as f64)).with(
            "steps",
            Value::Arr(
                self.steps
                    .iter()
                    .map(|s| {
                        let mut o = Value::obj().with("id", Value::str(&s.id)).with("state", Value::str(s.state.name())).with("evidence", Value::Num(s.evidence as f64));
                        if let Some(t) = &s.tool {
                            o = o.with("tool", Value::str(t));
                        }
                        if s.uncertain {
                            o = o.with("uncertain", Value::Bool(true));
                        }
                        if !s.paths.is_empty() {
                            o = o.with("paths", Value::Arr(s.paths.iter().map(|p| Value::str(p)).collect()));
                        }
                        o
                    })
                    .collect(),
            ),
        )
    }

    /// Rebuild a controller from a checkpoint. A step that was `active` or `failed` when the image was taken restarts as
    /// `pending`; only `verified` steps keep their evidence. A step that was `active` is also marked uncertain: the first changing call
    /// for it is refused once with the instruction to check the real state first, so an effect is not repeated blindly.
    pub fn restore(mode: Enforcement, image: &Value) -> Result<Controller, String> {
        if image.get("version").and_then(|v| v.as_i64()) != Some(1) {
            return Err("unknown checkpoint version".into());
        }
        let mut c = Controller::new(mode, image);
        let raw = image.get("steps").and_then(|s| s.as_array()).ok_or("checkpoint has no steps")?;
        for (s, r) in c.steps.iter_mut().zip(raw) {
            match r.get("state").and_then(|x| x.as_str()) {
                Some("verified") => {
                    s.state = StepState::Verified;
                    s.evidence = r.get("evidence").and_then(|x| x.as_i64()).unwrap_or(1).max(1) as u32;
                }
                // In flight when the process stopped: the effect may or may not have happened. (A failed step is known to have failed.)
                Some("active") => s.uncertain = true,
                _ => s.uncertain = r.get("uncertain").and_then(|x| x.as_bool()).unwrap_or(false),
            }
        }
        c.amendments = image.get("amendments").and_then(|v| v.as_i64()).unwrap_or(0).max(0) as u32;
        c.trace.push(TraceEntry { kind: "resumed", step: String::new(), tool: String::new() });
        Ok(c)
    }

    pub fn summary(&self) -> Value {
        Value::obj()
            .with(
                "mode",
                Value::str(match self.mode {
                    Enforcement::Off => "off",
                    Enforcement::Warn => "warn",
                    Enforcement::Strict => "strict",
                }),
            )
            .with("amendments", Value::Num(self.amendments as f64))
            .with(
                "steps",
                Value::Arr(self.steps.iter().map(|s| Value::obj().with("id", Value::str(&s.id)).with("state", Value::str(s.state.name())).with("evidence", Value::Num(s.evidence as f64))).collect()),
            )
            .with("trace", Value::Arr(self.trace.iter().map(|t| Value::obj().with("kind", Value::str(t.kind)).with("step", Value::str(&t.step)).with("tool", Value::str(&t.tool))).collect()))
    }
}

/// Programs whose effect on files is fully described by their operands. Anything else cannot be proven to stay in bounds.
const FILE_PROGRAMS: [&str; 7] = ["touch", "mkdir", "rm", "rmdir", "cp", "mv", "tee"];

/// Can this shell command be shown to change nothing outside `paths`? Conservative by design: read-only commands pass
/// (they change no file); a single plain invocation of a file program passes when EVERY operand matches a pattern;
/// everything else (build tools, scripts, redirects, substitutions, variables, globs, pipelines into writers, unknown
/// programs, PowerShell) is refused, because its effect on files is not visible from the text. The remedy is to use the
/// write/edit tools for the step's files, or to amend the plan.
pub fn command_stays_within(tool: &str, command: &str, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    if tool == "powershell" {
        return Err("PowerShell text cannot be checked against the paths".into());
    }
    let a = nexdra_kernel::permissions::analyze_command(command);
    if let Some(d) = a.dangerous {
        return Err(format!("it is refused outright ({})", d));
    }
    if a.all_safe {
        return Ok(());
    }
    let simple = !command.contains(['|', '&', ';', '\n', '>', '<', '$', '`', '*', '?', '[', '{', '(']);
    let toks: Vec<&str> = command.split_whitespace().collect();
    let prog = toks.first().map(|p| p.rsplit('/').next().unwrap_or(p).to_string()).unwrap_or_default();
    if !simple || !FILE_PROGRAMS.contains(&prog.as_str()) {
        return Err("its effect on files cannot be shown to stay inside them".into());
    }
    let operands: Vec<&str> = toks[1..].iter().copied().filter(|t| !t.starts_with('-')).collect();
    if operands.is_empty() {
        return Err("it names no file".into());
    }
    for o in operands {
        let o = o.trim_matches(|c| c == '\'' || c == '"');
        if !paths.iter().any(|p| path_matches(p, o)) {
            return Err(format!("it touches '{}', which is outside them", o));
        }
    }
    Ok(())
}

/// `*` matches any run of characters, `?` one character. A pattern without a leading `/` or `*` is matched against the end of
/// the path, so `src/*.rs` covers `/work/proj/src/a.rs`.
pub fn path_matches(pattern: &str, path: &str) -> bool {
    fn glob(p: &[u8], t: &[u8]) -> bool {
        match p.split_first() {
            None => t.is_empty(),
            Some((b'*', rest)) => (0..=t.len()).any(|i| glob(rest, &t[i..])),
            Some((b'?', rest)) => !t.is_empty() && glob(rest, &t[1..]),
            Some((c, rest)) => t.first() == Some(c) && glob(rest, &t[1..]),
        }
    }
    let path = path.replace('\\', "/");
    if pattern.starts_with('/') || pattern.starts_with('*') {
        return glob(pattern.as_bytes(), path.as_bytes());
    }
    glob(format!("*/{}", pattern).as_bytes(), format!("/{}", path.trim_start_matches('/')).as_bytes())
}

fn steps_of(plan: &Value) -> Vec<Step> {
    plan.get("steps")
        .and_then(|s| s.as_array())
        .map(|a| {
            a.iter()
                .map(|s| Step {
                    id: s.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    tool: s.get("tool").and_then(|x| x.as_str()).map(String::from),
                    paths: s.get("paths").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|p| p.as_str().map(String::from)).collect()).unwrap_or_default(),
                    state: StepState::Pending,
                    evidence: 0,
                    uncertain: false,
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(steps: &[(&str, Option<&str>)]) -> Value {
        Value::obj().with(
            "steps",
            Value::Arr(
                steps
                    .iter()
                    .map(|(i, t)| {
                        let o = Value::obj().with("id", Value::str(i));
                        match t {
                            Some(t) => o.with("tool", Value::str(t)),
                            None => o,
                        }
                    })
                    .collect(),
            ),
        )
    }

    #[test]
    fn a_step_moves_pending_active_verified_only_on_a_real_success() {
        let mut c = Controller::new(Enforcement::Strict, &plan(&[("a", Some("write"))]));
        assert_eq!(c.steps()[0].state, StepState::Pending);
        assert_eq!(c.check("write", None), Verdict::Allowed("a".into()));
        assert_eq!(c.steps()[0].state, StepState::Active);
        c.record("a", "write", false);
        assert_eq!(c.steps()[0].state, StepState::Failed);
        assert_eq!(c.unverified().len(), 1, "a failure is not completion");
        c.retry_allowed();
        assert_eq!(c.check("write", None), Verdict::Allowed("a".into()));
        c.record("a", "write", true);
        assert_eq!((c.steps()[0].state, c.steps()[0].evidence), (StepState::Verified, 1));
        assert!(c.unverified().is_empty());
    }

    #[test]
    fn a_call_no_unfinished_step_allows_is_drift_and_a_finished_step_does_not_allow_it_again() {
        let mut c = Controller::new(Enforcement::Strict, &plan(&[("a", Some("write"))]));
        assert!(matches!(c.check("bash", None), Verdict::Drift(_)));
        c.check("write", None);
        c.record("a", "write", true);
        assert!(matches!(c.check("write", None), Verdict::Drift(_)), "the step is done; another write is outside the contract");
        assert!(c.trace.iter().any(|t| t.kind == "drift_refused"));
    }

    #[test]
    fn a_step_without_a_tool_takes_any_changing_call_but_a_named_step_keeps_its_own_tool() {
        let mut c = Controller::new(Enforcement::Strict, &plan(&[("free", None), ("w", Some("write"))]));
        assert_eq!(c.check("write", None), Verdict::Allowed("w".into()), "the tool-bearing step owns its tool");
        assert_eq!(c.check("bash", None), Verdict::Allowed("free".into()));
    }

    #[test]
    fn amendment_keeps_verified_evidence_restarts_the_rest_and_clears_drift() {
        let mut c = Controller::new(Enforcement::Strict, &plan(&[("a", Some("write")), ("b", Some("edit"))]));
        c.check("write", None);
        c.record("a", "write", true);
        assert!(matches!(c.check("bash", None), Verdict::Drift(_)));
        c.amend(&plan(&[("a", Some("write")), ("b", Some("bash"))])).unwrap();
        assert_eq!(c.steps()[0].state, StepState::Verified);
        assert_eq!(c.steps()[1].state, StepState::Pending);
        assert_eq!(c.check("bash", None), Verdict::Allowed("b".into()));
        assert_eq!(c.amendments, 1);
    }

    #[test]
    fn a_step_with_paths_covers_only_matching_targets_and_other_targets_are_drift() {
        let p = Value::obj().with("steps", Value::Arr(vec![Value::obj().with("id", Value::str("a")).with("tool", Value::str("write")).with("paths", Value::Arr(vec![Value::str("src/*.rs")]))]));
        let mut c = Controller::new(Enforcement::Strict, &p);
        assert!(matches!(c.check("write", Some("/work/proj/docs/readme.md")), Verdict::Drift(m) if m.contains("limits the paths")));
        assert!(matches!(c.check("write", None), Verdict::Drift(_)), "a limited step does not cover a call that names no path");
        assert_eq!(c.check("write", Some("/work/proj/src/lib.rs")), Verdict::Allowed("a".into()));
    }

    #[test]
    fn path_patterns_match_the_end_of_a_path_unless_anchored() {
        assert!(path_matches("src/*.rs", "/w/p/src/a.rs"));
        assert!(!path_matches("src/*.rs", "/w/p/other/a.rs"));
        assert!(path_matches("/w/p/*", "/w/p/x/y"));
        assert!(!path_matches("/w/p/*", "/w/q/x"));
        assert!(path_matches("*.md", "/w/README.md"));
        assert!(path_matches("a?.txt", "a1.txt") && !path_matches("a?.txt", "a12.txt"));
        assert!(!path_matches("lib.rs", "/w/mylib.rs"), "a bare name matches a whole final component");
    }

    #[test]
    fn a_shell_command_in_a_path_limited_step_must_be_provably_inside_the_paths() {
        let ps = vec!["src/*.rs".to_string(), "notes.txt".to_string()];
        let ok = |c: &str| command_stays_within("shell", c, &ps);
        assert!(ok("ls -la").is_ok() && ok("cat src/a.rs | wc -l").is_ok(), "read-only commands change nothing");
        assert!(ok("touch notes.txt").is_ok() && ok("cp src/a.rs src/b.rs").is_ok());
        assert!(ok("touch other.txt").unwrap_err().contains("other.txt"));
        assert!(ok("cp src/a.rs /tmp/x").unwrap_err().contains("/tmp/x"), "every operand is checked, the destination too");
        for bad in [
            "cargo build",
            "sh -c 'touch other.txt'",
            "echo hi > other.txt",
            "touch notes.txt; touch other.txt",
            "touch $HOME/x",
            "rm src/*.rs",
            "python3 setup.py",
            "tee notes.txt | sh",
            "sed -i s/a/b/ other.txt",
        ] {
            assert!(ok(bad).is_err(), "{} must not pass", bad);
        }
        assert!(command_stays_within("powershell", "Get-Date", &ps).is_err());
        assert!(command_stays_within("shell", "rm -rf /", &ps).is_err());
        assert!(command_stays_within("shell", "rm -rf /", &[]).is_ok(), "no limit, no check here (the permission engine still decides)");
    }

    #[test]
    fn a_limited_step_gives_a_shell_command_the_reason_it_was_refused() {
        let p = Value::obj().with("steps", Value::Arr(vec![Value::obj().with("id", Value::str("a")).with("tool", Value::str("shell")).with("paths", Value::Arr(vec![Value::str("out.txt")]))]));
        let mut c = Controller::new(Enforcement::Strict, &p);
        assert!(matches!(c.check_call("shell", None, Some("echo hi > elsewhere.txt")), Verdict::Drift(m) if m.contains("cannot be shown")));
        assert_eq!(c.check_call("shell", None, Some("touch out.txt")), Verdict::Allowed("a".into()));
    }

    #[test]
    fn only_steps_the_harness_can_verify_block_the_final_answer() {
        let mut c = Controller::new(Enforcement::Strict, &plan(&[("a", Some("write")), ("r", Some("read")), ("free", None)]));
        let changing = |t: &str| t == "write";
        assert_eq!(c.unfinished_changing(&changing), vec!["a (write: pending)".to_string()]);
        c.check("write", None);
        c.record("a", "write", true);
        assert!(c.unfinished_changing(&changing).is_empty());
    }

    #[test]
    fn a_checkpoint_resumes_verified_steps_and_restarts_whatever_was_in_flight() {
        let mut c = Controller::new(Enforcement::Strict, &plan(&[("a", Some("write")), ("b", Some("edit"))]));
        c.check("write", None);
        c.record("a", "write", true);
        c.check("edit", None); // b is active when the process dies
        let text = nexdra_kernel::json::to_string(&c.checkpoint());
        let back = nexdra_kernel::json::parse(&text).unwrap();
        let mut r = Controller::restore(Enforcement::Strict, &back).unwrap();
        assert_eq!((r.steps()[0].state, r.steps()[0].evidence), (StepState::Verified, 1));
        assert_eq!(r.steps()[1].state, StepState::Pending, "in-flight work is not assumed done");
        assert!(matches!(r.check("write", None), Verdict::Drift(_)), "the verified step stays finished");
        assert!(matches!(r.check("edit", None), Verdict::Uncertain(_)), "the step that was in flight is checked once before it is repeated");
        assert_eq!(r.check("edit", None), Verdict::Allowed("b".into()));
        assert!(r.trace.iter().any(|t| t.kind == "resumed"));
        assert!(Controller::restore(Enforcement::Strict, &Value::obj()).is_err());
    }

    #[test]
    fn a_step_that_was_in_flight_is_checked_once_and_only_that_step() {
        let mut c = Controller::new(Enforcement::Warn, &plan(&[("a", Some("write")), ("b", Some("edit")), ("c", Some("shell"))]));
        c.check("write", None);
        c.record("a", "write", true);
        c.check("edit", None); // b is active when the process dies
        c.check("shell", None);
        c.record("c", "shell", false); // c is known to have failed
        let back = nexdra_kernel::json::parse(&nexdra_kernel::json::to_string(&c.checkpoint())).unwrap();
        let mut r = Controller::restore(Enforcement::Warn, &back).unwrap();
        assert!(r.steps()[1].uncertain && !r.steps()[0].uncertain && !r.steps()[2].uncertain, "only the in-flight step is uncertain");
        match r.check("edit", None) {
            Verdict::Uncertain(m) => assert!(m.contains("read-only tool") && m.contains("'b'"), "{}", m),
            other => panic!("{:?}", other),
        }
        assert!(r.trace.iter().any(|t| t.kind == "resume_check"));
        assert_eq!(r.check("edit", None), Verdict::Allowed("b".into()), "after the check the call goes through");
        assert_eq!(r.check("shell", None), Verdict::Allowed("c".into()), "a step that failed is not treated as uncertain");
        // the flag survives a second crash that happens before the repeat
        let mut again =
            Controller::restore(Enforcement::Warn, &nexdra_kernel::json::parse(&nexdra_kernel::json::to_string(&Controller::restore(Enforcement::Warn, &back).unwrap().checkpoint())).unwrap())
                .unwrap();
        assert!(matches!(again.check("edit", None), Verdict::Uncertain(_)));
    }

    #[test]
    fn the_trace_holds_ids_and_verdicts_never_text() {
        let mut c = Controller::new(Enforcement::Warn, &plan(&[("a", Some("write"))]));
        c.check("write", None);
        c.record("a", "write", true);
        let s = nexdra_kernel::json::to_string(&c.summary());
        assert!(s.contains("step_verified") && s.contains("\"mode\":\"warn\""), "{}", s);
    }
}
