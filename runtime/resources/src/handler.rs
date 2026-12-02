//! The RAL routing handler inside UIRE (NOT a separate intent engine): it consumes the shared intent, matches against
//! the trusted registry, picks the capability from the validated specification, validates required inputs and returns a
//! proposal. Authorization and execution happen later in the Executor and Broker.

use crate::registry::Registry;
use nexdra_kernel::json::Value;
use nexdra_tool_runtime::schema;
use nexdra_uire::{Destination, Handler, Intent, Match, Proposal, Resolution};
use std::sync::{Arc, Mutex};

pub struct RalHandler {
    pub registry: Arc<Mutex<Registry>>,
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

fn stem(w: &str) -> &str {
    w.strip_suffix('s').unwrap_or(w)
}

impl Handler for RalHandler {
    fn destination(&self) -> Destination {
        Destination::Ral
    }

    /// A resource is a candidate when its id, name or alias appears as whole word(s) in the request. If the resource has
    /// a specification, the capability whose id words all appear is attached (more specific = higher score).
    fn candidates(&self, text: &str) -> Vec<Match> {
        let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let tw = words(text);
        let mut out = Vec::new();
        for r in reg.list() {
            let mut names: Vec<&str> = vec![r.id.as_str(), r.name.as_str()];
            names.extend(r.aliases.iter().map(|a| a.as_str()));
            let hit = names.iter().find(|n| {
                let nw = words(n);
                !nw.is_empty() && nw.windows(nw.len()).any(|w| w == nw.as_slice()) && tw.windows(nw.len()).any(|w| w == nw.as_slice())
            });
            let Some(hit) = hit else { continue };
            let mut action = None;
            let mut score = 10;
            if let Some(s) = reg.spec(&r.id) {
                let mut best: Option<(&str, usize)> = None;
                for c in &s.capabilities {
                    let cw: Vec<&str> = c.id.split('_').collect();
                    let n = cw.iter().filter(|w| tw.iter().any(|t| stem(t) == stem(w))).count();
                    if n >= 1 && n == cw.len() && best.map(|b| n > b.1).unwrap_or(true) {
                        best = Some((c.id.as_str(), n));
                    }
                }
                if let Some((c, n)) = best {
                    action = Some(c.to_string());
                    score += 5 * n as u32;
                }
            }
            out.push(Match { kind: "resource".into(), id: r.id.clone(), name: r.name.clone(), action, score, why: format!("`{}` appears in the request", hit) });
        }
        out
    }

    fn resolve(&self, intent: &Intent) -> Resolution {
        let reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = &intent.candidate else { return Resolution::NeedInfo { what: vec!["which resource to use".into()], proposal: None } };
        // the id (or name/alias) is looked up in the trusted registry; what the model wrote is only a key
        let found = match reg.get(&c.id) {
            Some(r) => vec![r],
            None => reg.find(&c.id),
        };
        let r = match found.as_slice() {
            [] => return Resolution::NotMine,
            [one] => *one,
            many => {
                return Resolution::Ambiguous(
                    many.iter().map(|r| Match { kind: "resource".into(), id: r.id.clone(), name: r.name.clone(), action: None, score: 10, why: "name or alias matches".into() }).collect(),
                )
            }
        };
        if r.status != crate::model::Status::Active {
            let missing = match r.status {
                crate::model::Status::SpecificationRequired => " Provide how to use it (resource usage set) or discover it, then review and activate it.",
                crate::model::Status::SpecificationValidated => " Review its specification and make sure an adapter exists for it.",
                _ => "",
            };
            return Resolution::Unavailable(format!("resource `{}` is not usable: {} ({}).{}", r.id, r.status.name(), r.status_reason, missing));
        }
        let Some(spec) = reg.spec(&r.id) else { return Resolution::Unavailable(format!("resource `{}` has no usage specification", r.id)) };
        let action = if intent.action.is_empty() { None } else { Some(intent.action.as_str()) };
        let Some(action) = action else {
            return Resolution::NeedInfo { what: vec![format!("which operation of `{}` ({})", r.id, spec.capabilities.iter().map(|c| c.id.as_str()).collect::<Vec<_>>().join(", "))], proposal: None };
        };
        let Some(cap) = spec.cap(action) else {
            return Resolution::Unavailable(format!(
                "`{}` is not an operation of resource `{}` (available: {})",
                action,
                r.id,
                spec.capabilities.iter().map(|c| c.id.as_str()).collect::<Vec<_>>().join(", ")
            ));
        };
        let proposal = Proposal {
            destination: Destination::Ral,
            kind: "resource".into(),
            id: r.id.clone(),
            action: cap.id.clone(),
            arguments: intent.arguments.clone(),
            summary: format!("use `{}` on {} (effect: {}); tool `{}`", cap.id, r.name, cap.effect.name(), crate::tool::tool_id(&r.id, &cap.id)),
        };
        // required inputs: the schema validator tells us what is missing; report it instead of calling with a hole
        let mut missing: Vec<String> = Vec::new();
        if let Some(req) = cap.input_schema.get("required").and_then(|x| x.as_array()) {
            for k in req.iter().filter_map(|x| x.as_str()) {
                if intent.arguments.get(k).is_none() {
                    missing.push(k.to_string());
                }
            }
        }
        if !missing.is_empty() {
            return Resolution::NeedInfo { what: missing, proposal: Some(proposal) };
        }
        if let Err(e) = schema::validate(&cap.input_schema, &intent.arguments) {
            return Resolution::NeedInfo { what: vec![format!("valid arguments ({})", e)], proposal: Some(proposal) };
        }
        let _: &Value = &intent.arguments;
        Resolution::Resolved(proposal)
    }
}
