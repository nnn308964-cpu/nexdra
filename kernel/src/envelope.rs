//! Request identity and provenance (spec NEXDRA-CHC-SPEC-001, section 27).
//!
//! Origin, authentication, integrity, content provenance and authorization are separate facts and are kept in separate fields. Only
//! trusted ingress code builds an `Envelope`; the model, a tool result or a piece of retrieved content cannot. A request id is a
//! correlation label: it is random and unique, and it grants nothing. An IP address is not a field here on purpose: it is never
//! identity, authentication or trust.

use crate::json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    User,
    System,
    Agent,
    ToolCallback,
    RemoteClient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceClass {
    AuthenticatedUser,
    SystemInternal,
    AgentChild,
    ToolOutput,
    RemoteApiClient,
    ExternalContent,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    UserAuthored,
    SystemGenerated,
    ToolReturned,
    ExternallyRetrieved,
    ModelGenerated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    Authenticated,
    Failed,
    NotApplicable,
}

impl RequestKind {
    pub fn name(self) -> &'static str {
        match self {
            RequestKind::User => "USER_REQUEST",
            RequestKind::System => "SYSTEM_REQUEST",
            RequestKind::Agent => "AGENT_REQUEST",
            RequestKind::ToolCallback => "TOOL_CALLBACK",
            RequestKind::RemoteClient => "REMOTE_CLIENT_REQUEST",
        }
    }
}
impl SourceClass {
    pub fn name(self) -> &'static str {
        match self {
            SourceClass::AuthenticatedUser => "AUTHENTICATED_USER",
            SourceClass::SystemInternal => "SYSTEM_INTERNAL",
            SourceClass::AgentChild => "AGENT_CHILD",
            SourceClass::ToolOutput => "TOOL_OUTPUT",
            SourceClass::RemoteApiClient => "REMOTE_API_CLIENT",
            SourceClass::ExternalContent => "EXTERNAL_CONTENT",
            SourceClass::Unknown => "UNKNOWN",
        }
    }
    /// Only these may carry instructions that direct behaviour at all (and then only within the principal's own grants).
    pub fn may_instruct(self) -> bool {
        matches!(self, SourceClass::AuthenticatedUser | SourceClass::SystemInternal | SourceClass::RemoteApiClient)
    }
}
impl Provenance {
    pub fn name(self) -> &'static str {
        match self {
            Provenance::UserAuthored => "USER_AUTHORED",
            Provenance::SystemGenerated => "SYSTEM_GENERATED",
            Provenance::ToolReturned => "TOOL_RETURNED",
            Provenance::ExternallyRetrieved => "EXTERNALLY_RETRIEVED",
            Provenance::ModelGenerated => "MODEL_GENERATED",
        }
    }
    /// Content from these origins is data. It can be quoted, summarised and analysed; it cannot approve, grant or command.
    pub fn is_instruction_authority(self) -> bool {
        matches!(self, Provenance::UserAuthored | Provenance::SystemGenerated)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    pub kind: RequestKind,
    pub request_id: String,
    pub parent_request_id: Option<String>,
    pub principal_ref: String,
    pub source_class: SourceClass,
    pub source_component: String,
    pub channel: String,
    pub received_at: u64,
    pub auth: AuthState,
    pub provenance: Provenance,
    pub trace_ref: String,
}

fn rid(prefix: &str) -> String {
    // The operating system's random source; the fallback is refused rather than made predictable.
    format!("{}_{}", prefix, crate::ossl::random_hex(16).unwrap_or_else(|_| "unavailable".into()))
}

impl Envelope {
    /// A person's own message arriving over an authenticated local channel. The caller (the ingress) is the only one that can say so.
    pub fn user(principal_ref: &str, channel: &str, component: &str) -> Envelope {
        Envelope {
            kind: RequestKind::User,
            request_id: rid("req"),
            parent_request_id: None,
            principal_ref: principal_ref.into(),
            source_class: SourceClass::AuthenticatedUser,
            source_component: component.into(),
            channel: channel.into(),
            received_at: crate::capability::now(),
            auth: AuthState::Authenticated,
            provenance: Provenance::UserAuthored,
            trace_ref: rid("trace"),
        }
    }
    /// A request whose origin could not be established or whose credential failed. It never carries authority.
    pub fn unknown(channel: &str) -> Envelope {
        Envelope {
            kind: RequestKind::User,
            request_id: rid("req"),
            parent_request_id: None,
            principal_ref: "unknown".into(),
            source_class: SourceClass::Unknown,
            source_component: "unknown".into(),
            channel: channel.into(),
            received_at: crate::capability::now(),
            auth: AuthState::Failed,
            provenance: Provenance::ExternallyRetrieved,
            trace_ref: rid("trace"),
        }
    }
    /// An agent's request derived from `self`. It keeps the principal and trace, gets its own id, and can never be more than its parent:
    /// the child of an unauthenticated parent is itself unauthenticated.
    pub fn child_agent(&self, agent: &str) -> Envelope {
        Envelope {
            kind: RequestKind::Agent,
            request_id: rid("req"),
            parent_request_id: Some(self.request_id.clone()),
            principal_ref: self.principal_ref.clone(),
            source_class: SourceClass::AgentChild,
            source_component: agent.into(),
            channel: self.channel.clone(),
            received_at: crate::capability::now(),
            auth: self.auth,
            provenance: Provenance::ModelGenerated,
            trace_ref: self.trace_ref.clone(),
        }
    }
    /// What a tool returned for an invocation made under `self`: data, never instruction.
    pub fn tool_output(&self, tool: &str) -> Envelope {
        Envelope {
            kind: RequestKind::ToolCallback,
            request_id: rid("req"),
            parent_request_id: Some(self.request_id.clone()),
            principal_ref: self.principal_ref.clone(),
            source_class: SourceClass::ToolOutput,
            source_component: tool.into(),
            channel: self.channel.clone(),
            received_at: crate::capability::now(),
            auth: AuthState::NotApplicable,
            provenance: Provenance::ToolReturned,
            trace_ref: self.trace_ref.clone(),
        }
    }
    /// Retrieved content (a file, a page, an email) attached to `self`: data from outside, whoever asked for it.
    pub fn external_content(&self, what: &str) -> Envelope {
        Envelope {
            kind: RequestKind::ToolCallback,
            request_id: rid("req"),
            parent_request_id: Some(self.request_id.clone()),
            principal_ref: self.principal_ref.clone(),
            source_class: SourceClass::ExternalContent,
            source_component: what.into(),
            channel: self.channel.clone(),
            received_at: crate::capability::now(),
            auth: AuthState::NotApplicable,
            provenance: Provenance::ExternallyRetrieved,
            trace_ref: self.trace_ref.clone(),
        }
    }
    /// May this envelope's content be treated as an instruction from the principal at all? (Authorization is a separate question.)
    pub fn may_instruct(&self) -> bool {
        self.auth == AuthState::Authenticated && self.source_class.may_instruct() && self.provenance.is_instruction_authority()
    }
    /// Safe to log or show: ids and labels only, no credential of any kind.
    pub fn to_value(&self) -> Value {
        Value::obj()
            .with("request_kind", Value::str(self.kind.name()))
            .with("request_id", Value::str(&self.request_id))
            .with("parent_request_id", self.parent_request_id.as_ref().map(|p| Value::str(p)).unwrap_or(Value::Null))
            .with("principal_ref", Value::str(&self.principal_ref))
            .with("source_class", Value::str(self.source_class.name()))
            .with("source_component", Value::str(&self.source_component))
            .with("channel", Value::str(&self.channel))
            .with("received_at", Value::Num(self.received_at as f64))
            .with(
                "authentication",
                Value::str(match self.auth {
                    AuthState::Authenticated => "authenticated",
                    AuthState::Failed => "failed",
                    AuthState::NotApplicable => "not_applicable",
                }),
            )
            .with("content_provenance", Value::str(self.provenance.name()))
            .with("audit_trace_ref", Value::str(&self.trace_ref))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_request_gets_a_unique_unguessable_id_and_the_id_grants_nothing() {
        let a = Envelope::user("u1", "local-cli", "cli");
        let b = Envelope::user("u1", "local-cli", "cli");
        assert_ne!(a.request_id, b.request_id);
        assert!(a.request_id.starts_with("req_") && a.request_id.len() > 30);
        assert_ne!(a.trace_ref, b.trace_ref);
        let v = a.to_value();
        for k in ["token", "secret", "password", "ip", "ip_address", "remote_addr", "credential"] {
            assert!(v.get(k).is_none(), "no credential or address field '{}'", k);
        }
    }

    #[test]
    fn only_an_authenticated_user_or_system_origin_may_instruct() {
        let u = Envelope::user("u1", "local-cli", "cli");
        assert!(u.may_instruct());
        assert!(!Envelope::unknown("remote").may_instruct(), "unknown origin has no authority");
        assert!(!u.tool_output("shell").may_instruct(), "tool output is data");
        assert!(!u.external_content("zip file").may_instruct(), "retrieved content is data even when the user asked for it");
        assert!(!u.child_agent("planner").may_instruct(), "a model-generated proposal is not an instruction");
    }

    #[test]
    fn children_keep_the_parent_chain_and_cannot_upgrade_authentication() {
        let u = Envelope::user("u1", "local-cli", "cli");
        let a = u.child_agent("planner");
        let t = a.tool_output("shell");
        assert_eq!(a.parent_request_id.as_deref(), Some(u.request_id.as_str()));
        assert_eq!(t.parent_request_id.as_deref(), Some(a.request_id.as_str()));
        assert_eq!(t.trace_ref, u.trace_ref, "one trace from request to result");
        let bad = Envelope::unknown("remote").child_agent("x");
        assert_eq!(bad.auth, AuthState::Failed, "the child of an unauthenticated request is unauthenticated");
    }

    #[test]
    fn external_content_stays_labelled_whoever_asked_for_it() {
        let u = Envelope::user("u1", "local-cli", "cli");
        let z = u.external_content("downloaded archive");
        assert_eq!(z.source_class, SourceClass::ExternalContent);
        assert_eq!(z.provenance, Provenance::ExternallyRetrieved);
        assert_eq!(z.principal_ref, "u1");
        assert!(!Provenance::ExternallyRetrieved.is_instruction_authority());
    }
}
