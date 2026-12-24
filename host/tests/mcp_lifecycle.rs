//! MCP server lifecycle and per-tool permissions, end to end on this machine: the real MCP manager (installs the manifest), the real
//! extension manager and adapter (start, list, call), the real permission engine and policy store. The MCP server is the local MOCK
//! in capabilities/extensions/tests/fixtures/mockmcp_http; no real MCP service, account or sign-in provider is involved.
use nexdra_extensions::mcp_policy::McpGovernance;
use nexdra_extensions::{ExtensionManager, HookRegistry};
use nexdra_host::mcp_ops::McpControl;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_kernel::registry::ModuleRegistry;
use nexdra_tool_runtime::{ExecError, Executor};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct Mock {
    child: std::process::Child,
    port: u16,
}
impl Mock {
    fn start(dir: &std::path::Path, mode: &str) -> Mock {
        use std::io::BufRead;
        let repo = repo();
        let mut child = std::process::Command::new(nexdra_kernel::pyfind::find_python(None))
            .arg(repo.join("capabilities/extensions/tests/fixtures/mockmcp_http/server.py"))
            .arg(dir.join("mock.log"))
            .arg(mode)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
        Mock { child, port: line.trim().parse().unwrap() }
    }
}
impl Mock {
    fn start_oauth(dir: &std::path::Path, expires_in: u32) -> Mock {
        use std::io::BufRead;
        let mut child = std::process::Command::new(nexdra_kernel::pyfind::find_python(None))
            .arg(repo().join("capabilities/extensions/tests/fixtures/mockoauth/server.py"))
            .arg(dir.join("oauth.log"))
            .arg(expires_in.to_string())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
        Mock { child, port: line.trim().parse().unwrap() }
    }
}
impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn repo() -> PathBuf {
    std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")).unwrap()
}
fn s(x: &str) -> Value {
    Value::str(x)
}
fn names(v: &[&str]) -> Value {
    Value::Arr(v.iter().map(|x| Value::str(x)).collect())
}
fn obj(kv: &[(&str, Value)]) -> Value {
    kv.iter().fold(Value::obj(), |o, (k, v)| o.with(k, v.clone()))
}

struct Rig {
    ctl: Arc<McpControl>,
    gov: Arc<McpGovernance>,
    mgr: Arc<ExtensionManager>,
    exec: Arc<Executor>,
    agent: Principal,
    asked: Arc<Mutex<Vec<String>>>,
    cfg: PathBuf,
    _mock: Mock,
    url: String,
}

fn rig(tag: &str, token_env: &str) -> Rig {
    rig_with(tag, token_env, None)
}

fn rig_with(tag: &str, token_env: &str, oauth_expires: Option<u32>) -> Rig {
    rig_mode(tag, token_env, oauth_expires, "paged")
}

fn rig_mode(tag: &str, token_env: &str, oauth_expires: Option<u32>, mode: &str) -> Rig {
    let base = std::env::temp_dir().join(format!("nexdra-mcplc-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (cfg, state, work) = (base.join("config"), base.join("state"), base.join("work"));
    for d in [&cfg, &state, &work] {
        std::fs::create_dir_all(d).unwrap();
    }
    let work = std::fs::canonicalize(&work).unwrap();
    let mock = match oauth_expires {
        Some(e) => Mock::start_oauth(&base, e),
        None => Mock::start(&base, mode),
    };
    std::env::set_var(token_env, "secret-token");
    let gov = Arc::new(McpGovernance::new(&state, &work.display().to_string(), "sess-1"));
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    {
        // The person is never asked through a picker here: a start is answered only by an activation the person approved in chat, and
        // everything else the engine would ask about is declined (and recorded).
        let (g, a) = (gov.clone(), asked.clone());
        engine.set_approver(Some(Arc::new(move |req| {
            if req.category == Category::Execute && g.start_open(&req.principal_id).is_some() {
                return true;
            }
            if let Some(x) = g.approval_answer(&req.target, &req.principal_id, nexdra_kernel::permissions::is_relaxable(&req.reason)) {
                return x;
            }
            a.lock().unwrap().push(format!("{} {}", req.category.name(), req.target));
            false
        })));
    }
    let exec = Arc::new(Executor::new(bus.clone(), engine.clone()));
    let registry = Arc::new(ModuleRegistry::new(bus.clone()));
    let hooks = HookRegistry::new();
    let mgr = Arc::new(ExtensionManager::new(exec.clone(), engine.clone(), bus, registry, hooks, Some(repo().join("capabilities/mcp/mcp_adapter.py"))));
    mgr.set_governance(gov.clone());
    let ctl = McpControl::new(gov.clone(), &cfg, &repo(), &nexdra_kernel::pyfind::find_python(None));
    let ext = cfg.join("extensions");
    std::fs::create_dir_all(&ext).unwrap();
    let launcher = Principal::root("host", &[Category::Execute, Category::Read], &[repo(), std::fs::canonicalize(&ext).unwrap(), work.clone()], &[]).unwrap();
    ctl.attach(mgr.clone(), launcher);
    let agent = Principal::root("agent", &[Category::Read, Category::Network, Category::ExternalSideEffect], &[work], &[]).unwrap();
    let url = format!("http://127.0.0.1:{}/mcp", mock.port);
    Rig { ctl, gov, mgr, exec, agent, asked, cfg, _mock: mock, url }
}

fn flag(v: &Value, k: &str) -> Option<bool> {
    v.get(k).and_then(|b| b.as_bool())
}
fn state(r: &Rig, server: &str) -> Value {
    r.ctl.status(&r.agent, &obj(&[("server", s(server))])).unwrap().get("servers").unwrap().as_array().unwrap()[0].clone()
}

#[test]
fn installing_starts_nothing_and_allows_nothing_and_each_state_is_reported_on_its_own() {
    let r = rig("install", "NEXDRA_LC_TOKEN_1");
    std::env::remove_var("NEXDRA_LC_TOKEN_2");
    r.ctl.install(&obj(&[("server", s("lc1")), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_2"))])).unwrap();
    let st = state(&r, "lc1");
    assert_eq!(flag(&st, "installed"), Some(true));
    assert_eq!(flag(&st, "active"), Some(false), "installed does not mean started");
    assert_eq!(st.get("authentication").and_then(|a| a.as_str()), Some("credentials_missing"));
    assert_eq!(st.get("mode").and_then(|a| a.as_str()), Some("persistent"));
    // Activation is refused with the NAME of what is missing; no secret is involved.
    let e = r.ctl.activate(&obj(&[("servers", names(&["lc1"]))])).unwrap_err();
    assert!(e.contains("NEXDRA_LC_TOKEN_2") && !e.contains("secret-token"), "{}", e);
    // Changing which variable holds the token is a separate, verified step (names only).
    r.ctl.configure(&obj(&[("server", s("lc1")), ("bearer_env", s("NEXDRA_LC_TOKEN_1"))])).unwrap();
    assert!(r.ctl.configure(&obj(&[("server", s("lc1")), ("bearer_env", s("not a name"))])).is_err());
    assert_eq!(state(&r, "lc1").get("authentication").and_then(|a| a.as_str()), Some("credentials_present_not_verified"), "present is not verified");
    assert!(r.ctl.status(&r.agent, &obj(&[("server", s("nope"))])).is_err());
}

#[test]
fn signing_in_does_not_activate_unless_asked_and_the_check_really_talks_to_the_server() {
    let r = rig("signin", "NEXDRA_LC_TOKEN_3");
    r.ctl.install(&obj(&[("server", s("lc3")), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_3"))])).unwrap();
    // "Open it so I can sign in": begin, then check. The check starts the server to verify, then stops it again.
    let b = r.ctl.sign_in(&obj(&[("server", s("lc3")), ("step", s("begin"))])).unwrap();
    assert_eq!(flag(&b, "will_activate_after_check"), Some(false));
    assert!(b.get("instructions").and_then(|i| i.as_str()).unwrap().contains("NEXDRA_LC_TOKEN_3"));
    assert_eq!(flag(&state(&r, "lc3"), "sign_in_pending"), Some(true));
    let c = r.ctl.sign_in(&obj(&[("server", s("lc3")), ("step", s("check"))])).unwrap();
    assert_eq!(c.get("authentication").and_then(|a| a.as_str()), Some("verified"));
    assert_eq!(flag(&c, "activated"), Some(false));
    assert!(!r.mgr.loaded_ids().contains(&"lc3".to_string()), "signing in alone left it stopped");
    assert_eq!(flag(&state(&r, "lc3"), "sign_in_pending"), Some(false));
    // "Open it so I can sign in, then activate it": the continuation is remembered and runs only after a successful check.
    r.ctl.sign_in(&obj(&[("server", s("lc3")), ("step", s("begin")), ("then_activate", Value::Bool(true))])).unwrap();
    let c = r.ctl.sign_in(&obj(&[("server", s("lc3")), ("step", s("check"))])).unwrap();
    assert_eq!(flag(&c, "activated"), Some(true));
    assert!(r.mgr.loaded_ids().contains(&"lc3".to_string()));
    r.mgr.unload_all();
}

#[test]
fn a_failed_check_reports_why_keeps_the_sign_in_pending_and_activates_nothing() {
    let r = rig("badcheck", "NEXDRA_LC_TOKEN_4");
    r.ctl.install(&obj(&[("server", s("lc4")), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_4B"))])).unwrap();
    std::env::remove_var("NEXDRA_LC_TOKEN_4B");
    r.ctl.sign_in(&obj(&[("server", s("lc4")), ("step", s("begin")), ("then_activate", Value::Bool(true))])).unwrap();
    let c = r.ctl.sign_in(&obj(&[("server", s("lc4")), ("step", s("check"))])).unwrap();
    assert_eq!(c.get("authentication").and_then(|a| a.as_str()), Some("not_verified"));
    assert_eq!(flag(&c, "still_pending"), Some(true));
    assert!(!r.mgr.loaded_ids().contains(&"lc4".to_string()));
    // A wrong token is rejected by the server: a real failure, with no token in the message.
    std::env::set_var("NEXDRA_LC_TOKEN_4B", "wrong-token-value");
    let c = r.ctl.sign_in(&obj(&[("server", s("lc4")), ("step", s("check"))])).unwrap();
    assert_eq!(c.get("authentication").and_then(|a| a.as_str()), Some("not_verified"));
    assert!(!nexdra_kernel::json::to_string(&c).contains("wrong-token-value"));
    assert!(!r.mgr.loaded_ids().contains(&"lc4".to_string()));
}

#[test]
fn activating_a_server_allows_none_of_its_tools_and_tool_decisions_are_listed_and_enforced() {
    let r = rig("tools", "NEXDRA_LC_TOKEN_5");
    r.ctl.install(&obj(&[("server", s("lc5")), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_5"))])).unwrap();
    assert!(r.ctl.tool_allow(&r.agent, &obj(&[("server", s("lc5")), ("tools", names(&["read_file"]))])).is_err(), "no stored tool list before the first start");
    let a = r.ctl.activate(&obj(&[("servers", names(&["lc5"]))])).unwrap();
    assert_eq!(flag(&a, "verified"), Some(true));
    let st = r.ctl.status(&r.agent, &obj(&[("server", s("lc5")), ("tools", Value::Bool(true))])).unwrap();
    let srv = &st.get("servers").unwrap().as_array().unwrap()[0];
    assert_eq!(flag(srv, "inventory_complete"), Some(true));
    let tools = srv.get("tools").unwrap().as_array().unwrap();
    assert_eq!(tools.len(), 5, "every page of the listing");
    assert!(tools.iter().all(|t| t.get("policy").and_then(|p| p.as_str()).unwrap().starts_with("ask")), "nothing is allowed by activation");
    assert!(tools.iter().all(|t| flag(t, "description_is_untrusted_server_text") == Some(true)));
    let call = |tool: &str| r.exec.execute(&r.agent, &format!("lc5.{}", tool), &Value::obj(), None);
    assert!(matches!(call("read_file"), Err(ExecError::Denied(_))));
    assert!(!r.asked.lock().unwrap().is_empty(), "the call was put to the person, who is not asked through a picker in this rig and so declined");
    // Allow one tool, by exact name only.
    assert!(r.ctl.tool_allow(&r.agent, &obj(&[("server", s("lc5")), ("tools", names(&["no_such_tool"]))])).is_err());
    assert!(r.ctl.tool_allow(&r.agent, &obj(&[("server", s("lc5"))])).is_err());
    let al = r.ctl.tool_allow(&r.agent, &obj(&[("server", s("lc5")), ("tools", names(&["read_file"])), ("scope", s("session")), ("instruction", s("yes, read_file is fine"))])).unwrap();
    let rule_id = al.get("rules").unwrap().as_array().unwrap()[0].get("id").unwrap().as_str().unwrap().to_string();
    r.asked.lock().unwrap().clear();
    assert!(call("read_file").is_ok());
    assert!(r.asked.lock().unwrap().is_empty());
    assert!(matches!(call("list_dir"), Err(ExecError::Denied(_))), "a sibling is not covered");
    // A denial always wins, and chat cannot lift it.
    let d = r.ctl.tool_restrict(&r.agent, &obj(&[("server", s("lc5")), ("decision", s("deny")), ("tools", names(&["read_file"])), ("instruction", s("no more reads"))])).unwrap();
    let deny_id = d.get("rules").unwrap().as_array().unwrap()[0].get("id").unwrap().as_str().unwrap().to_string();
    assert!(call("read_file").is_err());
    let rv = r.ctl.tool_revoke(&obj(&[("server", s("lc5")), ("tool", s("read_file"))])).unwrap();
    assert_eq!(rv.get("revoked").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(rv.get("denials_kept").unwrap().as_array().unwrap()[0].as_str(), Some(deny_id.as_str()));
    assert!(call("read_file").is_err(), "the denial is still in force");
    let _ = rule_id;
    r.mgr.unload_all();
}

#[test]
fn deactivate_disconnect_and_uninstall_are_different_and_bulk_requests_can_name_exceptions() {
    let r = rig("distinct", "NEXDRA_LC_TOKEN_6");
    for id in ["lca", "lcb", "lcc"] {
        r.ctl.install(&obj(&[("server", s(id)), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_6"))])).unwrap();
    }
    let a = r.ctl.activate(&obj(&[("all", Value::Bool(true))])).unwrap();
    assert_eq!(a.get("activated").and_then(|n| n.as_i64()), Some(3));
    // "Disable all except lca"
    let d = r.ctl.deactivate(&obj(&[("all", Value::Bool(true)), ("except", names(&["lca"]))])).unwrap();
    assert_eq!(d.get("results").unwrap().as_array().unwrap().len(), 2);
    assert_eq!(r.mgr.loaded_ids(), vec!["lca".to_string()]);
    assert_eq!(flag(&state(&r, "lcb"), "installed"), Some(true), "stopped is still installed");
    assert!(r.ctl.deactivate(&Value::obj()).is_err(), "a bulk request must say which servers");
    // The decision about a tool survives a stop and a restart of the server.
    r.ctl.tool_allow(&r.agent, &obj(&[("server", s("lca")), ("tools", names(&["read_file"])), ("scope", s("global"))])).unwrap();
    r.ctl.deactivate(&obj(&[("servers", names(&["lca"]))])).unwrap();
    assert_eq!(r.gov.policy.rules().iter().filter(|x| x.server == "lca" && x.revoked_at.is_none()).count(), 1);
    // Mode: stored, read back, and independent of permissions.
    let before = r.gov.policy.rules().len();
    r.ctl.set_mode(&obj(&[("server", s("lca")), ("mode", s("on_demand"))])).unwrap();
    assert_eq!(r.ctl.mode_of("lca"), "on_demand");
    assert!(r.ctl.set_mode(&obj(&[("server", s("lca")), ("mode", s("sometimes"))])).is_err());
    assert_eq!(r.gov.policy.rules().len(), before);
    // Disconnect: stopped and sign-in forgotten, still installed.
    r.ctl.activate(&obj(&[("servers", names(&["lcb"]))])).unwrap();
    r.ctl.sign_in(&obj(&[("server", s("lcb")), ("step", s("begin"))])).unwrap();
    let dc = r.ctl.disconnect(&obj(&[("server", s("lcb"))])).unwrap();
    assert_eq!(flag(dc.get("state").unwrap(), "active"), Some(false));
    assert_eq!(flag(dc.get("state").unwrap(), "sign_in_pending"), Some(false));
    assert_eq!(flag(dc.get("state").unwrap(), "installed"), Some(true));
    // Uninstall: gone from disk, its stored tool list, its decisions and its record.
    r.ctl.uninstall(&obj(&[("server", s("lca"))])).unwrap();
    assert!(r.ctl.status(&r.agent, &obj(&[("server", s("lca"))])).is_err(), "no longer installed");
    assert!(r.gov.inventory.load("lca").is_none());
    assert!(r.gov.policy.rules().iter().filter(|x| x.server == "lca").all(|x| x.revoked_at.is_some()), "no standing decision survives the server");
    assert!(!r.cfg.join("extensions/lca").exists());
    // A re-installed server of the same name starts with no permissions at all.
    r.ctl.install(&obj(&[("server", s("lca")), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_6"))])).unwrap();
    r.ctl.activate(&obj(&[("servers", names(&["lca"]))])).unwrap();
    r.asked.lock().unwrap().clear();
    assert!(matches!(r.exec.execute(&r.agent, "lca.read_file", &Value::obj(), None), Err(ExecError::Denied(_))));
    assert!(!r.asked.lock().unwrap().is_empty());
    r.mgr.unload_all();
}

#[test]
fn the_policy_operations_need_the_persons_yes_in_chat_before_they_run() {
    use nexdra_kernel::dispatch::{Dispatched, Dispatcher};
    let r = rig("dispatch", "NEXDRA_LC_TOKEN_7");
    let store = Arc::new(nexdra_kernel::pending::Store::in_memory());
    let d = Dispatcher::new(store, Box::new(|| false));
    nexdra_host::mcp_ops::register(&d, &r.ctl).unwrap();
    r.ctl.install(&obj(&[("server", s("lc7")), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_7"))])).unwrap();
    r.ctl.activate(&obj(&[("servers", names(&["lc7"]))])).unwrap();
    let p = obj(&[("server", s("lc7")), ("tools", names(&["read_file"]))]);
    // No prepared approval: nothing runs and nothing is written.
    assert!(matches!(d.execute("mcp.tool_allow", None, &p, &r.agent), Dispatched::Refused(_)));
    assert!(matches!(d.execute("mcp.uninstall", None, &obj(&[("server", s("lc7"))]), &r.agent), Dispatched::Refused(_)));
    assert!(matches!(d.execute("mcp.activate", None, &obj(&[("servers", names(&["lc7"]))]), &r.agent), Dispatched::Refused(_)));
    assert!(r.gov.policy.rules().is_empty());
    // Reading and reducing need no question.
    assert!(matches!(d.execute("mcp.status", None, &Value::obj(), &r.agent), Dispatched::Done(_)));
    assert!(matches!(d.execute("mcp.deactivate", None, &obj(&[("servers", names(&["lc7"]))]), &r.agent), Dispatched::Done(_)));
    assert!(r.mgr.loaded_ids().is_empty());
}

#[test]
fn the_500_targets_are_searchable_and_only_configured_ones_are_called_installable() {
    let r = rig("discover", "NEXDRA_LC_TOKEN_8");
    let all = r.ctl.discover(&obj(&[("limit", Value::Num(50.0))])).unwrap();
    assert_eq!(all.get("total_targets").and_then(|n| n.as_i64()), Some(500));
    let first = r.ctl.discover(&obj(&[("first_wave", Value::Bool(true)), ("limit", Value::Num(30.0))])).unwrap();
    assert_eq!(first.get("shown").and_then(|n| n.as_i64()), Some(30));
    let gh = r.ctl.discover(&obj(&[("query", s("github"))])).unwrap();
    let rows = gh.get("results").unwrap().as_array().unwrap();
    assert_eq!(rows[0].get("name").and_then(|n| n.as_str()), Some("GitHub"));
    assert_eq!(flag(&rows[0], "installable"), Some(true));
    // A target with no configured server is listed as such; no command or endpoint is made up for it.
    let gl = r.ctl.discover(&obj(&[("query", s("gitlab"))])).unwrap();
    let row = &gl.get("results").unwrap().as_array().unwrap()[0];
    assert_eq!(flag(row, "installable"), Some(false));
    assert_eq!(row.get("status").and_then(|n| n.as_str()), Some("unverified"));
    let text = nexdra_kernel::json::to_string(&gl);
    assert!(!text.contains("npx") && !text.contains("http"), "{}", text);
    // The file itself: 500 numbered targets in 20 categories, none carrying an install command or an endpoint.
    let raw = std::fs::read_to_string(repo().join("capabilities/mcp/targets.json")).unwrap();
    let v = nexdra_kernel::json::parse(&raw).unwrap();
    let ts = v.get("targets").unwrap().as_array().unwrap();
    assert_eq!(ts.len(), 500);
    assert!(ts.iter().enumerate().all(|(i, t)| t.get("n").and_then(|n| n.as_i64()) == Some(i as i64 + 1)));
    assert!(ts.iter().all(|t| t.get("command").is_none() && t.get("url").is_none() && t.get("status").and_then(|s| s.as_str()) == Some("unverified")));
    let cats: std::collections::BTreeSet<&str> = ts.iter().filter_map(|t| t.get("category").and_then(|c| c.as_str())).collect();
    assert_eq!(cats.len(), 20);
}

#[test]
fn emergency_lockdown_revokes_every_allowance_for_good_and_a_denial_can_be_lifted_in_chat_with_the_result_reread() {
    let r = rig("lockdown", "NEXDRA_LC_TOKEN_9");
    r.ctl.install(&obj(&[("server", s("lc9")), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_9"))])).unwrap();
    r.ctl.activate(&obj(&[("servers", names(&["lc9"]))])).unwrap();
    r.ctl.tool_allow(&r.agent, &obj(&[("server", s("lc9")), ("tools", names(&["read_file", "list_dir"])), ("scope", s("global"))])).unwrap();
    let call = |t: &str| r.exec.execute(&r.agent, &format!("lc9.{}", t), &Value::obj(), None);
    assert!(call("read_file").is_ok());
    // The person turns Emergency Lockdown on (the marker file, as the lockdown command does from another process).
    let marker = r.gov.audit_dir.join(nexdra_kernel::permissions::LOCKDOWN_FILE);
    std::fs::write(&marker, "on").unwrap();
    let during = call("read_file");
    assert!(during.is_err(), "no MCP tool runs during the lockdown");
    assert!(
        r.gov.policy.rules().iter().filter(|x| x.decision == nexdra_extensions::mcp_policy::Decision::Allow).all(|x| x.revoked_at.is_some()),
        "every standing allowance is revoked, not merely paused"
    );
    // Lifting the lockdown does not bring the allowances back: the person is asked again.
    std::fs::remove_file(&marker).unwrap();
    assert!(matches!(call("read_file"), Err(ExecError::Denied(_))));
    assert!(matches!(call("list_dir"), Err(ExecError::Denied(_))));
    // A denial, then a change of mind spoken in chat.
    r.ctl.tool_restrict(&r.agent, &obj(&[("server", s("lc9")), ("decision", s("deny")), ("tools", names(&["list_dir"]))])).unwrap();
    let un = r.ctl.tool_unrestrict(&r.agent, &obj(&[("server", s("lc9")), ("tool", s("list_dir"))])).unwrap();
    let now = &un.get("tools_now").unwrap().as_array().unwrap()[0];
    assert!(now.get("now").and_then(|n| n.as_str()).unwrap().starts_with("ask"), "lifted, but not allowed: {:?}", now);
    assert!(matches!(call("list_dir"), Err(ExecError::Denied(_))), "still needs the person's permission");
    r.ctl.tool_allow(&r.agent, &obj(&[("server", s("lc9")), ("tools", names(&["list_dir"])), ("scope", s("global"))])).unwrap();
    assert!(call("list_dir").is_ok());
    // A second denial covering the same tool is reported as still in force.
    r.ctl.tool_restrict(&r.agent, &obj(&[("server", s("lc9")), ("decision", s("deny")), ("all_tools", Value::Bool(true))])).unwrap();
    r.ctl.tool_restrict(&r.agent, &obj(&[("server", s("lc9")), ("decision", s("deny")), ("tools", names(&["list_dir"]))])).unwrap();
    let un = r.ctl.tool_unrestrict(&r.agent, &obj(&[("server", s("lc9")), ("tool", s("list_dir"))])).unwrap();
    assert!(un.get("tools_now").unwrap().as_array().unwrap()[0].get("now").and_then(|n| n.as_str()).unwrap().contains("still denied"));
    r.mgr.unload_all();
}

/// A minimal HTTP GET that does not follow redirects: returns (status, Location header, body). Stands in for the person's browser.
fn browser_get(url: &str) -> (u16, String, String) {
    use std::io::{Read, Write};
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{}", p))).unwrap();
    let mut s = std::net::TcpStream::connect(host).unwrap();
    s.write_all(format!("GET {} HTTP/1.0\r\nHost: {}\r\n\r\n", path, host).as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status: u16 = out.split_whitespace().nth(1).unwrap().parse().unwrap();
    let loc = out.lines().find_map(|l| l.strip_prefix("Location: ").or_else(|| l.strip_prefix("location: "))).unwrap_or("").to_string();
    (status, loc, out.split("\r\n\r\n").nth(1).unwrap_or("").to_string())
}

fn oauth_log(r: &Rig) -> Vec<Value> {
    let t = std::fs::read_to_string(r.cfg.parent().unwrap().join("oauth.log")).unwrap_or_default();
    t.lines().filter_map(|l| nexdra_kernel::json::parse(l).ok()).collect()
}
fn events(r: &Rig, ev: &str) -> usize {
    oauth_log(r).iter().filter(|e| e.get("ev").and_then(|x| x.as_str()) == Some(ev)).count()
}

#[test]
fn oauth_sign_in_uses_pkce_in_the_browser_stores_the_token_privately_renews_it_and_signs_out() {
    // The provider is a local MOCK that follows the standard (metadata, registration, PKCE S256, refresh, revocation).
    // Tokens that expire in 30 s are always inside the 60 s renewal margin, so every request must renew first.
    let r = rig_with("oauth", "NEXDRA_LC_TOKEN_10", Some(30));
    r.ctl.install(&obj(&[("server", s("oa")), ("url", s(&r.url)), ("oauth", Value::Bool(true))])).unwrap();
    let st = state(&r, "oa");
    assert_eq!(st.get("authentication").and_then(|a| a.as_str()), Some("oauth_not_signed_in"));
    assert!(r.ctl.activate(&obj(&[("servers", names(&["oa"]))])).unwrap_err().contains("sign in first"));
    // Begin: the person gets an address, no token, no secret.
    let b = r.ctl.sign_in(&obj(&[("server", s("oa")), ("step", s("begin")), ("then_activate", Value::Bool(true))])).unwrap();
    let url = b.get("authorize_url").and_then(|u| u.as_str()).unwrap().to_string();
    assert!(url.contains("code_challenge_method=S256") && url.contains("state=") && !url.contains("code_verifier"));
    assert_eq!(state(&r, "oa").get("authentication").and_then(|a| a.as_str()), Some("oauth_waiting_for_the_browser"));
    // Checking before the person has approved verifies nothing and activates nothing.
    let early = r.ctl.sign_in(&obj(&[("server", s("oa")), ("step", s("check"))])).unwrap();
    assert_eq!(early.get("authentication").and_then(|a| a.as_str()), Some("not_verified"));
    assert!(r.mgr.loaded_ids().is_empty());
    // The browser: the provider's page redirects to the listener on this computer.
    let (code, loc, _) = browser_get(&url);
    assert_eq!(code, 302, "the provider accepted the PKCE request");
    // A redirect with the wrong state is refused and leaves the sign-in waiting.
    let bad = loc.split("&state=").next().unwrap().to_string() + "&state=forged";
    assert_eq!(browser_get(&bad).0, 400);
    assert_eq!(state(&r, "oa").get("authentication").and_then(|a| a.as_str()), Some("oauth_waiting_for_the_browser"));
    let (done, _, page) = browser_get(&loc);
    assert_eq!(done, 200, "{}", page);
    // The token is stored privately, and only there.
    let tok = r.cfg.join("oauth/oa.token.json");
    assert!(tok.exists());
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&tok).unwrap().permissions().mode() & 0o777, 0o600);
    let secret = nexdra_kernel::json::parse(&std::fs::read_to_string(&tok).unwrap()).unwrap().get("access_token").and_then(|t| t.as_str()).unwrap().to_string();
    for f in ["extensions/oa/extension.json", "mcp-servers.json"] {
        let t = std::fs::read_to_string(r.cfg.join(f)).unwrap_or_default();
        assert!(!t.contains(&secret), "{} holds the token", f);
    }
    // Check: the server is really started with the token; the continuation ("then activate") runs now.
    let c = r.ctl.sign_in(&obj(&[("server", s("oa")), ("step", s("check"))])).unwrap();
    assert_eq!(c.get("authentication").and_then(|a| a.as_str()), Some("verified"), "{}", nexdra_kernel::json::to_string(&c));
    assert_eq!(flag(&c, "activated"), Some(true));
    assert!(r.mgr.loaded_ids().contains(&"oa".to_string()));
    // A call renews the token first (it expires inside the margin) and the server accepts the new one.
    r.ctl.tool_allow(&r.agent, &obj(&[("server", s("oa")), ("tools", names(&["whoami"])), ("scope", s("global"))])).unwrap();
    let before = events(&r, "refreshed");
    assert!(r.exec.execute(&r.agent, "oa.whoami", &Value::obj(), None).is_ok());
    assert!(events(&r, "refreshed") > before, "the token was renewed before the call");
    assert_eq!(events(&r, "mcp_unauthorized"), 0, "the server never saw an old token");
    assert_eq!(events(&r, "token_refused"), 0);
    // Disconnect forgets the sign-in here and at the provider; the server stays installed but needs a new sign-in.
    let d = r.ctl.disconnect(&obj(&[("server", s("oa"))])).unwrap();
    assert_eq!(d.get("oauth").and_then(|o| o.get("revoked_at_provider")).and_then(|v| v.as_bool()), Some(true));
    assert!(!tok.exists());
    assert_eq!(events(&r, "revoked"), 1);
    assert_eq!(state(&r, "oa").get("authentication").and_then(|a| a.as_str()), Some("oauth_not_signed_in"));
    assert!(r.mgr.loaded_ids().is_empty());
}

#[test]
fn a_provider_that_refuses_the_pkce_verifier_signs_nobody_in() {
    let r = rig_with("oauth-bad", "NEXDRA_LC_TOKEN_11", Some(3600));
    r.ctl.install(&obj(&[("server", s("ob")), ("url", s(&r.url)), ("oauth", Value::Bool(true))])).unwrap();
    let b = r.ctl.sign_in(&obj(&[("server", s("ob")), ("step", s("begin"))])).unwrap();
    let url = b.get("authorize_url").and_then(|u| u.as_str()).unwrap().to_string();
    // The listener is given a code the provider never issued: the provider refuses it and nothing is stored.
    let (_, loc, _) = browser_get(&url);
    let forged = loc.replace("code=code-1", "code=code-99");
    assert_eq!(browser_get(&forged).0, 400);
    assert!(!r.cfg.join("oauth/ob.token.json").exists());
    assert!(r.mgr.loaded_ids().is_empty());
    // A server that is installed with OAuth and one with a token variable cannot be mixed.
    assert!(r.ctl.install(&obj(&[("server", s("ob2")), ("url", s(&r.url)), ("oauth", Value::Bool(true)), ("bearer_env", s("X_TOKEN"))])).is_err());
}

#[test]
fn a_target_can_be_checked_against_the_official_registry_and_the_answer_is_candidates_not_trust() {
    let r = rig("registry", "NEXDRA_LC_TOKEN_12");
    // the registry address comes from the person's own environment; here it is the local stand-in
    std::env::set_var("NEXDRA_MCP_REGISTRY_URL", &r.url.replace("/mcp", ""));
    let hit = r.ctl.discover(&obj(&[("query", s("github")), ("first_wave", Value::Bool(true)), ("registry", Value::Bool(true)), ("limit", Value::Num(1.0))])).unwrap();
    let reg = hit.get("registry").unwrap();
    assert_eq!(flag(reg, "reachable"), Some(true));
    let cand = &reg.get("candidates").unwrap().as_array().unwrap()[0];
    assert_eq!(cand.get("name").and_then(|n| n.as_str()), Some("io.example/github-mcp"));
    assert!(reg.get("status").and_then(|s| s.as_str()).unwrap().starts_with("candidate"));
    assert!(reg.get("note").and_then(|s| s.as_str()).unwrap().contains("Review the publisher"));
    // a name the registry does not list: adapter-required, said as such
    let none = r.ctl.discover(&obj(&[("query", s("Quantum Cooking Sous Vide")), ("registry", Value::Bool(true)), ("limit", Value::Num(1.0))])).unwrap();
    let none_reg = none.get("registry").unwrap();
    assert!(none_reg.get("status").and_then(|s| s.as_str()).unwrap_or("").starts_with("adapter-required") || none.get("results").unwrap().as_array().unwrap().is_empty());
    // unreachable registry: it does not claim that nothing exists
    std::env::set_var("NEXDRA_MCP_REGISTRY_URL", "http://127.0.0.1:1");
    let down = r.ctl.discover(&obj(&[("query", s("github")), ("registry", Value::Bool(true)), ("limit", Value::Num(1.0))])).unwrap();
    let dreg = down.get("registry").unwrap();
    assert_eq!(flag(dreg, "reachable"), Some(false));
    assert!(dreg.get("status").is_none(), "no verdict when the registry could not be asked");
    std::env::remove_var("NEXDRA_MCP_REGISTRY_URL");
}

#[test]
fn a_refresh_rereads_the_tools_of_a_running_server_and_says_which_allowances_stop_applying() {
    let r = rig("refresh", "NEXDRA_LC_TOKEN_13");
    r.ctl.install(&obj(&[("server", s("rf")), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_13"))])).unwrap();
    assert!(r.ctl.refresh(&obj(&[("server", s("rf"))])).is_err(), "a server that is not running is not refreshed");
    r.ctl.activate(&obj(&[("servers", names(&["rf"]))])).unwrap();
    r.ctl.tool_allow(&r.agent, &obj(&[("server", s("rf")), ("tools", names(&["read_file"])), ("scope", s("global"))])).unwrap();
    let same = r.ctl.refresh(&obj(&[("server", s("rf"))])).unwrap();
    assert_eq!(same.get("changes").unwrap().get("added").unwrap().as_array().unwrap().len(), 0, "nothing changed");
    assert!(same.get("allowances_no_longer_applying").unwrap().as_array().unwrap().is_empty());
    assert!(r.mgr.loaded_ids().contains(&"rf".to_string()));
    assert!(r.exec.execute(&r.agent, "rf.read_file", &Value::obj(), None).is_ok(), "the allowance still holds after an unchanged refresh");
    r.mgr.unload_all();
}

#[test]
fn a_server_that_changes_its_tools_is_noticed_and_old_allowances_for_changed_or_missing_tools_stop() {
    let r = rig_mode("evolve", "NEXDRA_LC_TOKEN_14", None, "evolve");
    r.ctl.install(&obj(&[("server", s("ev")), ("url", s(&r.url)), ("bearer_env", s("NEXDRA_LC_TOKEN_14"))])).unwrap();
    r.ctl.activate(&obj(&[("servers", names(&["ev"]))])).unwrap();
    r.ctl.tool_allow(&r.agent, &obj(&[("server", s("ev")), ("tools", names(&["read_file", "delete_file"])), ("scope", s("global"))])).unwrap();
    let call = |t: &str| r.exec.execute(&r.agent, &format!("ev.{}", t), &Value::obj(), None);
    assert!(call("read_file").is_ok() && call("delete_file").is_ok());
    let rf = r.ctl.refresh(&obj(&[("server", s("ev"))])).unwrap();
    let ch = rf.get("changes").unwrap();
    let list = |k: &str| ch.get(k).unwrap().as_array().unwrap().iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect::<Vec<_>>();
    assert_eq!((list("added"), list("removed"), list("schema_changed")), (vec!["brand_new".to_string()], vec!["delete_file".to_string()], vec!["read_file".to_string()]));
    let stale = rf.get("allowances_no_longer_applying").unwrap().as_array().unwrap().len();
    assert_eq!(stale, 2, "both earlier allowances are reported as no longer applying");
    r.asked.lock().unwrap().clear();
    assert!(matches!(call("read_file"), Err(ExecError::Denied(_))), "the changed tool is asked about again");
    assert!(matches!(call("brand_new"), Err(ExecError::Denied(_))), "a new tool has no permission");
    assert!(call("delete_file").is_err(), "a tool that no longer exists cannot be called");
    r.mgr.unload_all();
}

#[test]
fn the_lockdown_command_itself_revokes_the_standing_mcp_allowances_at_once() {
    let base = std::env::temp_dir().join(format!("nexdra-lockcmd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let gov = McpGovernance::new(&base, "/p", "s");
    let mk = |tool: &str, d| nexdra_extensions::mcp_policy::Rule {
        id: String::new(),
        server: "srv".into(),
        tool: Some(tool.into()),
        effect_group: None,
        decision: d,
        scope: nexdra_extensions::mcp_policy::Scope::Global,
        lifetime: nexdra_extensions::mcp_policy::Lifetime::Persistent,
        constraints: Default::default(),
        schema_hash: None,
        provenance: nexdra_extensions::mcp_policy::Provenance { by: "person".into(), at: 1, instruction: "t".into() },
        revoked_at: None,
    };
    use nexdra_extensions::mcp_policy::Decision;
    gov.policy.add(mk("a", Decision::Allow)).unwrap();
    gov.policy.add(mk("b", Decision::Deny)).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_nexdra-host")).args(["lockdown", "on", "--state"]).arg(&base).output().unwrap();
    let v = nexdra_kernel::json::parse(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert_eq!(v.get("mcp_allowances_revoked").and_then(|n| n.as_i64()), Some(1), "{}", String::from_utf8_lossy(&out.stdout));
    let rules = gov.policy.rules();
    assert!(rules.iter().find(|r| r.tool.as_deref() == Some("a")).unwrap().revoked_at.is_some());
    assert!(rules.iter().find(|r| r.tool.as_deref() == Some("b")).unwrap().revoked_at.is_none(), "a denial is not an allowance and stays");
}
