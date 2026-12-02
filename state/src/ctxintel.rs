//! Context intelligence: where the tokens of an assembled model request come from.
//!
//! The accounting runs on the *real request* the agent loop assembled (system prompt, tool definitions, messages), not on a
//! side estimate, and it is local and read-only: nothing here calls a model. Every number carries a [`Confidence`]:
//!
//! * `Estimated`        - counted with `context::estimate_tokens` (a documented heuristic, no model tokenizer is available);
//! * `ProviderReported` - the provider's own count of the request it received;
//! * `Exact`            - exact local facts (bytes, item counts, the configured output reservation);
//! * `Unknown`          - not available. Never replaced by a guess.
//!
//! Item estimates are summed, then compared with the provider's own total. The signed difference is shown as
//! "unclassified (tokenizer difference / provider overhead)", never hidden inside a category.
//! Telemetry lives in its own files (`<state>/context/<conversation>.jsonl`), never in the transcript sent to a model.

use crate::context::estimate_tokens;
use nexdra_kernel::json::{self, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const GROUPS: [(&str, &str); 8] = [
    ("system", "System Prompt"),
    ("tools", "Tools & MCP"),
    ("memory", "Memory"),
    ("skills", "Skills & Agents"),
    ("conversation", "Conversation"),
    ("files", "Files & Search"),
    ("results", "Tool Results"),
    ("framing", "Message framing"),
];

pub fn group_title(g: &str) -> &str {
    GROUPS.iter().find(|(k, _)| *k == g).map(|(_, t)| *t).unwrap_or("Other")
}

/// Tokens the chat format itself adds per message (role markers). A documented constant, labelled Estimated.
pub const FRAMING_PER_MESSAGE: u64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    Exact,
    ProviderReported,
    Estimated,
    Unknown,
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Confidence::Exact => "exact",
            Confidence::ProviderReported => "provider-reported",
            Confidence::Estimated => "estimated",
            Confidence::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub group: String,
    pub label: String,
    pub tokens: u64,
    pub bytes: u64,
    /// Content fingerprint for tool results (repeat detection); 0 when not applicable.
    pub fingerprint: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Accounted {
    pub items: Vec<Item>,
    pub messages: u64,
    pub offered_tools: Vec<String>,
}

impl Accounted {
    pub fn estimated_total(&self) -> u64 {
        self.items.iter().map(|i| i.tokens).sum()
    }
    pub fn by_group(&self) -> BTreeMap<String, u64> {
        let mut m = BTreeMap::new();
        for i in &self.items {
            *m.entry(i.group.clone()).or_insert(0) += i.tokens;
        }
        m
    }
}

fn fnv(s: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn text_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::Str(s)) => s.clone(),
        Some(other) => json::to_string(other),
        None => String::new(),
    }
}

fn system_group(heading: &str) -> (&'static str, String) {
    let h = heading.to_lowercase();
    if h.contains("memory") {
        ("memory", format!("Memory instructions: {}", heading))
    } else if h.contains("skill") {
        ("skills", format!("Skill instructions: {}", heading))
    } else if h.contains("agent") || h.contains("handoff") {
        ("skills", format!("Agent instructions: {}", heading))
    } else if h.contains("project") || h.contains("rules") || h.contains("instructions") {
        ("system", format!("Instructions: {}", heading))
    } else if heading.is_empty() {
        ("system", "System prompt".to_string())
    } else {
        ("system", format!("System: {}", heading))
    }
}

/// Splits the assembled system prompt at markdown headings and classifies each section by its heading.
fn account_system(system: &str, out: &mut Vec<Item>) {
    let mut heading = String::new();
    let mut body = String::new();
    let flush = |heading: &str, body: &mut String, out: &mut Vec<Item>| {
        if body.trim().is_empty() {
            body.clear();
            return;
        }
        let (g, label) = system_group(heading);
        out.push(Item { group: g.into(), label, tokens: estimate_tokens(body) as u64, bytes: body.len() as u64, fingerprint: 0 });
        body.clear();
    };
    for line in system.lines() {
        if line.starts_with("# ") || line.starts_with("## ") {
            flush(&heading, &mut body, out);
            heading = line.trim_start_matches('#').trim().to_string();
        }
        body.push_str(line);
        body.push('\n');
    }
    flush(&heading, &mut body, out);
}

fn tool_name(def: &Value) -> String {
    let f = def.get("function").unwrap_or(def);
    f.get("name").and_then(|n| n.as_str()).unwrap_or("?").to_string()
}

/// Which group a tool's RESULT belongs to (what kind of content it injected).
fn result_group(tool: &str) -> &'static str {
    match tool {
        "read" | "glob" | "grep" | "lsp" | "notebook_edit" => "files",
        "skill" => "skills",
        "memory" => "memory",
        "request_capability" | "discover_capabilities" => "tools",
        t if t.starts_with("mcp") => "tools",
        _ => "results",
    }
}

/// Classifies every part of an assembled request. `request` is the exact value the agent loop sent.
pub fn account(request: &Value) -> Accounted {
    let mut out = Accounted::default();
    if let Some(Value::Str(s)) = request.get("system") {
        account_system(s, &mut out.items);
    }
    if let Some(tools) = request.get("tools").and_then(|t| t.as_array()) {
        for d in tools {
            let name = tool_name(d);
            let text = json::to_string(d);
            let group = "tools";
            let label = if name.starts_with("mcp") { format!("MCP tool: {}", name) } else { format!("Tool definition: {}", name) };
            out.items.push(Item { group: group.into(), label, tokens: estimate_tokens(&text) as u64, bytes: text.len() as u64, fingerprint: 0 });
            out.offered_tools.push(name);
        }
    }
    let msgs: Vec<Value> = request.get("messages").and_then(|m| m.as_array()).cloned().unwrap_or_default();
    out.messages = msgs.len() as u64;
    // tool_call id -> (tool name, short argument label)
    let mut calls: HashMap<String, (String, String)> = HashMap::new();
    for m in &msgs {
        if let Some(cs) = m.get("tool_calls").and_then(|c| c.as_array()) {
            for c in cs {
                let id = c.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string();
                let name = c.get("name").and_then(|n| n.as_str()).unwrap_or("?").to_string();
                let arg = c
                    .get("arguments")
                    .and_then(|a| ["path", "file_path", "pattern", "command", "action", "name"].iter().find_map(|k| a.get(k).and_then(|v| v.as_str())))
                    .unwrap_or("")
                    .chars()
                    .take(60)
                    .collect::<String>();
                calls.insert(id, (name, arg));
            }
        }
    }
    for m in &msgs {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("");
        let content = text_of(m.get("content"));
        match role {
            "tool" => {
                let id = m.get("tool_call_id").and_then(|i| i.as_str()).unwrap_or("");
                let (name, arg) = calls.get(id).cloned().unwrap_or(("?".into(), String::new()));
                let label = if arg.is_empty() { name.clone() } else { format!("{} {}", name, arg) };
                out.items.push(Item { group: result_group(&name).into(), label, tokens: estimate_tokens(&content) as u64, bytes: content.len() as u64, fingerprint: fnv(&content) });
            }
            "assistant" => {
                let calls_text = m.get("tool_calls").map(json::to_string).unwrap_or_default();
                if !content.is_empty() {
                    out.items.push(Item { group: "conversation".into(), label: "Assistant message".into(), tokens: estimate_tokens(&content) as u64, bytes: content.len() as u64, fingerprint: 0 });
                }
                if !calls_text.is_empty() && calls_text != "[]" {
                    out.items.push(Item {
                        group: "conversation".into(),
                        label: "Previous tool calls".into(),
                        tokens: estimate_tokens(&calls_text) as u64,
                        bytes: calls_text.len() as u64,
                        fingerprint: 0,
                    });
                }
            }
            _ => {
                let label = if content.starts_with("Summary of earlier steps") { "Summary of earlier steps" } else { "User message" };
                out.items.push(Item { group: "conversation".into(), label: label.into(), tokens: estimate_tokens(&content) as u64, bytes: content.len() as u64, fingerprint: 0 });
            }
        }
    }
    let framing = out.messages * FRAMING_PER_MESSAGE;
    if framing > 0 {
        out.items.push(Item { group: "framing".into(), label: format!("{} messages x {} tokens", out.messages, FRAMING_PER_MESSAGE), tokens: framing, bytes: 0, fingerprint: 0 });
    }
    out
}

/// One recorded step: what Nexdra assembled and what the provider said about it.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub ts: u64,
    pub conversation: String,
    pub run_id: String,
    pub step: u64,
    pub model: String,
    pub items: Vec<Item>,
    pub messages: u64,
    pub offered_tools: Vec<String>,
    pub registered_tools: u64,
    pub provider_input: Option<u64>,
    pub provider_output: Option<u64>,
    pub provider_cached: Option<u64>,
    pub reserved_output: u64,
    pub budget_tokens: u64,
}

impl Snapshot {
    pub fn estimated_total(&self) -> u64 {
        self.items.iter().map(|i| i.tokens).sum()
    }

    pub fn to_value(&self) -> Value {
        let items = self
            .items
            .iter()
            .map(|i| {
                Value::obj()
                    .with("g", Value::str(&i.group))
                    .with("l", Value::str(&i.label))
                    .with("t", Value::Num(i.tokens as f64))
                    .with("b", Value::Num(i.bytes as f64))
                    .with("f", Value::str(&format!("{:x}", i.fingerprint)))
            })
            .collect();
        let opt = |v: Option<u64>| v.map(|n| Value::Num(n as f64)).unwrap_or(Value::Null);
        Value::obj()
            .with("ts", Value::Num(self.ts as f64))
            .with("conversation", Value::str(&self.conversation))
            .with("run", Value::str(&self.run_id))
            .with("step", Value::Num(self.step as f64))
            .with("model", Value::str(&self.model))
            .with("items", Value::Arr(items))
            .with("messages", Value::Num(self.messages as f64))
            .with("offered", Value::Arr(self.offered_tools.iter().map(|t| Value::str(t)).collect()))
            .with("registered", Value::Num(self.registered_tools as f64))
            .with("in", opt(self.provider_input))
            .with("out", opt(self.provider_output))
            .with("cached", opt(self.provider_cached))
            .with("reserved", Value::Num(self.reserved_output as f64))
            .with("budget", Value::Num(self.budget_tokens as f64))
    }

    pub fn from_value(v: &Value) -> Option<Snapshot> {
        let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).filter(|x| *x >= 0).map(|x| x as u64);
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let items = v
            .get("items")?
            .as_array()?
            .iter()
            .map(|i| Item {
                group: i.get("g").and_then(|x| x.as_str()).unwrap_or("").into(),
                label: i.get("l").and_then(|x| x.as_str()).unwrap_or("").into(),
                tokens: i.get("t").and_then(|x| x.as_i64()).unwrap_or(0).max(0) as u64,
                bytes: i.get("b").and_then(|x| x.as_i64()).unwrap_or(0).max(0) as u64,
                fingerprint: i.get("f").and_then(|x| x.as_str()).and_then(|h| u64::from_str_radix(h, 16).ok()).unwrap_or(0),
            })
            .collect();
        Some(Snapshot {
            ts: n("ts")?,
            conversation: s("conversation"),
            run_id: s("run"),
            step: n("step").unwrap_or(0),
            model: s("model"),
            items,
            messages: n("messages").unwrap_or(0),
            offered_tools: v.get("offered").and_then(|o| o.as_array()).map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default(),
            registered_tools: n("registered").unwrap_or(0),
            provider_input: n("in"),
            provider_output: n("out"),
            provider_cached: n("cached"),
            reserved_output: n("reserved").unwrap_or(0),
            budget_tokens: n("budget").unwrap_or(0),
        })
    }
}

/// Append-only history of snapshots, one file per conversation. Separate from the model's transcript on purpose: reading or
/// writing it can never make a later request bigger. Bounded: the oldest lines are dropped past `KEEP`.
pub struct History {
    dir: PathBuf,
}

const KEEP: usize = 400;

impl History {
    pub fn new(state_dir: &Path) -> History {
        History { dir: state_dir.join("context") }
    }

    fn file(&self, conversation: &str) -> PathBuf {
        self.dir.join(format!("{}.jsonl", conversation.replace(['/', '\\', ':', '.'], "_")))
    }

    pub fn append(&self, s: &Snapshot) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.file(&s.conversation);
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
        writeln!(f, "{}", json::to_string(&s.to_value()))?;
        drop(f);
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() > 2_000_000 {
                let mut all = self.load(&s.conversation);
                if all.len() > KEEP {
                    all.drain(..all.len() - KEEP);
                    let text: String = all.iter().map(|x| json::to_string(&x.to_value()) + "\n").collect();
                    let tmp = path.with_extension("tmp");
                    std::fs::write(&tmp, text)?;
                    std::fs::rename(tmp, &path)?;
                }
            }
        }
        Ok(())
    }

    /// Unreadable lines are skipped: a damaged history never stops `/context`.
    pub fn load(&self, conversation: &str) -> Vec<Snapshot> {
        let Ok(text) = std::fs::read_to_string(self.file(conversation)) else { return Vec::new() };
        text.lines().filter_map(|l| json::parse(l).ok()).filter_map(|v| Snapshot::from_value(&v)).collect()
    }

    /// The conversation with the most recent telemetry.
    pub fn latest_conversation(&self) -> Option<String> {
        let rd = std::fs::read_dir(&self.dir).ok()?;
        let mut best: Option<(std::time::SystemTime, String)> = None;
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let t = e.metadata().ok()?.modified().ok()?;
            let name = p.file_stem()?.to_string_lossy().to_string();
            if best.as_ref().map(|(bt, _)| t > *bt).unwrap_or(true) {
                best = Some((t, name));
            }
        }
        best.map(|(_, n)| n)
    }
}

pub fn now_ts() -> u64 {
    crate::now_secs()
}

/// What is known about the model's limits. Each field is `None` when unknown; the report then says "unknown".
#[derive(Debug, Clone, Default)]
pub struct Limits {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub name: Option<String>,
    pub context_window: Option<u64>,
    pub max_input: Option<u64>,
    pub max_output: Option<u64>,
    /// Where those numbers came from (e.g. "provider catalog", "declared in config").
    pub source: Option<String>,
    /// Catalog prices in USD per million tokens (None: unknown, so no cost is shown).
    pub price_input: Option<f64>,
    pub price_output: Option<f64>,
    pub price_cached: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub tag: &'static str,
    pub message: String,
    pub saving_tokens: u64,
}

/// The derived view `/context` renders. Pure data; no I/O.
#[derive(Debug, Clone)]
pub struct Report {
    pub limits: Limits,
    pub last: Snapshot,
    pub groups: Vec<(String, u64)>,
    pub estimated_total: u64,
    /// Calibration: provider-reported input / our estimate, when both exist for the last step.
    pub scale: Option<f64>,
    pub unclassified: Option<i64>,
    /// Occupancy of the NEXT request: the last assembled prompt plus the last answer, scaled by the calibration.
    pub next_estimate: u64,
    pub next_confidence: Confidence,
    pub effective_input_capacity: Option<u64>,
    pub utilization_pct: Option<f64>,
    pub remaining: Option<u64>,
    pub findings: Vec<Finding>,
    pub session_input: u64,
    pub session_output: u64,
    pub session_cached: u64,
    pub requests: u64,
}

pub fn build_report(limits: Limits, history: &[Snapshot]) -> Option<Report> {
    let last = history.last()?.clone();
    let est = last.estimated_total();
    let scale = last.provider_input.filter(|n| *n > 0 && est > 0).map(|n| n as f64 / est as f64);
    let unclassified = last.provider_input.map(|n| n as i64 - est as i64);
    // Next request = last assembled prompt + the assistant's last answer. With a provider count for the last request we
    // start from it (it is the better number); otherwise from our own estimate. The new user message is not known yet.
    let (base, conf) = match last.provider_input {
        Some(n) => (n, Confidence::ProviderReported),
        None => (est, Confidence::Estimated),
    };
    let out_part = last.provider_output.unwrap_or(0);
    let next_estimate = base + out_part;
    let next_confidence = if last.provider_input.is_some() && last.provider_output.is_some() { Confidence::Estimated } else { conf };
    let effective = limits.context_window.map(|w| {
        let by_window = w.saturating_sub(last.reserved_output);
        match limits.max_input {
            Some(mi) => by_window.min(mi),
            None => by_window,
        }
    });
    let utilization = limits.context_window.filter(|w| *w > 0).map(|w| next_estimate as f64 * 100.0 / w as f64);
    let remaining = effective.map(|e| e.saturating_sub(next_estimate));
    let mut groups: Vec<(String, u64)> = last
        .items
        .iter()
        .fold(BTreeMap::new(), |mut m: BTreeMap<String, u64>, i| {
            *m.entry(i.group.clone()).or_insert(0) += i.tokens;
            m
        })
        .into_iter()
        .collect();
    groups.sort_by_key(|g| std::cmp::Reverse(g.1));
    let session_input = history.iter().filter_map(|s| s.provider_input).sum();
    let session_output = history.iter().filter_map(|s| s.provider_output).sum();
    let session_cached = history.iter().filter_map(|s| s.provider_cached).sum();
    let mut r = Report {
        limits,
        findings: Vec::new(),
        groups,
        estimated_total: est,
        scale,
        unclassified,
        next_estimate,
        next_confidence,
        effective_input_capacity: effective,
        utilization_pct: utilization,
        remaining,
        session_input,
        session_output,
        session_cached,
        requests: history.len() as u64,
        last,
    };
    r.findings = analyze(&r, history);
    Some(r)
}

/// Read-only analysis: every finding says what it saw and what could be saved. Nothing is changed or deleted.
pub fn analyze(r: &Report, history: &[Snapshot]) -> Vec<Finding> {
    let mut f = Vec::new();
    let total = r.estimated_total.max(1);
    if let Some(p) = r.utilization_pct {
        if p >= 90.0 {
            f.push(Finding { tag: "WARNING", message: format!("Context is {:.0}% full: the next request may not fit.", p), saving_tokens: 0 });
        } else if p >= 75.0 {
            f.push(Finding { tag: "WARNING", message: format!("Context usage ({:.0}%) is approaching the limit.", p), saving_tokens: 0 });
        }
    }
    if let Some(rem) = r.remaining {
        if rem == 0 && r.limits.context_window.is_some() {
            f.push(Finding { tag: "WARNING", message: "The next request is estimated to exceed the effective input capacity (overflow).".into(), saving_tokens: 0 });
        }
    }
    let share = |g: &str| r.groups.iter().find(|(k, _)| k == g).map(|(_, t)| *t).unwrap_or(0);
    let tools = share("tools");
    if tools * 100 / total >= 35 && tools >= 1500 {
        let mut defs: Vec<&Item> = r.last.items.iter().filter(|i| i.label.starts_with("Tool definition") || i.label.starts_with("MCP tool")).collect();
        defs.sort_by_key(|i| std::cmp::Reverse(i.tokens));
        let top: Vec<String> = defs.iter().take(3).map(|i| format!("{} ({})", i.label.split(": ").last().unwrap_or(""), i.tokens)).collect();
        f.push(Finding {
            tag: "ANALYSIS",
            message: format!("Tool definitions take {} tokens ({}% of the prompt); largest: {}.", tools, tools * 100 / total, top.join(", ")),
            saving_tokens: tools / 2,
        });
        f.push(Finding { tag: "SUGGESTION", message: "Offer tool schemas on demand (harness-first mode) instead of all at once.".into(), saving_tokens: tools / 2 });
    }
    let sys = share("system");
    if sys >= 6000 && sys * 100 / total >= 30 {
        f.push(Finding { tag: "ANALYSIS", message: format!("The system prompt is large ({} tokens, {}% of the prompt).", sys, sys * 100 / total), saving_tokens: sys / 4 });
    }
    let mem = share("memory");
    if mem >= 3000 {
        f.push(Finding { tag: "ANALYSIS", message: format!("Memory content in the prompt is {} tokens; retrieved memories could be limited to the top few.", mem), saving_tokens: mem / 3 });
    }
    // Large tool outputs and repeated content.
    let mut seen: HashMap<u64, (u64, u64)> = HashMap::new();
    for i in r.last.items.iter().filter(|i| i.fingerprint != 0 && i.tokens >= 200) {
        let e = seen.entry(i.fingerprint).or_insert((0, i.tokens));
        e.0 += 1;
    }
    let dup_saving: u64 = seen.values().filter(|(n, _)| *n > 1).map(|(n, t)| (n - 1) * t).sum();
    if dup_saving > 0 {
        f.push(Finding { tag: "ANALYSIS", message: format!("{} tokens are repeated tool output (the same content was loaded more than once).", dup_saving), saving_tokens: dup_saving });
        f.push(Finding { tag: "SUGGESTION", message: "Avoid re-reading unchanged files; the earlier copy is already in the context.".into(), saving_tokens: dup_saving });
    }
    let mut big: Vec<&Item> = r.last.items.iter().filter(|i| matches!(i.group.as_str(), "files" | "results") && i.tokens >= 2000).collect();
    big.sort_by_key(|i| std::cmp::Reverse(i.tokens));
    for i in big.iter().take(3) {
        f.push(Finding {
            tag: "OPTIMIZATION",
            message: format!("'{}' is {} tokens; a long output could be summarized while its source stays available.", i.label, i.tokens),
            saving_tokens: i.tokens * 2 / 3,
        });
    }
    if share("files") >= 3000 {
        let n = r.last.items.iter().filter(|i| i.group == "files").count();
        f.push(Finding { tag: "ANALYSIS", message: format!("{} file/search results hold {} tokens; unused ones could be dropped.", n, share("files")), saving_tokens: share("files") / 3 });
    }
    // Sudden growth between consecutive requests (provider counts when present, else estimates).
    let size = |s: &Snapshot| s.provider_input.unwrap_or_else(|| s.estimated_total());
    if history.len() >= 2 {
        let (a, b) = (size(&history[history.len() - 2]), size(history.last().unwrap()));
        if a > 0 && b > a && b - a >= 4000 && b as f64 >= a as f64 * 1.5 {
            f.push(Finding { tag: "ANALYSIS", message: format!("Context jumped from {} to {} tokens between the last two requests.", a, b), saving_tokens: 0 });
        }
    }
    if r.offered_registered_gap() > 0 {
        f.push(Finding {
            tag: "ANALYSIS",
            message: format!("{} of {} registered tools are not offered in this request (they cost nothing until offered).", r.offered_registered_gap(), r.last.registered_tools),
            saving_tokens: 0,
        });
    }
    f
}

impl Report {
    pub fn offered_registered_gap(&self) -> u64 {
        self.last.registered_tools.saturating_sub(self.last.offered_tools.len() as u64)
    }
    pub fn potential_saving(&self) -> u64 {
        // Findings that describe the same tokens must not be added twice: take the largest per tag family.
        self.findings.iter().filter(|f| f.tag == "SUGGESTION" || f.tag == "OPTIMIZATION").map(|f| f.saving_tokens).sum::<u64>().min(self.estimated_total)
    }
}
