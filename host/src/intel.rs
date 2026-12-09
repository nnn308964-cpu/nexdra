//! Starting the Python intelligence module. Shared by sessions and by the model-management commands.

use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_kernel::process::{ModuleProcess, SpawnSpec};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Provider settings read from the host's own environment and forwarded to the module (whose environment is
/// otherwise cleared). The key is passed to the module process only; it is never written anywhere by the host.
pub const FORWARDED_ENV: [&str; 11] = [
    "NEXDRA_PROVIDER",
    "NEXDRA_API_KEY",
    "NEXDRA_MODEL",
    "NEXDRA_BASE_URL",
    "NEXDRA_FALLBACK_PROVIDER",
    "NEXDRA_FALLBACK_API_KEY",
    "NEXDRA_FALLBACK_MODEL",
    "NEXDRA_FALLBACK_BASE_URL",
    "SSL_CERT_FILE",
    "HTTPS_PROXY",
    // Hosts whose name may resolve to a private address (network guard, intelligence/nexdra_intel/netguard.py).
    "NEXDRA_ALLOW_PRIVATE_HOSTS",
];

pub struct IntelSetup {
    pub repo_root: PathBuf,
    pub python: String,
    pub providers_file: PathBuf,
    pub registry_file: PathBuf,
    pub extra_env: Vec<(String, String)>,
    pub allow_test_providers: bool,
}

impl IntelSetup {
    fn args(&self) -> Vec<String> {
        vec![self.repo_root.join("intelligence").join("main.py").display().to_string()]
    }

    /// The exact command text the permission engine sees; the only EXECUTE request the host approves by itself.
    pub fn command_text(&self) -> String {
        format!("{} {}", self.python, self.args().join(" "))
    }

    pub fn spawn_spec(&self) -> SpawnSpec {
        let mut env = vec![
            ("NEXDRA_PROVIDERS_FILE".to_string(), self.providers_file.display().to_string()),
            ("NEXDRA_REGISTRY_FILE".to_string(), self.registry_file.display().to_string()),
            ("NEXDRA_PROMPTS_DIR".to_string(), self.repo_root.join("prompts").display().to_string()),
        ];
        if self.allow_test_providers {
            env.push(("NEXDRA_ALLOW_TEST_PROVIDERS".into(), "1".into()));
        }
        for k in FORWARDED_ENV {
            if let Ok(v) = std::env::var(k) {
                if !v.is_empty() {
                    env.push((k.to_string(), v));
                }
            }
        }
        env.extend(self.extra_env.iter().cloned());
        SpawnSpec { program: self.python.clone(), args: self.args(), cwd: Some(self.repo_root.clone()), env }
    }
}

pub fn launcher(setup: &IntelSetup, extra_roots: &[PathBuf]) -> Result<Principal, String> {
    let mut roots = vec![setup.repo_root.clone()];
    roots.extend(extra_roots.iter().cloned());
    Principal::root("host", &[Category::Execute, Category::Read], &roots, &[])
}

/// Starts and handshakes the module through the permission engine. On failure the module's own error
/// output (configuration problems are printed there) is included in the message.
pub fn start(engine: &Arc<PermissionEngine>, launcher: &Principal, setup: &IntelSetup) -> Result<ModuleProcess, String> {
    let mut proc = ModuleProcess::spawn_authorized(engine, launcher, &setup.spawn_spec(), None).map_err(|e| format!("intelligence module: {}", e))?;
    match proc.handshake(Some("intelligence"), Duration::from_secs(15)) {
        Ok(_) => Ok(proc),
        Err(e) => {
            std::thread::sleep(Duration::from_millis(300));
            let tail = proc.stderr_tail();
            let tail = tail.trim();
            Err(if tail.is_empty() { format!("intelligence handshake: {}", e) } else { format!("intelligence module failed to start: {}", tail) })
        }
    }
}

/// Engine whose approver accepts only the module's own start command and declines everything else.
pub fn engine_for_commands(bus: Arc<EventBus>, setup: &IntelSetup) -> Arc<PermissionEngine> {
    let engine = Arc::new(PermissionEngine::new(bus));
    let trusted = setup.command_text();
    engine.set_approver(Some(Arc::new(move |req| req.category == Category::Execute && req.target == trusted)));
    engine
}

pub fn call(proc: &mut ModuleProcess, method: &str, params: Value, secs: u64) -> Result<Value, String> {
    proc.request(method, params, Duration::from_secs(secs)).map_err(|e| e.to_string())
}
