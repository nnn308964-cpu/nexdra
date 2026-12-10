//! Read-only views over the durable event log: sessions, one session's events, recovery report.

use nexdra_kernel::json::Value;
use nexdra_state::recovery::StateDir;
use std::path::Path;

fn sid(v: &Value) -> Option<String> {
    v.get("session_id").and_then(|s| s.as_str()).map(|s| s.to_string())
}

/// Opening the state directory repairs a torn log tail (reported). Returns the opened dir.
fn open(state: &Path) -> Result<StateDir, String> {
    StateDir::open(state, 8 << 20)
}

/// One entry per session: id, state (running/interrupted/finished), outcome.
/// A session with `session.started` but no `session.finished` is "interrupted" (the process died) -
/// "running" is reported only while the state lock is held by a live process.
pub fn list_sessions(state: &Path, lock_held_by_live_process: bool) -> Result<Value, String> {
    let sd = open(state)?;
    let events = sd.log.replay(1).map_err(|e| e.to_string())?;
    let mut order: Vec<String> = Vec::new();
    let mut table: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for (seq, e) in &events {
        let Some(id) = sid(&e.payload) else { continue };
        match e.event_type.as_str() {
            "session.started" => {
                order.push(id.clone());
                table.insert(
                    id.clone(),
                    Value::obj().with("session_id", Value::str(&id)).with("state", Value::str("interrupted")).with("started_at", Value::str(&e.timestamp)).with("first_seq", Value::Num(*seq as f64)),
                );
            }
            "session.finished" => {
                if let Some(t) = table.remove(&id) {
                    let outcome = e.payload.get("outcome").and_then(|o| o.as_str()).unwrap_or("unknown");
                    table.insert(id.clone(), t.with("state", Value::str("finished")).with("outcome", Value::str(outcome)).with("last_seq", Value::Num(*seq as f64)));
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let n = order.len();
    for (i, id) in order.iter().enumerate() {
        let mut v = table.remove(id).unwrap_or(Value::Null);
        if lock_held_by_live_process && i + 1 == n && v.get("state").and_then(|s| s.as_str()) == Some("interrupted") {
            v = v.with("state", Value::str("running"));
        }
        out.push(v);
    }
    Ok(Value::obj().with("sessions", Value::Arr(out)))
}

/// Events between a session's start and finish (or the end of the log), as stored. Events carry no
/// message content by design; the transcript is in the session snapshot.
pub fn inspect_session(state: &Path, session: &str, with_transcript: bool) -> Result<Value, String> {
    let sd = open(state)?;
    let events = sd.log.replay(1).map_err(|e| e.to_string())?;
    let mut inside = false;
    let mut found = false;
    let mut out = Vec::new();
    for (seq, e) in &events {
        if e.event_type == "session.started" {
            inside = sid(&e.payload).as_deref() == Some(session);
            found |= inside;
        }
        if inside {
            out.push(Value::obj().with("seq", Value::Num(*seq as f64)).with("type", Value::str(&e.event_type)).with("time", Value::str(&e.timestamp)).with("payload", e.payload.clone()));
        }
        if e.event_type == "session.finished" && sid(&e.payload).as_deref() == Some(session) {
            inside = false;
        }
    }
    if !found {
        return Err(format!("unknown session '{}'", session));
    }
    let mut v = Value::obj().with("session_id", Value::str(session)).with("events", Value::Arr(out));
    let snap = sd.snapshots.load_latest(&format!("session-{}", session))?;
    if let Some(s) = snap {
        let mut data = s.data.clone();
        if !with_transcript {
            if let Value::Obj(m) = &mut data {
                m.remove("transcript");
            }
        }
        v = v.with("snapshot", data);
    }
    Ok(v)
}

/// What opening the durable state found and repaired, plus sessions that did not finish.
pub fn recovery_report(state: &Path) -> Result<Value, String> {
    let sd = open(state)?;
    let r = &sd.open_report;
    let sessions = list_sessions(state, false)?;
    let interrupted: Vec<Value> =
        sessions.get("sessions").and_then(|s| s.as_array()).cloned().unwrap_or_default().into_iter().filter(|s| s.get("state").and_then(|x| x.as_str()) == Some("interrupted")).collect();
    Ok(Value::obj()
        .with("log_segments", Value::Num(r.segments as f64))
        .with("log_events", Value::Num(r.events as f64))
        .with("torn_tail_bytes_removed", Value::Num(r.truncated_bytes as f64))
        .with("interrupted_sessions", Value::Arr(interrupted))
        .with("resume_supported", Value::Bool(false)))
}

fn trunc(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= n {
        one
    } else {
        format!("{}...", one.chars().take(n.saturating_sub(3)).collect::<String>())
    }
}

struct ConvEntry {
    conversation_id: String,
    title: String,
    started_at: String,
    updated_at: String,
    requests: usize,
    last_session_id: String,
    outcome: String,
}

fn collect_conversations(state: &Path) -> Result<Vec<ConvEntry>, String> {
    let listed = list_sessions(state, false)?;
    let sd = open(state)?;
    let mut convs: Vec<ConvEntry> = Vec::new();
    for s in listed.get("sessions").and_then(|s| s.as_array()).cloned().unwrap_or_default() {
        if s.get("state").and_then(|x| x.as_str()) != Some("finished") {
            continue;
        }
        let Some(id) = s.get("session_id").and_then(|x| x.as_str()) else { continue };
        let Some(snap) = sd.snapshots.load_latest(&format!("session-{}", id))? else { continue };
        let conv = snap.data.get("conversation_id").and_then(|c| c.as_str()).unwrap_or(id).to_string();
        let started = s.get("started_at").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let outcome = s.get("outcome").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let prompt = snap.data.get("prompt").and_then(|p| p.as_str()).unwrap_or("");
        if let Some(c) = convs.iter_mut().find(|c| c.conversation_id == conv) {
            c.requests += 1;
            c.updated_at = started;
            c.last_session_id = id.to_string();
            c.outcome = outcome;
        } else {
            convs.push(ConvEntry { conversation_id: conv, title: trunc(prompt, 80), started_at: started.clone(), updated_at: started, requests: 1, last_session_id: id.to_string(), outcome });
        }
    }
    convs.reverse(); // newest first (sessions are listed oldest first)
    Ok(convs)
}

/// The ids of the sessions that belong to conversation `conv` (finished ones with a saved snapshot, plus a session whose id is `conv`).
pub fn sessions_of(state: &Path, conv: &str) -> Result<Vec<String>, String> {
    let listed = list_sessions(state, false)?;
    let sd = open(state)?;
    let mut out = Vec::new();
    for s in listed.get("sessions").and_then(|s| s.as_array()).cloned().unwrap_or_default() {
        let Some(id) = s.get("session_id").and_then(|x| x.as_str()) else { continue };
        let belongs =
            id == conv || sd.snapshots.load_latest(&format!("session-{}", id))?.and_then(|snap| snap.data.get("conversation_id").and_then(|c| c.as_str()).map(|c| c == conv)).unwrap_or(false);
        if belongs {
            out.push(id.to_string());
        }
    }
    Ok(out)
}

/// Conversations in a state folder: sessions sharing a conversation id. The title is the person's or the automatic one when there is one,
/// else the first request.
pub fn list_conversations(state: &Path) -> Result<Value, String> {
    let convs = collect_conversations(state)?;
    let items: Vec<Value> = convs
        .iter()
        .map(|c| {
            let m = crate::conv_admin::load(state, &c.conversation_id);
            Value::obj()
                .with("conversation_id", Value::str(&c.conversation_id))
                .with("title", Value::str(if m.title.is_empty() { &c.title } else { &m.title }))
                .with("title_source", Value::str(if m.title.is_empty() { "first_message" } else { &m.title_source }))
                .with("project_path", Value::str(&m.project_path))
                .with("started_at", Value::str(&c.started_at))
                .with("updated_at", Value::str(&c.updated_at))
                .with("requests", Value::Num(c.requests as f64))
                .with("last_session_id", Value::str(&c.last_session_id))
                .with("outcome", Value::str(&c.outcome))
        })
        .collect();
    Ok(Value::obj().with("conversations", Value::Arr(items)))
}

/// One conversation as readable messages (user and assistant text, tool calls named, tool output omitted).
/// `id` is a conversation id or any session id in it. `last_session_id` is what to resume.
pub fn open_conversation(state: &Path, id: &str) -> Result<Value, String> {
    let convs = collect_conversations(state)?;
    let sd = open(state)?;
    let mut hit = None;
    for c in &convs {
        if c.conversation_id == id || c.last_session_id == id {
            hit = Some(c);
        }
    }
    let c = hit.ok_or_else(|| format!("no conversation '{}' in this state directory", id))?;
    let snap = sd.snapshots.load_latest(&format!("session-{}", c.last_session_id))?.ok_or("the conversation's snapshot is missing")?;
    let mut messages = Vec::new();
    for m in snap.data.get("transcript").and_then(|t| t.as_array()).cloned().unwrap_or_default() {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("");
        let text = m.get("content").and_then(|c| c.as_str()).unwrap_or("");
        match role {
            "user" | "assistant" => {
                let calls: Vec<String> =
                    m.get("tool_calls").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|x| x.get("name").and_then(|n| n.as_str()).map(String::from)).collect()).unwrap_or_default();
                if !text.is_empty() || !calls.is_empty() {
                    messages.push(Value::obj().with("role", Value::str(role)).with("text", Value::str(text)).with("tool_calls", Value::Arr(calls.iter().map(|n| Value::str(n)).collect())));
                }
            }
            _ => {}
        }
    }
    let m = crate::conv_admin::load(state, &c.conversation_id);
    Ok(Value::obj()
        .with("conversation_id", Value::str(&c.conversation_id))
        .with("title", Value::str(if m.title.is_empty() { &c.title } else { &m.title }))
        .with("project_path", Value::str(&m.project_path))
        .with("requests", Value::Num(c.requests as f64))
        .with("last_session_id", Value::str(&c.last_session_id))
        .with("plan", snap.data.get("plan").cloned().unwrap_or(Value::Null))
        .with("messages", Value::Arr(messages)))
}
