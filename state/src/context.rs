//! Context Manager (spec section 13). Assembles model context from sources under a token budget.
//! Critical items (instructions, the active task, items marked critical) are never dropped; if they
//! alone exceed the budget the call FAILS instead of silently discarding them. Everything else that
//! is dropped or summarized is reported with a reason. Token counts are estimates (about 4 chars each).

use crate::labels::{Sensitivity, Trust};

/// A conservative offline estimate (no tokenizer ships with Nexdra: zero third-party dependencies and no model
/// vocabulary). Plain letters, digits and spaces cost about 1 token per 4 characters; ASCII punctuation and symbols
/// (JSON, code, paths) are usually one token each or two together, so they cost 1 per 2; every non-ASCII character
/// costs 1 (CJK, emoji and many accented scripts are 1 or more tokens per character). The estimate leans high on
/// purpose: a budget that is too tight only trims earlier, one that is too loose breaks the request. The agent loop also
/// calibrates against the token counts providers report (see `agent.rs`), which is what corrects it for a real model.
pub fn estimate_tokens(text: &str) -> usize {
    let (mut plain, mut punct, mut wide) = (0usize, 0usize, 0usize);
    for c in text.chars() {
        if !c.is_ascii() {
            wide += 1;
        } else if c.is_ascii_alphanumeric() || c == ' ' || c == '\n' || c == '\t' {
            plain += 1;
        } else {
            punct += 1;
        }
    }
    plain.div_ceil(4) + punct.div_ceil(2) + wide
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Instruction,
    Task,
    History,
    ToolResult,
    Memory,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextItem {
    pub id: String,
    pub kind: Kind,
    pub source: String,
    pub text: String,
    pub timestamp: u64,
    pub relevance: f64, // 0.0 ..= 1.0
    pub trust: Trust,
    pub sensitivity: Sensitivity,
    pub tokens: usize,
    pub critical: bool,
}

impl ContextItem {
    pub fn new(id: &str, kind: Kind, source: &str, text: &str, timestamp: u64) -> ContextItem {
        ContextItem {
            id: id.into(),
            kind,
            source: source.into(),
            text: text.into(),
            timestamp,
            relevance: 0.5,
            trust: Trust::Tool,
            sensitivity: Sensitivity::Normal,
            tokens: estimate_tokens(text),
            critical: matches!(kind, Kind::Instruction | Kind::Task),
        }
    }
    /// Like `new`, for a caller that already measured `text` (a long conversation re-assembles every step; measuring
    /// each old item again each time is the dominant cost).
    pub fn measured(id: &str, kind: Kind, source: &str, text: &str, timestamp: u64, tokens: usize) -> ContextItem {
        let mut i = ContextItem::new(id, kind, source, "", timestamp);
        i.text = text.into();
        i.tokens = tokens;
        i
    }
    pub fn relevance(mut self, r: f64) -> Self {
        self.relevance = r.clamp(0.0, 1.0);
        self
    }
    pub fn trust(mut self, t: Trust) -> Self {
        self.trust = t;
        self
    }
    pub fn sensitivity(mut self, s: Sensitivity) -> Self {
        self.sensitivity = s;
        self
    }
    pub fn critical(mut self, c: bool) -> Self {
        self.critical = c;
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ContextError {
    CriticalExceedsBudget { needed: usize, budget: usize },
}

impl std::fmt::Display for ContextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ContextError::CriticalExceedsBudget { needed, budget } = self;
        write!(f, "critical context needs {} tokens but the budget is {}", needed, budget)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Assembly {
    /// Kept items in chronological order; a summary item (source "summary") may stand in for older history.
    pub items: Vec<ContextItem>,
    pub dropped: Vec<(String, String)>,
    pub summarized: Vec<String>,
    pub total_tokens: usize,
    pub budget: usize,
}

pub type Summarizer<'a> = &'a dyn Fn(&[&ContextItem]) -> String;

/// Default summary: one short line per item. Not model quality; a model summarizer can be plugged in.
pub fn extractive_summary(items: &[&ContextItem]) -> String {
    items
        .iter()
        .map(|i| {
            let first: String = i.text.lines().next().unwrap_or("").chars().take(120).collect();
            format!("- {}: {}", i.source, first)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn priority(i: &ContextItem, newest: u64, oldest: u64) -> f64 {
    let kind = match i.kind {
        Kind::ToolResult => 0.7,
        Kind::History => 0.5,
        Kind::Memory => 0.4,
        Kind::Instruction | Kind::Task => 1.0,
    };
    let span = (newest - oldest).max(1) as f64;
    let recency = (i.timestamp - oldest) as f64 / span;
    kind + 0.5 * i.relevance + 0.3 * recency
}

pub fn assemble(items: &[ContextItem], budget: usize, summarize: Summarizer) -> Result<Assembly, ContextError> {
    let mut dropped: Vec<(String, String)> = Vec::new();
    let usable: Vec<&ContextItem> = items
        .iter()
        .filter(|i| {
            if i.sensitivity == Sensitivity::Secret {
                dropped.push((i.id.clone(), "secret content is never sent to a model".into()));
                false
            } else {
                true
            }
        })
        .collect();
    let (critical, rest): (Vec<&ContextItem>, Vec<&ContextItem>) = usable.into_iter().partition(|i| i.critical);
    let mut used: usize = critical.iter().map(|i| i.tokens).sum();
    if used > budget {
        return Err(ContextError::CriticalExceedsBudget { needed: used, budget });
    }
    let newest = rest.iter().map(|i| i.timestamp).max().unwrap_or(0);
    let oldest = rest.iter().map(|i| i.timestamp).min().unwrap_or(0);
    let mut ranked = rest.clone();
    ranked.sort_by(|a, b| priority(b, newest, oldest).partial_cmp(&priority(a, newest, oldest)).unwrap_or(std::cmp::Ordering::Equal).then(a.id.cmp(&b.id)));
    let mut kept: Vec<ContextItem> = critical.into_iter().cloned().collect();
    let mut overflow_history: Vec<&ContextItem> = Vec::new();
    for i in ranked {
        if used + i.tokens <= budget {
            used += i.tokens;
            kept.push(i.clone());
        } else if i.kind == Kind::History {
            overflow_history.push(i);
        } else {
            dropped.push((i.id.clone(), format!("over budget ({} tokens, {} left)", i.tokens, budget - used)));
        }
    }
    let mut summarized = Vec::new();
    if !overflow_history.is_empty() {
        overflow_history.sort_by_key(|i| (i.timestamp, i.id.clone()));
        // Summarize as many of the newest overflowing items as fit; the oldest are dropped with a reason.
        let mut chosen = None;
        for k in (1..=overflow_history.len()).rev() {
            let group = &overflow_history[overflow_history.len() - k..];
            let text = summarize(group);
            let tokens = estimate_tokens(&text);
            if !text.trim().is_empty() && used + tokens <= budget {
                chosen = Some((k, text, tokens));
                break;
            }
        }
        let covered = chosen.as_ref().map(|c| c.0).unwrap_or(0);
        for i in &overflow_history[..overflow_history.len() - covered] {
            dropped.push((i.id.clone(), "over budget and too old to fit in the summary".into()));
        }
        if let Some((k, text, tokens)) = chosen {
            let group = &overflow_history[overflow_history.len() - k..];
            let ts = group.iter().map(|i| i.timestamp).max().unwrap_or(0);
            let mut sm = ContextItem::new("summary", Kind::History, "summary", &text, ts);
            sm.trust = Trust::Tool;
            used += tokens;
            summarized = group.iter().map(|i| i.id.clone()).collect();
            kept.push(sm);
        }
    }
    kept.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.id.cmp(&b.id)));
    Ok(Assembly { items: kept, dropped, summarized, total_tokens: used, budget })
}

impl Assembly {
    /// Plain-text rendering; content that is not user-trusted is labelled so a model sees its origin.
    pub fn render(&self) -> String {
        self.items
            .iter()
            .map(|i| match i.trust {
                Trust::User => format!("[{}]\n{}", i.source, i.text),
                t => format!("[{} | {}]\n{}", i.source, t.label(), i.text),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}
