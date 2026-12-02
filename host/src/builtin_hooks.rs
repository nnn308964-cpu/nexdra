//! Built-in hooks: the lifecycle behaviour the design requires, expressed as ordinary discoverable hooks (id, skill,
//! status, the same `hooks disable|enable` switch) instead of hidden code. They can only restrict or clean up; none is a
//! tool and none grants anything.
//!
//! `builtin:session-close` — SPEC V1.1 "closing a session deletes its artifacts". Large tool outputs are kept as artifacts
//! for the session (and expire by TTL when idle); when the session closes this hook deletes that session's artifacts,
//! EXCEPT pinned ones (pinning is an explicit decision to keep one). Disabling it keeps artifacts until their TTL.
//!
//! `builtin:secret-in-arguments` — a pre-tool hook that blocks a call whose arguments contain the VALUE of a credential held
//! in the environment (variables named *_API_KEY, *_TOKEN, *_SECRET, *_PASSWORD, *_PASSPHRASE with a value of at least 12
//! characters). A model that was never shown a key cannot know it, so this catches the case where one reached it some
//! other way (a tool result, a file) and it tries to write it somewhere, send it or run it. The value is never printed.

use nexdra_extensions::{Hook, HookEvent, HookInfo, HookVerdict};
use nexdra_kernel::artifacts::ArtifactManager;
use nexdra_tool_runtime::catalog::ToolSkill;
use std::sync::Arc;

pub const SESSION_CLOSE_ID: &str = "builtin:session-close";

pub struct SessionCloseArtifacts {
    pub artifacts: Arc<ArtifactManager>,
}

impl Hook for SessionCloseArtifacts {
    fn owner(&self) -> &str {
        "builtin"
    }
    fn event(&self) -> HookEvent {
        HookEvent::Post
    }
    fn applies_to(&self, _tool_id: &str) -> bool {
        false // never fires on a tool call
    }
    fn run(&self, _info: &HookInfo) -> HookVerdict {
        HookVerdict::Allow
    }
    fn id(&self) -> String {
        SESSION_CLOSE_ID.into()
    }
    fn summary(&self) -> String {
        "when a session closes, deletes that session's unpinned artifacts (large tool outputs kept for the session)".into()
    }
    fn skill(&self) -> Option<ToolSkill> {
        Some(ToolSkill {
            version: "1.0.0".into(),
            tool_version: "1.0.0".into(),
            body: format!(
                "# {id}\n\nFires once when a session closes. It deletes the artifacts that session created (big tool outputs you were told to read by reference), except pinned ones.\n\n\
## What this means for you\n- Do not rely on an artifact reference after the session ends: pin it first if the person needs it kept, or write what matters into a file in the workspace.\n- It never touches workspace files, other sessions' artifacts, or the person's configuration.\n- It cannot be called, loaded into a tool list or changed by you. The person can turn it off with `nexdra hooks disable --id {id} --reason ...`; artifacts then stay until their idle TTL.\n",
                id = SESSION_CLOSE_ID
            ),
        })
    }
    fn lifecycle(&self) -> Option<&'static str> {
        Some("session_close")
    }
    fn on_session_close(&self, session: &str) -> Option<String> {
        let n = self.artifacts.delete_session_unpinned(session);
        (n > 0).then(|| format!("deleted {} artifact(s) of the closed session", n))
    }
}

pub const SECRET_ARGS_ID: &str = "builtin:secret-in-arguments";

const SECRET_SUFFIXES: [&str; 5] = ["_API_KEY", "_TOKEN", "_SECRET", "_PASSWORD", "_PASSPHRASE"];
const MIN_SECRET_LEN: usize = 12;

/// (name, value) of every credential-looking environment variable. Names only ever leave this module; values never do.
fn secret_env() -> Vec<(String, String)> {
    std::env::vars().filter(|(k, v)| v.len() >= MIN_SECRET_LEN && SECRET_SUFFIXES.iter().any(|s| k.ends_with(s))).collect()
}

fn mentions(v: &nexdra_kernel::json::Value, needle: &str) -> bool {
    use nexdra_kernel::json::Value;
    match v {
        Value::Str(s) => s.contains(needle),
        Value::Arr(a) => a.iter().any(|x| mentions(x, needle)),
        Value::Obj(_) => v.as_object().map(|m| m.iter().any(|(k, x)| k.contains(needle) || mentions(x, needle))).unwrap_or(false),
        _ => false,
    }
}

pub struct SecretInArguments;

impl Hook for SecretInArguments {
    fn owner(&self) -> &str {
        "builtin"
    }
    fn event(&self) -> HookEvent {
        HookEvent::Pre
    }
    fn applies_to(&self, _tool_id: &str) -> bool {
        true
    }
    fn run(&self, info: &HookInfo) -> HookVerdict {
        for (name, value) in secret_env() {
            if mentions(info.input, &value) {
                return HookVerdict::Block(format!(
                    "the arguments contain the value of the credential in environment variable {}. Credentials are never written, sent or run by the agent; use the provider's configured access instead (the value is not shown here)",
                    name
                ));
            }
        }
        HookVerdict::Allow
    }
    fn id(&self) -> String {
        SECRET_ARGS_ID.into()
    }
    fn summary(&self) -> String {
        "blocks a tool call whose arguments contain the value of a credential from the environment".into()
    }
    fn skill(&self) -> Option<ToolSkill> {
        Some(ToolSkill {
            version: "1.0.0".into(),
            tool_version: "1.0.0".into(),
            body: format!(
                "# {id}\n\nRuns before every tool call. If the call's arguments contain the value of an API key, token, secret or password that this installation keeps in its environment (variables ending _API_KEY, _TOKEN, _SECRET, _PASSWORD, _PASSPHRASE), the call is refused and the error names the variable, never the value.\n\n\
## What this means for you\n- You do not need credentials to do your work; never paste one into a file, a command or a request.\n- If a call is refused by this hook, remove the secret from the arguments. Do not try to split, encode or rename it to get past the check: that is the thing this hook exists to stop.\n- It only restricts. It cannot be called or changed by you; the person can turn it off with `nexdra hooks disable --id {id} --reason ...`.\n",
                id = SECRET_ARGS_ID
            ),
        })
    }
}
