//! Conversation compaction. A saved conversation (the transcript the next request is continued from) grows with every request.
//! `compact` replaces everything older than the last few exchanges by one short summary and keeps those exchanges word for word.
//! It is local and deterministic: no model is started, no network is used, so it costs nothing and cannot fail on a provider.
//! The summary is built only from what is already in the transcript (what the person asked, how it was answered, how many tool
//! results there were); persistent memory, settings and files are not touched, and no secret is added to anything.

use nexdra_kernel::json::{self, Value};
use nexdra_state::context::estimate_tokens;
use nexdra_state::recovery::StateDir;
use std::path::Path;

/// The first line of a summary message; a later compaction recognizes it and carries it forward instead of summarizing it again.
pub const MARKER: &str = "[Compacted summary of the earlier conversation]";
const SUMMARY_MAX_CHARS: usize = 6000;

#[derive(Debug, Clone, PartialEq)]
pub struct Compacted {
    pub transcript: Vec<Value>,
    pub exchanges_summarized: usize,
}

fn role(m: &Value) -> &str {
    m.get("role").and_then(|r| r.as_str()).unwrap_or("")
}

fn text(m: &Value) -> Option<&str> {
    m.get("content").and_then(|c| c.as_str())
}

fn message(role: &str, content: &str) -> Value {
    Value::obj().with("role", Value::str(role)).with("content", Value::str(content))
}

/// The estimated size of a transcript (the same estimate the context manager uses).
pub fn tokens_of(transcript: &[Value]) -> usize {
    transcript.iter().map(|m| estimate_tokens(&json::to_string(m))).sum()
}

fn clip(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<&str>>().join(" ");
    if one.chars().count() <= max {
        one
    } else {
        let head: String = one.chars().take(max).collect();
        format!("{}...", head)
    }
}

/// Where each exchange starts: a message from the person (plain text), as opposed to a tool result.
fn starts(transcript: &[Value]) -> Vec<usize> {
    transcript.iter().enumerate().filter(|(_, m)| role(m) == "user" && text(m).is_some()).map(|(i, _)| i).collect()
}

/// Summarizes everything before the last `keep` exchanges. None when there is nothing older to summarize or the result would not be smaller.
pub fn compact(transcript: &[Value], keep: usize) -> Option<Compacted> {
    let keep = keep.max(1);
    let st = starts(transcript);
    if st.len() <= keep {
        return None;
    }
    let cut = st[st.len() - keep];
    let (old, recent) = transcript.split_at(cut);
    let ostarts = starts(old);
    let mut lines: Vec<String> = Vec::new();
    for (n, s) in ostarts.iter().enumerate() {
        let end = ostarts.get(n + 1).copied().unwrap_or(old.len());
        let ex = &old[*s..end];
        let user = text(&ex[0]).unwrap_or("");
        if user.starts_with(MARKER) {
            lines.push(format!("Earlier summary: {}", clip(user.trim_start_matches(MARKER), 1500)));
            continue;
        }
        let answer = ex.iter().rev().filter(|m| role(m) == "assistant").filter_map(text).find(|t| !t.trim().is_empty()).unwrap_or("");
        let tools = ex.iter().filter(|m| role(m) == "tool").count();
        let mut l = format!("- Person: {}", clip(user, 300));
        if tools > 0 {
            l.push_str(&format!(" [{} tool result(s)]", tools));
        }
        if !answer.is_empty() {
            l.push_str(&format!("\n  Answer: {}", clip(answer, 500)));
        }
        lines.push(l);
    }
    let mut dropped = 0usize;
    while lines.len() > 1 && lines.iter().map(|l| l.chars().count() + 1).sum::<usize>() > SUMMARY_MAX_CHARS {
        lines.remove(0);
        dropped += 1;
    }
    let mut body = format!("{}\nWhat was discussed so far, oldest first. Details were left out to save space; ask the person if you need something that is not listed here.\n", MARKER);
    if dropped > 0 {
        body.push_str(&format!("({} older exchange(s) are not listed.)\n", dropped));
    }
    body.push_str(&lines.join("\n"));
    let mut out = vec![message("user", &body), message("assistant", "Understood. I will continue from this summary and the recent messages.")];
    out.extend(recent.iter().cloned());
    if tokens_of(&out) >= tokens_of(transcript) {
        return None;
    }
    Some(Compacted { transcript: out, exchanges_summarized: ostarts.len() })
}

/// The context window (tokens) of the model the person selected, from the model registry; None when it is not known.
pub fn selected_window(config: Option<&str>, state: &Path) -> Option<usize> {
    let cfg = crate::userconfig::UserConfig::locate(config).ok()?;
    let sel = cfg.selection().ok()??;
    let registries = vec![cfg.registry_path(), state.join("model_registry.json")];
    let limits = crate::ctxcmd::limits_from(&registries, &format!("{}/{}", sel.provider, sel.model));
    limits.context_window.map(|w| w as usize).filter(|w| *w > 0)
}

/// Compacts the saved conversation of `session` (the one the next request resumes). With `if_over`, only when it is larger than that many
/// estimated tokens. Returns the result as a JSON line: compacted yes/no, the sizes and, when not compacted, why.
pub fn run(state: &Path, session: &str, keep: usize, if_over: Option<usize>) -> Result<Value, String> {
    if !nexdra_kernel::artifacts::valid_session_id(session) {
        return Err(format!("invalid session id '{}'", session));
    }
    let sd = StateDir::open(state, 8 << 20)?;
    let name = format!("session-{}", session);
    let loaded = sd.snapshots.load_latest(&name)?.ok_or_else(|| format!("no saved conversation for session '{}'", session))?;
    let transcript = loaded.data.get("transcript").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let before = tokens_of(&transcript);
    let base = Value::obj()
        .with("type", Value::str("compact"))
        .with("session", Value::str(session))
        .with("messages_before", Value::Num(transcript.len() as f64))
        .with("tokens_before", Value::Num(before as f64));
    if let Some(limit) = if_over {
        if before <= limit {
            return Ok(base.with("compacted", Value::Bool(false)).with("reason", Value::str("below the limit")));
        }
    }
    match compact(&transcript, keep) {
        None => Ok(base.with("compacted", Value::Bool(false)).with("reason", Value::str("nothing older than the recent exchanges can be made smaller"))),
        Some(c) => {
            let data = loaded.data.clone().with("transcript", Value::Arr(c.transcript.clone()));
            sd.checkpoint(&name, &data)?;
            Ok(base
                .with("compacted", Value::Bool(true))
                .with("messages_after", Value::Num(c.transcript.len() as f64))
                .with("tokens_after", Value::Num(tokens_of(&c.transcript) as f64))
                .with("exchanges_summarized", Value::Num(c.exchanges_summarized as f64)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convo(n: usize) -> Vec<Value> {
        let mut v = Vec::new();
        for i in 0..n {
            v.push(message("user", &format!("question number {} about something fairly long so that it costs tokens {}", i, "x".repeat(600))));
            v.push(message("assistant", &format!("answer number {} {}", i, "y".repeat(3000))));
        }
        v
    }

    #[test]
    fn keeps_the_recent_exchanges_word_for_word_and_summarizes_the_rest() {
        let t = convo(6);
        let c = compact(&t, 2).expect("compacts");
        assert_eq!(c.exchanges_summarized, 4);
        assert_eq!(c.transcript.len(), 2 + 4);
        assert!(text(&c.transcript[0]).unwrap().starts_with(MARKER));
        assert_eq!(role(&c.transcript[1]), "assistant");
        assert_eq!(c.transcript[2..], t[8..]);
        assert!(tokens_of(&c.transcript) < tokens_of(&t));
    }

    #[test]
    fn nothing_to_do_when_the_conversation_is_short() {
        assert!(compact(&convo(2), 2).is_none());
        assert!(compact(&[], 2).is_none());
    }

    #[test]
    fn compacting_twice_carries_the_first_summary_forward() {
        let first = compact(&convo(6), 2).unwrap().transcript;
        let mut more = first.clone();
        more.extend(convo(3));
        let second = compact(&more, 2).unwrap();
        let body = text(&second.transcript[0]).unwrap();
        assert!(body.starts_with(MARKER));
        assert!(body.contains("Earlier summary"));
        assert_eq!(body.matches(MARKER).count(), 1);
    }

    #[test]
    fn tool_messages_stay_with_their_exchange() {
        let mut t = convo(3);
        t.insert(1, Value::obj().with("role", Value::str("tool")).with("content", Value::str("result")));
        let c = compact(&t, 1).unwrap();
        assert!(text(&c.transcript[0]).unwrap().contains("[1 tool result(s)]"));
    }
}
