//! `nexdra-host context`: reads the telemetry the agent loop recorded, plus the limits stored in the model registry file.
//! Local and read-only: it starts no model, makes no network request and writes nothing, so inspecting the context can
//! never make the next request bigger.

use nexdra_kernel::json::Value;
use nexdra_state::ctxintel::{build_report, History, Limits};
use nexdra_state::ctxrender::{render, render_history, Opts};
use std::path::{Path, PathBuf};

pub struct ContextArgs<'a> {
    pub sub: &'a str,
    pub conversation: Option<&'a str>,
    pub session: Option<&'a str>,
    pub width: usize,
    pub color: bool,
    pub unicode: bool,
    /// Registry files to read limits from, in order of preference.
    pub registries: Vec<PathBuf>,
}

fn num(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(|x| x.as_i64()).filter(|n| *n > 0).map(|n| n as u64)
}

fn fnum(v: &Value, k: &str) -> Option<f64> {
    match v.get(k) {
        Some(Value::Num(n)) if *n >= 0.0 => Some(*n),
        _ => None,
    }
}

/// Limits for `provider/model` from a registry file. Anything the registry does not hold stays None (unknown).
pub fn limits_from(registries: &[PathBuf], key: &str) -> Limits {
    for p in registries {
        let Ok(text) = std::fs::read_to_string(p) else { continue };
        let Ok(v) = nexdra_kernel::json::parse(&text) else { continue };
        let Some(models) = v.get("models").and_then(|m| m.as_array()) else { continue };
        for m in models {
            let (prov, id) = (m.get("provider").and_then(|x| x.as_str()).unwrap_or(""), m.get("model_id").and_then(|x| x.as_str()).unwrap_or(""));
            if format!("{}/{}", prov, id) != key && id != key {
                continue;
            }
            let name = m.get("display_name").and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(String::from);
            return Limits {
                provider: Some(prov.to_string()),
                model: Some(id.to_string()),
                name,
                context_window: num(m, "context_tokens"),
                max_input: num(m, "max_input_tokens"),
                max_output: num(m, "max_output_tokens"),
                source: Some(format!("model registry ({})", m.get("discovery_source").and_then(|x| x.as_str()).unwrap_or("unknown source"))),
                price_input: fnum(m, "cost_per_mtok_in"),
                price_output: fnum(m, "cost_per_mtok_out"),
                price_cached: fnum(m, "cost_per_mtok_cached"),
            };
        }
    }
    let provider = key.split_once('/').map(|(p, _)| p.to_string());
    Limits { provider, model: Some(key.to_string()), ..Limits::default() }
}

pub fn run(state: &Path, a: &ContextArgs) -> Result<Value, String> {
    let hist = History::new(state);
    let conv = match (a.conversation, a.session) {
        (Some(c), _) => c.to_string(),
        (None, Some(s)) => {
            // A session id is the conversation id of its first request; later requests carry the root's id.
            let sd = nexdra_state::recovery::StateDir::open(state, 8 << 20)?;
            sd.snapshots.load_latest(&format!("session-{}", s))?.and_then(|l| l.data.get("conversation_id").and_then(|c| c.as_str()).map(String::from)).unwrap_or_else(|| s.to_string())
        }
        (None, None) => hist.latest_conversation().ok_or("no context telemetry yet: run a request first (nothing has been measured, so nothing is shown)")?,
    };
    let snaps = hist.load(&conv);
    let o = Opts { width: a.width.clamp(24, 120), color: a.color, unicode: a.unicode };
    let Some(last) = snaps.last() else {
        return Ok(Value::obj()
            .with("type", Value::str("context"))
            .with("conversation", Value::str(&conv))
            .with("text", Value::str("No context measurements for this conversation yet.\n"))
            .with("measured", Value::Bool(false)));
    };
    let limits = limits_from(&a.registries, &last.model);
    let report = build_report(limits, &snaps).ok_or("no telemetry")?;
    let text = if a.sub == "history" { render_history(&snaps, &o) } else { render(&report, a.sub, &o) };
    let opt = |v: Option<u64>| v.map(|n| Value::Num(n as f64)).unwrap_or(Value::Null);
    let groups = report.groups.iter().map(|(g, t)| Value::obj().with("group", Value::str(g)).with("tokens", Value::Num(*t as f64))).collect();
    Ok(Value::obj()
        .with("type", Value::str("context"))
        .with("conversation", Value::str(&conv))
        .with("measured", Value::Bool(true))
        .with("text", Value::str(&text))
        .with("model", Value::str(&last.model))
        .with("context_window", opt(report.limits.context_window))
        .with("estimated_prompt_tokens", Value::Num(report.estimated_total as f64))
        .with("next_request_estimate", Value::Num(report.next_estimate as f64))
        .with("provider_input_tokens", opt(last.provider_input))
        .with("provider_cached_tokens", opt(last.provider_cached))
        .with("unclassified", report.unclassified.map(|d| Value::Num(d as f64)).unwrap_or(Value::Null))
        .with("effective_input_capacity", opt(report.effective_input_capacity))
        .with("groups", Value::Arr(groups))
        .with("requests", Value::Num(report.requests as f64)))
}
