//! Runs one agent session end to end. The model is the Python intelligence module (module protocol
//! v1); everything it can cause goes through the Executor and the kernel's permission engine.

use crate::intel::{self, IntelSetup};
use crate::lock::StateLock;
use crate::request_track::RequestTracker;
use crate::userconfig::UserConfig;
use nexdra_agent_loop::{Agent, AgentConfig, CheckpointSink, Delta, ModuleModelClient, Outcome, PlanSink};
use nexdra_extensions::{discover, ExtensionManager, HookRegistry, SkillRegistry, SkillTool};
use nexdra_kernel::acs::{self, PermissionMode};
use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_kernel::registry::ModuleRegistry;
use nexdra_orchestration::{TaskLimits, TaskManager, TaskTool, TodoStore, TodoWriteTool};
use nexdra_request_runtime::lifecycle::RequestState;
use nexdra_state::recovery::StateDir;
use nexdra_tool_runtime::Executor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct ApprovalAsk {
    pub principal: String,
    pub category: String,
    pub target: String,
    pub reason: String,
    /// GREEN, YELLOW, RED or CRITICAL, computed by the engine.
    pub risk: String,
}

/// The presentation side. The host never prints by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalScope {
    Deny,
    Once,
    /// Every later request of the same category in this session that needs only this kind of approval.
    Session,
}

/// Part of the reason text the engine gives when the only thing missing is a category the person may grant.
pub use nexdra_kernel::permissions::ESCALATION_MARKER;

/// The start of an approval reason that no delegation or session grant may answer.
pub const ASK_EVERY_TIME: &str = "[asks every time] ";

pub trait Ui: Send + Sync {
    fn emit(&self, v: Value);
    /// Blocks until the user decides. Must return false when nobody can answer.
    fn approve(&self, ask: &ApprovalAsk) -> bool;
    /// Like `approve`, but the person may also approve a whole category for the rest of the session.
    fn approve_scope(&self, ask: &ApprovalAsk) -> ApprovalScope {
        if self.approve(ask) {
            ApprovalScope::Once
        } else {
            ApprovalScope::Deny
        }
    }
    /// Sends a notification to the person (the `push_notification` tool). `false` when nobody is listening.
    fn notify(&self, _title: &str, _body: &str) -> bool {
        false
    }
    /// Asks the person a question (the `ask_user` tool). `None` when nobody can answer.
    fn ask_question(&self, _question: &str, _options: &[String], _multi: bool) -> Option<Vec<String>> {
        None
    }
    /// Lets the interface have typed answers to permission questions read by the model (see `reply_judge`). Default: nothing.
    fn set_reply_judge(&self, _judge: nexdra_kernel::pending::ReplyJudge) {}
    /// The model that reads other messages sent during the request, and words permission questions. Default: none.
    fn set_conversation_model(&self, _model: Arc<dyn nexdra_agent_loop::ModelClient>, _task: &str) {}
    /// What the person said since the agent last looked.
    fn take_messages(&self) -> Vec<String> {
        Vec::new()
    }
    /// A tool call on the calling thread ended; closes the approvals it ran under (see `Conversational::settle_thread`).
    fn approval_settled(&self, _ok: bool) {}
    fn cancelled(&self) -> bool;
}

pub struct RunOptions {
    pub state_dir: PathBuf,
    pub workspace: PathBuf,
    pub repo_root: PathBuf,
    /// Explicit providers file (legacy/test path): discovery runs over all of its providers. When None the
    /// user's configuration (providers, keys, selected model) and the NEXDRA_* environment decide.
    pub providers_file: Option<PathBuf>,
    pub config_dir: Option<String>,
    /// Stream model text to the UI as it arrives.
    pub stream: bool,
    pub session_id: Option<String>,
    /// Continue the conversation saved by this earlier session (its transcript is sent to the model first).
    pub resume: Option<String>,
    pub prompt: String,
    /// ACS: the permission mode for this run only (a flag). `None`: the agent's stored mode, or, the first time an
    /// agent is seen, the new-agent default (ACS Only). It is never written to the settings.
    pub permission_mode: Option<PermissionMode>,
    /// Which agent's permission settings apply. Default `main`.
    pub agent_profile: String,
    /// The person passed `--allow`, `--ask` or `--mode` explicitly (they only apply to Traditional and Hybrid).
    pub traditional_flags_given: bool,
    pub categories: Vec<Category>,
    /// Categories not in `categories` that the person is asked about, call by call, when the agent needs them.
    pub requestable: Vec<Category>,
    /// Dynamic Mode: ALLOW rules (rules.json, or the built-in defaults) may stand in for the person on approvals the
    /// engine marks as relaxable, and every such decision is logged with the rule and its reason. When false (ask
    /// mode, read mode) DENY and PROMPT rules still apply but nothing is approved without the person.
    pub rules_relax: bool,
    /// Plan before acting: tools that change anything are refused until the model submits a valid plan. On by default
    /// in the CLI; switching it off is an explicit, visible choice.
    pub require_plan: bool,
    /// "off", "warn" or "strict" (see the agent loop's controller). Strict refuses changing calls outside the accepted plan.
    pub plan_enforcement: String,
    /// A checkpoint file written by an earlier run (`<state>/checkpoints/<session>.json`); the plan is not asked for again.
    pub resume_checkpoint: Option<String>,
    /// Offer every allowed tool up front instead of only `discover_capabilities` (an escape hatch for models that
    /// cannot use the discovery tool; the default is Harness-first discovery).
    pub all_tools: bool,
    pub max_steps: usize,
    /// Estimated-token budget for what is sent to the model (older conversation is summarized or dropped to fit). Default 24000.
    pub context_tokens: Option<usize>,
    pub deadline_secs: Option<u64>,
    /// An optional hard ceiling the person chose for input plus output tokens of this request (unset: none).
    pub max_total_tokens: Option<u64>,
    /// Set when the person gave `--max-steps`: then that number is a hard limit. Unset: it is a soft budget that is
    /// extended while the run keeps making progress.
    pub max_steps_hard: Option<usize>,
    pub extensions_dir: Option<PathBuf>,
    /// Directory of Agent Cards (`<id>/agent.json`). Default: `agents` in the configuration directory. No cards: no agents.
    pub agents_dir: Option<PathBuf>,
    pub skills_dir: Option<PathBuf>,
    /// "provider/model" entries registered manually (for providers without a model list).
    pub register_models: Vec<String>,
    pub python: String,
    pub allow_test_providers: bool,
    /// A request that only asks the model to summarise the resumed conversation (`nexdra-host compact --summarize`). It runs like small talk
    /// (no tools, no plan, no memory lookup) and leaves no trace beyond its own snapshot: nothing is archived into memory, the memory curator
    /// does not run, and an unfinished task of the conversation is neither recorded nor cleared.
    pub summarize: bool,
    /// Names of attachments (long pasted texts the interface saved in `<state>/attachments`) sent with this request.
    pub attachments: Vec<String>,
    /// The person allowed this run to change Nexdra's own system files (`--allow-system-edit` or NEXDRA_ALLOW_SYSTEM_EDIT=1). Never set by a tool.
    pub allow_system_edit: bool,
    /// Behavioral rules the person set for this conversation only (not stored): shown to the model with the stored ones.
    pub session_rules: Vec<String>,
    /// Categories the person delegated for this session (`--delegate READ,WRITE,...`): approvals for them inside the workspace are given
    /// automatically and logged. Only Read, Write, Delete and Execute can be delegated; the rest always ask. Never set by a tool.
    pub delegated: Vec<Category>,
    /// Managed Terminal mode (`nexdra-host terminal`): after the tools are registered the host serves the person's own commands through
    /// them instead of running the agent. Same engine, rules and approvals; no model is loaded.
    pub terminal: Option<Arc<crate::terminal::TermChannel>>,
}

fn ev(bus: &EventBus, t: &str, p: Value) {
    let _ = bus.publish(Event::new(t, "host", p));
}

fn warn(ui: &Arc<dyn Ui>, msg: &str) {
    ui.emit(Value::obj().with("type", Value::str("warning")).with("message", Value::str(msg)));
}

pub fn run_session(o: RunOptions, ui: Arc<dyn Ui>) -> Result<Value, String> {
    // UPDATE MODE: while `nexdra update apply` is replacing files, no new request starts (it would run half-old, half-new code).
    if let Some(msg) = update_mode_message(&o.repo_root) {
        return Err(msg);
    }
    let session = o.session_id.clone().unwrap_or_else(|| {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        format!("s{}-{}", t, std::process::id())
    });
    if !nexdra_kernel::artifacts::valid_session_id(&session) {
        return Err("invalid session id".into());
    }
    std::fs::create_dir_all(&o.state_dir).map_err(|e| format!("state dir: {}", e))?;
    let state_dir = std::fs::canonicalize(&o.state_dir).map_err(|e| e.to_string())?;
    let _lock = StateLock::acquire(&state_dir)?;
    let agent_requestable: Vec<Category> = o.requestable.iter().copied().filter(|c| !o.categories.contains(c) && !matches!(c, Category::Administration | Category::AccessSecret)).collect();
    let repo_root = std::fs::canonicalize(&o.repo_root).map_err(|e| format!("repo root: {}", e))?;
    let sd = StateDir::open(&state_dir, 8 << 20)?;
    let (history, conversation_id) = load_history(&sd, o.resume.as_deref())?;
    // The folder this conversation works in. `--workspace auto` (or the home folder, which is never a workspace) means the conversation's own
    // project: the one recorded for it when it is reopened, else a new folder in the projects folder. A folder the person names is used
    // as it is and remembered for the conversation.
    let workspace = {
        let conv_key = conversation_id.clone().unwrap_or_else(|| session.clone());
        let cfg_dir = UserConfig::locate(o.config_dir.as_deref()).ok().map(|c| c.dir);
        let given = o.workspace.to_string_lossy().to_string();
        let own_project = |why: Option<&str>| -> Result<PathBuf, String> {
            let p = crate::conv_admin::project_for(&state_dir, cfg_dir.as_deref(), &conv_key, &crate::conv_admin::fallback_title(&o.prompt))?;
            if let Some(w) = why {
                warn(&ui, &format!("{} Working in this conversation's own project folder instead: {}", w, p.display()));
            }
            std::fs::canonicalize(&p).map_err(|e| format!("project folder: {}", e))
        };
        if given == "auto" || given.is_empty() {
            own_project(None)?
        } else {
            let canon = std::fs::canonicalize(&o.workspace).map_err(|e| format!("workspace: {}", e))?;
            if crate::conv_admin::is_home_or_parent(&canon) {
                own_project(Some("Your home folder (or a folder that contains it) is never used as a workspace: it holds credentials and everything else."))?
            } else {
                let _ = crate::conv_admin::remember_project(&state_dir, &conv_key, &canon);
                canon
            }
        }
    };

    let bus = Arc::new(EventBus::new());
    sd.log.attach(&bus);
    {
        // Enforcement transitions (ESM) become ordinary events in this run's log.
        let b = bus.clone();
        nexdra_kernel::enforcement::global().set_sink(Arc::new(move |e| {
            let _ = b.publish(e);
        }));
    }
    {
        let ui = ui.clone();
        bus.subscribe(
            "*",
            Box::new(move |e: &Event| {
                let mut line = Value::obj()
                    .with("type", Value::str("event"))
                    .with("event_type", Value::str(&e.event_type))
                    .with("event_id", Value::str(&e.event_id))
                    .with("source", Value::str(&e.source))
                    .with("payload", e.payload.clone());
                if let Some(c) = &e.correlation_id {
                    line = line.with("correlation_id", Value::str(c));
                }
                ui.emit(line);
                Ok(())
            }),
        );
    }

    // The request lifecycle (table C1 of the request runtime): this request is received, validated and accepted here; it ends as completed,
    // cancelled or failed (also when this function returns early with an error). Every move is a `request.state` event.
    let request_id = {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        format!("ureq_{}_{}_{}", session.chars().take(30).collect::<String>(), std::process::id(), ms)
    };
    let mut tracker = RequestTracker::begin(&request_id, bus.clone());
    tracker.walk(&[RequestState::Validating, RequestState::Accepted]);
    tracker.attach_journal(&state_dir, &conversation_id.clone().unwrap_or_else(|| session.clone()), &session, &workspace.display().to_string());
    for id in tracker.interrupted() {
        warn(&ui, &format!("An earlier request ({}) was interrupted while it was running. It was NOT run again: its tools may already have had effects. Check the files it may have changed (`/diff`, `nexdra rollback`).", id));
    }

    // Execution trace for /thinking: real agent events only, one bounded file per conversation, pruned by age and count.
    let trace_file = {
        let dir = state_dir.join("trace");
        nexdra_kernel::tracelog::prune(&dir, 14 * 86_400, 40);
        nexdra_kernel::tracelog::file_for(&dir, &conversation_id.clone().unwrap_or_else(|| session.clone()))
    };
    {
        let tf = trace_file.clone();
        bus.subscribe(
            "agent.*",
            Box::new(move |e: &Event| {
                let kind = e.event_type.clone();
                if matches!(
                    kind.as_str(),
                    "agent.run.started"
                        | "agent.step.started"
                        | "agent.model.responded"
                        | "agent.tool.result"
                        | "agent.plan.state"
                        | "agent.plan.rejected"
                        | "agent.plan.required"
                        | "agent.plan.deviation"
                        | "agent.tool.not_loaded"
                        | "agent.tool.repeat_blocked"
                        | "agent.causality.refused"
                        | "agent.context.calibrated"
                        | "agent.final.unverified"
                        | "agent.model.empty_reply"
                        | "agent.run.finished"
                ) {
                    let line = Value::obj()
                        .with("ts", Value::Num(nexdra_state::ctxintel::now_ts() as f64))
                        .with("run_id", Value::str(e.correlation_id.as_deref().unwrap_or("")))
                        .with("kind", Value::str(&kind))
                        .with("data", e.payload.clone());
                    let _ = nexdra_kernel::tracelog::append(&tf, &line, 600, 600_000);
                }
                Ok(())
            }),
        );
    }

    // Permissions: the state directory is protected from every tool; the module launch is trusted
    // only by exact command match, everything else goes to the user.
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.protect_path(&state_dir)?;
    // Nexdra's own system files (the installation, as the update ownership profile defines it) can be read but not changed, unless the
    // person authorized it for this run. The agent cannot tell a project file from a system file by name; the profile can.
    if let Some(sys) = crate::system_files::SystemFiles::load(&o.repo_root, &o.workspace) {
        if o.allow_system_edit {
            eprintln!("note: this run may change Nexdra's own system files (the person allowed it with --allow-system-edit)");
        } else {
            engine.set_write_guard(Some(crate::system_files::guard(sys)));
        }
    }
    // Policy rules: every rule carries its reason. A broken rules file never leaves the engine without rules
    // (the last valid copy, then the built-in defaults, are used) and the problem is reported, not hidden.
    let rules_dir = UserConfig::locate(o.config_dir.as_deref()).map(|c| c.dir).unwrap_or_else(|_| state_dir.join("config"));
    let loaded = nexdra_kernel::rules::load(&rules_dir);
    for w in &loaded.warnings {
        warn(&ui, &format!("rules: {}", w));
    }
    let rule_count = loaded.set.rules.iter().filter(|r| r.enabled).count();
    engine.set_rules(loaded.set, o.rules_relax)?;
    engine.exempt_from_rules("host");
    engine.watch_rules(&rules_dir);
    engine.watch_lockdown(&state_dir);
    // ACS: which permission system is the source of authorization for this agent (flag > stored > new-agent default).
    if !acs::valid_profile_name(&o.agent_profile) {
        return Err(format!("invalid agent name '{}'", o.agent_profile));
    }
    // Mode order: the flag, then the PROJECT PRESET (`nexdra preset`, kept with the person's settings, never inside the project), then the agent's
    // stored mode, then the default of a new agent.
    let preset_mode = if o.permission_mode.is_none() {
        let project = crate::persist::project_id(&state_dir, &o.workspace);
        UserConfig::locate(o.config_dir.as_deref()).ok().and_then(|c| crate::preset::mode_for(&c.dir, &project))
    } else {
        None
    };
    if let Some(m) = preset_mode {
        ui.emit(Value::obj().with("type", Value::str("notice")).with("text", Value::str(&format!("permission mode {} comes from this project's preset (nexdra preset)", m.label()))));
    }
    let permission_mode = o.permission_mode.or(preset_mode);
    let acs_res = acs::resolve(&rules_dir, &o.agent_profile, permission_mode);
    for w in &acs_res.warnings {
        warn(&ui, &format!("permissions: {}", w));
    }
    let mode = acs_res.settings.mode;
    if mode == PermissionMode::Acs && o.traditional_flags_given {
        warn(&ui, "permissions: --allow, --ask and --mode apply to the Traditional and Hybrid modes; this agent runs in ACS Only, where they are not used (choose the mode with --permission-mode or `nexdra-host acs mode`)");
    }
    ui.emit(
        Value::obj()
            .with("type", Value::str("permission_mode"))
            .with("mode", Value::str(mode.name()))
            .with("label", Value::str(mode.label()))
            .with("agent", Value::str(&o.agent_profile))
            .with("source", Value::str(acs_res.source.name())),
    );
    // The policy files (settings, rules, audit logs, stored keys) are out of the model's reach: no tool may read or
    // change them. If the configuration directory contains the workspace, only the individual files can be protected.
    if let Ok(cfg_canon) = std::fs::canonicalize(&rules_dir) {
        if workspace.starts_with(&cfg_canon) {
            for f in [
                acs::CONFIG_FILE,
                acs::LAST_GOOD_FILE,
                acs::AUDIT_FILE,
                nexdra_kernel::rules::RULES_FILE,
                nexdra_kernel::rules::LAST_GOOD_FILE,
                nexdra_kernel::rules::AUDIT_FILE,
                "credentials.json",
                "credentials.sealed",
                "credentials-keys",
            ] {
                let _ = engine.protect_path(&cfg_canon.join(f));
            }
            warn(&ui, "permissions: the configuration directory contains the workspace; its policy files are protected one by one");
        } else {
            let _ = engine.protect_path(&cfg_canon);
        }
    }
    let explicit = o.providers_file.clone();
    let (setup, selection) = match &explicit {
        Some(f) => (
            IntelSetup {
                repo_root: repo_root.clone(),
                python: o.python.clone(),
                providers_file: f.clone(),
                registry_file: state_dir.join("model_registry.json"),
                extra_env: vec![],
                allow_test_providers: o.allow_test_providers,
            },
            None,
        ),
        None => {
            let cfg = UserConfig::locate(o.config_dir.as_deref())?;
            let mut setup = crate::models::setup_for(&cfg, repo_root.clone(), &o.python)?;
            setup.allow_test_providers = o.allow_test_providers;
            // An explicit NEXDRA_PROVIDER in the environment wins over the saved selection.
            let sel = if std::env::var("NEXDRA_PROVIDER").map(|v| !v.is_empty()).unwrap_or(false) { None } else { cfg.selection()? };
            (setup, sel)
        }
    };
    // A refused call that only lacks an ACS delegation asks ACS for exactly that capability over the workspace (granted by the
    // policy or by the person) and is decided again, so an agent is not stuck with read access when its model never asks.
    // NEXDRA_ACS_AUTO_ACQUIRE=0 keeps the strict behaviour: the model must call request_capability itself.
    let governance = Arc::new(nexdra_extensions::mcp_policy::McpGovernance::new(&state_dir, &workspace.display().to_string(), &session));
    engine.set_auto_acquire(std::env::var("NEXDRA_ACS_AUTO_ACQUIRE").map(|v| v != "0").unwrap_or(true));
    {
        let ui = ui.clone();
        let trusted = setup.command_text();
        let session_ok: Arc<Mutex<Vec<Category>>> = Arc::new(Mutex::new(Vec::new()));
        let delegated: Vec<Category> = o.delegated.iter().copied().filter(|c| delegable(*c)).collect();
        let audit_file = state_dir.join("delegation-audit.jsonl");
        let gov = governance.clone();
        engine.set_approver(Some(Arc::new(move |req| {
            // The person's standing per-tool decisions about an MCP tool answer first (they were made in conversation, in advance).
            // Widening a restriction, and anything a restriction made in chat asks about, is put to the person every time:
            // no delegation, earlier "for this session" or trusted command answers it for them.
            let always_ask = req.reason.starts_with(ASK_EVERY_TIME) || req.reason.starts_with("rule chat-");
            if always_ask {
                return ui.approve_scope(&ApprovalAsk {
                    principal: req.principal_id.clone(),
                    category: req.category.name().to_string(),
                    target: req.target.clone(),
                    reason: req.reason.clone(),
                    risk: req.risk.name().to_string(),
                }) != ApprovalScope::Deny;
            }
            if req.category == Category::Execute && gov.start_open(&req.principal_id).is_some() {
                return true;
            }
            if let Some(answer) = gov.approval_answer(&req.target, &req.principal_id, nexdra_kernel::permissions::is_relaxable(&req.reason)) {
                return answer;
            }
            if req.category == Category::Execute && req.target == trusted {
                return true;
            }
            if delegated.contains(&req.category) {
                // The person delegated this category for the session: decided by them earlier, applied and logged here (never a model's decision).
                let line = nexdra_kernel::json::to_string(
                    &Value::obj()
                        .with("time", Value::Num(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as f64).unwrap_or(0.0)))
                        .with("principal", Value::str(&req.principal_id))
                        .with("category", Value::str(req.category.name()))
                        .with("target", Value::str(&req.target.chars().take(300).collect::<String>()))
                        .with("decision", Value::str("allowed by the person's session delegation")),
                );
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&audit_file) {
                    use std::io::Write;
                    let _ = writeln!(f, "{}", line);
                }
                return true;
            }
            let escalation = req.reason.contains(ESCALATION_MARKER);
            if escalation && session_ok.lock().map(|g| g.contains(&req.category)).unwrap_or(false) {
                return true;
            }
            let scope = ui.approve_scope(&ApprovalAsk {
                principal: req.principal_id.clone(),
                category: req.category.name().to_string(),
                target: req.target.clone(),
                reason: req.reason.clone(),
                risk: req.risk.name().to_string(),
            });
            if scope == ApprovalScope::Session && escalation {
                if let Ok(mut g) = session_ok.lock() {
                    g.push(req.category);
                }
            }
            scope != ApprovalScope::Deny
        })));
    }

    let ext_root_canon = match &o.extensions_dir {
        Some(d) => Some(std::fs::canonicalize(d).map_err(|e| format!("extensions dir: {}", e))?),
        // No --extensions: the extensions the person installed (`/mcp add`, `/extensions`) live in the configuration
        // directory and are loaded from there, so installing one needs no flag on every run.
        None => {
            let d = rules_dir.join("extensions");
            if d.is_dir() {
                std::fs::canonicalize(&d).ok()
            } else {
                None
            }
        }
    };
    let mut launch_roots = vec![repo_root.clone(), workspace.clone()];
    if let Some(d) = &ext_root_canon {
        launch_roots.push(d.clone());
    }
    let launcher = Principal::root("host", &[Category::Execute, Category::Read], &launch_roots, &[])?;

    // Intelligence module.
    let mut proc = intel::start(&engine, &launcher, &setup)?;
    if explicit.is_some() {
        if let Err(e) = proc.request("models.discover", Value::obj(), Duration::from_secs(60)) {
            warn(&ui, &format!("model discovery failed: {}", e));
        }
    }
    for m in &o.register_models {
        let (p, id) = m.split_once('/').ok_or("--register expects provider/model")?;
        let fields = Value::obj().with("availability", Value::str("available")).with("tools", Value::Bool(true));
        proc.request("models.register", Value::obj().with("provider", Value::str(p)).with("model_id", Value::str(id)).with("fields", fields), Duration::from_secs(10))
            .map_err(|e| format!("register {}: {}", m, e))?;
    }
    let mut requirements = Value::obj().with("needs_tools", Value::Bool(true)).with("universal_tools", Value::Bool(true));
    if let Some(sel) = &selection {
        // The user chose this model; register it (no network) so routing can pick exactly it.
        let fields = Value::obj().with("availability", Value::str("available")).with("tools", Value::Bool(sel.declare_tools)).with("streaming", Value::Bool(true));
        proc.request("models.register", Value::obj().with("provider", Value::str(&sel.provider)).with("model_id", Value::str(&sel.model)).with("fields", fields), Duration::from_secs(10))
            .map_err(|e| format!("selected model {}/{}: {}", sel.provider, sel.model, e))?;
        requirements = requirements.with("preferred", Value::str(&format!("{}/{}", sel.provider, sel.model)));
    }
    // Tools.
    let exec = Arc::new(Executor::new(bus.clone(), engine.clone()));
    let artifacts = nexdra_kernel::artifacts::ArtifactManager::open(&state_dir.join("artifacts"), bus.clone(), Default::default()).map_err(|e| e.to_string())?;
    nexdra_builtin_tools::register_all_with_artifacts(&exec, nexdra_builtin_tools::output::ArtifactTarget { manager: artifacts.clone(), session: session.clone() })?;
    nexdra_builtin_tools::register_acs(&exec, engine.clone())?;
    // The agent can confirm a service it started (loopback only, read-only): a launched process is never proof that it works.
    nexdra_builtin_tools::register_verify_service(&exec)?;
    // The explain pages (`docs/explain`): the agent reads how a feature works on demand through `nexdra_help`, instead of every feature
    // being described in its prompt. On by default when the pages are installed; `nexdra help-files off` or NEXDRA_HELP_FILES=0 removes it.
    {
        let pages = repo_root.join("docs").join("explain");
        let cfg_dir = UserConfig::locate(o.config_dir.as_deref()).ok().map(|c| c.dir);
        if pages.is_dir() && crate::helpfiles::enabled(cfg_dir.as_deref(), std::env::var("NEXDRA_HELP_FILES").ok().as_deref()) {
            nexdra_builtin_tools::help::set_dir(Some(pages));
            nexdra_builtin_tools::register_help(&exec)?;
        }
    }
    // Folders outside the workspace that the person has let isolated shell commands see live in `<state>/access.json`. The tool the agent
    // asks with exists only while the sandbox is on (otherwise there is nothing to ask for), and the runtime's own folders are never grantable.
    nexdra_builtin_tools::access::set_store(Some(state_dir.join(nexdra_builtin_tools::access::FILE)));
    {
        let n = nexdra_builtin_tools::pending::load(&state_dir.join(nexdra_builtin_tools::pending::FILE), nexdra_builtin_tools::access::now_secs()).len();
        if n > 0 {
            ui.emit(Value::obj().with("type", Value::str("notice")).with("text", Value::str(&format!("{} request(s) from the agent are waiting for you: nexdra pending list", n))));
        }
    }
    if nexdra_builtin_tools::sandbox::Config::from_env().is_ok_and(|c| c.mode != nexdra_builtin_tools::sandbox::Mode::Off) {
        let mut protected = vec![state_dir.clone()];
        if let Ok(c) = UserConfig::locate(o.config_dir.as_deref()) {
            protected.push(c.dir);
        }
        nexdra_builtin_tools::register_access(&exec, engine.clone(), protected)?;
    }
    // Long pasted texts: linked to this conversation, readable only through `read_attachment` (the state folder is protected from every other tool).
    {
        let conv = conversation_id.clone().unwrap_or_else(|| session.clone());
        let (names, warnings) = crate::attachments::link(&state_dir, &conv, &o.attachments);
        for w in &warnings {
            warn(&ui, w);
        }
        if names.is_empty() {
            nexdra_builtin_tools::attachment::set_store(None);
        } else {
            nexdra_builtin_tools::attachment::set_store(Some((crate::attachments::dir(&state_dir), names)));
            nexdra_builtin_tools::register_attachments(&exec)?;
        }
    }
    // Behavioral rules (how the person wants the agent to work, kept in the configuration folder): the agent can manage them in ordinary
    // conversation through `manage_behavior`, every change with the person's yes.
    let behavior_project = crate::persist::project_id(&state_dir, &workspace);
    if !(crate::smalltalk::is_small_talk(&o.prompt) || o.summarize) {
        nexdra_builtin_tools::register_behavior(&exec, engine.clone(), rules_dir.clone(), behavior_project.clone())?;
    }
    // NACL: a long tool result is kept whole and the model can fetch the rest with `retrieve_output`; NEXDRA_COMPRESSION=0 restores the old
    // plain cut-off exactly (and then the tool is not offered, because no result refers to it).
    let compression = crate::compression_cfg::enabled(UserConfig::locate(o.config_dir.as_deref()).ok().map(|c| c.dir).as_deref(), std::env::var("NEXDRA_COMPRESSION").ok().as_deref());
    nexdra_kernel::nacl::clear();
    nexdra_kernel::nacl::reset_stats();
    if compression {
        nexdra_builtin_tools::register_retrieve_output(&exec)?;
    }
    // The agent can answer questions about Nexdra itself and, with the person's yes, change the default model or compression.
    let harness_tools = if !(crate::smalltalk::is_small_talk(&o.prompt) || o.summarize) {
        let tool = crate::harness_tool::HarnessTool::new(engine.clone(), o.config_dir.clone(), state_dir.clone());
        let list = tool.tools.clone();
        exec.register(Arc::new(tool))?;
        Some(list)
    } else {
        None
    };
    nexdra_dev_tools::register_all(&exec, &state_dir.join("tasks"))?;
    nexdra_dev_tools::workflow::register(&exec)?;
    let mut memory_tool: Option<Arc<nexdra_memory_tools::MemoryTool>> = None;
    {
        // Durable memory + context control plane. Failure to open it must not stop the session: the tool is then absent
        // and the reason is written to stderr, never silently ignored.
        let conv = conversation_id.clone().unwrap_or_else(|| session.clone());
        let scopes = nexdra_memory_tools::Scopes { project: "default".into(), conversation: conv, user: "local".into() };
        match nexdra_memory_tools::register(&exec, &state_dir.join("memory2"), scopes, 24_000) {
            Ok(mt) => {
                match mt.import_legacy(&state_dir.join("memory").join("memory.jsonl")) {
                    Ok(r) if r.imported + r.skipped_secret + r.duplicates > 0 => eprintln!(
                        "[memory] migrated old memory store: {} read, {} imported, {} duplicates, {} secrets skipped, old file removed: {}",
                        r.read, r.imported, r.duplicates, r.skipped_secret, r.legacy_removed
                    ),
                    Ok(_) => {}
                    Err(e) => eprintln!("[memory] migration of the old store failed (old file untouched): {}", e),
                }
                memory_tool = Some(mt);
            }
            Err(e) => eprintln!("[memory] memory tool unavailable: {}", e),
        }
    }
    {
        // Workspace OS: projects, objects and relationships (docs/WORKSPACE_OS_AUDIT.md). Like memory, failure to open it never stops a session.
        let wdir = state_dir.join("workspace-os");
        let opened =
            if wdir.join("engine").exists() { nexdra_workspace::Workspace::open(&wdir) } else { nexdra_workspace::Workspace::create(&wdir, "My workspace", "this device", std::env::consts::OS) };
        match opened.map_err(|e| e.to_string()).and_then(|w| {
            // permanent deletes by the model need the person's plan_approve, a single-use prepared action and Emergency Lockdown to be off
            let eng = engine.clone();
            nexdra_workspace::tool::register_guarded(&exec, w, Some(Box::new(move || eng.lockdown_on())))
        }) {
            Ok(_) => {}
            Err(e) => eprintln!("[workspace] workspace tool unavailable: {}", e),
        }
    }
    let mcp_ctl = crate::mcp_ops::McpControl::new(governance.clone(), &rules_dir, &repo_root, &nexdra_kernel::pyfind::find_python(Some(&o.python)));
    {
        // Operations by id: the person's yes (prepare_action) and a single-use run (execute_action). The prepared actions are kept in one
        // durable file in the state folder, so an approval survives a restart and is used once. Handlers delegate to the tools that own each change.
        let store = Arc::new(nexdra_kernel::pending::Store::open(state_dir.join("prepared-actions.json")).unwrap_or_else(|_| nexdra_kernel::pending::Store::in_memory()));
        let eng = engine.clone();
        let dispatcher = Arc::new(nexdra_kernel::dispatch::Dispatcher::new(store, Box::new(move || eng.lockdown_on())));
        let cfg_for_admin = UserConfig::locate(o.config_dir.as_deref()).ok().map(|c| c.dir);
        if let Err(e) = crate::permissions_view::register(&dispatcher, engine.clone(), &state_dir) {
            eprintln!("[actions] permissions.inspect unavailable: {}", e);
        }
        if let Err(e) = crate::memory_ops::register(&dispatcher, &state_dir) {
            eprintln!("[actions] memory operations unavailable: {}", e);
        }
        if let Err(e) = crate::mcp_ops::register(&dispatcher, &mcp_ctl) {
            eprintln!("[actions] MCP operations unavailable: {}", e);
        }
        let admin = crate::admin_ops::register(&dispatcher, &state_dir, cfg_for_admin.as_deref());
        if let Err(e) = &admin {
            eprintln!("[actions] administrative operations unavailable: {}", e);
        }
        match crate::action_tool::register_handlers(&dispatcher, &exec) {
            Ok(_) => {
                exec.register(Arc::new(crate::action_tool::PrepareActionTool::new(engine.clone(), dispatcher.clone(), &exec)))?;
                exec.register(Arc::new(crate::action_tool::ExecuteActionTool::new(dispatcher)))?;
            }
            Err(e) => eprintln!("[actions] operations by id unavailable: {}", e),
        }
    }
    {
        let ui = ui.clone();
        nexdra_dev_tools::extras::register_notify(&exec, Arc::new(move |t, b| ui.notify(t, b)))?;
    }
    {
        let ui = ui.clone();
        nexdra_dev_tools::extras::register_ask_user(&exec, Arc::new(move |q, o, m| ui.ask_question(q, o, m)))?;
    }
    if let Some(chan) = o.terminal.clone() {
        // Managed Terminal: the person's commands run through the same Executor, so the permission engine decides every one of them.
        let helper = o.repo_root.join("capabilities/dev_tools/pty_helper.py");
        let pty = nexdra_dev_tools::pty::register(&exec, std::path::Path::new(&o.python), &helper)?;
        crate::terminal::note_pty(&pty);
        {
            use nexdra_kernel::capability::{self, Level, Record, Status};
            let rec = match &pty {
                Ok(ev) => Record::new("terminal.pty", Status::Partial, Level::Probed, &format!("{}; experimental: tested on Linux only", ev), 1, 3600),
                Err(why) => Record::new("terminal.pty", Status::Unsupported, Level::Probed, why, 1, 3600),
            };
            if let Ok(r) = rec {
                capability::global().put(r);
            }
        }
        let principal = Arc::new(Principal::root("agent", &o.categories, std::slice::from_ref(&workspace), std::slice::from_ref(&workspace))?.with_requestable(&o.requestable));
        engine.acs_start(&o.agent_profile, &session, &acs_res.settings, permission_mode, &principal);
        engine.watch_acs(&rules_dir, &o.agent_profile, permission_mode);
        let served = crate::terminal::serve(chan, exec.clone(), principal, std::io::BufReader::new(std::io::stdin()))?;
        return Ok(Value::obj().with("type", Value::str("terminal_closed")).with("lines", Value::Num(served.lines as f64)));
    }
    exec.register(Arc::new(TodoWriteTool::new(TodoStore::new())))?;
    // File changes made by the Write tool are journaled so they can be rolled back (`nexdra rollback`).
    let journal_dir = state_dir.join("journal").join(&session);
    nexdra_builtin_tools::journal::activate(&journal_dir)?;
    // The Workspace Manager: this run's workspace has a stable identity (the same project is the same workspace from any folder name),
    // recorded with the conversation so reopening it restores the place it worked in. A failure here never stops the run.
    let workspace_id: Option<String> = {
        let conv = conversation_id.clone().unwrap_or_else(|| session.clone());
        let mut protected = vec![state_dir.clone()];
        if let Ok(c) = UserConfig::locate(o.config_dir.as_deref()) {
            protected.push(c.dir().to_path_buf());
        }
        match crate::workspace_mgr::register(&state_dir, &workspace, Some(&conv), &protected) {
            Ok(r) => r.get("workspace_id").and_then(|x| x.as_str()).map(String::from),
            Err(e) => {
                warn(&ui, &format!("workspace: {}", e));
                None
            }
        }
    };
    // A greeting needs no tools, no long working manual, no memory retrieval and no memory curator: it stays cheap and quiet.
    let small_talk = crate::smalltalk::is_small_talk(&o.prompt) || o.summarize;
    // Harness-first: the model starts with the discovery meta-tool; tools are loaded (schema + skill together) on demand. The everyday tools
    // (read, write, shell, and the two that check and fetch results) are offered from the first step too: a model that does not think to
    // call discover_capabilities used to answer without using any tool at all. NEXDRA_CORE_TOOLS=0 restores discovery-only.
    let core_tools: Vec<String> = if o.all_tools || matches!(std::env::var("NEXDRA_CORE_TOOLS").ok().as_deref().map(str::trim), Some("0") | Some("off")) {
        Vec::new()
    } else {
        ["read", "write", "shell", "verify_service", "retrieve_output"].iter().map(|s| s.to_string()).collect()
    };
    if let Some(list) = &harness_tools {
        if let Ok(mut g) = list.lock() {
            *g = exec.tool_ids();
        }
    }
    let core_tools_for_prompt = !core_tools.is_empty();
    let system_prompt = {
        let mut tools = exec.tool_ids();
        tools.push("task".to_string());
        if o.skills_dir.is_some() {
            tools.push("skill".to_string());
        }
        tools.sort();
        let model_desc = match (&selection, std::env::var("NEXDRA_PROVIDER").ok().filter(|v| !v.is_empty())) {
            (_, Some(p)) => format!("{} / {} (from NEXDRA_PROVIDER and NEXDRA_MODEL)", p, std::env::var("NEXDRA_MODEL").unwrap_or_else(|_| "default model of that provider".into())),
            (Some(sel), None) => format!("{} / {} (selected by the user)", sel.provider, sel.model),
            (None, None) => "chosen by the runtime's router from the configured providers".to_string(),
        };
        let vars = Value::obj()
            .with("model", Value::str(&model_desc))
            .with("workspace", Value::str(&workspace.display().to_string()))
            .with("permissions", Value::str(&if mode == PermissionMode::Acs { acs_res.settings.policy.baseline.iter().map(|c| c.name().to_string()).collect::<Vec<_>>().join(", ") + " (the ACS baseline)" } else { o.categories.iter().map(|c| c.name().to_string()).collect::<Vec<_>>().join(", ") }))
            .with("permission_mode", Value::str(&mode_text(mode)))
            .with("requestable", Value::str(&if mode == PermissionMode::Acs { "any capability, through the request_capability tool (see Permission mode)".to_string() } else { let r: Vec<String> = agent_requestable.iter().map(|c| c.name().to_string()).collect(); let mut t = if r.is_empty() { "none".to_string() } else { r.join(", ") }; if o.rules_relax { t.push_str(&format!(" (Dynamic Mode: {} policy rules are active; a request an ALLOW rule covers is approved automatically and logged with the rule's reason, a request a DENY rule covers is refused with that reason, and anything the rules do not cover or that is risky still asks the person)", rule_count)); } t }))
            .with("plan_required", Value::str(if o.require_plan { "Yes. Before any tool that changes anything (write, run commands, install, delete) you must call the `plan` tool; the runtime refuses those calls until a valid plan exists. Reading and searching are allowed first." } else { "No." }))
            .with("tools", Value::str(&if o.all_tools { tools.join(", ") } else if core_tools_for_prompt { "read, write, shell, verify_service and retrieve_output are available directly; discover_capabilities finds and loads every other capability on demand; plan".to_string() } else { "discover_capabilities (finds and loads every other capability on demand), plan".to_string() }))
            .with("platform", Value::str(&format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)))
            .with("today", Value::str(&utc_date()))
            .with("max_steps", Value::Num(o.max_steps as f64));
        let mut text = String::new();
        let parts: Vec<(&str, Option<Value>)> = if o.summarize {
            text.push_str(crate::compact::SUMMARIZER_SYSTEM);
            text.push_str("\n\n");
            vec![]
        } else if small_talk {
            text.push_str("You are Nexdra, a careful general-purpose assistant. The person is only greeting you or being polite: answer once, briefly, in their language. You have no tools for this message; if they ask for work in their next message you will have everything you need then.

");
            vec![("system/environment", Some(vars)), ("system/safety", None)]
        } else {
            vec![("system/main", None), ("agents/orchestrator", None), ("system/environment", Some(vars)), ("system/safety", None)]
        };
        for (name, v) in parts {
            let mut params = Value::obj().with("name", Value::str(name));
            if let Some(v) = v {
                params = params.with("variables", v);
            }
            match proc.request("prompt.render", params, Duration::from_secs(5)) {
                Ok(v) => {
                    text.push_str(v.get("text").and_then(|t| t.as_str()).unwrap_or(""));
                    text.push_str("\n\n");
                }
                Err(e) => warn(&ui, &format!("prompt {} unavailable ({}); using a built-in minimal prompt", name, e)),
            }
        }
        if text.trim().is_empty() {
            text = "You are Nexdra. Use tools only through the runtime and report refusals plainly.".into();
        }
        if !small_talk {
            text.push_str(&persistent_memory_section(&state_dir, &workspace, &o.prompt));
            text.push_str(&nexdra_builtin_tools::behavior::prompt_section(&nexdra_builtin_tools::behavior::Store::load(&rules_dir), &behavior_project, &o.session_rules));
        }
        text
    };
    let client = ModuleModelClient::new(proc, Duration::from_secs(180));
    // The person's network settings (network.json); a damaged file never stops a run, it only warns.
    if let Ok(cfg) = UserConfig::locate(o.config_dir.as_deref()) {
        let net = cfg.network();
        if let Some(w) = &net.warning {
            warn(&ui, w);
        }
        client.set_network(Some(nexdra_agent_loop::NetworkTuning {
            idle: Duration::from_secs(net.number("idle_timeout_s").max(1) as u64),
            retries_same: net.number("retries_same").max(0) as u64,
            params: net.module_params(),
        }));
    }
    if o.stream {
        let ui = ui.clone();
        client.set_delta_sink(Some(Arc::new(move |d| match d {
            Delta::Progress(n) => ui.emit(Value::obj().with("type", Value::str("progress")).with("chunks", Value::Num(n as f64))),
            Delta::Notice(t) => ui.emit(Value::obj().with("type", Value::str("notice")).with("text", Value::str(&t))),
            Delta::Text(t) => ui.emit(Value::obj().with("type", Value::str("delta")).with("text", Value::str(&t))),
            Delta::Reset => ui.emit(Value::obj().with("type", Value::str("delta_reset"))),
        })));
    }
    let raw_model = Arc::new(client);
    // Request limits (limits.json). Nothing is wrapped, and nothing changes, until the person sets a limit.
    let model: Arc<dyn nexdra_agent_loop::ModelClient> = {
        let limits = UserConfig::locate(o.config_dir.as_deref()).map(|c| c.limits()).unwrap_or_default();
        if let Some(w) = &limits.warning {
            warn(&ui, w);
        }
        if limits.any() {
            let fallback = std::env::var("NEXDRA_PROVIDER").ok().filter(|v| !v.is_empty());
            let admitted = crate::admission::AdmittedModelClient::from_limits(raw_model.clone(), &limits, fallback, Some(state_dir.join("requests").join("admission.json")), Some(bus.clone()));
            let ui = ui.clone();
            admitted.set_notice(Some(Arc::new(move |t: &str| ui.emit(Value::obj().with("type", Value::str("notice")).with("text", Value::str(t))))));
            Arc::new(admitted)
        } else {
            raw_model.clone()
        }
    };

    {
        let ui2 = ui.clone();
        // Only the two end events settle an approval; "started" must not (a wildcard would have closed every approved question as failed).
        bus.subscribe(
            "tool.execution.*",
            Box::new(move |ev| {
                match ev.event_type.as_str() {
                    "tool.execution.completed" => ui2.approval_settled(true),
                    "tool.execution.failed" => ui2.approval_settled(false),
                    _ => {}
                }
                Ok(())
            }),
        );
    }
    if crate::model_assist::reply_judge_enabled() {
        ui.set_reply_judge(crate::reply_judge::model_judge(model.clone()));
        ui.set_conversation_model(model.clone(), &o.prompt);
    }
    let task_manager = Arc::new(TaskManager::new(bus.clone(), TaskLimits::default()));
    // Checkpoints belong to the conversation, not to the (new each time) session id.
    let checkpoint_key = conversation_id.clone().unwrap_or_else(|| session.clone()).replace(['/', '\\'], "_");
    let checkpoint_file = state_dir.join("checkpoints").join(format!("{}.json", checkpoint_key));
    let base_cfg = AgentConfig { system_prompt: system_prompt.clone(), ..AgentConfig::default() };
    let task_tool = Arc::new(TaskTool::new(&exec, model.clone(), bus.clone(), task_manager, base_cfg));
    if let Err(e) = task_tool.enable_waiting_store(state_dir.join("tasks"), state_dir.join("keys")) {
        warn(&ui, &format!("waiting sub-agents are kept in memory for this session only (no encrypted store: {}). Nothing is stored unencrypted; they are lost when this session ends. In the terminal, /deps explains how to enable encrypted storage.", e));
    }
    exec.register(task_tool.clone())?;
    if let Some(d) = &o.skills_dir {
        let reg = SkillRegistry::new();
        for (p, why) in reg.scan(d) {
            warn(&ui, &format!("skill {} ignored: {}", p.display(), why));
        }
        exec.register(Arc::new(SkillTool::new(reg)))?;
    }
    let hooks = HookRegistry::new();
    hooks.add(Arc::new(crate::builtin_hooks::SessionCloseArtifacts { artifacts: artifacts.clone() }));
    hooks.add(Arc::new(crate::builtin_hooks::SecretInArguments));
    if let Ok(c) = UserConfig::locate(o.config_dir.as_deref()) {
        hooks.set_state_file(c.dir.join("hooks.json")); // hooks the user switched off (see `nexdra hooks`)
    }
    hooks.attach_all(&exec);
    let registry = Arc::new(ModuleRegistry::new(bus.clone()));
    let mgr = Arc::new(ExtensionManager::new(exec.clone(), engine.clone(), bus.clone(), registry, hooks.clone(), Some(repo_root.join("capabilities/mcp/mcp_adapter.py"))));
    mgr.set_governance(governance.clone());
    mcp_ctl.attach(mgr.clone(), launcher.clone());
    if let Some(d) = &ext_root_canon {
        let (found, bad) = discover(d);
        for (p, why) in bad {
            warn(&ui, &format!("extension {} ignored: {}", p.display(), why));
        }
        for m in found {
            // An MCP server set to "on demand" stays installed but is started only when the person asks.
            if m.base.module_type == "mcp" && mcp_ctl.mode_of(&m.base.module_id) == "on_demand" {
                continue;
            }
            if let Err(e) = mgr.load(&m, &launcher) {
                warn(&ui, &format!("extension {} not loaded: {}", m.base.module_id, e));
            }
        }
    }
    // Extensions that ship with Nexdra (MCP manager, device apps) are OFF until the person turns them on: starting one is
    // starting a program, which is a permission decision, and nothing should ask for it on every start. Turn them on with
    // `/extensions bundled on` (writes `bundled: true` to extensions.json in the configuration directory) or NEXDRA_BUNDLED=1.
    let bundled = repo_root.join("capabilities").join("extensions").join("bundled");
    let bundled_on = std::env::var("NEXDRA_BUNDLED").map(|v| v == "1").unwrap_or(false)
        || std::fs::read_to_string(rules_dir.join("extensions.json")).ok().and_then(|t| nexdra_kernel::json::parse(&t).ok()).and_then(|v| v.get("bundled").and_then(|b| b.as_bool())).unwrap_or(false);
    if bundled.is_dir() && bundled_on {
        let (found, bad) = discover(&bundled);
        for (p, why) in bad {
            warn(&ui, &format!("bundled extension {} ignored: {}", p.display(), why));
        }
        for m in found {
            if let Err(e) = mgr.load(&m, &launcher) {
                warn(&ui, &format!("bundled extension {} not loaded: {}", m.base.module_id, e));
            }
        }
    }

    // Background: artifact expiry.
    let done = Arc::new(AtomicBool::new(false));
    let janitor = {
        let (a, done) = (artifacts.clone(), done.clone());
        std::thread::spawn(move || {
            let mut waited = 0u32;
            while !done.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(100));
                waited += 1;
                if waited >= 300 {
                    waited = 0;
                    a.cleanup_expired_now();
                }
            }
        })
    };
    artifacts.cleanup_expired_now();

    // Run.
    let agent_principal = Arc::new(Principal::root("agent", &o.categories, std::slice::from_ref(&workspace), std::slice::from_ref(&workspace))?.with_requestable(&o.requestable));
    engine.acs_start(&o.agent_profile, &session, &acs_res.settings, permission_mode, &agent_principal);
    engine.watch_acs(&rules_dir, &o.agent_profile, permission_mode);
    let cancel = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (ui, cancel, done) = (ui.clone(), cancel.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                if ui.cancelled() {
                    cancel.store(true, Ordering::SeqCst);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };
    let cats: Vec<Value> = o.categories.iter().map(|c| Value::str(c.name())).collect();
    ev(
        &bus,
        "session.started",
        Value::obj().with("session_id", Value::str(&session)).with("categories", Value::Arr(cats)).with("permission_mode", Value::str(mode.name())).with("agent", Value::str(&o.agent_profile)),
    );
    // Resource Abstraction Layer: ACTIVE resources are registered as ordinary tools (same Executor, so the permission
    // engine and the broker's re-checks apply). No adapter ships, so in a stock host none is ACTIVE and nothing is added.
    let ral = match nexdra_resources::Registry::open(&state_dir) {
        Ok(r) => {
            let reg = Arc::new(std::sync::Mutex::new(r));
            let ad = Arc::new(std::sync::Mutex::new(nexdra_resources::AdapterRegistry::new()));
            // Encrypted vault; if it cannot be opened (no OpenSSL, damaged file) there is NO vault, never a plaintext one.
            let vault: Arc<dyn nexdra_resources::SecretStore> = match nexdra_resources::FileVault::open(&state_dir) {
                Ok(v) => Arc::new(v),
                Err(e) => {
                    warn(&ui, &format!("secret vault unavailable ({}); resources that need a credential cannot run", e));
                    Arc::new(nexdra_resources::MemoryVault::new())
                }
            };
            // The same vault serves `{{secret:NAME}}` in shell commands (the value goes to the command as an environment variable and is removed
            // from its output) and the redaction of stored values from what a command prints. Without a real vault nothing is offered.
            nexdra_builtin_tools::secrets_bridge::set_source(Some(Arc::new(VaultSource(vault.clone()))));
            let broker = Arc::new(nexdra_resources::Broker::new(reg.clone(), ad.clone(), vault));
            nexdra_resources::sync_tools(&exec, &broker);
            Some((reg, ad))
        }
        Err(e) => {
            warn(&ui, &format!("resources unavailable: {}", e));
            None
        }
    };
    let harness_catalog = if o.all_tools {
        None
    } else {
        let cat = nexdra_tool_runtime::catalog::Catalog::new();
        cat.add_source(Arc::new(nexdra_tool_runtime::catalog::ToolSource::new(exec.clone(), "builtin")));
        cat.add_source(Arc::new(nexdra_extensions::HookSource::new(hooks.clone())));
        if let Some((reg, ad)) = &ral {
            cat.add_source(Arc::new(nexdra_resources::ResourceSource { registry: reg.clone() }));
            cat.add_source(Arc::new(nexdra_resources::AdapterSource { adapters: ad.clone() }));
        }
        let config_dir = UserConfig::locate(o.config_dir.as_deref()).ok().map(|c| c.dir);
        // Installed, ENABLED features add skills, workflows and agent cards. They are read on every discovery call, so
        // enabling or disabling a feature (a separate admin command) is visible without restarting the session.
        let store: Option<Arc<nexdra_features::FeatureStore>> =
            config_dir.as_ref().map(|c| c.join("features")).filter(|d| d.exists()).and_then(|d| match nexdra_features::FeatureStore::open(&d, env!("CARGO_PKG_VERSION")) {
                Ok(s) => Some(Arc::new(s)),
                Err(e) => {
                    warn(&ui, &format!("features unavailable: {}", e));
                    None
                }
            });
        let feature_dirs = move |store: &Option<Arc<nexdra_features::FeatureStore>>, kind: &'static str| -> Vec<(PathBuf, String)> { store.as_ref().map(|s| s.enabled_dirs(kind)).unwrap_or_default() };
        let agents = o.agents_dir.clone().or_else(|| config_dir.as_ref().map(|c| c.join("agents")));
        let dirs_for = |own: Option<PathBuf>, label: &'static str, kind: &'static str| -> nexdra_orchestration::cards::DirsFn {
            let store = store.clone();
            Arc::new(move || {
                let mut v: Vec<(PathBuf, String)> = own.iter().map(|d| (d.clone(), label.to_string())).collect();
                v.extend(feature_dirs(&store, kind));
                v
            })
        };
        let card_dirs = dirs_for(agents.clone(), "agent-card", "agents");
        cat.add_source(Arc::new(nexdra_orchestration::cards::AgentCardSource::from_fn(card_dirs.clone())));
        cat.add_source(Arc::new(nexdra_features::SkillSource::new(dirs_for(o.skills_dir.clone().or_else(|| config_dir.as_ref().map(|c| c.join("skills"))), "skill-dir", "skills"))));
        cat.add_source(Arc::new(nexdra_features::WorkflowSource::new(dirs_for(config_dir.as_ref().map(|c| c.join("workflows")), "workflow-dir", "workflows"))));
        if let Some(s) = &store {
            cat.add_source(Arc::new(nexdra_features::FeatureSource::new(s.clone())));
        }
        if let Some(d) = &ext_root_canon {
            cat.add_source(Arc::new(nexdra_features::McpSource::new(d.clone(), mgr.clone())));
        }
        let discover = Arc::new(nexdra_tool_runtime::catalog::DiscoverTool::new(cat.clone()));
        // Delegated children follow the same discovery rules, each with a catalogue of its own.
        task_tool.enable_discovery(discover.bindings(), Some(card_dirs));
        // Children discover the other read-only kinds too (not tools beyond their allow-list, not agents).
        task_tool.enable_child_sources(cat.sources_except(&["tool", "agent"]));
        let ranking = crate::model_assist::ranking_enabled();
        task_tool.enable_child_ranking(ranking);
        if ranking {
            cat.set_ranker(Some(nexdra_agent_loop::ranker::model_ranker(model.clone(), Arc::downgrade(&cat), bus.clone(), Default::default())));
        }
        // What was learned about capabilities is kept between runs (a week of freshness); a damaged file is reported, not reset.
        match nexdra_tool_runtime::knowledge::Knowledge::open(state_dir.join("capability-knowledge.json"), 7 * 24 * 3600) {
            Ok(k) => {
                cat.set_knowledge(Some(Arc::new(k)));
                cat.learn(nexdra_kernel::capability::now());
            }
            Err(e) => warn(&ui, &format!("capability knowledge is off for this run: {}", e)),
        }
        exec.register(discover)?;
        Some(cat)
    };
    let tool_memory_file = crate::persist::tool_memory_file(&state_dir, &checkpoint_key);
    let config = AgentConfig {
        inbox: Some({
            let ui = ui.clone();
            nexdra_agent_loop::Inbox(Arc::new(move || ui.take_messages()))
        }),
        tool_memory_seed: crate::persist::load_tool_memory(&tool_memory_file),
        system_prompt: format!("{}{}", system_prompt, task_tool.waiting_note()),
        compression,
        max_steps: o.max_steps,
        deadline: o.deadline_secs.map(Duration::from_secs),
        max_total_tokens: o.max_total_tokens,
        max_steps_hard: o.max_steps_hard.unwrap_or(AgentConfig::default().max_steps_hard),
        requirements,
        context_budget_tokens: o.context_tokens.unwrap_or(AgentConfig::default().context_budget_tokens),
        require_plan: o.require_plan && !small_talk,
        allowed_tools: if small_talk { Some(Vec::new()) } else { None },
        plan_enforcement: nexdra_agent_loop::controller::Enforcement::parse(&o.plan_enforcement).unwrap_or(nexdra_agent_loop::controller::Enforcement::Warn),
        catalog: if small_talk { None } else { harness_catalog.clone() },
        core_tools: if small_talk { Vec::new() } else { core_tools.clone() },
        resume: match &o.resume_checkpoint {
            Some(f) => Some(
                nexdra_kernel::json::parse(&std::fs::read_to_string(f).map_err(|e| format!("cannot read the checkpoint {}: {}", f, e))?)
                    .map_err(|e| format!("the checkpoint {} is not valid: {}", f, e))?,
            ),
            // Automatic: continuing a conversation whose last run did not finish (crash, kill, cancel, deadline) picks up its
            // contract where it stopped. A checkpoint older than a week is ignored, and a corrupt one is ignored, never fatal.
            None if o.summarize => None,
            None => auto_checkpoint(&checkpoint_file).inspect(|_| ev(&bus, "agent.plan.resumed_automatically", Value::obj().with("conversation", Value::str(&checkpoint_key)))),
        },
        checkpoint_sink: Some(CheckpointSink({
            let file = checkpoint_file.clone();
            let dir = file.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            Arc::new(move |image: &Value| {
                // Atomic: a crash leaves the previous complete checkpoint, never half of one.
                let _ = std::fs::create_dir_all(&dir);
                let tmp = file.with_extension("json.tmp");
                // The checkpoint carries the conversation contract: pasted credentials are removed before it is written.
                let (clean, _) = nexdra_kernel::redact::redact_value(image);
                if std::fs::write(&tmp, nexdra_kernel::json::to_string(&clean)).is_ok() {
                    let _ = std::fs::rename(&tmp, &file);
                }
            })
        })),
        plan_sink: Some(PlanSink({
            let ui = ui.clone();
            let tf = trace_file.clone();
            Arc::new(move |plan: &Value, revised: bool| {
                let line = Value::obj()
                    .with("ts", Value::Num(nexdra_state::ctxintel::now_ts() as f64))
                    .with("run_id", Value::str(""))
                    .with("kind", Value::str(if revised { "plan.revised" } else { "plan.submitted" }))
                    .with("data", plan.clone());
                let _ = nexdra_kernel::tracelog::append(&tf, &line, 600, 600_000);
                ui.emit(Value::obj().with("type", Value::str("plan")).with("revised", Value::Bool(revised)).with("plan", plan.clone()));
            })
        })),
        context_observer: Some(nexdra_agent_loop::ContextObserver({
            // Telemetry goes to its own files, never into the transcript. A failure to write it never touches the run.
            let hist = nexdra_state::ctxintel::History::new(&state_dir);
            let conv = conversation_id.clone().unwrap_or_else(|| session.clone());
            let registered = exec.tool_ids().len() as u64;
            Arc::new(move |request: &Value, st: &nexdra_agent_loop::ContextStep| {
                let acc = nexdra_state::ctxintel::account(request);
                let snap = nexdra_state::ctxintel::Snapshot {
                    ts: nexdra_state::ctxintel::now_ts(),
                    conversation: conv.clone(),
                    run_id: st.run_id.clone(),
                    step: st.step as u64,
                    model: st.model.clone(),
                    items: acc.items,
                    messages: acc.messages,
                    offered_tools: acc.offered_tools,
                    registered_tools: registered,
                    provider_input: st.input_tokens,
                    provider_output: st.output_tokens,
                    provider_cached: st.cached_tokens,
                    reserved_output: st.reserved_output,
                    budget_tokens: st.budget_tokens as u64,
                };
                let _ = hist.append(&snap);
            })
        })),
        token_observer: memory_tool.clone().map(|m| nexdra_agent_loop::TokenObserver(Arc::new(move |text: &str, n: u64| m.observe_tokens(text, n)))),
        ..AgentConfig::default()
    };
    let agent = Agent { exec, principal: agent_principal, model: model.clone(), bus: bus.clone(), config };
    // Unified routing (model-assisted by default; deterministic with NEXDRA_INTENT_MODEL=0): handlers for resources (RAL), tools, workflows/skills
    // (the existing capability catalogue) and administration (the existing slash commands). Every handler only PROPOSES: it
    // grants and executes nothing, and the request itself always goes on to the model. The decision is logged (metadata
    // only). A named resource that cannot be used is explained to the person; an administration request gets a hint
    // naming the command that manages it.
    {
        let mut router = nexdra_uire::Router::new(&[]);
        if let Some((reg, _)) = &ral {
            router.add_handler(Box::new(nexdra_resources::RalHandler { registry: reg.clone() }));
        }
        if let Some(cat) = &harness_catalog {
            router.add_handler(Box::new(crate::route_handlers::CatalogHandler::tools(cat.clone())));
            router.add_handler(Box::new(crate::route_handlers::CatalogHandler::workflows(cat.clone())));
        }
        router.add_handler(Box::new(crate::route_handlers::AdminHandler));
        // Model-backed interpretation (on by default, NEXDRA_INTENT_MODEL=0 turns it off): the model only proposes; trusted
        // code validates and resolves, and a failed or slow answer falls back to the deterministic decision.
        let interp = crate::model_assist::intent_enabled().then(|| crate::intent_model::ModelInterpreter { model: model.clone(), timeout_secs: crate::model_assist::INTENT_TIMEOUT_SECS });
        if (interp.is_some() || crate::model_assist::ranking_enabled()) && crate::model_assist::take_first_use_notice(&state_dir) {
            ui.emit(Value::obj().with("type", Value::str("notice")).with("text", Value::str(crate::model_assist::NOTICE)));
        }
        let routed = router.route(&o.prompt, interp.as_ref().map(|i| i as &dyn nexdra_uire::Interpreter));
        nexdra_uire::record(&state_dir, conversation_id.as_deref().unwrap_or(&session), &routed);
        match &routed.route {
            nexdra_uire::Route::Unavailable { reason } if !crate::route_handlers::is_quiet_reason(reason) => warn(&ui, reason),
            nexdra_uire::Route::Clarify { question, options } if options.iter().any(|m| m.kind == "resource") => warn(&ui, question),
            nexdra_uire::Route::Proposal(p) if p.destination == nexdra_uire::Destination::Administration => {
                ui.emit(
                    Value::obj()
                        .with("type", Value::str("notice"))
                        .with("text", Value::str(&format!("This looks like a settings request. It is managed with {} (nothing was changed): {}", p.action, p.summary))),
                );
            }
            _ => {}
        }
    }
    tracker.walk(&[RequestState::Understanding, RequestState::Planning, RequestState::Ready, RequestState::Running]);
    let run = agent.run_with_history(&history, &o.prompt, cancel);
    let unread = ui.take_messages();
    if !unread.is_empty() {
        warn(&ui, &format!("the run ended before the agent read {} message(s) you sent; send them again: {}", unread.len(), unread.join(" | ")));
    }
    tracker.finish(run.outcome.label());
    // Everything ACS issued for this session ends with it (delegations are never kept for a later session).
    engine.acs_end_session(&session);
    // A run that reached its end has nothing to resume; one that was cut off keeps its checkpoint for the next turn.
    if matches!(run.outcome, Outcome::Completed) && !o.summarize {
        let _ = std::fs::remove_file(&checkpoint_file);
    }
    let outcome = run.outcome.label();
    let conversation = conversation_id.clone().unwrap_or_else(|| session.clone());
    // The tool references of this conversation carry over to its next request; an unfinished task is recorded so it can
    // be continued later, even after Nexdra is restarted.
    let _ = crate::persist::save_tool_memory(&tool_memory_file, &run.tool_memory_state);
    let suspended = !matches!(run.outcome, Outcome::Completed);
    if o.summarize {
        // A summarising request is not the person's task: it must not record, resume or clear one.
    } else if suspended {
        let reason = match &run.outcome {
            Outcome::MaxStepsReached => "it reached the step limit".to_string(),
            Outcome::DeadlineExceeded => "it reached the time limit".to_string(),
            Outcome::TokenBudgetExceeded => "it reached the token limit".to_string(),
            Outcome::Cancelled => "it was cancelled".to_string(),
            Outcome::ModelFailed(m) | Outcome::ContextTooLarge(m) => m.clone(),
            Outcome::Completed => String::new(),
        };
        let _ = crate::persist::write_task(
            &state_dir,
            &crate::persist::SuspendedTask {
                conversation: &conversation,
                session: &session,
                objective: &o.prompt,
                status: if run.steps.iter().any(|s| s.tool_calls.iter().any(|c| c.2 == "ok")) { "PARTIALLY COMPLETED" } else { "SUSPENDED" },
                reason: &reason,
                steps: run.steps.len(),
                tools_run: run.steps.iter().flat_map(|s| s.tool_calls.iter().map(|c| (c.1.clone(), c.2.clone()))).collect(),
                unverified: run.unverified_steps.clone(),
                input_tokens: run.total_input_tokens,
                output_tokens: run.total_output_tokens,
                models: run.usage_by_model.iter().map(|u| u.0.clone()).collect(),
            },
        );
    } else {
        crate::persist::remove_task(&state_dir, &conversation);
    }
    if let (Some(m), false) = (&memory_tool, o.summarize) {
        // The run's user/assistant messages go into the conversation archive; real provider token counts refit the estimator.
        // The transcript starts with earlier runs of this conversation (already archived); only this run's part is new.
        let start = run.transcript.iter().rposition(|x| x.get("role").and_then(|r| r.as_str()) == Some("user") && x.get("content").and_then(|c| c.as_str()) == Some(o.prompt.as_str()));
        let archived = start.map(|i| m.archive_transcript(&conversation, &run.transcript[i..])).unwrap_or(0);
        match m.persist_tokens() {
            Ok(f) => ev(
                &bus,
                "memory.session.archived",
                Value::obj().with("messages", Value::Num(archived as f64)).with("token_samples", Value::Num(f.samples as f64)).with("token_estimator_calibrated", Value::Bool(f.calibrated)),
            ),
            Err(e) => eprintln!("[memory] could not save token calibration: {}", e),
        }
    }
    // The model is the author and librarian of memory: after a completed run it gets one bounded pass of its own, with only
    // the memory tool, to decide what to remember, link, correct, expire and summarise. It never sees tool outputs.
    if let (Some(m), Outcome::Completed) = (&memory_tool, &run.outcome) {
        if m.autonomous && !o.summarize && std::env::var("NEXDRA_MEMORY_CURATOR").map(|v| v != "off").unwrap_or(true) {
            let start = run.transcript.iter().rposition(|x| x.get("role").and_then(|r| r.as_str()) == Some("user") && x.get("content").and_then(|c| c.as_str()) == Some(o.prompt.as_str()));
            let digest = start.map(|i| m.run_digest(&run.transcript[i..], 8000)).unwrap_or_default();
            // The curator's own text must never reach the person: it works silently. Streaming is switched off on the shared model client (its
            // deltas used to be shown after the answer, which also made the interface print the answer a second time) and it gets a private
            // event bus, so none of its events reach the interface either. Trivial exchanges are not worth an extra model call at all.
            let exchange_chars: usize = start
                .map(|i| {
                    run.transcript[i..]
                        .iter()
                        .filter(|x| matches!(x.get("role").and_then(|r| r.as_str()), Some("user") | Some("assistant")))
                        .map(|x| x.get("content").and_then(|c| c.as_str()).map(|t| t.chars().count()).unwrap_or(0))
                        .sum()
                })
                .unwrap_or(0);
            let tools_used = run.steps.iter().any(|st| !st.tool_calls.is_empty());
            if !digest.is_empty() && crate::smalltalk::curator_worthwhile(&o.prompt, exchange_chars, tools_used) {
                raw_model.set_delta_sink(None);
                let curator_bus = Arc::new(EventBus::new());
                let curator = Agent {
                    exec: agent.exec.clone(),
                    principal: agent.principal.clone(),
                    model: model.clone(),
                    bus: curator_bus,
                    config: AgentConfig {
                        system_prompt: nexdra_memory_tools::CURATOR_PROMPT.to_string(),
                        max_steps: 8,
                        deadline: Some(Duration::from_secs(120)),
                        allowed_tools: Some(vec!["memory".to_string()]),
                        require_plan: false,
                        ..AgentConfig::default()
                    },
                };
                let prompt = format!("Conversation id: {}\n\n{}", conversation, digest);
                let c = curator.run_with_history(&[], &prompt, Arc::new(AtomicBool::new(false)));
                ev(
                    &bus,
                    "memory.curator.finished",
                    Value::obj()
                        .with("outcome", Value::str(c.outcome.label()))
                        .with("input_tokens", Value::Num(c.total_input_tokens as f64))
                        .with("output_tokens", Value::Num(c.total_output_tokens as f64)),
                );
            }
        }
    }
    let detail = match &run.outcome {
        Outcome::ModelFailed(m) | Outcome::ContextTooLarge(m) => m.clone(),
        _ => String::new(),
    };
    let tokens = (run.total_input_tokens + run.total_output_tokens) as f64;
    ev(
        &bus,
        "session.finished",
        Value::obj().with("session_id", Value::str(&session)).with("outcome", Value::str(outcome)).with("steps", Value::Num(run.steps.len() as f64)).with("tokens", Value::Num(tokens)),
    );
    // The snapshot holds content (prompt, transcript) on purpose; events never do.
    let snap = Value::obj()
        .with("session_id", Value::str(&session))
        .with("conversation_id", Value::str(&conversation))
        .with("resumed_from", o.resume.as_deref().map(Value::str).unwrap_or(Value::Null))
        .with("prompt", Value::str(&o.prompt))
        .with("outcome", Value::str(outcome))
        .with("final_text", Value::str(&run.final_text))
        .with("plan", run.plan.clone().unwrap_or(Value::Null))
        .with("transcript", Value::Arr(run.transcript.clone()));
    let checkpoint = sd.checkpoint(&format!("session-{}", session), &snap);

    done.store(true, Ordering::SeqCst);
    let _ = janitor.join();
    let _ = watcher.join();
    mgr.unload_all();
    // Lifecycle hooks (built-in session-close cleanup, and any an extension adds). Reported by id and note only.
    for (id, note) in hooks.run_session_close(&session) {
        ev(&bus, "hook.session_close", Value::obj().with("hook", Value::str(&id)).with("note", Value::str(&note)));
    }
    // The conversation's title, made once when its first request ends (never replacing one the person set), and its project folder.
    let titled = if o.summarize {
        None
    } else {
        let use_model = !small_talk && !matches!(std::env::var("NEXDRA_AUTO_TITLE").ok().as_deref().map(str::trim), Some("0") | Some("off") | Some("false"));
        crate::conv_admin::ensure_title(&state_dir, &conversation, &o.prompt, &run.final_text, if use_model { Some(model.as_ref()) } else { None }).ok()
    };
    let mut result = Value::obj()
        .with("conversation_title", titled.as_ref().map(|t| Value::str(&t.0)).unwrap_or(Value::Null))
        .with("title_source", titled.as_ref().map(|t| Value::str(&t.1)).unwrap_or(Value::Null))
        .with("project_path", Value::str(&crate::conv_admin::plain(&workspace)))
        .with("type", Value::str("result"))
        .with("session_id", Value::str(&session))
        .with("conversation_id", Value::str(&conversation))
        .with("outcome", Value::str(outcome))
        .with("permission_mode", Value::str(engine.acs_mode().name()))
        .with("agent", Value::str(&o.agent_profile))
        .with("detail", Value::str(&detail))
        // What the interface may offer the person after this failure (never applied by the runtime itself).
        .with("offer", nexdra_agent_loop::failure_offer(&run.outcome).map(Value::str).unwrap_or(Value::Null))
        .with("final_text", Value::str(&run.final_text))
        .with("final_synthesized", Value::Bool(run.final_synthesized))
        .with("steps", Value::Num(run.steps.len() as f64))
        .with("tokens", Value::Num(tokens))
        .with("plan", run.plan.clone().unwrap_or(Value::Null))
        .with("plan_revisions", Value::Num(run.plan_revisions as f64))
        .with("plan_state", run.plan_state.clone().unwrap_or(Value::Null))
        .with("tool_memory", Value::str(&run.tool_memory))
        .with("suspended", Value::Bool(suspended))
        .with("input_tokens", Value::Num(run.total_input_tokens as f64))
        .with("output_tokens", Value::Num(run.total_output_tokens as f64))
        .with(
            "usage_by_model",
            Value::Arr(
                run.usage_by_model
                    .iter()
                    .map(|u| {
                        Value::obj()
                            .with("model", Value::str(&u.0))
                            .with("input", Value::Num(u.1 as f64))
                            .with("output", Value::Num(u.2 as f64))
                            .with("responses", Value::Num(u.3 as f64))
                            .with("unreported", Value::Num(u.4 as f64))
                    })
                    .collect(),
            ),
        )
        .with("unverified_steps", Value::Arr(run.unverified_steps.iter().map(|s| Value::str(s)).collect()))
        .with("compression", {
            let st = nexdra_kernel::nacl::stats();
            crate::compression_cfg::record(&state_dir, &st);
            Value::obj()
                .with("enabled", Value::Bool(compression))
                .with("results_handled", Value::Num(st.handled as f64))
                .with("shortened", Value::Num(st.shortened as f64))
                .with("refused", Value::Num(st.refused as f64))
                .with("original_bytes", Value::Num(st.original_bytes as f64))
                .with("sent_bytes", Value::Num(st.shaped_bytes as f64))
        })
        .with(
            "completion_state",
            Value::str(completion_state(outcome, run.unverified_steps.is_empty() && run.plan_state.is_some(), run.steps.iter().any(|s| s.tool_calls.iter().any(|c| c.2 == "ok")))),
        )
        .with(
            "completion",
            Value::str(if !run.unverified_steps.is_empty() {
                "unverified_steps"
            } else if run.plan_state.is_some() {
                "verified"
            } else {
                "no_plan"
            }),
        )
        .with("journal_entries", Value::Num(nexdra_builtin_tools::journal::count(&journal_dir) as f64));
    // What this run wrote becomes file provenance (owner agent / user), from the journal, not from names.
    if let Some(id) = &workspace_id {
        result = result.with("workspace_id", Value::str(id));
        match nexdra_builtin_tools::journal::changes(&journal_dir) {
            Ok(changes) => {
                if let Err(e) = crate::workspace_mgr::record_run(&state_dir, id, &workspace, &session, &changes) {
                    warn(&ui, &format!("workspace: provenance not recorded: {}", e));
                }
            }
            Err(e) => warn(&ui, &format!("workspace: provenance not recorded: {}", e)),
        }
    }
    if let Err(e) = checkpoint {
        result = result.with("checkpoint_error", Value::str(&e));
    }
    Ok(result)
}

/// The categories a person can delegate for a session: ordinary work inside the workspace. Network, installs, secrets, external effects and
/// administration always ask, whatever was delegated.
pub fn delegable(c: Category) -> bool {
    matches!(c, Category::Read | Category::Write | Category::Delete | Category::Execute)
}

/// The honest end state of a task: COMPLETED_VERIFIED only when the run finished and its plan was verified; COMPLETED_UNVERIFIED when it
/// finished without verification; PARTIALLY_COMPLETED when it stopped (budget, steps, deadline, model failure) after doing real work;
/// FAILED when it stopped having done nothing; CANCELLED when the person stopped it. "Process started" never counts as verified.
pub fn completion_state(outcome: &str, verified: bool, any_tool_ok: bool) -> &'static str {
    match outcome {
        "completed" if verified => "COMPLETED_VERIFIED",
        "completed" => "COMPLETED_UNVERIFIED",
        "cancelled" => "CANCELLED",
        _ if any_tool_ok => "PARTIALLY_COMPLETED",
        _ => "FAILED",
    }
}

/// What the model is told about how permissions work for this run.
fn mode_text(mode: PermissionMode) -> String {
    match mode {
        PermissionMode::Acs => "ACS Only (Autonomous Capability System). You hold only the baseline above. You decide what you need: when a call is refused with \"capability not granted\", call request_capability with the capability, the smallest scope that does the job, and a short reason, then repeat the call. Routine capabilities inside the workspace are granted automatically and expire on their own; riskier ones ask the user. Every call is checked again when you make it, so a grant outside its scope, expired or revoked does nothing. A refusal that is an explicit denial (a rule the user set) or a boundary (outside the workspace, secrets, administration) cannot be requested away: report it. If a request is denied, say so plainly and do not claim to have done the work.".to_string(),
        PermissionMode::Traditional => "Traditional: the permissions listed above, with the user asked for the ones you may request. request_capability is not available in this mode.".to_string(),
        PermissionMode::Hybrid => "Hybrid: the traditional permissions above AND ACS both apply, and an operation needs both to allow it. Request what you need with request_capability (it is refused for a category the traditional permissions neither grant nor let you request); the user may still be asked by the traditional rules. An explicit denial in either system is final.".to_string(),
    }
}

/// Today's date (UTC) from the system clock, as YYYY-MM-DD. Civil-from-days algorithm; no date library needed.
pub fn utc_date() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    date_from_days(secs.div_euclid(86_400))
}

fn date_from_days(z: i64) -> String {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

/// The transcript and conversation id saved by an earlier session, or nothing when not resuming.
fn load_history(sd: &StateDir, resume: Option<&str>) -> Result<(Vec<Value>, Option<String>), String> {
    let Some(id) = resume else { return Ok((Vec::new(), None)) };
    if !nexdra_kernel::artifacts::valid_session_id(id) {
        return Err(format!("invalid session id '{}'", id));
    }
    let loaded =
        sd.snapshots.load_latest(&format!("session-{}", id))?.ok_or_else(|| format!("no saved conversation for session '{}' in this state directory (run `nexdra-host sessions` to list them)", id))?;
    let transcript = loaded.data.get("transcript").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let conv = loaded.data.get("conversation_id").and_then(|c| c.as_str()).unwrap_or(id).to_string();
    Ok((transcript, Some(conv)))
}

/// The checkpoint a previous, unfinished run of this conversation left behind, if it is recent and readable.
fn auto_checkpoint(file: &std::path::Path) -> Option<Value> {
    let meta = std::fs::metadata(file).ok()?;
    let age = std::time::SystemTime::now().duration_since(meta.modified().ok()?).ok()?;
    if age > std::time::Duration::from_secs(7 * 24 * 3600) {
        return None;
    }
    nexdra_kernel::json::parse(&std::fs::read_to_string(file).ok()?).ok()
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)] // persistent_memory_section follows; moving the tests is a pure reorder
mod tests {
    use super::date_from_days;

    #[test]
    fn civil_dates_are_correct() {
        assert_eq!(date_from_days(0), "1970-01-01");
        assert_eq!(date_from_days(19_782), "2024-02-29"); // leap day
        assert_eq!(date_from_days(20_408), "2025-11-16");
        assert_eq!(date_from_days(47_482), "2100-01-01");
    }
}

/// Persistent memory for this request, decided by the runtime and not by the model: an explicit "remember ..." is
/// detected and written (and the real result is told to the model, so it confirms only what was stored); the facts
/// that match this request, plus the stable user profile, are added to the system prompt before the first reply.
/// NEXDRA_NO_MEMORY=1 turns it off. The store lives in the state directory, not in the working directory.
fn persistent_memory_section(state_dir: &std::path::Path, workspace: &std::path::Path, prompt: &str) -> String {
    use nexdra_memory::user_memory::{detect_explicit, Scope, Status, UserMemory};
    let mut mem = UserMemory::open_in(&state_dir.join("user_memory"));
    if std::env::var("NEXDRA_NO_MEMORY").is_ok_and(|v| !v.is_empty() && v != "0") {
        mem.enabled = false;
    }
    let project = Some(crate::persist::project_id(state_dir, workspace));
    let mut out = String::new();
    if let Some((scope, key, value)) = detect_explicit(prompt) {
        let proj = if scope == Scope::Project { project.as_deref() } else { None };
        let (status, _) = mem.save(scope, proj, &key, &value, "explicit_user_instruction");
        let verdict = match &status {
            Status::Saved | Status::Updated | Status::Unchanged => format!(
                "The runtime verified a durable write to the persistent memory on disk ({}): {} = {}. It will be available in future conversations. You may confirm this to the person.",
                status.label(),
                key.replace('_', " "),
                value
            ),
            Status::Disabled => "Persistent memory is turned off, so NOTHING was saved. Tell the person it is disabled; do not claim it was remembered.".to_string(),
            Status::Refused(why) => format!("The runtime did NOT save this: {}. Tell the person; do not claim it was remembered.", why),
            Status::Failed(e) => format!("The runtime could NOT write the persistent memory ({}). Tell the person it was not saved; do not claim it was remembered.", e),
        };
        out.push_str(&format!(
            "
# Memory request (decided by the runtime)
{}
",
            verdict
        ));
    }
    let ctx = mem.retrieve_for_context(prompt, project.as_deref(), 2000);
    if !ctx.is_empty() {
        out.push('\n');
        out.push_str(&ctx);
    }
    if !out.is_empty() {
        out.push_str(
            "
Memory bookkeeping is internal: never write messages such as \"nothing worth storing\" to the person.
",
        );
    }
    out
}

/// The message to show when the harness is in update mode, or None. The marker is written by `update/nexdra_update.py` and refreshed at
/// every step; one older than half an hour is the leftover of a crash and is ignored (`nexdra update recover` removes it).
fn update_mode_message(install_root: &std::path::Path) -> Option<String> {
    let marker = install_root.join(".nexdra-install").join("update-mode.json");
    let age = std::fs::metadata(&marker).ok()?.modified().ok().and_then(|m| std::time::SystemTime::now().duration_since(m).ok())?;
    if age > std::time::Duration::from_secs(30 * 60) {
        return None;
    }
    Some("Nexdra is in UPDATE MODE: files are being replaced, so no new request can start. Wait for the update to finish (it prints UPDATE MODE ENDED). If no update is running, run: nexdra update recover".to_string())
}

/// The host's secret vault as the source of `{{secret:NAME}}` values for the Shell tool.
struct VaultSource(Arc<dyn nexdra_resources::SecretStore>);

impl nexdra_builtin_tools::secrets_bridge::SecretSource for VaultSource {
    fn get(&self, alias: &str) -> Option<String> {
        self.0.get(alias).map(|s| s.expose().to_string())
    }
    fn values(&self) -> Vec<String> {
        self.0.aliases().iter().filter_map(|a| self.0.get(a)).map(|s| s.expose().to_string()).collect()
    }
}

#[cfg(test)]
mod completion_tests {
    use super::completion_state;

    #[test]
    fn the_end_state_is_honest_about_what_was_verified() {
        assert_eq!(completion_state("completed", true, true), "COMPLETED_VERIFIED");
        assert_eq!(completion_state("completed", false, true), "COMPLETED_UNVERIFIED", "finished but not verified");
        assert_eq!(completion_state("cancelled", true, true), "CANCELLED");
        assert_eq!(completion_state("max_steps", false, true), "PARTIALLY_COMPLETED");
        assert_eq!(completion_state("deadline", false, true), "PARTIALLY_COMPLETED");
        assert_eq!(completion_state("model_failed", false, false), "FAILED");
        assert_eq!(completion_state("max_steps", true, false), "FAILED", "nothing ran, so nothing was done");
    }
}
