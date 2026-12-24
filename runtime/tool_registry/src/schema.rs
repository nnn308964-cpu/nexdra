//! Small JSON-Schema subset used for tool input and output contracts.
//!
//! Supported keywords: type, properties, required, additionalProperties (bool), enum,
//! minimum, maximum, minLength, maxLength, items, minItems, maxItems, description.
//! Annotation-only keywords (`$schema`, `$id`, `$comment`, `title`, `default`, `examples`, `deprecated`, `readOnly`, `writeOnly`) are accepted and ignored: they
//! describe a field and never reject a value, so ignoring them promises nothing that is not done.
//! `check_schema` rejects any other keyword, so a tool cannot rely on validation that
//! does not happen.

use nexdra_kernel::json::Value;

const KEYWORDS: [&str; 13] = ["type", "properties", "required", "additionalProperties", "enum", "minimum", "maximum", "minLength", "maxLength", "items", "maxItems", "minItems", "description"];
const TYPES: [&str; 7] = ["object", "array", "string", "integer", "number", "boolean", "null"];
const ANNOTATIONS: [&str; 9] = ["$schema", "$id", "$comment", "title", "default", "examples", "deprecated", "readOnly", "writeOnly"];
const MAX_DEPTH: usize = 32;

/// Verifies that a schema only uses supported keywords and well-formed values.
pub fn check_schema(schema: &Value) -> Result<(), String> {
    check(schema, "$", 0)
}

fn check(schema: &Value, at: &str, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("{}: schema nesting too deep", at));
    }
    let obj = schema.as_object().ok_or_else(|| format!("{}: schema must be an object", at))?;
    for (k, v) in obj {
        if ANNOTATIONS.contains(&k.as_str()) {
            continue;
        }
        if !KEYWORDS.contains(&k.as_str()) {
            return Err(format!("{}: unsupported schema keyword '{}'", at, k));
        }
        match k.as_str() {
            "type" => {
                let t = v.as_str().ok_or_else(|| format!("{}: 'type' must be a string", at))?;
                if !TYPES.contains(&t) {
                    return Err(format!("{}: unknown type '{}'", at, t));
                }
            }
            "properties" => {
                let props = v.as_object().ok_or_else(|| format!("{}: 'properties' must be an object", at))?;
                for (name, sub) in props {
                    check(sub, &format!("{}.{}", at, name), depth + 1)?;
                }
            }
            "required" => {
                let ok = v.as_array().is_some_and(|a| a.iter().all(|x| x.as_str().is_some()));
                if !ok {
                    return Err(format!("{}: 'required' must be an array of strings", at));
                }
            }
            "additionalProperties" => {
                if v.as_bool().is_none() {
                    return Err(format!("{}: 'additionalProperties' must be a boolean", at));
                }
            }
            "enum" => {
                if v.as_array().is_none_or(|a| a.is_empty()) {
                    return Err(format!("{}: 'enum' must be a non-empty array", at));
                }
            }
            "minimum" | "maximum" => {
                if !matches!(v, Value::Num(_)) {
                    return Err(format!("{}: '{}' must be a number", at, k));
                }
            }
            "minLength" | "maxLength" | "maxItems" | "minItems" => {
                if v.as_i64().is_none_or(|n| n < 0) {
                    return Err(format!("{}: '{}' must be a non-negative integer", at, k));
                }
            }
            "items" => check(v, &format!("{}[]", at), depth + 1)?,
            _ => {}
        }
    }
    Ok(())
}

/// Validates `value` against `schema` (which must already have passed `check_schema`).
pub fn validate(schema: &Value, value: &Value) -> Result<(), String> {
    validate_at(schema, value, "$")
}

fn type_matches(t: &str, v: &Value) -> bool {
    match t {
        "object" => matches!(v, Value::Obj(_)),
        "array" => matches!(v, Value::Arr(_)),
        "string" => matches!(v, Value::Str(_)),
        "boolean" => matches!(v, Value::Bool(_)),
        "null" => matches!(v, Value::Null),
        "number" => matches!(v, Value::Num(_)),
        "integer" => v.as_i64().is_some(),
        _ => false,
    }
}

fn validate_at(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let Some(obj) = schema.as_object() else {
        return Err(format!("{}: invalid schema", at));
    };
    if let Some(t) = obj.get("type").and_then(|t| t.as_str()) {
        if !type_matches(t, value) {
            return Err(format!("{}: expected {}", at, t));
        }
    }
    if let Some(Value::Arr(options)) = obj.get("enum") {
        if !options.contains(value) {
            return Err(format!("{}: not one of the allowed values", at));
        }
    }
    if let Value::Num(n) = value {
        if let Some(Value::Num(min)) = obj.get("minimum") {
            if n < min {
                return Err(format!("{}: below minimum {}", at, min));
            }
        }
        if let Some(Value::Num(max)) = obj.get("maximum") {
            if n > max {
                return Err(format!("{}: above maximum {}", at, max));
            }
        }
    }
    if let Value::Str(s) = value {
        let len = s.chars().count() as i64;
        if let Some(min) = obj.get("minLength").and_then(|v| v.as_i64()) {
            if len < min {
                return Err(format!("{}: shorter than {}", at, min));
            }
        }
        if let Some(max) = obj.get("maxLength").and_then(|v| v.as_i64()) {
            if len > max {
                return Err(format!("{}: longer than {}", at, max));
            }
        }
    }
    if let Value::Arr(items) = value {
        if let Some(min) = obj.get("minItems").and_then(|v| v.as_i64()) {
            if (items.len() as i64) < min {
                return Err(format!("{}: fewer than {} items", at, min));
            }
        }
        if let Some(max) = obj.get("maxItems").and_then(|v| v.as_i64()) {
            if items.len() as i64 > max {
                return Err(format!("{}: more than {} items", at, max));
            }
        }
        if let Some(item_schema) = obj.get("items") {
            for (i, item) in items.iter().enumerate() {
                validate_at(item_schema, item, &format!("{}[{}]", at, i))?;
            }
        }
    }
    if let Value::Obj(map) = value {
        if let Some(Value::Arr(req)) = obj.get("required") {
            for r in req.iter().filter_map(|r| r.as_str()) {
                if !map.contains_key(r) {
                    return Err(format!("{}: missing required field '{}'", at, r));
                }
            }
        }
        let props = obj.get("properties").and_then(|p| p.as_object());
        let additional_ok = obj.get("additionalProperties").and_then(|v| v.as_bool()).unwrap_or(true);
        for (k, v) in map {
            match props.and_then(|p| p.get(k)) {
                Some(sub) => validate_at(sub, v, &format!("{}.{}", at, k))?,
                None if !additional_ok => return Err(format!("{}: unexpected field '{}'", at, k)),
                None => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_kernel::json::parse;

    fn p(s: &str) -> Value {
        parse(s).unwrap()
    }

    #[test]
    fn accepts_valid_and_rejects_invalid_values() {
        let schema = p(r#"{"type":"object","required":["path"],"additionalProperties":false,
            "properties":{"path":{"type":"string","minLength":1,"maxLength":10},
                          "n":{"type":"integer","minimum":1,"maximum":5},
                          "mode":{"type":"string","enum":["a","b"]},
                          "xs":{"type":"array","maxItems":2,"items":{"type":"integer"}}}}"#);
        check_schema(&schema).unwrap();
        assert!(validate(&schema, &p(r#"{"path":"a","n":3,"mode":"a","xs":[1,2]}"#)).is_ok());
        for bad in [
            r#"{}"#,
            r#"{"path":""}"#,
            r#"{"path":"01234567890"}"#,
            r#"{"path":1}"#,
            r#"{"path":"a","n":0}"#,
            r#"{"path":"a","n":6}"#,
            r#"{"path":"a","n":1.5}"#,
            r#"{"path":"a","mode":"c"}"#,
            r#"{"path":"a","xs":[1,2,3]}"#,
            r#"{"path":"a","xs":["x"]}"#,
            r#"{"path":"a","extra":1}"#,
            r#"[]"#,
            r#""str""#,
        ] {
            assert!(validate(&schema, &p(bad)).is_err(), "should reject {}", bad);
        }
    }

    #[test]
    fn unsupported_keywords_are_rejected_at_registration_time() {
        for bad in [
            r#"{"type":"object","pattern":"x"}"#,
            r#"{"type":"object","oneOf":[]}"#,
            r##"{"type":"object","$ref":"#/x"}"##,
            r#"{"type":"wat"}"#,
            r#"{"required":"path"}"#,
            r#"{"properties":{"a":{"format":"uri"}}}"#,
            r#"{"enum":[]}"#,
            r#"{"maxLength":-1}"#,
            r#"[]"#,
        ] {
            assert!(check_schema(&p(bad)).is_err(), "should reject schema {}", bad);
        }
    }

    #[test]
    fn nesting_depth_is_bounded() {
        let mut s = String::from(r#"{"type":"string"}"#);
        for _ in 0..40 {
            s = format!(r#"{{"items":{}}}"#, s);
        }
        assert!(check_schema(&p(&s)).is_err());
    }
}
