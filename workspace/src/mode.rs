//! The autonomy mode: how much the model may do on its own in this workspace. Only the person sets it. It is stored on this device only
//! (each device decides for itself) and is enforced in the tool, not left to the model.
//!
//! * `suggest`   the model can read, search, simulate and propose plans; it cannot change anything.
//! * `ask`       (default) every change the model makes goes through the permission prompt.
//! * `auto_safe` ordinary in-workspace edits (create, update, link) run without a prompt. Deleting, moving or renaming files, plans with a
//!               permanent delete or many files, folder access and syncing are never automatic in any mode.

use crate::*;

pub const MODES: [&str; 3] = ["suggest", "ask", "auto_safe"];

/// What the model may still do in `suggest` mode.
pub const SUGGEST_ALLOWED: [&str; 30] = [
    "status",
    "types",
    "focus",
    "resolve",
    "check_design",
    "get",
    "list",
    "relations",
    "dependents",
    "events",
    "grants",
    "providers",
    "revisions",
    "check_file",
    "duplicates",
    "gc_blobs",
    "plan_create",
    "plan_get",
    "simulate",
    "search",
    "collection_members",
    "inbox_list",
    "inbox_suggest",
    "health",
    "portfolio",
    "attention",
    "context",
    "resume",
    "handover",
    "mode_get",
];
pub fn allowed_in_suggest(action: &str) -> bool {
    SUGGEST_ALLOWED.contains(&action) || action == "sync_status" || action == "read_content"
}

impl Workspace {
    pub fn mode(&self) -> String {
        match self.engine.get("mode") {
            Ok(Some(r)) if !r.deleted => r.body.get("mode").and_then(|x| x.as_str()).filter(|m| MODES.contains(m)).unwrap_or("ask").to_string(),
            _ => "ask".into(),
        }
    }
    pub fn mode_set(&self, actor: &Actor, mode: &str) -> Result<String, WsError> {
        if actor.kind != "user" {
            return Err(WsError::Refused("only the person can change how much the model may do on its own".into()));
        }
        if !MODES.contains(&mode) {
            return Err(WsError::Invalid(vec![format!("the mode is one of {}", MODES.join(", "))]));
        }
        let prev = self.engine.get("mode")?.map(|r| r.ver).unwrap_or(0);
        let before = self.mode();
        let ev = self.event(actor, "mode_set", &["mode"], "committed", Value::obj().with("from", Value::str(&before)).with("to", Value::str(mode)));
        self.commit(vec![NewRecord::new(NS_META, "mode", SRC, Value::obj().with("mode", Value::str(mode)).with("at", Value::Num(now() as f64))).id("mode").expect(prev), ev])?;
        if self.mode() != mode {
            return Err(WsError::Storage("the mode did not read back as set".into()));
        }
        Ok(before)
    }
}
