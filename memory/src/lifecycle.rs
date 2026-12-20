//! Phase 7: the persistent-memory lifecycle.
//!
//! Formation is never automatic. A candidate becomes a *proposal*; the harness validates it (size, scope, source
//! references, secrets), evaluates relevance, detects exact and near duplicates and conflicting facts, and only then
//! commits - immediately when policy allows (an explicit, clearly scoped user request without conflicts), otherwise
//! after approval. Every change is a new version of the same record, so nothing is overwritten; superseding or
//! consolidating never destroys the originals. Scopes (`global`, `project:<id>`, `conversation:<id>`, `user:<id>`) are
//! separate namespaces and no function here reads across them.
//!
//! The decision of WHEN to remember or recall belongs to the model (spec 16); this module only validates and executes.
//! Fact extraction and conflict detection are deterministic heuristics over English and Arabic sentence patterns:
//! they find common cases (`my X is Y`, `I prefer Y`, `use X for Y`, `X is Y`), not arbitrary paraphrase.

use crate::analysis;
use crate::engine::{Engine, EngineError, NewRecord, Record};
use crate::graph;
use crate::hybrid::scope_allows;
use crate::lexical::parse_query;
use crate::util::{now_ms, sha256_hex};
use nexdra_kernel::json::Value;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Conversation,
    Global,
    Project,
    Knowledge,
    Experience,
    Task,
    Event,
    Reference,
}

impl Category {
    pub const ALL: [Category; 8] = [Category::Conversation, Category::Global, Category::Project, Category::Knowledge, Category::Experience, Category::Task, Category::Event, Category::Reference];
    pub fn label(&self) -> &'static str {
        match self {
            Category::Conversation => "conversation",
            Category::Global => "global",
            Category::Project => "project",
            Category::Knowledge => "knowledge",
            Category::Experience => "experience",
            Category::Task => "task",
            Category::Event => "event",
            Category::Reference => "reference",
        }
    }
    pub fn parse(s: &str) -> Option<Category> {
        Category::ALL.into_iter().find(|c| c.label() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Knowledge {
    Unknown,
    Uncertain,
    Inferred,
    Confirmed,
}

impl Knowledge {
    pub fn label(&self) -> &'static str {
        match self {
            Knowledge::Confirmed => "CONFIRMED",
            Knowledge::Inferred => "INFERRED",
            Knowledge::Uncertain => "UNCERTAIN",
            Knowledge::Unknown => "UNKNOWN",
        }
    }
    pub fn parse(s: &str) -> Option<Knowledge> {
        Some(match s.to_uppercase().as_str() {
            "CONFIRMED" => Knowledge::Confirmed,
            "INFERRED" => Knowledge::Inferred,
            "UNCERTAIN" => Knowledge::Uncertain,
            "UNKNOWN" => Knowledge::Unknown,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trust {
    ModelClaim,
    Tool,
    User,
}

impl Trust {
    pub fn label(&self) -> &'static str {
        match self {
            Trust::User => "user",
            Trust::Tool => "tool",
            Trust::ModelClaim => "model_claim",
        }
    }
    pub fn parse(s: &str) -> Option<Trust> {
        Some(match s {
            "user" => Trust::User,
            "tool" => Trust::Tool,
            "model_claim" => Trust::ModelClaim,
            _ => return None,
        })
    }
}

/// What the requester (the model, relaying the user) says about retention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Persistence {
    /// The user explicitly asked to keep it for future sessions and the scope is clear.
    ExplicitFuture,
    /// The model thinks it is worth keeping; nobody asked.
    Suggested,
    /// "Remember this" with no clear duration or scope.
    Unspecified,
}

#[derive(Clone, Debug)]
pub struct Proposal {
    pub text: String,
    pub category: Category,
    pub scope: String,
    pub source_refs: Vec<String>,
    pub trust: Trust,
    pub persistence: Persistence,
    pub knowledge: Knowledge,
    pub confidence: f64,
    pub importance: f64,
    pub evidence: Vec<String>,
    pub tags: Vec<String>,
    pub valid_until: Option<u64>,
    pub derived_from: Vec<String>,
    /// Keep a near-duplicate as a separate record (exact duplicates are never stored twice).
    pub allow_near_duplicate: bool,
}

impl Proposal {
    pub fn new(text: &str, category: Category, scope: &str, source_refs: &[&str]) -> Proposal {
        Proposal {
            text: text.into(),
            category,
            scope: scope.into(),
            source_refs: source_refs.iter().map(|s| s.to_string()).collect(),
            trust: Trust::ModelClaim,
            persistence: Persistence::Suggested,
            knowledge: Knowledge::Inferred,
            confidence: 0.6,
            importance: 0.5,
            evidence: vec![],
            tags: vec![],
            valid_until: None,
            derived_from: vec![],
            allow_near_duplicate: false,
        }
    }
    pub fn user_explicit(mut self) -> Self {
        self.trust = Trust::User;
        self.persistence = Persistence::ExplicitFuture;
        self.knowledge = Knowledge::Confirmed;
        self.confidence = 0.95;
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConflictKind {
    ValueMismatch,
    Negation,
    Numeric,
}

#[derive(Clone, Debug)]
pub struct Conflict {
    pub memory_id: String,
    pub kind: ConflictKind,
    pub existing_text: String,
    pub existing_trust: Trust,
    pub detail: String,
    /// What the authority rules would do: `supersede_existing`, `ask_user`, `keep_existing`.
    pub suggestion: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Committed,
    /// Stored as a proposal that waits for approval (policy or conflicts).
    Pending,
    /// Retention scope is unclear: nothing was stored; the caller should ask the user.
    Clarify,
    Irrelevant,
    Duplicate,
    Unsafe,
}

impl Outcome {
    pub fn label(&self) -> &'static str {
        match self {
            Outcome::Committed => "committed",
            Outcome::Pending => "pending",
            Outcome::Clarify => "clarify",
            Outcome::Irrelevant => "irrelevant",
            Outcome::Duplicate => "duplicate",
            Outcome::Unsafe => "unsafe",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProposalResult {
    pub outcome: Outcome,
    pub proposal_id: Option<String>,
    pub memory_id: Option<String>,
    pub duplicate_of: Option<String>,
    pub conflicts: Vec<Conflict>,
    /// The committed content was read back from storage and its SHA-256 matches.
    pub verified: bool,
    pub reasons: Vec<String>,
    pub source_refs: Vec<String>,
    pub content_hash: String,
}

#[derive(Clone, Debug)]
pub struct Policy {
    /// Commit at once when the user explicitly asked, the scope is clear and nothing conflicts.
    pub auto_commit_explicit_user: bool,
    /// The model is the author of memory: its own proposals commit at once when nothing conflicts, are not secret, not
    /// duplicates and cite a source. They stay labelled `model_claim`/`inferred` and rank below confirmed user facts.
    pub model_autonomy: bool,
    pub near_duplicate_threshold: f64,
    pub min_chars: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Policy { auto_commit_explicit_user: true, model_autonomy: false, near_duplicate_threshold: 0.85, min_chars: 8 }
    }
}

#[derive(Clone, Debug)]
pub enum Resolution {
    /// The new memory replaces the named one (kept in history, no longer returned by default searches).
    Supersede(String),
    /// Keep both and mark both UNCERTAIN, linked with `conflicts_with`.
    KeepBoth,
}

#[derive(Clone, Debug)]
pub struct MemoryView {
    pub id: String,
    pub scope: String,
    pub category: String,
    pub text: String,
    pub knowledge: Knowledge,
    pub confidence: f64,
    pub trust: Trust,
    pub ver: u64,
    pub importance: f64,
    pub state: String,
    pub source_refs: Vec<String>,
    pub derived_from: Vec<String>,
    pub valid_until: Option<u64>,
    pub updated: u64,
    pub content_hash: String,
}

// ------------------------------------------------------------------ analysis helpers

#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub subject: String,
    pub attr: String,
    pub value: String,
}

const DETERMINERS: &[&str] = &["the", "a", "an", "this", "that", "our", "their", "its", "his", "her", "ال"];
const NEGATIONS: &[&str] = &["not", "no", "never", "cannot", "without", "isn", "doesn", "don", "didn", "won", "wasn", "aren", "لا", "ليس", "ليست", "لم", "لن"];
const CHATTER: &[&str] = &["thanks", "thank", "ok", "okay", "hello", "hi", "hey", "yes", "no", "sure", "great", "cool", "bye", "شكرا", "مرحبا", "اهلا", "تمام", "حسنا", "نعم", "لا", "ممتاز"];

fn key_of(words: &[String]) -> String {
    let mut v: Vec<String> = words.iter().filter(|w| !DETERMINERS.contains(&w.as_str())).map(|w| analysis::stem(w)).collect();
    v.sort();
    v.join(" ")
}

fn value_key(words: &[String]) -> String {
    words.iter().filter(|w| !DETERMINERS.contains(&w.as_str())).map(|w| analysis::stem(w)).collect::<Vec<_>>().join(" ")
}

pub fn extract_facts(text: &str) -> Vec<Fact> {
    let mut out = vec![];
    for sentence in text.split(['.', '!', '?', '؟', '\n', ';']) {
        let ws: Vec<String> = analysis::words(sentence).into_iter().map(|(w, _)| w).collect();
        if ws.len() < 2 {
            continue;
        }
        let pos = |words: &[&str]| ws.iter().position(|w| words.contains(&w.as_str()));
        if ws[0] == "my" {
            if let Some(i) = pos(&["is", "are"]) {
                if i >= 2 && i + 1 < ws.len() {
                    out.push(Fact { subject: format!("user {}", key_of(&ws[1..i])), attr: "is".into(), value: value_key(&ws[i + 1..]) });
                    continue;
                }
            }
        }
        if ws[0] == "i" && ws.len() >= 3 && ["prefer", "like", "choose"].contains(&ws[1].as_str()) {
            out.push(Fact { subject: "user".into(), attr: "prefers".into(), value: value_key(&ws[2..]) });
            continue;
        }
        if ws[0] == "اسمي" {
            out.push(Fact { subject: "user name".into(), attr: "is".into(), value: value_key(&ws[1..]) });
            continue;
        }
        if ws[0] == "افضل" {
            out.push(Fact { subject: "user".into(), attr: "prefers".into(), value: value_key(&ws[1..]) });
            continue;
        }
        if let (Some(u), Some(f)) = (pos(&["use", "uses", "using"]), pos(&["for"])) {
            if f > u + 1 && f + 1 < ws.len() {
                out.push(Fact { subject: key_of(&ws[f + 1..]), attr: "uses".into(), value: value_key(&ws[u + 1..f]) });
                continue;
            }
        }
        // "X lives in Y", "X works at Y", "X is based in Y", "X was born in Y": one value per subject and attribute.
        const ATTR_VERBS: &[&str] = &["lives", "live", "works", "work", "located", "based", "born", "moved", "studies", "يسكن", "تسكن", "يعيش", "تعيش", "يعمل", "تعمل", "ولد", "ولدت"];
        const PREPS: &[&str] = &["in", "at", "to", "for", "near", "from", "في", "ب", "الى", "عند"];
        if let Some(v) = pos(ATTR_VERBS) {
            if v >= 1 && v + 2 < ws.len() && PREPS.contains(&ws[v + 1].as_str()) {
                let subject = key_of(&ws[..v].iter().filter(|w| !["is", "was", "are", "were"].contains(&w.as_str())).cloned().collect::<Vec<_>>());
                if !subject.is_empty() {
                    out.push(Fact { subject, attr: ws[v].clone(), value: value_key(&ws[v + 2..]) });
                    continue;
                }
            }
        }
        if ws.len() < 3 {
            continue;
        }
        if let Some(i) = pos(&["is", "are", "هو", "هي"]) {
            if (1..=6).contains(&i) && i + 1 < ws.len() {
                let subject = key_of(&ws[..i]);
                if !subject.is_empty() {
                    out.push(Fact { subject, attr: "is".into(), value: value_key(&ws[i + 1..]) });
                }
            }
        }
    }
    out
}

pub fn has_negation(text: &str) -> bool {
    analysis::words(text).iter().any(|(w, _)| NEGATIONS.contains(&w.as_str()))
}

fn numbers(text: &str) -> BTreeSet<String> {
    analysis::words(text).into_iter().map(|w| w.0).filter(|w| w.chars().all(|c| c.is_ascii_digit())).collect()
}

/// A statement that is not worth keeping: too short once stop words are gone, or plain conversational filler.
pub fn is_irrelevant(text: &str) -> bool {
    let ws: Vec<String> = analysis::words(text).into_iter().map(|w| w.0).collect();
    ws.is_empty() || ws.iter().all(|w| CHATTER.contains(&w.as_str())) || analysis::analyze(text).len() < 2
}

pub fn looks_secret(text: &str) -> Option<&'static str> {
    let l = text.to_lowercase();
    if l.contains("-----begin") && l.contains("private key") {
        return Some("a private key");
    }
    for w in text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == '=' || c == ':') {
        let n = w.chars().count();
        if (w.starts_with("sk-") || w.starts_with("ghp_") || w.starts_with("xox") || w.starts_with("AKIA")) && n >= 20 {
            return Some("an access token or API key");
        }
        if n >= 32
            && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            && w.chars().any(|c| c.is_ascii_digit())
            && w.chars().any(|c| c.is_ascii_uppercase())
            && w.chars().any(|c| c.is_ascii_lowercase())
        {
            return Some("a long random-looking secret");
        }
    }
    for k in ["password is", "password:", "passwd:", "secret key", "api key is", "api_key=", "apikey="] {
        if l.contains(k) {
            return Some("a password or key");
        }
    }
    None
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    a.intersection(b).count() as f64 / a.union(b).count() as f64
}

fn str_arr(v: &[String]) -> Value {
    Value::Arr(v.iter().map(|s| Value::str(s)).collect())
}

fn get_arr(b: &Value, k: &str) -> Vec<String> {
    b.get(k).and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default()
}

fn get_f(b: &Value, k: &str, d: f64) -> f64 {
    b.get(k).and_then(crate::util::as_f64).unwrap_or(d)
}

fn get_s<'a>(b: &'a Value, k: &str) -> &'a str {
    b.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

/// `global`, `project:<id>`, `conversation:<id>`, `user:<id>`.
pub fn valid_scope(s: &str) -> bool {
    s == "global" || ["project:", "conversation:", "user:"].iter().any(|p| s.strip_prefix(p).map(|r| !r.is_empty() && r.len() <= 120 && !r.contains(['*', '\n'])).unwrap_or(false))
}

/// Most records of one scope that `list` will read (a scope larger than this must be split, never silently truncated).
pub const MAX_LISTED: usize = 20_000;

pub fn view_of(r: &Record) -> MemoryView {
    MemoryView {
        id: r.id.clone(),
        scope: r.ns.clone(),
        category: get_s(&r.body, "category").to_string(),
        text: get_s(&r.body, "text").to_string(),
        knowledge: Knowledge::parse(get_s(&r.body, "knowledge")).unwrap_or(Knowledge::Unknown),
        confidence: get_f(&r.body, "confidence", 0.5),
        trust: Trust::parse(get_s(&r.body, "trust")).unwrap_or(Trust::ModelClaim),
        ver: r.ver,
        importance: get_f(&r.body, "importance", 0.5),
        state: if r.kind == "memory_archived" { get_s(&r.body, "state").to_string() } else { "active".to_string() },
        source_refs: get_arr(&r.body, "source_refs"),
        derived_from: get_arr(&r.body, "derived_from"),
        valid_until: r.body.get("valid_until").and_then(|x| x.as_i64()).map(|x| x as u64),
        updated: r.ts,
        content_hash: get_s(&r.body, "content_hash").to_string(),
    }
}

// ------------------------------------------------------------------ the lifecycle

pub struct Lifecycle {
    pub engine: Arc<Engine>,
    pub policy: Policy,
    gate: Mutex<()>,
}

impl Lifecycle {
    pub fn new(engine: Arc<Engine>, policy: Policy) -> Lifecycle {
        Lifecycle { engine, policy, gate: Mutex::new(()) }
    }

    fn similar(&self, scope: &str, text: &str, limit: usize) -> Result<Vec<Record>, EngineError> {
        let q: String = text.chars().take(600).collect();
        let sc = scope.to_string();
        let c = self.engine.catalog().clone();
        let live = move |d: &crate::lexical::DocInfo| d.ns == sc && d.kind == "memory" && c.latest(&d.id).ok().flatten().map(|v| v.seq == d.seq).unwrap_or(false);
        let hits = self.engine.lex().search(&parse_query(&q), limit, &live)?;
        let mut out = vec![];
        for h in hits {
            if let Some(r) = self.engine.get(&h.doc.id)? {
                out.push(r);
            }
        }
        Ok(out)
    }

    /// Facts and wording of `text` against the existing active memories of `scope`.
    pub fn find_conflicts(&self, scope: &str, text: &str, new_trust: Trust) -> Result<Vec<Conflict>, EngineError> {
        let new_facts = extract_facts(text);
        let new_terms = analysis::term_set(text);
        let (new_neg, new_nums) = (has_negation(text), numbers(text));
        let mut out: Vec<Conflict> = vec![];
        for r in self.similar(scope, text, 30)? {
            let v = view_of(&r);
            if v.text == text {
                continue;
            }
            let mut found: Option<(ConflictKind, String)> = None;
            for nf in &new_facts {
                for ef in extract_facts(&v.text) {
                    if nf.subject == ef.subject && nf.attr == ef.attr && nf.value != ef.value {
                        found = Some((ConflictKind::ValueMismatch, format!("'{}' {} '{}' here, '{}' in the stored memory", nf.subject, nf.attr, nf.value, ef.value)));
                    }
                }
            }
            if found.is_none() {
                let sim = jaccard(&new_terms, &analysis::term_set(&v.text));
                if sim >= 0.5 && has_negation(&v.text) != new_neg {
                    found = Some((ConflictKind::Negation, "similar statements, one of them negated".into()));
                } else if sim >= 0.5 && numbers(&v.text) != new_nums && !(new_nums.is_empty() && numbers(&v.text).is_empty()) {
                    found = Some((ConflictKind::Numeric, format!("similar statements with different numbers ({:?} vs {:?})", new_nums, numbers(&v.text))));
                }
            }
            if let Some((kind, detail)) = found {
                let suggestion = if new_trust == Trust::User && v.trust != Trust::User {
                    "supersede_existing"
                } else if new_trust == Trust::User {
                    "ask_user"
                } else if v.trust >= new_trust && v.knowledge >= Knowledge::Inferred {
                    "keep_existing"
                } else {
                    "ask_user"
                };
                out.push(Conflict { memory_id: v.id, kind, existing_text: v.text, existing_trust: v.trust, detail, suggestion });
            }
        }
        Ok(out)
    }

    fn base_body(&self, p: &Proposal, hash: &str) -> Value {
        Value::obj()
            .with("text", Value::str(&p.text))
            .with("category", Value::str(p.category.label()))
            .with("knowledge", Value::str(p.knowledge.label()))
            .with("confidence", Value::Num(p.confidence))
            .with("trust", Value::str(p.trust.label()))
            .with("importance", Value::Num(p.importance))
            .with("evidence", str_arr(&p.evidence))
            .with("tags", str_arr(&p.tags))
            .with("source_refs", str_arr(&p.source_refs))
            .with("derived_from", str_arr(&p.derived_from))
            .with("content_hash", Value::str(hash))
            .with("valid_until", p.valid_until.map(|v| Value::Num(v as f64)).unwrap_or(Value::Null))
    }

    fn result(&self, outcome: Outcome, p: &Proposal, hash: &str, reasons: Vec<String>) -> ProposalResult {
        ProposalResult {
            outcome,
            proposal_id: None,
            memory_id: None,
            duplicate_of: None,
            conflicts: vec![],
            verified: false,
            reasons,
            source_refs: p.source_refs.clone(),
            content_hash: hash.to_string(),
        }
    }

    /// Validates, evaluates and either commits, stores a pending proposal, or refuses - with the reasons.
    pub fn propose(&self, p: Proposal) -> Result<ProposalResult, EngineError> {
        let _g = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if !valid_scope(&p.scope) {
            return Err(EngineError::Invalid(format!("scope '{}' must be global, project:<id>, conversation:<id> or user:<id>", p.scope)));
        }
        if (p.category == Category::Project && !p.scope.starts_with("project:")) || (p.category == Category::Conversation && !p.scope.starts_with("conversation:")) {
            return Err(EngineError::Invalid(format!("a {} memory needs a matching scope", p.category.label())));
        }
        let text = p.text.trim().to_string();
        let hash = sha256_hex(text.as_bytes());
        if text.chars().count() > 8000 {
            return Err(EngineError::Invalid("memory text must be at most 8000 characters; store large content as a referenced artifact".into()));
        }
        if p.source_refs.is_empty() || p.source_refs.iter().any(|s| s.trim().is_empty()) {
            return Err(EngineError::Invalid("at least one source reference is required (message id, file#range, artifact id...)".into()));
        }
        if !(0.0..=1.0).contains(&p.confidence) || !(0.0..=1.0).contains(&p.importance) {
            return Err(EngineError::Invalid("confidence and importance must be between 0 and 1".into()));
        }
        let p = Proposal { text: text.clone(), ..p };
        if let Some(what) = looks_secret(&text) {
            return Ok(self.result(Outcome::Unsafe, &p, &hash, vec![format!("the text appears to contain {}; secrets are never stored in memory", what)]));
        }
        if text.chars().count() < self.policy.min_chars || is_irrelevant(&text) {
            return Ok(self.result(Outcome::Irrelevant, &p, &hash, vec!["not worth keeping: too short or conversational filler".into()]));
        }
        if p.persistence == Persistence::Unspecified {
            return Ok(self.result(Outcome::Clarify, &p, &hash, vec!["the retention scope is unclear: ask whether this should be kept for future sessions (nothing was stored)".into()]));
        }
        // Exact and near duplicates inside the same scope.
        let terms = analysis::term_set(&text);
        for r in self.similar(&p.scope, &text, 20)? {
            let v = view_of(&r);
            let exact = v.content_hash == hash;
            let sim = jaccard(&terms, &analysis::term_set(&v.text));
            // Statements that differ in negation or numbers are conflicts, never duplicates.
            let same_meaning = has_negation(&v.text) == has_negation(&text) && numbers(&v.text) == numbers(&text);
            if exact || (sim >= self.policy.near_duplicate_threshold && same_meaning && !p.allow_near_duplicate) {
                let mut res = self.result(
                    Outcome::Duplicate,
                    &p,
                    &hash,
                    vec![if exact {
                        "identical content already exists in this scope".to_string()
                    } else {
                        format!("{:.0}% similar to an existing memory; use a correction to update it, or allow_near_duplicate to keep both", sim * 100.0)
                    }],
                );
                res.duplicate_of = Some(v.id);
                return Ok(res);
            }
        }
        let conflicts = self.find_conflicts(&p.scope, &text, p.trust)?;
        let commit_now = conflicts.is_empty()
            && ((self.policy.auto_commit_explicit_user && p.persistence == Persistence::ExplicitFuture && p.trust == Trust::User) || (self.policy.model_autonomy && p.trust == Trust::ModelClaim));
        if commit_now {
            let (mid, verified) = self.commit(&p, &hash, None)?;
            let mut res = self.result(
                Outcome::Committed,
                &p,
                &hash,
                vec![if p.trust == Trust::User {
                    "explicit user request with a clear scope and no conflicts"
                } else {
                    "model-authored memory under the autonomous policy (labelled model_claim, inferred)"
                }
                .into()],
            );
            res.memory_id = Some(mid);
            res.verified = verified;
            return Ok(res);
        }
        let pid = format!("prop-{}", &sha256_hex(format!("{}|{}|{}", p.scope, hash, now_ms()).as_bytes())[..16]);
        let body = self
            .base_body(&p, &hash)
            .with("state", Value::str("pending"))
            .with(
                "persistence",
                Value::str(match p.persistence {
                    Persistence::ExplicitFuture => "explicit_future",
                    Persistence::Suggested => "suggested",
                    Persistence::Unspecified => "unspecified",
                }),
            )
            .with("category_requested", Value::str(p.category.label()))
            .with("conflicts", Value::Arr(conflicts.iter().map(|c| Value::str(&c.memory_id)).collect()));
        self.engine.put(NewRecord::new(&p.scope, "proposal", &p.source_refs[0], body).id(&pid))?;
        let mut res = self.result(
            Outcome::Pending,
            &p,
            &hash,
            vec![if conflicts.is_empty() {
                "waiting for approval: policy does not allow committing this automatically".to_string()
            } else {
                format!("{} conflicting memor{}: resolve before committing", conflicts.len(), if conflicts.len() == 1 { "y" } else { "ies" })
            }],
        );
        res.proposal_id = Some(pid);
        res.conflicts = conflicts;
        Ok(res)
    }

    /// Writes the memory, its relationships, then reads it back and checks the hash.
    fn commit(&self, p: &Proposal, hash: &str, proposal: Option<&str>) -> Result<(String, bool), EngineError> {
        let mid = format!("mem-{}", &sha256_hex(format!("{}|{}", p.scope, p.text).as_bytes())[..16]);
        let mut body = self.base_body(p, hash).with("state", Value::str("active"));
        if let Some(pr) = proposal {
            body = body.with("proposal", Value::str(pr));
        }
        let s = self.engine.put(NewRecord::new(&p.scope, "memory", &p.source_refs[0], body).id(&mid))?;
        for d in &p.derived_from {
            self.engine.relate(&mid, d, "derived_from", 0.9, &p.source_refs[0], &p.scope)?;
        }
        for sref in &p.source_refs {
            if self.engine.get(sref)?.is_some() {
                self.engine.relate(&mid, sref, "sourced_from", 1.0, sref, &p.scope)?;
            }
        }
        let back = self.engine.get_version(&mid, s.ver)?;
        let verified = back.map(|r| get_s(&r.body, "content_hash") == hash && sha256_hex(get_s(&r.body, "text").as_bytes()) == hash).unwrap_or(false);
        Ok((mid, verified))
    }

    fn proposal_of(&self, pid: &str) -> Result<(Record, Proposal), EngineError> {
        let r = self.engine.get(pid)?.filter(|r| r.kind == "proposal").ok_or_else(|| EngineError::NotFound(pid.to_string()))?;
        if get_s(&r.body, "state") != "pending" {
            return Err(EngineError::Invalid(format!("proposal {} is already {}", pid, get_s(&r.body, "state"))));
        }
        let b = &r.body;
        let p = Proposal {
            text: get_s(b, "text").to_string(),
            category: Category::parse(get_s(b, "category")).unwrap_or(Category::Knowledge),
            scope: r.ns.clone(),
            source_refs: get_arr(b, "source_refs"),
            trust: Trust::parse(get_s(b, "trust")).unwrap_or(Trust::ModelClaim),
            persistence: Persistence::Suggested,
            knowledge: Knowledge::parse(get_s(b, "knowledge")).unwrap_or(Knowledge::Inferred),
            confidence: get_f(b, "confidence", 0.6),
            importance: get_f(b, "importance", 0.5),
            evidence: get_arr(b, "evidence"),
            tags: get_arr(b, "tags"),
            valid_until: b.get("valid_until").and_then(|x| x.as_i64()).map(|x| x as u64),
            derived_from: get_arr(b, "derived_from"),
            allow_near_duplicate: true,
        };
        Ok((r, p))
    }

    /// Approves a pending proposal. When it conflicts with existing memories a resolution is required.
    pub fn approve(&self, pid: &str, resolution: Option<Resolution>) -> Result<ProposalResult, EngineError> {
        let _g = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let (rec, p) = self.proposal_of(pid)?;
        let hash = sha256_hex(p.text.as_bytes());
        let conflicts = self.find_conflicts(&p.scope, &p.text, p.trust)?;
        if !conflicts.is_empty() && resolution.is_none() {
            let mut res = self.result(Outcome::Pending, &p, &hash, vec!["conflicts exist: approve with a resolution (supersede an existing memory, or keep both as uncertain)".into()]);
            res.proposal_id = Some(pid.to_string());
            res.conflicts = conflicts;
            return Ok(res);
        }
        let mut p = p;
        if matches!(resolution, Some(Resolution::KeepBoth)) {
            p.knowledge = Knowledge::Uncertain;
        }
        let (mid, verified) = self.commit(&p, &hash, Some(pid))?;
        match &resolution {
            Some(Resolution::Supersede(old)) => {
                self.archive_as(old, "superseded", &format!("superseded by {}", mid))?;
                self.engine.relate(&mid, old, "supersedes", 1.0, &p.source_refs[0], &p.scope)?;
            }
            Some(Resolution::KeepBoth) => {
                for c in &conflicts {
                    self.engine.relate(&mid, &c.memory_id, "conflicts_with", 0.8, &p.source_refs[0], &p.scope)?;
                    self.set_knowledge(&c.memory_id, Knowledge::Uncertain)?;
                }
            }
            None => {}
        }
        let body = rec.body.clone().with("state", Value::str("committed")).with("memory_id", Value::str(&mid));
        self.engine.put(NewRecord::new(&rec.ns, "proposal", &rec.src, body).id(pid).expect(rec.ver))?;
        let mut res = self.result(Outcome::Committed, &p, &hash, vec!["approved".into()]);
        res.proposal_id = Some(pid.to_string());
        res.memory_id = Some(mid);
        res.verified = verified;
        res.conflicts = conflicts;
        Ok(res)
    }

    pub fn reject(&self, pid: &str, reason: &str) -> Result<(), EngineError> {
        let _g = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let (rec, _) = self.proposal_of(pid)?;
        let body = rec.body.clone().with("state", Value::str("rejected")).with("reject_reason", Value::str(reason));
        self.engine.put(NewRecord::new(&rec.ns, "proposal", &rec.src, body).id(pid).expect(rec.ver))?;
        Ok(())
    }

    pub fn pending(&self, scopes: &[String], limit: usize) -> Result<Vec<(String, MemoryView)>, EngineError> {
        let mut out = vec![];
        for sc in scopes {
            for r in self.engine.in_namespace(sc, None, 2000)? {
                if r.kind == "proposal" && get_s(&r.body, "state") == "pending" {
                    let mut v = view_of(&r);
                    v.state = "pending".into();
                    out.push((r.id.clone(), v));
                    if out.len() >= limit {
                        return Ok(out);
                    }
                }
            }
        }
        Ok(out)
    }

    fn memory_record(&self, id: &str, scopes: &[String]) -> Result<Record, EngineError> {
        let r = self.engine.get(id)?.filter(|r| r.kind == "memory" || r.kind == "memory_archived").ok_or_else(|| EngineError::NotFound(id.to_string()))?;
        if !scope_allows(scopes, &r.ns) {
            return Err(EngineError::NotFound(id.to_string())); // never reveal that it exists in another scope
        }
        Ok(r)
    }

    pub fn get(&self, id: &str, scopes: &[String]) -> Result<MemoryView, EngineError> {
        Ok(view_of(&self.memory_record(id, scopes)?))
    }

    fn archive_as(&self, id: &str, state: &str, why: &str) -> Result<(), EngineError> {
        let r = self.engine.get(id)?.ok_or_else(|| EngineError::NotFound(id.to_string()))?;
        let body = r.body.clone().with("state", Value::str(state)).with("state_reason", Value::str(why));
        self.engine.put(NewRecord::new(&r.ns, "memory_archived", &r.src, body).id(id).expect(r.ver))?;
        Ok(())
    }

    fn set_knowledge(&self, id: &str, k: Knowledge) -> Result<(), EngineError> {
        let r = self.engine.get(id)?.ok_or_else(|| EngineError::NotFound(id.to_string()))?;
        let body = r.body.clone().with("knowledge", Value::str(k.label()));
        self.engine.put(NewRecord::new(&r.ns, &r.kind, &r.src, body).id(id).expect(r.ver))?;
        Ok(())
    }

    /// A correction creates a new version of the same memory; earlier versions stay readable. A user correction is
    /// CONFIRMED and outranks older model claims.
    pub fn correct(&self, id: &str, scopes: &[String], new_text: &str, source_refs: &[&str], trust: Trust) -> Result<ProposalResult, EngineError> {
        let _g = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let r = self.memory_record(id, scopes)?;
        if r.kind != "memory" {
            return Err(EngineError::Invalid(format!("{} is archived; correct the memory that replaced it", id)));
        }
        if source_refs.is_empty() {
            return Err(EngineError::Invalid("a source reference is required for a correction".into()));
        }
        let text = new_text.trim();
        if let Some(w) = looks_secret(text) {
            return Err(EngineError::Invalid(format!("the text appears to contain {}", w)));
        }
        if text.chars().count() < self.policy.min_chars || is_irrelevant(text) {
            return Err(EngineError::Invalid("the corrected text is too short to be a memory".into()));
        }
        let hash = sha256_hex(text.as_bytes());
        let refs: Vec<String> = source_refs.iter().map(|s| s.to_string()).collect();
        let body = r
            .body
            .clone()
            .with("text", Value::str(text))
            .with("content_hash", Value::str(&hash))
            .with("source_refs", str_arr(&refs))
            .with("trust", Value::str(trust.label()))
            .with("knowledge", Value::str(if trust == Trust::User { "CONFIRMED" } else { "INFERRED" }))
            .with("corrects_version", Value::Num(r.ver as f64))
            .with("previous_hash", Value::str(get_s(&r.body, "content_hash")));
        let s = self.engine.put(NewRecord::new(&r.ns, "memory", &refs[0], body).id(id).expect(r.ver))?;
        let back = self.engine.get_version(id, s.ver)?;
        let p = Proposal { text: text.into(), source_refs: refs, ..Proposal::new(text, Category::Knowledge, &r.ns, &["x"]) };
        let mut res = self.result(Outcome::Committed, &p, &hash, vec![format!("version {} replaces version {}; both are kept", s.ver, r.ver)]);
        res.memory_id = Some(id.to_string());
        res.verified = back.map(|b| get_s(&b.body, "content_hash") == hash).unwrap_or(false);
        res.conflicts = self.find_conflicts(&r.ns, text, trust)?.into_iter().filter(|c| c.memory_id != id).collect();
        Ok(res)
    }

    /// Moves memories whose validity ended to the archive. Returns their ids.
    pub fn expire_due(&self, scope: &str, now: u64) -> Result<Vec<String>, EngineError> {
        let _g = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = vec![];
        for r in self.engine.in_namespace(scope, None, 5000)? {
            if r.kind == "memory" && r.body.get("valid_until").and_then(|x| x.as_i64()).map(|u| (u as u64) <= now).unwrap_or(false) {
                self.archive_as(&r.id, "expired", "valid_until has passed")?;
                out.push(r.id);
            }
        }
        Ok(out)
    }

    /// Creates a grouped/summary memory that points at its originals. The originals are not touched.
    pub fn consolidate(&self, scope: &str, ids: &[String], summary: &str, source_refs: &[&str]) -> Result<ProposalResult, EngineError> {
        if ids.len() < 2 {
            return Err(EngineError::Invalid("consolidation needs at least two memories".into()));
        }
        let allowed = vec![scope.to_string()];
        for id in ids {
            let r = self.memory_record(id, &allowed)?;
            if r.kind != "memory" {
                return Err(EngineError::Invalid(format!("{} is archived and cannot be consolidated", id)));
            }
        }
        let mut refs: Vec<&str> = source_refs.to_vec();
        if refs.is_empty() {
            refs = ids.iter().map(|s| s.as_str()).collect();
        }
        let mut p = Proposal::new(summary, Category::Knowledge, scope, &refs);
        p.derived_from = ids.to_vec();
        p.knowledge = Knowledge::Inferred;
        p.persistence = Persistence::Suggested;
        let hash = sha256_hex(p.text.trim().as_bytes());
        if is_irrelevant(summary) {
            return Err(EngineError::Invalid("the summary is too short to be a memory".into()));
        }
        let _g = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let (mid, verified) = self.commit(&Proposal { text: summary.trim().to_string(), ..p.clone() }, &hash, None)?;
        for id in ids {
            self.engine.relate(&mid, id, "consolidates", 0.9, refs[0], scope)?;
        }
        let mut res = self.result(Outcome::Committed, &p, &hash, vec![format!("consolidates {} memories; the originals are unchanged", ids.len())]);
        res.memory_id = Some(mid);
        res.verified = verified;
        Ok(res)
    }

    /// Destructive: needs `authorized`. The record is marked deleted (all versions stay in the journal for audit).
    pub fn forget(&self, id: &str, scopes: &[String], authorized: bool) -> Result<(), EngineError> {
        if !authorized {
            return Err(EngineError::Invalid("deleting a memory needs explicit user or administrator authorization".into()));
        }
        let _g = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        self.memory_record(id, scopes)?;
        self.engine.delete(id, None)?;
        Ok(())
    }

    /// The live memories of ONE scope the caller may read, oldest first, `limit` at a time starting after `after` (a paging cursor = the
    /// last id of the previous page). Proposals, archived memories and bookkeeping records are not memories and never appear.
    pub fn list(&self, scope: &str, scopes: &[String], after: Option<&str>, limit: usize) -> Result<Vec<MemoryView>, EngineError> {
        if !scope_allows(scopes, scope) {
            return Err(EngineError::NotFound(format!("scope {}", scope))); // never reveal other scopes
        }
        // The catalog's own cursor is an internal key, not a record id, so the scope is read once (bounded) and paged here by id.
        // Records come back in key order, which is id order inside one scope, so "after this id" is well defined.
        let all = self.engine.in_namespace(scope, None, MAX_LISTED + 1)?;
        if all.len() > MAX_LISTED {
            return Err(EngineError::Invalid(format!("scope {} holds more than {} records; list it in smaller scopes", scope, MAX_LISTED)));
        }
        let mut live: Vec<MemoryView> = all.iter().filter(|r| r.kind == "memory").map(view_of).collect();
        live.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(live.into_iter().filter(|v| after.map(|a| v.id.as_str() > a).unwrap_or(true)).take(limit).collect())
    }

    /// Provenance: every version, its sources, and the memories it derives from (bounded depth).
    pub fn trace(&self, id: &str, scopes: &[String]) -> Result<Vec<String>, EngineError> {
        let mut lines = vec![];
        let mut seen = BTreeSet::new();
        let mut todo = vec![(id.to_string(), 0usize)];
        while let Some((cur, depth)) = todo.pop() {
            if depth > 5 || !seen.insert(cur.clone()) {
                continue;
            }
            let Ok(r) = self.memory_record(&cur, scopes) else { continue };
            for h in self.engine.history(&cur)? {
                let v = view_of(&h);
                lines.push(format!(
                    "{}{} v{} [{}] trust={} sources={:?} hash={}",
                    "  ".repeat(depth),
                    cur,
                    h.ver,
                    if h.deleted { "deleted" } else { h.kind.as_str() },
                    v.trust.label(),
                    v.source_refs,
                    v.content_hash.chars().take(12).collect::<String>()
                ));
            }
            for d in get_arr(&r.body, "derived_from") {
                todo.push((d, depth + 1));
            }
        }
        Ok(lines)
    }

    pub fn related(&self, id: &str) -> Result<Vec<graph::Edge>, EngineError> {
        Ok(graph::neighbors(&self.engine.catalog(), id, graph::Dir::Both, &[], 0.0, 50)?)
    }
}
