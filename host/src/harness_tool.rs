//! `harness`: how the agent answers "which models do I have?", "what are you allowed to do?", "why is it slow?" and, with the person's yes,
//! carries out "use model X by default" or "turn compression off", in ordinary conversation, through the same configuration the commands
//! use (`UserConfig`, `compression_cfg`), never by editing files behind their back.
//!
//! Two kinds of request, kept apart: an INQUIRY (`status`, `tools`, `diagnose`) changes nothing and needs no approval; a CHANGE
//! (`select_model`, `compression`) is shown to the person exactly and applied only after their yes (a no, a timeout, nobody to ask or an
//! error changes nothing). After a change the tool reads the setting back and reports what is now really in force; it never says "done"
//! from what it intended. Keys and credentials are never read out: a provider shows only whether a key exists.

use crate::{compression_cfg, doctor, userconfig::UserConfig};
use nexdra_builtin_tools::{file_tool_platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, PermissionEngine, Risk};
use nexdra_tool_runtime::{Classification, Effect, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct HarnessTool {
    spec: ToolSpec,
    engine: Arc<PermissionEngine>,
    config_dir: Option<String>,
    state: PathBuf,
    /// The tool ids registered in this session (filled by the host once everything is registered).
    pub tools: Arc<Mutex<Vec<String>>>,
}

impl HarnessTool {
    pub fn new(engine: Arc<PermissionEngine>, config_dir: Option<String>, state: PathBuf) -> HarnessTool {
        HarnessTool {
            engine,
            config_dir,
            state,
            tools: Arc::new(Mutex::new(Vec::new())),
            spec: ToolSpec {
                id: "harness".into(),
                name: "Nexdra harness".into(),
                description: "Inspect or change Nexdra itself in ordinary conversation: which model and providers are set, which tools exist, diagnose the runtime; with the person's yes, select the default model or turn compression on or off.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["action"],"additionalProperties":false,"properties":{
                        "action":{"type":"string","enum":["status","tools","diagnose","actions","select_model","compression"]},
                        "query":{"type":"string","maxLength":200},
                        "provider":{"type":"string","maxLength":64},
                        "model":{"type":"string","maxLength":200},
                        "enabled":{"type":"boolean"},
                        "reason":{"type":"string","maxLength":300}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["status"]}"#),
                permissions: vec![],
                platforms: file_tool_platforms(),
                timeout: Duration::from_secs(360),
                classification: Classification { effect: Effect::ReadOnly, parallel_safe: false, destructive: false, idempotent: false, aborts_siblings: false },
            },
        }
    }

    fn cfg(&self) -> Result<UserConfig, String> {
        UserConfig::locate(self.config_dir.as_deref())
    }

    fn status(&self) -> Result<Value, String> {
        let cfg = self.cfg()?;
        let sel = cfg.selection().ok().flatten();
        let providers: Vec<Value> = cfg
            .providers()?
            .iter()
            .map(|p| {
                Value::obj().with("name", Value::str(&p.name)).with("kind", Value::str(&p.kind)).with(
                    "key",
                    Value::str(if cfg.has_stored_key(&p.name) {
                        "stored"
                    } else if p.key_env.as_ref().map(|e| std::env::var(e).is_ok()).unwrap_or(false) {
                        "from the environment"
                    } else {
                        "none found"
                    }),
                )
            })
            .collect();
        Ok(Value::obj()
            .with("status", Value::str("ok"))
            .with("version", Value::str(env!("CARGO_PKG_VERSION")))
            .with(
                "selected_model",
                sel.map(|s| Value::obj().with("provider", Value::str(&s.provider)).with("model", Value::str(&s.model)).with("declared_tool_calling", Value::Bool(s.declare_tools)))
                    .unwrap_or(Value::Null),
            )
            .with("providers", Value::Arr(providers))
            .with("compression", Value::Bool(compression_cfg::enabled(Some(&cfg.dir), std::env::var("NEXDRA_COMPRESSION").ok().as_deref())))
            .with("behavior_rules", Value::Num(nexdra_builtin_tools::behavior::Store::load(&cfg.dir).rules.len() as f64))
            .with("note", Value::str("Keys are never shown. To see models a provider offers, the person uses /models. Changes need the person's yes.")))
    }
}

impl Tool for HarnessTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/harness.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let out = |status: &str, msg: &str| Value::obj().with("status", Value::str(status)).with("message", Value::str(msg));
        let s = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        match s("action").as_str() {
            "status" => self.status().map_err(ToolError::Failed),
            "tools" => {
                let mut ids = self.tools.lock().map(|g| g.clone()).unwrap_or_default();
                ids.sort();
                Ok(Value::obj().with("status", Value::str("ok")).with("tools", Value::Arr(ids.iter().map(|i| Value::str(i)).collect())))
            }
            "actions" => {
                // Discovery only: which things the person can ask for, how each would be authorized, and whether it exists yet.
                // Nothing is run or approved here; forbidden operations are never listed.
                let rows: Vec<Value> = nexdra_kernel::operations::discover(&s("query"), 8)
                    .into_iter()
                    .map(|o| {
                        let doc = nexdra_kernel::operations::DOCS.iter().find(|d| d.id == o.id);
                        let ex = doc.map(|d| d.example_en).unwrap_or("");
                        let inputs = Value::Arr(doc.map(|d| d.inputs.iter().map(|i| Value::str(i)).collect()).unwrap_or_default());
                        Value::obj()
                            .with("id", Value::str(o.id))
                            .with("title", Value::str(o.title))
                            .with("risk", Value::str(o.risk))
                            .with("authorization", Value::str(o.auth.name()))
                            .with("available_now", Value::Bool(o.implemented))
                            .with("example", Value::str(ex))
                            .with("inputs", inputs)
                            .with("workflow", Value::str(doc.map(|d| d.workflow).unwrap_or("")))
                            .with(
                                "handler",
                                match doc.map(|d| d.handler) {
                                    Some(nexdra_kernel::operations::Handler::Real { file, func }) => Value::str(&format!("{} :: {}", file, func)),
                                    _ => Value::str("NOT_IMPLEMENTED"),
                                },
                            )
                    })
                    .collect();
                Ok(Value::obj()
                    .with("status", Value::str("ok"))
                    .with("actions", Value::Arr(rows))
                    .with("note", Value::str("Discovery only. Asking for one of these still goes through the person's permission.")))
            }
            "diagnose" => {
                let checks = doctor::run(&self.state, self.config_dir.as_deref(), std::time::SystemTime::now());
                Ok(Value::obj().with("status", Value::str("ok")).with("checks", doctor::to_value(&checks)))
            }
            action @ ("select_model" | "compression") => {
                let cfg = self.cfg().map_err(ToolError::Failed)?;
                let (describe, apply): (String, Box<dyn Fn() -> Result<(), String>>) = if action == "select_model" {
                    let (provider, model) = (s("provider"), s("model"));
                    if provider.is_empty() || model.is_empty() {
                        return Ok(out("refused", "select_model needs a provider and a model. Nothing was changed."));
                    }
                    if !cfg.providers().map(|p| p.iter().any(|x| x.name == provider)).unwrap_or(false) {
                        return Ok(out("refused", &format!("There is no provider named '{}'; the person adds one with /provider. Nothing was changed.", provider)));
                    }
                    let declare = cfg.selection().ok().flatten().map(|x| x.declare_tools).unwrap_or(true);
                    let (p2, m2) = (provider.clone(), model.clone());
                    let dir = cfg.dir.clone();
                    (format!("Use model {}/{} as the default", provider, model), Box::new(move || UserConfig::locate(dir.to_str()).and_then(|c| c.select(&p2, &m2, declare)).map(|_| ())))
                } else {
                    let Some(on) = input.get("enabled").and_then(|b| b.as_bool()) else { return Ok(out("refused", "compression needs enabled: true or false. Nothing was changed.")) };
                    let dir = cfg.dir.clone();
                    (format!("Turn compression of long tool results {}", if on { "on" } else { "off" }), Box::new(move || compression_cfg::set(&dir, on)))
                };
                let reason = format!("change to Nexdra's own settings (the agent says: {})", s("reason").chars().take(200).collect::<String>());
                match self.engine.ask_person(&ctx.principal, Category::Administration, describe.clone(), reason, Risk::Yellow) {
                    Ok(true) => {
                        apply().map_err(|e| ToolError::Failed(format!("the setting could not be saved: {}", e)))?;
                        // read it back: report what is now in force, not what was intended
                        let now = if action == "select_model" {
                            cfg.selection().ok().flatten().map(|x| format!("{}/{}", x.provider, x.model)).unwrap_or_default()
                        } else {
                            compression_cfg::saved(&cfg.dir).to_string()
                        };
                        Ok(out("applied", &format!("Done and verified: {}. Now in force: {}.", describe, now)).with("in_force", Value::str(&now)))
                    }
                    Ok(false) => Ok(out("declined", "The person declined. Nothing was changed. Do not ask again unchanged.")),
                    Err(e) => Ok(out("not_asked", &format!("Nobody could be asked right now ({}). Nothing was changed.", e))),
                }
            }
            _ => Err(ToolError::Failed("unknown action".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_kernel::event_bus::EventBus;
    use nexdra_kernel::permissions::Principal;
    use nexdra_tool_runtime::Executor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn questions_change_nothing_and_changes_need_a_yes_and_are_read_back() {
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-harness-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (cfg, state, ws) = (base.join("cfg"), base.join("state"), base.join("ws"));
        for d in [&cfg, &state, &ws] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(cfg.join("providers.json"), r#"[{"name":"p1","type":"openai_compat","base_url":"https://api.example.test/v1","key_env":"NEXDRA_KEY_P1"}]"#).unwrap();
        let bus = Arc::new(EventBus::new());
        let engine = Arc::new(PermissionEngine::new(bus.clone()));
        let asked = Arc::new(AtomicUsize::new(0));
        let yes = Arc::new(Mutex::new(true));
        {
            let (asked, yes) = (asked.clone(), yes.clone());
            engine.set_approver(Some(Arc::new(move |req| {
                asked.fetch_add(1, Ordering::SeqCst);
                assert!(req.target.starts_with("Use model") || req.target.starts_with("Turn compression"), "{}", req.target);
                *yes.lock().unwrap()
            })));
        }
        let exec = Executor::new(bus, engine.clone());
        let tool = HarnessTool::new(engine.clone(), Some(cfg.display().to_string()), state.clone());
        *tool.tools.lock().unwrap() = vec!["write".into(), "read".into()];
        exec.register(Arc::new(tool)).unwrap();
        let p = Principal::root("agent", &[Category::Read], std::slice::from_ref(&ws), std::slice::from_ref(&ws)).unwrap();
        let call = |input: Value| exec.execute(&p, "harness", &input, None).unwrap();
        let st = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let a = |s: &str| Value::obj().with("action", Value::str(s));

        // questions: no approval, no change, and no key material
        let v = call(a("status"));
        assert_eq!(st(&v, "status"), "ok");
        assert!(matches!(v.get("selected_model"), Some(Value::Null)));
        let text = json_text(&v);
        assert!(text.contains("p1") && text.contains("none found") && !text.contains("sk-"), "{}", text);
        assert_eq!(call(a("tools")).get("tools").and_then(|t| t.as_array()).unwrap().len(), 2);
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        let found = call(a("actions").with("query", Value::str("change model")));
        let ft = json_text(&found);
        assert!(ft.contains("harness.select_model") && ft.contains("yellow".to_uppercase().as_str()), "{}", ft);
        assert!(!json_text(&call(a("actions").with("query", Value::str("clear the audit log")))).contains("audit.clear"), "forbidden operations are never offered");
        assert_eq!(asked.load(Ordering::SeqCst), 0, "discovery asks nothing");

        // a change: refused without asking when it cannot work; shown and applied on yes; read back
        let sel = |p: &str, m: &str| a("select_model").with("provider", Value::str(p)).with("model", Value::str(m));
        assert_eq!(st(&call(sel("ghost", "m1")), "status"), "refused");
        assert_eq!(asked.load(Ordering::SeqCst), 0, "no question about something that cannot be done");
        let v = call(sel("p1", "model-one"));
        assert_eq!(st(&v, "status"), "applied", "{:?}", v);
        assert_eq!(st(&v, "in_force"), "p1/model-one");
        assert_eq!(UserConfig::locate(Some(&cfg.display().to_string())).unwrap().selection().unwrap().unwrap().model, "model-one");

        // a no changes nothing; so does nobody to ask
        *yes.lock().unwrap() = false;
        assert_eq!(st(&call(sel("p1", "model-two")), "status"), "declined");
        assert_eq!(UserConfig::locate(Some(&cfg.display().to_string())).unwrap().selection().unwrap().unwrap().model, "model-one");
        *yes.lock().unwrap() = true;
        let off = a("compression").with("enabled", Value::Bool(false));
        assert_eq!(st(&call(off), "status"), "applied");
        assert!(!compression_cfg::saved(&cfg));
        engine.set_approver(None);
        assert_eq!(st(&call(a("compression").with("enabled", Value::Bool(true))), "status"), "not_asked");
        assert!(!compression_cfg::saved(&cfg), "nothing changed without a yes");
    }

    fn json_text(v: &Value) -> String {
        nexdra_kernel::json::to_string(v)
    }

    #[test]
    fn the_tool_has_a_valid_skill() {
        let t = HarnessTool::new(Arc::new(PermissionEngine::new(Arc::new(EventBus::new()))), None, std::env::temp_dir());
        nexdra_tool_runtime::catalog::check_skill(t.spec(), &t.skill().expect("a skill")).unwrap();
    }
}
