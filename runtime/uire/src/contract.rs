//! The versioned structured intent contract. Parsing is strict: anything unknown or oversized is refused.

use nexdra_kernel::json::Value;

pub const SCHEMA_VERSION: u64 = 1;
pub const MAX_TEXT: usize = 2000;
pub const MAX_ARGS_BYTES: usize = 16 * 1024;
pub const MAX_MISSING: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Destination {
    Ral,
    Tool,
    Workflow,
    Administration,
    Conversation,
}

impl Destination {
    pub fn name(self) -> &'static str {
        match self {
            Destination::Ral => "ral",
            Destination::Tool => "tool",
            Destination::Workflow => "workflow",
            Destination::Administration => "administration",
            Destination::Conversation => "conversation",
        }
    }
    pub fn parse(s: &str) -> Option<Destination> {
        Some(match s {
            "ral" => Destination::Ral,
            "tool" => Destination::Tool,
            "workflow" => Destination::Workflow,
            "administration" => Destination::Administration,
            "conversation" => Destination::Conversation,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Intent {
    pub intent_type: String,
    pub destination: Destination,
    pub action: String,
    pub candidate: Option<Candidate>,
    pub arguments: Value,
    pub missing_information: Vec<String>,
    pub requires_clarification: bool,
    pub reason_summary: String,
}

fn s(v: &Value, k: &str) -> Result<String, String> {
    match v.get(k) {
        Some(Value::Str(x)) => Ok(x.clone()),
        Some(Value::Null) | None => Ok(String::new()),
        _ => Err(format!("intent field `{}` must be a string", k)),
    }
}

fn token(x: &str, what: &str) -> Result<(), String> {
    if x.len() > 128 || x.chars().any(|c| c.is_control()) {
        return Err(format!("intent {} is too long or contains control characters", what));
    }
    Ok(())
}

impl Intent {
    pub fn new(destination: Destination, intent_type: &str, action: &str) -> Intent {
        Intent {
            intent_type: intent_type.into(),
            destination,
            action: action.into(),
            candidate: None,
            arguments: Value::obj(),
            missing_information: vec![],
            requires_clarification: false,
            reason_summary: String::new(),
        }
    }

    /// Strict parse of a proposal. A proposal is data from a model: nothing in it is trusted yet.
    pub fn from_json(v: &Value) -> Result<Intent, String> {
        if !matches!(v, Value::Obj(_)) {
            return Err("an intent must be a JSON object".into());
        }
        match v.get("schema_version") {
            Some(Value::Num(n)) if *n == SCHEMA_VERSION as f64 => {}
            Some(Value::Num(n)) => return Err(format!("unsupported intent schema_version {} (this build understands {})", n, SCHEMA_VERSION)),
            _ => return Err("intent schema_version is required".into()),
        }
        let dest = s(v, "destination")?;
        let destination = Destination::parse(&dest).ok_or_else(|| format!("unknown destination `{}`", dest.chars().take(40).collect::<String>()))?;
        let intent_type = s(v, "intent_type")?;
        let action = s(v, "action")?;
        token(&intent_type, "type")?;
        token(&action, "action")?;
        let candidate = match v.get("candidate") {
            None | Some(Value::Null) => None,
            Some(c @ Value::Obj(_)) => {
                let (kind, id) = (s(c, "kind")?, s(c, "id")?);
                token(&kind, "candidate kind")?;
                token(&id, "candidate id")?;
                if id.is_empty() {
                    return Err("candidate id is empty".into());
                }
                Some(Candidate { kind, id })
            }
            _ => return Err("candidate must be an object".into()),
        };
        let arguments = match v.get("arguments") {
            None | Some(Value::Null) => Value::obj(),
            Some(a @ Value::Obj(_)) => {
                if nexdra_kernel::json::to_string(a).len() > MAX_ARGS_BYTES {
                    return Err("intent arguments are too large".into());
                }
                a.clone()
            }
            _ => return Err("arguments must be an object".into()),
        };
        let missing_information: Vec<String> = match v.get("missing_information") {
            None | Some(Value::Null) => vec![],
            Some(Value::Arr(a)) => a.iter().filter_map(|x| x.as_str().map(|t| t.chars().take(120).collect())).take(MAX_MISSING).collect(),
            _ => return Err("missing_information must be an array".into()),
        };
        let requires_clarification = v.get("requires_clarification").and_then(|b| b.as_bool()).unwrap_or(false);
        let reason_summary: String = s(v, "reason_summary")?.chars().take(300).collect();
        Ok(Intent { intent_type, destination, action, candidate, arguments, missing_information, requires_clarification, reason_summary })
    }

    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("schema_version", Value::Num(SCHEMA_VERSION as f64))
            .with("intent_type", Value::str(&self.intent_type))
            .with("destination", Value::str(self.destination.name()))
            .with("action", Value::str(&self.action))
            .with("candidate", self.candidate.as_ref().map(|c| Value::obj().with("kind", Value::str(&c.kind)).with("id", Value::str(&c.id))).unwrap_or(Value::Null))
            .with("arguments", self.arguments.clone())
            .with("missing_information", Value::Arr(self.missing_information.iter().map(|m| Value::str(m)).collect()))
            .with("requires_clarification", Value::Bool(self.requires_clarification))
            .with("reason_summary", Value::str(&self.reason_summary))
    }
}
