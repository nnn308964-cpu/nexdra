//! The router: fast path, interpretation (optional), trusted resolution, clarification.

use crate::contract::{Candidate, Destination, Intent, MAX_TEXT};
use crate::log;
use nexdra_kernel::json::Value;

/// A candidate target a handler found in its TRUSTED registry. `action` is a capability/operation id when one matched.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub action: Option<String>,
    pub score: u32,
    pub why: String,
}

/// A validated proposal for the existing execution subsystem. It is not an authorization and not an execution.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub destination: Destination,
    pub kind: String,
    pub id: String,
    pub action: String,
    pub arguments: Value,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Resolution {
    Resolved(Proposal),
    Ambiguous(Vec<Match>),
    NeedInfo {
        what: Vec<String>,
        proposal: Option<Proposal>,
    },
    Unavailable(String),
    /// The id/kind named is not something this handler's registry knows.
    NotMine,
}

/// Destination handler: an integration with an existing subsystem, not an intent engine.
pub trait Handler: Send + Sync {
    fn destination(&self) -> Destination;
    /// Deterministic matching of the request text against the handler's registry (names, aliases, descriptions).
    fn candidates(&self, text: &str) -> Vec<Match>;
    /// Trusted resolution of an intent: every id is checked against the registry; arguments are validated.
    fn resolve(&self, intent: &Intent) -> Resolution;
}

/// A model-backed (or any other) interpreter. It returns a PROPOSAL as JSON; the router parses it strictly and the
/// handler verifies it. A failure is reported, and routing continues deterministically where that is unambiguous.
pub trait Interpreter {
    fn interpret(&self, text: &str, candidates: &[(Destination, Vec<Match>)]) -> Result<Value, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    /// An explicit command: dispatched by its existing handler, no interpretation, no model.
    Command {
        name: String,
        args: String,
    },
    Proposal(Proposal),
    Clarify {
        question: String,
        options: Vec<Match>,
    },
    NeedInfo {
        what: Vec<String>,
        proposal: Option<Proposal>,
    },
    Unavailable {
        reason: String,
    },
    /// No registered target matched: an ordinary model conversation. Never a guessed route.
    Conversation,
}

#[derive(Debug, Clone)]
pub struct Routed {
    pub route: Route,
    pub correlation_id: String,
    pub fast_path: bool,
    pub used_interpreter: bool,
    pub interpreter_error: Option<String>,
    pub events: Vec<(String, Value)>,
}

pub struct Router {
    handlers: Vec<Box<dyn Handler>>,
    commands: Vec<String>,
}

impl Router {
    pub fn new(commands: &[&str]) -> Router {
        Router { handlers: vec![], commands: commands.iter().map(|c| c.to_string()).collect() }
    }

    pub fn add_handler(&mut self, h: Box<dyn Handler>) {
        self.handlers.retain(|x| x.destination() != h.destination());
        self.handlers.push(h);
    }

    pub fn destinations(&self) -> Vec<Destination> {
        self.handlers.iter().map(|h| h.destination()).collect()
    }

    pub fn commands(&self) -> &[String] {
        &self.commands
    }

    fn handler(&self, d: Destination) -> Option<&dyn Handler> {
        self.handlers.iter().find(|h| h.destination() == d).map(|b| b.as_ref())
    }

    pub fn route(&self, text: &str, interpreter: Option<&dyn Interpreter>) -> Routed {
        let cor = log::correlation_id();
        let mut ev: Vec<(String, Value)> = vec![("intent.received".into(), Value::obj().with("chars", Value::Num(text.chars().count() as f64)))];
        let done = |route: Route, fast: bool, used: bool, err: Option<String>, mut ev: Vec<(String, Value)>| {
            ev.push(("intent.route_selected".into(), Value::obj().with("route", Value::str(route_name(&route)))));
            Routed { route, correlation_id: cor.clone(), fast_path: fast, used_interpreter: used, interpreter_error: err, events: ev }
        };
        let t = text.trim();
        if t.chars().count() > MAX_TEXT {
            return done(Route::Unavailable { reason: format!("the request is longer than {} characters", MAX_TEXT) }, false, false, None, ev);
        }
        // 1. Deterministic fast path: an explicit command is never interpreted.
        if let Some(rest) = t.strip_prefix('/') {
            let (name, args) = match rest.split_once(char::is_whitespace) {
                Some((n, a)) => (n, a.trim()),
                None => (rest, ""),
            };
            if !name.is_empty() && self.commands.iter().any(|c| c.trim_start_matches('/') == name) {
                ev.push(("intent.classified".into(), Value::obj().with("type", Value::str("command"))));
                return done(Route::Command { name: name.to_string(), args: args.to_string() }, true, false, None, ev);
            }
        }
        // 2. Trusted candidate retrieval from every handler's registry.
        let cands: Vec<(Destination, Vec<Match>)> = self.handlers.iter().map(|h| (h.destination(), h.candidates(t))).filter(|(_, m)| !m.is_empty()).collect();
        ev.push(("intent.candidates_found".into(), Value::obj().with("count", Value::Num(cands.iter().map(|(_, m)| m.len()).sum::<usize>() as f64))));
        // 3. Optional interpretation: a proposal, validated strictly, then resolved by trusted code.
        let mut ierr = None;
        let mut used = false;
        if let Some(i) = interpreter {
            used = true;
            match i.interpret(t, &cands).and_then(|v| Intent::from_json(&v)) {
                Ok(intent) => {
                    ev.push(("intent.classified".into(), Value::obj().with("type", Value::str(&intent.intent_type)).with("destination", Value::str(intent.destination.name()))));
                    ev.push((
                        "intent.resolution_proposed".into(),
                        Value::obj().with("action", Value::str(&intent.action)).with("candidate", intent.candidate.as_ref().map(|c| Value::str(&c.id)).unwrap_or(Value::Null)),
                    ));
                    let route = self.resolve_intent(&intent, &mut ev);
                    return done(route, false, true, None, ev);
                }
                Err(e) => {
                    ev.push(("intent.interpretation_failed".into(), Value::obj().with("error", Value::str(&e.chars().take(200).collect::<String>()))));
                    ierr = Some(e);
                }
            }
        }
        // 4. Deterministic routing from the candidates (also the fallback when interpretation is unavailable).
        let route = self.deterministic(&cands, &mut ev, ierr.is_some());
        done(route, false, used, ierr, ev)
    }

    fn deterministic(&self, cands: &[(Destination, Vec<Match>)], ev: &mut Vec<(String, Value)>, ai_failed: bool) -> Route {
        let mut all: Vec<(Destination, &Match)> = cands.iter().flat_map(|(d, m)| m.iter().map(move |x| (*d, x))).collect();
        if all.is_empty() {
            ev.push(("intent.classified".into(), Value::obj().with("type", Value::str("conversation"))));
            return Route::Conversation;
        }
        all.sort_by_key(|(_, m)| std::cmp::Reverse(m.score));
        let top = all[0].1.score;
        let tied: Vec<&(Destination, &Match)> = all.iter().filter(|(_, m)| m.score == top).collect();
        let mut distinct: Vec<&Match> = Vec::new();
        for (_, m) in &tied {
            if !distinct.iter().any(|d| d.kind == m.kind && d.id == m.id) {
                distinct.push(m);
            }
        }
        if distinct.len() > 1 {
            ev.push(("intent.ambiguous".into(), Value::obj().with("options", Value::Num(distinct.len() as f64))));
            ev.push(("intent.clarification_required".into(), Value::obj().with("ai_unavailable", Value::Bool(ai_failed))));
            return Route::Clarify { question: "More than one target matches. Which one do you mean?".into(), options: distinct.into_iter().cloned().collect() };
        }
        let (dest, m) = (tied[0].0, tied[0].1);
        let mut intent = Intent::new(dest, "deterministic_match", m.action.as_deref().unwrap_or(""));
        intent.candidate = Some(Candidate { kind: m.kind.clone(), id: m.id.clone() });
        intent.reason_summary = m.why.clone();
        ev.push(("intent.classified".into(), Value::obj().with("type", Value::str("deterministic_match")).with("destination", Value::str(dest.name()))));
        self.resolve_intent(&intent, ev)
    }

    fn resolve_intent(&self, intent: &Intent, ev: &mut Vec<(String, Value)>) -> Route {
        if intent.destination == Destination::Conversation {
            return Route::Conversation;
        }
        let Some(h) = self.handler(intent.destination) else {
            return Route::Unavailable { reason: format!("no handler is registered for destination `{}`", intent.destination.name()) };
        };
        match h.resolve(intent) {
            Resolution::Resolved(p) => {
                if intent.requires_clarification || !intent.missing_information.is_empty() {
                    ev.push(("intent.clarification_required".into(), Value::Null));
                    return Route::NeedInfo { what: intent.missing_information.clone(), proposal: Some(p) };
                }
                ev.push(("intent.resolved".into(), Value::obj().with("kind", Value::str(&p.kind)).with("id", Value::str(&p.id)).with("action", Value::str(&p.action))));
                Route::Proposal(p)
            }
            Resolution::Ambiguous(options) => {
                ev.push(("intent.ambiguous".into(), Value::obj().with("options", Value::Num(options.len() as f64))));
                ev.push(("intent.clarification_required".into(), Value::Null));
                Route::Clarify { question: "More than one target matches. Which one do you mean?".into(), options }
            }
            Resolution::NeedInfo { what, proposal } => {
                ev.push(("intent.clarification_required".into(), Value::obj().with("missing", Value::Num(what.len() as f64))));
                Route::NeedInfo { what, proposal }
            }
            Resolution::Unavailable(reason) => Route::Unavailable { reason },
            Resolution::NotMine => Route::Unavailable { reason: "the proposed target is not registered; nothing was invented or executed".into() },
        }
    }
}

pub fn route_name(r: &Route) -> &'static str {
    match r {
        Route::Command { .. } => "command",
        Route::Proposal(_) => "proposal",
        Route::Clarify { .. } => "clarify",
        Route::NeedInfo { .. } => "need_info",
        Route::Unavailable { .. } => "unavailable",
        Route::Conversation => "conversation",
    }
}

/// Writes the events of one routing to the intent log (references only).
pub fn record(state: &std::path::Path, conversation: &str, r: &Routed) {
    for (name, data) in &r.events {
        log::record(state, conversation, &r.correlation_id, name, data.clone());
    }
}
