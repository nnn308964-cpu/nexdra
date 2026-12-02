//! Module protocol v1 codec (contract: protocols/module-protocol.v1.md).

use crate::json::{self, Value};

pub const PROTOCOL_VERSION: i64 = 1;
pub const MAX_MESSAGE_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request { id: String, method: String, params: Value },
    Response { id: String, result: Value },
    Error { id: String, code: String, message: String },
    Notification { method: String, params: Value },
}

fn nonempty_str(v: &Value, key: &str) -> Result<String, String> {
    match v.get(key).and_then(|x| x.as_str()) {
        Some(s) if !s.is_empty() => Ok(s.to_string()),
        _ => Err(format!("field '{}' must be a non-empty string", key)),
    }
}

fn params_of(v: &Value) -> Result<Value, String> {
    match v.get("params") {
        None => Ok(Value::obj()),
        Some(p) if p.as_object().is_some() => Ok(p.clone()),
        Some(_) => Err("field 'params' must be an object".to_string()),
    }
}

/// Decodes one wire line (without its trailing newline).
pub fn decode(line: &str) -> Result<Message, String> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.len() > MAX_MESSAGE_BYTES {
        return Err(format!("message exceeds {} bytes", MAX_MESSAGE_BYTES));
    }
    let v = json::parse(line).map_err(|e| e.to_string())?;
    if v.as_object().is_none() {
        return Err("message must be a JSON object".to_string());
    }
    match v.get("protocol_version").and_then(|x| x.as_i64()) {
        Some(PROTOCOL_VERSION) => {}
        Some(other) => return Err(format!("unsupported protocol_version {}", other)),
        None => return Err("field 'protocol_version' must be an integer".to_string()),
    }
    let kind = v.get("kind").and_then(|k| k.as_str()).ok_or("field 'kind' must be a string")?;
    match kind {
        "request" => Ok(Message::Request { id: nonempty_str(&v, "id")?, method: nonempty_str(&v, "method")?, params: params_of(&v)? }),
        "response" => Ok(Message::Response { id: nonempty_str(&v, "id")?, result: v.get("result").cloned().ok_or("response is missing 'result'")? }),
        "error" => {
            let id = nonempty_str(&v, "id")?;
            let e = v.get("error").ok_or("error message is missing 'error'")?;
            if e.as_object().is_none() {
                return Err("field 'error' must be an object".to_string());
            }
            let code = nonempty_str(e, "code")?;
            let message = e.get("message").and_then(|m| m.as_str()).ok_or("error.message must be a string")?.to_string();
            Ok(Message::Error { id, code, message })
        }
        "notification" => {
            if v.get("id").is_some() {
                return Err("notification must not have an 'id'".to_string());
            }
            Ok(Message::Notification { method: nonempty_str(&v, "method")?, params: params_of(&v)? })
        }
        other => Err(format!("unknown kind '{}'", other)),
    }
}

/// Encodes a message as one line without the trailing newline.
pub fn encode(m: &Message) -> String {
    let base = Value::obj().with("protocol_version", Value::Num(PROTOCOL_VERSION as f64));
    let v = match m {
        Message::Request { id, method, params } => base.with("kind", Value::str("request")).with("id", Value::str(id)).with("method", Value::str(method)).with("params", params.clone()),
        Message::Response { id, result } => base.with("kind", Value::str("response")).with("id", Value::str(id)).with("result", result.clone()),
        Message::Error { id, code, message } => {
            base.with("kind", Value::str("error")).with("id", Value::str(id)).with("error", Value::obj().with("code", Value::str(code)).with("message", Value::str(message)))
        }
        Message::Notification { method, params } => base.with("kind", Value::str("notification")).with("method", Value::str(method)).with("params", params.clone()),
    };
    json::to_string(&v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_kinds() {
        let msgs = vec![
            Message::Request { id: "1".into(), method: "echo".into(), params: Value::obj().with("a", Value::Num(1.0)) },
            Message::Response { id: "1".into(), result: Value::Null },
            Message::Error { id: "1".into(), code: "x".into(), message: "".into() },
            Message::Notification { method: "progress".into(), params: Value::obj() },
        ];
        for m in msgs {
            assert_eq!(decode(&encode(&m)).unwrap(), m);
        }
    }

    #[test]
    fn encoded_messages_are_single_line() {
        let m = Message::Request { id: "1".into(), method: "m".into(), params: Value::obj().with("t", Value::str("a\nb")) };
        assert!(!encode(&m).contains('\n'));
    }

    #[test]
    fn oversized_message_rejected() {
        let big = format!(r#"{{"protocol_version":1,"kind":"request","id":"1","method":"m","params":{{"x":"{}"}}}}"#, "a".repeat(MAX_MESSAGE_BYTES));
        assert!(decode(&big).is_err());
    }

    #[test]
    fn tolerates_crlf_and_extra_fields() {
        let line = "{\"protocol_version\":1,\"kind\":\"notification\",\"method\":\"n\",\"future\":true}\r";
        assert!(decode(line).is_ok());
    }
}
