//! Producing usage specifications. Three sources, all deterministic here (no model call):
//! * a structured JSON document supplied by the user (`UsageSpec::from_json`),
//! * a natural-language draft matched against the ADAPTER'S real operations (`draft_from_text`): it never invents an
//!   operation, and statements it cannot map are kept as `assumptions` for the person to resolve,
//! * an OpenAPI 3 / Swagger 2 document (`from_openapi`): discovered, provenance recorded, still pending review.
//!   A model-backed extractor from free documentation is NOT IMPLEMENTED. Whatever the source, the result is pending until
//!   `Registry::set_spec` validates it and the person reviews it; a discovered specification is not a verified integration.

use crate::adapter::AdapterManifest;
use crate::model::*;
use nexdra_kernel::json::Value;

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(String::from).collect()
}

fn stem(w: &str) -> String {
    w.trim_end_matches('s').to_string()
}

/// Maps bullet lines such as "- Search messages by sender" to adapter operations by word overlap with the operation id
/// (`search_emails` ↔ search + emails/messages is NOT matched unless words overlap: nothing is guessed beyond that).
/// "Never X" / "Do not X" / "Ask ... before X" lines become constraints. Everything else is an unresolved assumption.
pub fn draft_from_text(resource_id: &str, rtype_desc: &str, auth_method: &str, text: &str, adapter: &AdapterManifest) -> UsageSpec {
    let mut caps: Vec<Capability> = Vec::new();
    let mut constraints = Vec::new();
    let mut assumptions = Vec::new();
    let mut forbidden: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches(['-', '*', '•']).trim();
        if line.is_empty() {
            continue;
        }
        let low = line.to_lowercase();
        let is_never = low.starts_with("never ") || low.starts_with("do not ") || low.starts_with("don't ") || low.contains("forbidden");
        let is_ask = low.starts_with("ask ") && low.contains("before");
        let lw: Vec<String> = words(line).iter().map(|w| stem(w)).collect();
        let hit = adapter.operations.iter().find(|op| {
            let ow: Vec<String> = op.id.split('_').map(stem).collect();
            ow.iter().all(|w| lw.contains(w)) || (ow.len() > 1 && ow.iter().filter(|w| lw.contains(w)).count() >= 2) || (ow.len() == 1 && lw.contains(&ow[0]))
        });
        if is_never {
            constraints.push(clean(line, MAX_TEXT));
            if let Some(op) = hit {
                forbidden.push(op.id.clone());
            }
        } else if is_ask {
            constraints.push(clean(line, MAX_TEXT));
        } else if let Some(op) = hit {
            if !caps.iter().any(|c| c.id == op.id) {
                caps.push(Capability { id: op.id.clone(), description: clean(line, MAX_TEXT), input_schema: op.input_schema.clone(), output_schema: op.output_schema.clone(), effect: op.effect });
            }
        } else {
            assumptions.push(format!("could not map to an adapter operation (ignored): {}", clean(line, 160)));
        }
    }
    caps.retain(|c| !forbidden.contains(&c.id));
    UsageSpec {
        version: 1,
        resource_id: resource_id.into(),
        source_type: "user_defined".into(),
        source_reference: None,
        retrieved_at: crate::registry::now(),
        description: clean(rtype_desc, MAX_TEXT),
        auth_method: auth_method.into(),
        capabilities: caps,
        constraints,
        assumptions,
        validation: "pending".into(),
        issues: vec![],
        user_reviewed: false,
    }
}

fn method_effect(m: &str) -> Effect {
    match m {
        "get" | "head" | "options" => Effect::ReadOnly,
        "delete" => Effect::Destructive,
        _ => Effect::ExternalSideEffect,
    }
}

/// Extracts capabilities from an OpenAPI/Swagger JSON document. The document is untrusted data: only operationIds,
/// summaries and schemas are read; nothing in it is executed or allowed to change policy. Effects come from the HTTP
/// method, never from the document's own claims.
pub fn from_openapi(resource_id: &str, doc: &Value, reference: &str, auth_method: &str) -> Result<UsageSpec, String> {
    let paths = doc.get("paths").and_then(|p| p.as_object()).ok_or("not an OpenAPI document: no `paths`")?;
    if doc.get("openapi").is_none() && doc.get("swagger").is_none() {
        return Err("not an OpenAPI/Swagger document: no `openapi` or `swagger` version field".into());
    }
    let title = doc.get("info").and_then(|i| i.get("title")).and_then(|t| t.as_str()).unwrap_or("API");
    let version = doc.get("info").and_then(|i| i.get("version")).and_then(|t| t.as_str()).unwrap_or("unknown");
    let mut caps = Vec::new();
    let mut assumptions =
        vec!["documentation only: the real service has not been contacted and no adapter has been tested".to_string(), format!("API version {} (as declared by the document)", clean(version, 40))];
    for (path, item) in paths {
        let Some(obj) = item.as_object() else { continue };
        for (method, op) in obj {
            let m = method.to_lowercase();
            if !["get", "post", "put", "patch", "delete", "head"].contains(&m.as_str()) {
                continue;
            }
            let raw_id = op.get("operationId").and_then(|x| x.as_str()).map(String::from).unwrap_or_else(|| format!("{}_{}", m, path));
            let mut id: String = raw_id.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
            while id.contains("__") {
                id = id.replace("__", "_");
            }
            let id = id.trim_matches('_').to_string();
            let id = if id.starts_with(|c: char| c.is_ascii_lowercase()) { id } else { format!("op_{}", id) };
            let id: String = id.chars().take(32).collect();
            if caps.len() >= MAX_CAPS {
                assumptions.push(format!("more than {} operations: the rest were not imported", MAX_CAPS));
                break;
            }
            if caps.iter().any(|c: &Capability| c.id == id) {
                assumptions.push(format!("duplicate operation id `{}` skipped", id));
                continue;
            }
            let mut props = Value::obj();
            let mut required: Vec<Value> = Vec::new();
            for p in op.get("parameters").and_then(|p| p.as_array()).cloned().unwrap_or_default() {
                let Some(name) = p.get("name").and_then(|n| n.as_str()) else { continue };
                let ty = p
                    .get("schema")
                    .and_then(|s| s.get("type"))
                    .and_then(|t| t.as_str())
                    .or_else(|| p.get("type").and_then(|t| t.as_str()))
                    .filter(|t| ["string", "integer", "number", "boolean"].contains(t))
                    .unwrap_or("string");
                props = props.with(&clean(name, 40), Value::obj().with("type", Value::str(ty)));
                if p.get("required").and_then(|r| r.as_bool()).unwrap_or(false) {
                    required.push(Value::str(&clean(name, 40)));
                }
            }
            let mut input = Value::obj().with("type", Value::str("object")).with("properties", props);
            if !required.is_empty() {
                input = input.with("required", Value::Arr(required));
            }
            let summary = op.get("summary").and_then(|s| s.as_str()).or_else(|| op.get("description").and_then(|s| s.as_str())).unwrap_or("");
            caps.push(Capability {
                id,
                description: clean(if summary.is_empty() { &raw_id } else { summary }, MAX_TEXT),
                input_schema: input,
                output_schema: Value::obj().with("type", Value::str("object")),
                effect: method_effect(&m),
            });
        }
    }
    if caps.is_empty() {
        return Err("the document declares no operations".into());
    }
    Ok(UsageSpec {
        version: 1,
        resource_id: resource_id.into(),
        source_type: "openapi".into(),
        source_reference: Some(clean(reference, 300)),
        retrieved_at: crate::registry::now(),
        description: clean(&format!("{} (from its OpenAPI description)", title), MAX_TEXT),
        auth_method: auth_method.into(),
        capabilities: caps,
        constraints: vec![],
        assumptions,
        validation: "pending".into(),
        issues: vec![],
        user_reviewed: false,
    })
}
