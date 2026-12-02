//! RAL data contracts: resource, lifecycle, usage specification. Strict (de)serialization with bounds.

use nexdra_kernel::json::Value;
use nexdra_tool_runtime::schema;

pub const SCHEMA_VERSION: u64 = 1;
pub const MAX_CAPS: usize = 64;
pub const MAX_TEXT: usize = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Registered,
    SpecificationRequired,
    SpecificationAcquired,
    SpecificationValidated,
    AdapterResolved,
    CapabilitiesMapped,
    PoliciesEvaluated,
    Ready,
    Active,
    Disabled,
    Unavailable,
    Invalid,
    NeedsRevalidation,
    Revoked,
    Failed,
}

const ALL: [(Status, &str); 15] = [
    (Status::Registered, "REGISTERED"),
    (Status::SpecificationRequired, "SPECIFICATION_REQUIRED"),
    (Status::SpecificationAcquired, "SPECIFICATION_ACQUIRED"),
    (Status::SpecificationValidated, "SPECIFICATION_VALIDATED"),
    (Status::AdapterResolved, "ADAPTER_RESOLVED"),
    (Status::CapabilitiesMapped, "CAPABILITIES_MAPPED"),
    (Status::PoliciesEvaluated, "POLICIES_EVALUATED"),
    (Status::Ready, "READY"),
    (Status::Active, "ACTIVE"),
    (Status::Disabled, "DISABLED"),
    (Status::Unavailable, "UNAVAILABLE"),
    (Status::Invalid, "INVALID"),
    (Status::NeedsRevalidation, "NEEDS_REVALIDATION"),
    (Status::Revoked, "REVOKED"),
    (Status::Failed, "FAILED"),
];

impl Status {
    pub fn name(self) -> &'static str {
        ALL.iter().find(|(s, _)| *s == self).map(|(_, n)| *n).unwrap_or("?")
    }
    pub fn parse(s: &str) -> Option<Status> {
        ALL.iter().find(|(_, n)| *n == s).map(|(st, _)| *st)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effect {
    ReadOnly,
    Write,
    ExternalSideEffect,
    Destructive,
}

impl Effect {
    pub fn name(self) -> &'static str {
        match self {
            Effect::ReadOnly => "read_only",
            Effect::Write => "write",
            Effect::ExternalSideEffect => "external_side_effect",
            Effect::Destructive => "destructive",
        }
    }
    pub fn parse(s: &str) -> Option<Effect> {
        Some(match s {
            "read_only" => Effect::ReadOnly,
            "write" => Effect::Write,
            "external_side_effect" => Effect::ExternalSideEffect,
            "destructive" => Effect::Destructive,
            _ => return None,
        })
    }
}

pub const AUTH_METHODS: [&str; 7] = ["none", "api_key", "password", "oauth", "ssh_key", "certificate", "custom"];
pub const SENSITIVITY: [&str; 4] = ["public", "internal", "confidential", "secret"];
pub const SOURCE_TYPES: [&str; 5] = ["user_defined", "openapi", "documentation", "adapter_manifest", "mcp"];

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 24 && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn valid_cap_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.starts_with(|c: char| c.is_ascii_lowercase()) && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

pub fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control() || *c == ' ').take(max).collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Capability {
    pub id: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub effect: Effect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageSpec {
    pub version: u64,
    pub resource_id: String,
    pub source_type: String,
    pub source_reference: Option<String>,
    pub retrieved_at: u64,
    pub description: String,
    pub auth_method: String,
    pub capabilities: Vec<Capability>,
    pub constraints: Vec<String>,
    /// Things the extraction could not establish. A spec with assumptions is not "verified".
    pub assumptions: Vec<String>,
    /// pending | validated | invalid
    pub validation: String,
    pub issues: Vec<String>,
    /// The person inspected (and, if needed, corrected) this specification and accepted it.
    pub user_reviewed: bool,
}

impl UsageSpec {
    pub fn cap(&self, id: &str) -> Option<&Capability> {
        self.capabilities.iter().find(|c| c.id == id)
    }

    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("schema_version", Value::Num(SCHEMA_VERSION as f64))
            .with("version", Value::Num(self.version as f64))
            .with("resource_id", Value::str(&self.resource_id))
            .with(
                "source",
                Value::obj()
                    .with("type", Value::str(&self.source_type))
                    .with("reference", self.source_reference.as_ref().map(|r| Value::str(r)).unwrap_or(Value::Null))
                    .with("retrieved_at", Value::Num(self.retrieved_at as f64)),
            )
            .with("description", Value::str(&self.description))
            .with("authentication", Value::obj().with("method", Value::str(&self.auth_method)).with("secret_exposure", Value::str("never")))
            .with(
                "capabilities",
                Value::Arr(
                    self.capabilities
                        .iter()
                        .map(|c| {
                            Value::obj()
                                .with("id", Value::str(&c.id))
                                .with("description", Value::str(&c.description))
                                .with("input_schema", c.input_schema.clone())
                                .with("output_schema", c.output_schema.clone())
                                .with("effect", Value::str(c.effect.name()))
                        })
                        .collect(),
                ),
            )
            .with("constraints", Value::Arr(self.constraints.iter().map(|c| Value::str(c)).collect()))
            .with("assumptions", Value::Arr(self.assumptions.iter().map(|c| Value::str(c)).collect()))
            .with(
                "validation",
                Value::obj()
                    .with("status", Value::str(&self.validation))
                    .with("issues", Value::Arr(self.issues.iter().map(|c| Value::str(c)).collect()))
                    .with("user_reviewed", Value::Bool(self.user_reviewed)),
            )
    }

    /// Strict parse. Accepts only what this build understands; the result is NOT validated (see `validate`).
    pub fn from_json(v: &Value) -> Result<UsageSpec, String> {
        match v.get("schema_version") {
            Some(Value::Num(n)) if *n == SCHEMA_VERSION as f64 => {}
            _ => return Err("usage specification schema_version must be 1".into()),
        }
        let s = |x: Option<&Value>| x.and_then(|y| y.as_str()).unwrap_or("").to_string();
        let src = v.get("source");
        let auth = v.get("authentication");
        if let Some(a) = auth {
            if let Some(e) = a.get("secret_exposure").and_then(|x| x.as_str()) {
                if e != "never" {
                    return Err("authentication.secret_exposure must be `never`".into());
                }
            }
        }
        let caps_v = v.get("capabilities").and_then(|c| c.as_array()).ok_or("capabilities must be an array")?;
        if caps_v.len() > MAX_CAPS {
            return Err(format!("more than {} capabilities", MAX_CAPS));
        }
        let mut capabilities = Vec::new();
        for c in caps_v {
            let eff = s(c.get("effect"));
            capabilities.push(Capability {
                id: s(c.get("id")),
                description: clean(&s(c.get("description")), MAX_TEXT),
                input_schema: c.get("input_schema").cloned().unwrap_or_else(|| Value::obj().with("type", Value::str("object"))),
                output_schema: c.get("output_schema").cloned().unwrap_or_else(|| Value::obj().with("type", Value::str("object"))),
                effect: Effect::parse(&eff).ok_or_else(|| format!("capability `{}` has unknown effect `{}`", s(c.get("id")), clean(&eff, 30)))?,
            });
        }
        let list = |k: &str| -> Vec<String> { v.get(k).and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|t| clean(t, MAX_TEXT))).take(64).collect()).unwrap_or_default() };
        let val = v.get("validation");
        Ok(UsageSpec {
            version: v.get("version").and_then(|x| x.as_i64()).unwrap_or(1).max(1) as u64,
            resource_id: s(v.get("resource_id")),
            source_type: src.map(|x| s(x.get("type"))).filter(|t| !t.is_empty()).unwrap_or_else(|| "user_defined".into()),
            source_reference: src.and_then(|x| x.get("reference")).and_then(|r| r.as_str()).map(|r| clean(r, 300)),
            retrieved_at: src.and_then(|x| x.get("retrieved_at")).and_then(|r| r.as_i64()).unwrap_or(0).max(0) as u64,
            description: clean(&s(v.get("description")), MAX_TEXT),
            auth_method: auth.map(|a| s(a.get("method"))).filter(|t| !t.is_empty()).unwrap_or_else(|| "none".into()),
            capabilities,
            constraints: list("constraints"),
            assumptions: list("assumptions"),
            validation: val.map(|x| s(x.get("status"))).filter(|t| !t.is_empty()).unwrap_or_else(|| "pending".into()),
            issues: val.and_then(|x| x.get("issues")).and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|t| clean(t, MAX_TEXT))).take(64).collect()).unwrap_or_default(),
            user_reviewed: val.and_then(|x| x.get("user_reviewed")).and_then(|b| b.as_bool()).unwrap_or(false),
        })
    }

    /// Structural validation. Returns every issue found; empty means structurally valid. It does NOT prove the real
    /// service behaves as specified, and it does not check the adapter (see `Registry::advance`).
    pub fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !SOURCE_TYPES.contains(&self.source_type.as_str()) {
            out.push(format!("unknown source type `{}`", self.source_type));
        }
        if !AUTH_METHODS.contains(&self.auth_method.as_str()) {
            out.push(format!("unknown authentication method `{}`", self.auth_method));
        }
        if self.description.trim().is_empty() {
            out.push("description is empty".into());
        }
        if self.capabilities.is_empty() {
            out.push("no capabilities: a specification must say what the resource can do".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for c in &self.capabilities {
            if !valid_cap_id(&c.id) {
                out.push(format!("capability id `{}` is invalid (lowercase letters, digits, `_`)", clean(&c.id, 40)));
            }
            if !seen.insert(c.id.clone()) {
                out.push(format!("capability `{}` is declared twice", c.id));
            }
            if c.description.trim().is_empty() {
                out.push(format!("capability `{}` has no description", c.id));
            }
            for (what, sch) in [("input", &c.input_schema), ("output", &c.output_schema)] {
                if let Err(e) = schema::check_schema(sch) {
                    out.push(format!("capability `{}` {} schema: {}", c.id, what, e));
                }
            }
            if c.input_schema.get("type").and_then(|t| t.as_str()) != Some("object") {
                out.push(format!("capability `{}` input schema must have type `object`", c.id));
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Resource {
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub rtype: String,
    pub provider: String,
    pub description: String,
    pub sensitivity: String,
    pub auth_method: String,
    pub adapter: Option<String>,
    /// Alias of the credential in the secret store. The value is never kept here.
    pub secret_alias: Option<String>,
    pub scope: String,
    pub status: Status,
    pub status_reason: String,
    pub spec_version: u64,
    pub version: u64,
    pub created: u64,
    pub modified: u64,
}

pub fn valid_scope(s: &str) -> bool {
    matches!(s, "global" | "user")
        || ["project:", "agent:", "session:"]
            .iter()
            .any(|p| s.strip_prefix(p).map(|r| !r.is_empty() && r.len() <= 64 && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')).unwrap_or(false))
}

impl Resource {
    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("name", Value::str(&self.name))
            .with("aliases", Value::Arr(self.aliases.iter().map(|a| Value::str(a)).collect()))
            .with("type", Value::str(&self.rtype))
            .with("provider", Value::str(&self.provider))
            .with("description", Value::str(&self.description))
            .with("sensitivity", Value::str(&self.sensitivity))
            .with("auth_method", Value::str(&self.auth_method))
            .with("adapter", self.adapter.as_ref().map(|a| Value::str(a)).unwrap_or(Value::Null))
            .with("secret_alias", self.secret_alias.as_ref().map(|a| Value::str(a)).unwrap_or(Value::Null))
            .with("scope", Value::str(&self.scope))
            .with("status", Value::str(self.status.name()))
            .with("status_reason", Value::str(&self.status_reason))
            .with("spec_version", Value::Num(self.spec_version as f64))
            .with("version", Value::Num(self.version as f64))
            .with("created", Value::Num(self.created as f64))
            .with("modified", Value::Num(self.modified as f64))
    }

    /// Public metadata only (what discovery may show a model): no secret alias, no internals.
    pub fn public_json(&self) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("name", Value::str(&self.name))
            .with("aliases", Value::Arr(self.aliases.iter().map(|a| Value::str(a)).collect()))
            .with("type", Value::str(&self.rtype))
            .with("provider", Value::str(&self.provider))
            .with("description", Value::str(&self.description))
            .with("sensitivity", Value::str(&self.sensitivity))
            .with("scope", Value::str(&self.scope))
            .with("status", Value::str(self.status.name()))
            .with("status_reason", Value::str(&self.status_reason))
    }

    pub fn from_json(v: &Value) -> Result<Resource, String> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).unwrap_or(0).max(0) as u64;
        let o = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        let r = Resource {
            id: s("id"),
            name: clean(&s("name"), 80),
            aliases: v.get("aliases").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|t| clean(t, 60))).take(16).collect()).unwrap_or_default(),
            rtype: s("type"),
            provider: clean(&s("provider"), 80),
            description: clean(&s("description"), MAX_TEXT),
            sensitivity: s("sensitivity"),
            auth_method: s("auth_method"),
            adapter: o("adapter"),
            secret_alias: o("secret_alias"),
            scope: s("scope"),
            status: Status::parse(&s("status")).ok_or_else(|| format!("resource `{}` has unknown status `{}`", s("id"), clean(&s("status"), 30)))?,
            status_reason: clean(&s("status_reason"), MAX_TEXT),
            spec_version: n("spec_version"),
            version: n("version").max(1),
            created: n("created"),
            modified: n("modified"),
        };
        r.check()?;
        Ok(r)
    }

    pub fn check(&self) -> Result<(), String> {
        if !valid_id(&self.id) {
            return Err(format!("invalid resource id `{}` (lowercase letters, digits, `-`)", clean(&self.id, 40)));
        }
        if self.name.trim().is_empty() {
            return Err("a resource needs a name".into());
        }
        if self.rtype.is_empty() || self.rtype.len() > 40 || !self.rtype.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-') {
            return Err(format!("invalid resource type `{}`", clean(&self.rtype, 40)));
        }
        if !SENSITIVITY.contains(&self.sensitivity.as_str()) {
            return Err(format!("sensitivity must be one of {}", SENSITIVITY.join(", ")));
        }
        if !AUTH_METHODS.contains(&self.auth_method.as_str()) {
            return Err(format!("authentication must be one of {}", AUTH_METHODS.join(", ")));
        }
        if !valid_scope(&self.scope) {
            return Err(format!("invalid scope `{}`", clean(&self.scope, 40)));
        }
        Ok(())
    }
}
