//! UIRE destination handlers for Tool, Workflow and Administration.
//!
//! They are integrations with subsystems that already exist, not new registries and not intent engines:
//! - Tool and Workflow read the existing capability catalogue (the same one `discover` searches). A request is a candidate
//!   for a catalogue entry when its id or name appears in the request as whole words. Workflow covers the catalogue's
//!   `workflow` and `skill` kinds. Only AVAILABLE entries are candidates.
//! - Administration maps a request about the person's own settings to the existing slash command that manages them
//!   (/permission, /rules, /provider, /models, /allow, /mode, /deps). It is a HINT: nothing is changed, because every one of
//!   those commands needs the person's own action (and a reason, for permission changes).
//!
//! None of them executes anything or grants anything. A proposal is recorded in the intent log; the agent loop's own
//! discovery and permission engine remain what offers and gates tools.

use nexdra_tool_runtime::catalog::Catalog;
use nexdra_uire::{Destination, Handler, Intent, Match, Proposal, Resolution};
use std::sync::Arc;

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

fn contains_run(hay: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// A handler over the capability catalogue for one destination (`kinds` are the catalogue kinds it covers).
pub struct CatalogHandler {
    pub catalog: Arc<Catalog>,
    pub destination: Destination,
    pub kinds: &'static [&'static str],
}

impl CatalogHandler {
    pub fn tools(catalog: Arc<Catalog>) -> CatalogHandler {
        CatalogHandler { catalog, destination: Destination::Tool, kinds: &["tool"] }
    }
    pub fn workflows(catalog: Arc<Catalog>) -> CatalogHandler {
        CatalogHandler { catalog, destination: Destination::Workflow, kinds: &["workflow", "skill"] }
    }

    /// (kind, id, name, summary, available) for the covered kinds. Read-only metadata; nothing is loaded or started.
    fn entries(&self) -> Vec<(String, String, String, bool)> {
        let mut out = Vec::new();
        for kind in self.kinds {
            let v = self.catalog.search("", Some(kind), &[], None, 1, 200);
            for r in v.get("results").and_then(|r| r.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
                let s = |k: &str| r.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                out.push((s("kind"), s("id"), s("summary"), s("status") == "available"));
            }
        }
        out
    }
}

impl Handler for CatalogHandler {
    fn destination(&self) -> Destination {
        self.destination
    }

    fn candidates(&self, text: &str) -> Vec<Match> {
        let tw = words(text);
        let mut out = Vec::new();
        for (kind, id, summary, available) in self.entries() {
            if !available {
                continue;
            }
            let idw = words(&id);
            if !contains_run(&tw, &idw) {
                continue;
            }
            out.push(Match {
                kind,
                id: id.clone(),
                name: summary.chars().take(80).collect(),
                action: Some("load".into()),
                score: 8 + idw.len() as u32,
                why: format!("`{}` appears in the request", id),
            });
        }
        out
    }

    fn resolve(&self, intent: &Intent) -> Resolution {
        let Some(c) = &intent.candidate else { return Resolution::NeedInfo { what: vec![format!("which {} to use", self.destination.name())], proposal: None } };
        // The id comes from the catalogue, never from what the proposal says: an unknown id is NotMine.
        let Some((kind, id, summary, available)) = self.entries().into_iter().find(|(k, i, _, _)| i == &c.id && (c.kind.is_empty() || k == &c.kind)) else {
            return Resolution::NotMine;
        };
        if !available {
            return Resolution::Unavailable(format!("{}: `{}` is listed but not available right now", self.destination.name(), id));
        }
        Resolution::Resolved(Proposal {
            destination: self.destination,
            kind: kind.clone(),
            id: id.clone(),
            action: "load".into(),
            arguments: nexdra_kernel::json::Value::obj(),
            summary: format!("the request names {} `{}` ({}); the agent can load it with discovery", kind, id, summary.chars().take(100).collect::<String>()),
        })
    }
}

/// (id, slash command, what it does, subject words)
const ADMIN: &[(&str, &str, &str, &[&str])] = &[
    ("permission", "/permission", "show or change the permission mode (acs, traditional, hybrid)", &["permission", "permissions", "acs", "delegation", "delegations", "approval", "approvals"]),
    ("rules", "/rules", "show or change the permission rules", &["rule", "rules"]),
    ("provider", "/provider", "add a model provider and its key", &["provider", "providers", "key", "keys"]),
    ("models", "/models", "list and choose the model", &["model", "models"]),
    ("allow", "/allow", "set the allowed categories (traditional modes)", &["allow", "allowed", "categories"]),
    ("deps", "/deps", "check and install what Nexdra needs", &["dependency", "dependencies", "deps"]),
];
const ADMIN_VERBS: &[&str] = &["change", "set", "show", "list", "add", "remove", "enable", "disable", "switch", "configure", "grant", "revoke", "update", "edit", "open", "check"];
const ADMIN_MAX_WORDS: usize = 14;

/// Maps a short request about Nexdra's own settings to the slash command that manages them. A hint only.
pub struct AdminHandler;

impl Handler for AdminHandler {
    fn destination(&self) -> Destination {
        Destination::Administration
    }

    fn candidates(&self, text: &str) -> Vec<Match> {
        let tw = words(text);
        // Administration needs a subject word AND an administrative verb in a short request: a long request that merely
        // mentions "model" or "rules" (code, a spec, a question) is not about the person's settings.
        if tw.len() > ADMIN_MAX_WORDS || !tw.iter().any(|w| ADMIN_VERBS.contains(&w.as_str())) || text.contains('/') && text.trim_start().starts_with('/') {
            return vec![];
        }
        ADMIN
            .iter()
            .filter(|(_, _, _, subjects)| tw.iter().any(|w| subjects.contains(&w.as_str())))
            .map(|(id, cmd, what, _)| Match {
                kind: "command".into(),
                id: id.to_string(),
                name: format!("{}: {}", cmd, what),
                action: Some(cmd.to_string()),
                score: 6,
                why: "an administrative word and a settings subject appear together".into(),
            })
            .collect()
    }

    fn resolve(&self, intent: &Intent) -> Resolution {
        let Some(c) = &intent.candidate else { return Resolution::NeedInfo { what: vec!["which setting".into()], proposal: None } };
        let Some((id, cmd, what, _)) = ADMIN.iter().find(|(i, _, _, _)| *i == c.id) else { return Resolution::NotMine };
        Resolution::Resolved(Proposal {
            destination: Destination::Administration,
            kind: "command".into(),
            id: id.to_string(),
            action: cmd.to_string(),
            arguments: nexdra_kernel::json::Value::obj(),
            summary: format!("{}: {}", cmd, what),
        })
    }
}

/// Reasons from these handlers are for the intent log, not for the person (the request still goes to the model).
pub fn is_quiet_reason(reason: &str) -> bool {
    ["tool:", "workflow:", "administration:", "the proposed target is not registered"].iter().any(|p| reason.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_uire::{Route, Router};

    #[test]
    fn administration_needs_a_verb_a_subject_and_a_short_request() {
        let h = AdminHandler;
        assert_eq!(h.candidates("change the permission mode to hybrid")[0].id, "permission");
        assert_eq!(h.candidates("show my rules")[0].id, "rules");
        assert!(h.candidates("what is the permission model of unix?").is_empty(), "no administrative verb");
        assert!(h.candidates("change the model class so that it keeps the rules for the parser and also writes the provider output to a file named out.txt").is_empty(), "too long");
        assert!(h.candidates("hello").is_empty());
    }
    #[test]
    fn administration_resolves_only_ids_from_its_own_table_and_changes_nothing() {
        let h = AdminHandler;
        let mut i = Intent::new(Destination::Administration, "x", "");
        i.candidate = Some(nexdra_uire::Candidate { kind: "command".into(), id: "permission".into() });
        match h.resolve(&i) {
            Resolution::Resolved(p) => assert_eq!((p.action.as_str(), p.id.as_str()), ("/permission", "permission")),
            other => panic!("{:?}", other),
        }
        i.candidate = Some(nexdra_uire::Candidate { kind: "command".into(), id: "rm -rf".into() });
        assert!(matches!(h.resolve(&i), Resolution::NotMine));
    }
    #[test]
    fn the_router_proposes_the_admin_command_for_a_settings_request_and_converses_otherwise() {
        let mut r = Router::new(&[]);
        r.add_handler(Box::new(AdminHandler));
        match r.route("switch the permission mode", None).route {
            Route::Proposal(p) => assert_eq!(p.action, "/permission"),
            other => panic!("{:?}", other),
        }
        assert!(matches!(r.route("write a poem about rain", None).route, Route::Conversation));
    }
    #[test]
    fn tool_and_workflow_handlers_use_the_catalogue_and_ignore_unknown_ids() {
        use nexdra_tool_runtime::catalog::{CapabilitySource, Descriptor, Status};
        struct Src(&'static str, &'static str, bool);
        impl CapabilitySource for Src {
            fn kind(&self) -> &str {
                self.0
            }
            fn list(&self) -> Vec<Descriptor> {
                vec![Descriptor {
                    id: self.1.into(),
                    kind: self.0.into(),
                    name: self.1.into(),
                    version: "1".into(),
                    summary: format!("does {}", self.1),
                    tags: vec![],
                    source: "test".into(),
                    status: if self.2 { Status::Available } else { Status::Invalid("off".into()) },
                    requires: vec![],
                }]
            }
            fn inspect(&self, _id: &str) -> Result<nexdra_kernel::json::Value, String> {
                Err("n/a".into())
            }
            fn load(&self, _id: &str) -> Result<nexdra_tool_runtime::catalog::Bundle, String> {
                Err("n/a".into())
            }
        }
        let cat = Catalog::new();
        cat.add_source(Arc::new(Src("tool", "grep_files", true)));
        cat.add_source(Arc::new(Src("workflow", "release_notes", true)));
        cat.add_source(Arc::new(Src("skill", "pdf_tools", false)));
        let tools = CatalogHandler::tools(cat.clone());
        let wf = CatalogHandler::workflows(cat);
        assert_eq!(tools.candidates("please use grep files on the repo")[0].id, "grep_files");
        assert!(tools.candidates("search the repo").is_empty(), "whole-word match on the id, not a loose search");
        assert_eq!(wf.candidates("run the release notes workflow")[0].kind, "workflow");
        assert!(wf.candidates("use pdf tools").is_empty(), "an unavailable skill is not a candidate");
        let mut i = Intent::new(Destination::Tool, "x", "load");
        i.candidate = Some(nexdra_uire::Candidate { kind: "tool".into(), id: "made_up".into() });
        assert!(matches!(tools.resolve(&i), Resolution::NotMine));
        i.candidate = Some(nexdra_uire::Candidate { kind: "tool".into(), id: "grep_files".into() });
        assert!(matches!(tools.resolve(&i), Resolution::Resolved(_)));
        let mut j = Intent::new(Destination::Workflow, "x", "load");
        j.candidate = Some(nexdra_uire::Candidate { kind: "skill".into(), id: "pdf_tools".into() });
        assert!(matches!(wf.resolve(&j), Resolution::Unavailable(r) if r.starts_with("workflow:")));
    }
}
