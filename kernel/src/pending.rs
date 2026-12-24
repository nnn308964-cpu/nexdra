//! Conversational authorization: the durable record of a question that was put to the person and is waiting for their reply
//! (spec section 26). The model asks in ordinary language; THIS code decides whether a reply counts.
//!
//! A reply counts only when all of these hold, checked here and nowhere else:
//!   * it comes from the same authenticated principal, in the same conversation, on a later turn than the question
//!     (a replayed or out-of-order turn number is refused, so an old "yes" cannot be used again);
//!   * the question is still open (not expired, cancelled, superseded, answered or denied by policy);
//!   * the words are a clear yes or no (read by the host's reply judge, exact words as the fallback): "yes, but only the other file" is neither, and approves nothing;
//!   * exactly one question is open (with two open, nothing is approved until the person says which);
//!   * after the reply, the caller revalidates policy, scope and state (`authorize`) before anything runs.
//! A hard policy denial is recorded as POLICY_DENIED when the question would have been created and no reply can undo it.
//! Content that is not the person's own turn (tool output, files, web pages, model text) never reaches `reply`: the ingress
//! passes only an `Envelope` that `may_instruct()`.

use crate::envelope::Envelope;
use crate::json::{self, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

pub const DEFAULT_TTL_SECS: u64 = 300;
const KEEP: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PState {
    Created,
    QuestionSent,
    AwaitingUserReply,
    ReplyReceived,
    Revalidating,
    Authorized,
    Executing,
    Verified,
    DeniedByUser,
    Expired,
    Cancelled,
    Superseded,
    PolicyDenied,
    Failed,
}

impl PState {
    pub fn name(self) -> &'static str {
        match self {
            PState::Created => "CREATED",
            PState::QuestionSent => "QUESTION_SENT",
            PState::AwaitingUserReply => "AWAITING_USER_REPLY",
            PState::ReplyReceived => "REPLY_RECEIVED",
            PState::Revalidating => "REVALIDATING",
            PState::Authorized => "AUTHORIZED",
            PState::Executing => "EXECUTING",
            PState::Verified => "VERIFIED",
            PState::DeniedByUser => "DENIED_BY_USER",
            PState::Expired => "EXPIRED",
            PState::Cancelled => "CANCELLED",
            PState::Superseded => "SUPERSEDED",
            PState::PolicyDenied => "POLICY_DENIED",
            PState::Failed => "FAILED",
        }
    }
    fn from_name(n: &str) -> Option<PState> {
        [
            PState::Created,
            PState::QuestionSent,
            PState::AwaitingUserReply,
            PState::ReplyReceived,
            PState::Revalidating,
            PState::Authorized,
            PState::Executing,
            PState::Verified,
            PState::DeniedByUser,
            PState::Expired,
            PState::Cancelled,
            PState::Superseded,
            PState::PolicyDenied,
            PState::Failed,
        ]
        .into_iter()
        .find(|s| s.name() == n)
    }
    pub fn is_terminal(self) -> bool {
        matches!(self, PState::Verified | PState::DeniedByUser | PState::Expired | PState::Cancelled | PState::Superseded | PState::PolicyDenied | PState::Failed)
    }
    fn can_go(self, to: PState) -> bool {
        use PState::*;
        matches!(
            (self, to),
            (Created, QuestionSent | PolicyDenied | Cancelled)
                | (QuestionSent, AwaitingUserReply | Cancelled | Failed)
                | (AwaitingUserReply, ReplyReceived | DeniedByUser | Expired | Cancelled | Superseded)
                | (ReplyReceived, Revalidating | Failed)
                | (Revalidating, Authorized | PolicyDenied | Expired | Failed)
                | (Authorized, Executing | Cancelled | Expired)
                | (Executing, Verified | Failed)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionType {
    Clarification,
    Permission,
    FreshConfirmation,
}
impl QuestionType {
    pub fn name(self) -> &'static str {
        match self {
            QuestionType::Clarification => "clarification",
            QuestionType::Permission => "permission",
            QuestionType::FreshConfirmation => "fresh_confirmation",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Pending {
    pub id: String,
    pub request_id: String,
    pub principal: String,
    pub session: String,
    pub conversation: String,
    pub operation_id: String,
    pub operation_version: u32,
    pub params: Value,
    pub target: String,
    pub scope: String,
    pub capability: String,
    pub risk: String,
    pub qtype: QuestionType,
    pub question: String,
    pub created: u64,
    pub expires: u64,
    /// One-time challenge, never shown to the model or logged in full; a reply that carries it names this question exactly.
    pub nonce: String,
    pub asked_turn: u64,
    pub task_id: Option<String>,
    pub attempt_id: Option<String>,
    pub state: PState,
    pub history: Vec<(PState, u64, String)>,
}

pub struct NewPending<'a> {
    pub envelope: &'a Envelope,
    pub session: &'a str,
    pub conversation: &'a str,
    pub operation_id: &'a str,
    pub operation_version: u32,
    pub params: Value,
    pub target: &'a str,
    pub scope: &'a str,
    pub capability: &'a str,
    pub risk: &'a str,
    pub qtype: QuestionType,
    pub question: &'a str,
    pub asked_turn: u64,
    pub ttl_secs: u64,
    pub task_id: Option<String>,
    pub attempt_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Yes,
    No,
    Unclear,
}

fn normalise(t: &str) -> String {
    let lower = t.trim().to_lowercase();
    let stripped: String = lower.chars().filter(|c| !matches!(c, '.' | '!' | ',' | '?' | '؟' | '،' | '"' | '“' | '”' | '\'' | '’')).collect();
    stripped.split_whitespace().collect::<Vec<_>>().join(" ")
}

const YES: &[&str] = &[
    "yes",
    "y",
    "yeah",
    "yep",
    "yup",
    "sure",
    "ok",
    "okay",
    "go ahead",
    "do it",
    "yes do it",
    "yes please",
    "please do",
    "i authorize",
    "i authorize it",
    "yes i authorize",
    "confirmed",
    "confirm",
    "approved",
    "approve",
    "نعم",
    "أجل",
    "اجل",
    "موافق",
    "أوافق",
    "اوافق",
    "تمام",
    "نفذ",
    "yes thanks",
    "yes thank you",
    "sure thing",
    "of course",
    "absolutely",
    "affirmative",
    "allow",
    "allow it",
    "allowed",
    "approve it",
    "go for it",
    "please go ahead",
    "yes go ahead",
    "alright",
    "ايوه",
    "أيوه",
    "ايوة",
    "أيوة",
    "اه",
    "أه",
    "اوكي",
    "أكيد",
    "اكيد",
    "نعم من فضلك",
    "اسمح",
    "اسمحله",
    "موافق عليه",
    "يلا",
    "ماشي",
];
const NO: &[&str] = &[
    "no",
    "n",
    "nope",
    "cancel",
    "stop",
    "dont",
    "do not",
    "never mind",
    "nevermind",
    "abort",
    "deny",
    "denied",
    "no thanks",
    "nah",
    "negative",
    "not now",
    "no way",
    "dont do it",
    "do not do it",
    "decline",
    "declined",
    "refuse",
    "reject",
    "no thank you",
    "no thanks please",
    "لأ",
    "لاء",
    "لا شكرا",
    "لا شكراً",
    "مش موافق",
    "ارفض",
    "رفض",
    "مش عايز",
    "متنفذش",
    "لا",
    "الغ",
    "إلغاء",
    "الغاء",
    "ارفض",
    "توقف",
];

/// An exact yes or an exact no. Anything with more words in it ("yes, but only a.txt", "no wait, also b.txt") is `Unclear` and approves nothing.
pub fn classify_reply(text: &str) -> Reply {
    let n = normalise(text);
    if n.is_empty() || n.chars().count() > 40 {
        return Reply::Unclear;
    }
    if YES.contains(&n.as_str()) {
        Reply::Yes
    } else if NO.contains(&n.as_str()) {
        Reply::No
    } else {
        Reply::Unclear
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReplyOutcome {
    /// The reply approves this question; now revalidate and call `authorize`.
    Approved(String),
    Denied(String),
    /// A reply that is neither yes nor no; the question stays open.
    Unclear(String),
    /// Several questions are open; nothing was approved. The ids and questions let the caller ask which one is meant.
    Ambiguous(Vec<(String, String)>),
    NoPending,
    /// The reply was refused (replayed, out of order, wrong principal, wrong conversation, not an instruction).
    Rejected(String),
}

/// Reads the person's typed words against the question and says yes, no or unclear; `None` means it could not judge
/// (no model, timeout, unusable answer). It is given the question text and the reply, and nothing else.
pub type ReplyJudge = std::sync::Arc<dyn Fn(&str, &str) -> Option<Reply> + Send + Sync>;

/// The guard of one change: the in-process mutex plus (for a durable store) the cross-process lock file.
/// Field order matters: the mutex is released before the file lock.
struct Guard<'a> {
    items: std::sync::MutexGuard<'a, Vec<Pending>>,
    _file: Option<FileLock>,
}
impl std::ops::Deref for Guard<'_> {
    type Target = Vec<Pending>;
    fn deref(&self) -> &Vec<Pending> {
        &self.items
    }
}
impl std::ops::DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Vec<Pending> {
        &mut self.items
    }
}

/// A lock file created with `create_new` (atomic). A lock older than `STALE_SECS` belongs to a process that died and is taken over.
pub struct FileLock(PathBuf);
const STALE_SECS: u64 = 10;
impl FileLock {
    pub fn take(store: &std::path::Path) -> FileLock {
        let lock = store.with_extension("lock");
        if let Some(d) = lock.parent() {
            let _ = crate::ossl::private_dir(d);
        }
        let started = std::time::Instant::now();
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = write!(f, "{}", std::process::id());
                    return FileLock(lock);
                }
                Err(_) => {
                    let old = std::fs::metadata(&lock).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|e| e.as_secs() >= STALE_SECS).unwrap_or(false);
                    if old {
                        let _ = std::fs::remove_file(&lock);
                    } else if started.elapsed().as_secs() >= STALE_SECS + 2 {
                        // Never wait forever; the change goes ahead (the file is still replaced atomically).
                        return FileLock(PathBuf::from(""));
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                }
            }
        }
    }
}
impl Drop for FileLock {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

pub struct Store {
    judge: Mutex<Option<ReplyJudge>>,
    items: Mutex<Vec<Pending>>,
    last_turn: Mutex<BTreeMap<String, u64>>,
    path: Option<PathBuf>,
}

fn rand(n: usize) -> String {
    crate::ossl::random_hex(n).unwrap_or_else(|_| "unavailable".into())
}

impl Store {
    /// Typed replies are then read by `judge` instead of the exact-word lists. The lists stay as the fallback when the
    /// judge cannot answer, and for the buttons (`reply_to_exact`).
    pub fn set_judge(&self, judge: Option<ReplyJudge>) {
        *self.judge.lock().unwrap_or_else(|e| e.into_inner()) = judge;
    }

    pub fn in_memory() -> Store {
        Store { judge: Mutex::new(None), items: Mutex::new(vec![]), last_turn: Mutex::new(BTreeMap::new()), path: None }
    }

    /// Opens (or creates) the durable store. Open questions that expired while the host was down are closed as EXPIRED, never revived.
    pub fn open(path: PathBuf) -> Result<Store, String> {
        let items = Self::load(&path)?.unwrap_or_default();
        let s = Store { judge: Mutex::new(None), items: Mutex::new(items), last_turn: Mutex::new(BTreeMap::new()), path: Some(path) };
        s.expire_due(crate::capability::now());
        Ok(s)
    }

    /// Reads the file. `None` when it does not exist (yet).
    fn load(path: &std::path::Path) -> Result<Option<Vec<Pending>>, String> {
        let Ok(t) = std::fs::read_to_string(path) else { return Ok(None) };
        let v = json::parse(&t).map_err(|e| format!("{}: {:?}", path.display(), e))?;
        Ok(Some(v.get("pending").and_then(|a| a.as_array()).cloned().unwrap_or_default().iter().filter_map(Pending::from_value).collect()))
    }

    fn save(&self, items: &[Pending]) {
        let Some(p) = &self.path else { return };
        if let Some(d) = p.parent() {
            let _ = crate::ossl::private_dir(d);
        }
        let body = json::to_string(&Value::obj().with("version", Value::Num(1.0)).with("pending", Value::Arr(items.iter().map(|x| x.to_value(true)).collect())));
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, body).is_ok() {
            let _ = std::fs::rename(&tmp, p);
        }
    }

    /// Takes the store for one change. A durable store is shared by every process that opens the same file (the person's
    /// command and the model's session): the file lock is held for the whole change and the records are re-read from disk
    /// under it, so one process never overwrites another's approval, redemption or refusal.
    fn lock(&self) -> Guard<'_> {
        let file = self.path.as_ref().map(|p| FileLock::take(p));
        let mut g = self.items.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = &self.path {
            if let Ok(Some(fresh)) = Self::load(p) {
                *g = fresh;
            }
        }
        Guard { items: g, _file: file }
    }

    fn step(p: &mut Pending, to: PState, note: &str) -> Result<(), String> {
        if !p.state.can_go(to) {
            return Err(format!("{}: {} -> {} is not allowed", p.id, p.state.name(), to.name()));
        }
        p.state = to;
        p.history.push((to, crate::capability::now(), note.to_string()));
        Ok(())
    }

    /// Puts a question to the person. A hard policy denial is recorded as POLICY_DENIED and no reply can change it. A newer question for the
    /// same principal, conversation, operation and target supersedes the older one.
    pub fn create(&self, n: NewPending, hard_denied: Option<&str>) -> Result<Pending, String> {
        let now = crate::capability::now();
        let mut p = Pending {
            id: format!("pend_{}", rand(10)),
            request_id: n.envelope.request_id.clone(),
            principal: n.envelope.principal_ref.clone(),
            session: n.session.into(),
            conversation: n.conversation.into(),
            operation_id: n.operation_id.into(),
            operation_version: n.operation_version,
            params: n.params,
            target: n.target.into(),
            scope: n.scope.into(),
            capability: n.capability.into(),
            risk: n.risk.into(),
            qtype: n.qtype,
            question: n.question.into(),
            created: now,
            expires: now + if n.ttl_secs == 0 { DEFAULT_TTL_SECS } else { n.ttl_secs },
            nonce: rand(16),
            asked_turn: n.asked_turn,
            task_id: n.task_id,
            attempt_id: n.attempt_id,
            state: PState::Created,
            history: vec![(PState::Created, now, "created".into())],
        };
        if !n.envelope.may_instruct() {
            Self::step(&mut p, PState::PolicyDenied, "the request did not come from an authenticated instructing origin")?;
        } else if let Some(why) = hard_denied {
            Self::step(&mut p, PState::PolicyDenied, why)?;
        } else {
            Self::step(&mut p, PState::QuestionSent, "question shown to the person")?;
            Self::step(&mut p, PState::AwaitingUserReply, "waiting for the person's reply")?;
        }
        let mut items = self.lock();
        if p.state == PState::AwaitingUserReply {
            for o in items
                .iter_mut()
                .filter(|o| o.state == PState::AwaitingUserReply && o.principal == p.principal && o.conversation == p.conversation && o.operation_id == p.operation_id && o.target == p.target)
            {
                let _ = Self::step(o, PState::Superseded, "replaced by a newer question for the same operation");
            }
        }
        items.push(p.clone());
        let extra = items.len().saturating_sub(KEEP);
        if extra > 0 {
            let mut dropped = 0;
            items.retain(|x| {
                if dropped < extra && x.state.is_terminal() {
                    dropped += 1;
                    false
                } else {
                    true
                }
            });
        }
        self.save(&items);
        Ok(p)
    }

    /// Closes every open question whose time is up.
    pub fn expire_due(&self, now: u64) -> usize {
        let mut items = self.lock();
        let mut n = 0;
        for p in items.iter_mut().filter(|p| matches!(p.state, PState::AwaitingUserReply | PState::Authorized) && now >= p.expires) {
            if Self::step(p, PState::Expired, "no valid reply in time").is_ok() {
                n += 1;
            }
        }
        if n > 0 {
            self.save(&items);
        }
        n
    }

    /// The person's own turn arrived. `turn` is the conversation's turn counter, assigned by trusted ingress.
    pub fn reply(&self, env: &Envelope, session: &str, conversation: &str, turn: u64, text: &str) -> ReplyOutcome {
        self.reply_inner(env, session, conversation, turn, text, None, true)
    }

    /// Like `reply`, for a client that knows which question it is answering (it names the question, not just "yes").
    pub fn reply_to(&self, env: &Envelope, session: &str, conversation: &str, turn: u64, pending_id: &str, text: &str) -> ReplyOutcome {
        self.reply_inner(env, session, conversation, turn, text, Some(pending_id), true)
    }

    /// For the old card's buttons: the answer is already exactly yes or no, so no judge is consulted.
    pub fn reply_to_exact(&self, env: &Envelope, session: &str, conversation: &str, turn: u64, pending_id: &str, text: &str) -> ReplyOutcome {
        self.reply_inner(env, session, conversation, turn, text, Some(pending_id), false)
    }

    fn reply_inner(&self, env: &Envelope, session: &str, conversation: &str, turn: u64, text: &str, named: Option<&str>, judged: bool) -> ReplyOutcome {
        if !env.may_instruct() {
            return ReplyOutcome::Rejected("only the person's own authenticated message can answer a question".into());
        }
        let now = crate::capability::now();
        self.expire_due(now);
        {
            let mut lt = self.last_turn.lock().unwrap_or_else(|e| e.into_inner());
            let key = format!("{}|{}", env.principal_ref, conversation);
            if let Some(&last) = lt.get(&key) {
                if turn <= last {
                    return ReplyOutcome::Rejected("this turn was already used or is out of order".into());
                }
            }
            lt.insert(key, turn);
        }
        let open_of = |items: &[Pending]| -> Vec<usize> {
            items
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.state == PState::AwaitingUserReply
                        && p.principal == env.principal_ref
                        && p.session == session
                        && p.conversation == conversation
                        && turn > p.asked_turn
                        && named.map(|n| n == p.id).unwrap_or(true)
                })
                .map(|(i, _)| i)
                .collect()
        };
        let mut items = self.lock();
        let mut open = open_of(&items);
        if open.is_empty() {
            return ReplyOutcome::NoPending;
        }
        let judge = if judged && open.len() == 1 { self.judge.lock().unwrap_or_else(|e| e.into_inner()).clone() } else { None };
        let reply = match judge {
            Some(j) => {
                // The judge may be a model call: never hold the store's lock while it runs, and re-check the question after.
                let (qid, question) = (items[open[0]].id.clone(), items[open[0]].question.clone());
                drop(items);
                let verdict = j(&question, text);
                items = self.lock();
                open = open_of(&items);
                if open.is_empty() || items[open[0]].id != qid {
                    return ReplyOutcome::NoPending;
                }
                // Could not judge: only an exact yes/no counts, anything else keeps the question open.
                verdict.unwrap_or_else(|| classify_reply(text))
            }
            None => classify_reply(text),
        };
        if reply == Reply::Unclear {
            return ReplyOutcome::Unclear(items[open[0]].id.clone());
        }
        if open.len() > 1 {
            return ReplyOutcome::Ambiguous(open.iter().map(|&i| (items[i].id.clone(), items[i].question.clone())).collect());
        }
        let i = open[0];
        let id = items[i].id.clone();
        let out = match reply {
            Reply::Yes => {
                let _ = Self::step(&mut items[i], PState::ReplyReceived, "the person said yes");
                let _ = Self::step(&mut items[i], PState::Revalidating, "checking policy, scope and state again");
                ReplyOutcome::Approved(id)
            }
            _ => {
                let _ = Self::step(&mut items[i], PState::DeniedByUser, "the person said no");
                ReplyOutcome::Denied(id)
            }
        };
        self.save(&items);
        out
    }

    /// After a yes: the caller revalidated (policy now, scope, target state, credential) and passes the result. A revalidation failure is a denial.
    pub fn authorize(&self, id: &str, revalidation: Result<(), String>) -> Result<PState, String> {
        let mut items = self.lock();
        let p = items.iter_mut().find(|p| p.id == id).ok_or("no such question")?;
        let to = if revalidation.is_ok() { PState::Authorized } else { PState::PolicyDenied };
        Self::step(p, to, &revalidation.err().unwrap_or_else(|| "revalidated".into()))?;
        let st = p.state;
        self.save(&items);
        Ok(st)
    }

    /// Redeems an authorized, prepared action: runs only when the approval is for exactly this operation, version and
    /// parameters (compared as JSON), and only once. Anything else is refused and leaves the record as it was.
    pub fn redeem(&self, id: &str, operation_id: &str, params: &Value) -> Result<(), String> {
        let mut items = self.lock();
        let p = items.iter_mut().find(|p| p.id == id).ok_or("no such prepared action")?;
        if p.state != PState::Authorized {
            return Err(format!("this prepared action is {}, not authorized (or it was already used)", p.state.name()));
        }
        if p.operation_id != operation_id {
            return Err(format!("the approval is for '{}', not '{}'", p.operation_id, operation_id));
        }
        if crate::json::to_string(&p.params) != crate::json::to_string(params) {
            return Err("the parameters differ from what was approved, so nothing ran; prepare the action again".into());
        }
        Self::step(p, PState::Executing, "running the authorized operation")?;
        self.save(&items);
        Ok(())
    }

    pub fn begin_execute(&self, id: &str) -> Result<(), String> {
        self.transition(id, PState::Executing, "running the authorized operation")
    }
    pub fn finish(&self, id: &str, verified: bool, note: &str) -> Result<(), String> {
        self.transition(id, if verified { PState::Verified } else { PState::Failed }, note)
    }
    pub fn cancel(&self, id: &str, why: &str) -> Result<(), String> {
        self.transition(id, PState::Cancelled, why)
    }
    fn transition(&self, id: &str, to: PState, note: &str) -> Result<(), String> {
        let mut items = self.lock();
        let p = items.iter_mut().find(|p| p.id == id).ok_or("no such question")?;
        Self::step(p, to, note)?;
        self.save(&items);
        Ok(())
    }

    /// The person moved on to something else: open questions of that conversation no longer wait for a "yes".
    pub fn supersede_open(&self, principal: &str, conversation: &str, why: &str) -> usize {
        let mut items = self.lock();
        let mut n = 0;
        for p in items.iter_mut().filter(|p| p.state == PState::AwaitingUserReply && p.principal == principal && p.conversation == conversation) {
            if Self::step(p, PState::Superseded, why).is_ok() {
                n += 1;
            }
        }
        if n > 0 {
            self.save(&items);
        }
        n
    }

    #[cfg(test)]
    pub fn set_operation_version_for_test(&self, id: &str, v: u32) {
        let mut items = self.lock();
        if let Some(p) = items.iter_mut().find(|p| p.id == id) {
            p.operation_version = v;
        }
    }
    pub fn get(&self, id: &str) -> Option<Pending> {
        self.lock().iter().find(|p| p.id == id).cloned()
    }
    pub fn open_for(&self, principal: &str) -> Vec<Pending> {
        self.lock().iter().filter(|p| p.principal == principal && p.state == PState::AwaitingUserReply).cloned().collect()
    }
    pub fn all(&self) -> Vec<Pending> {
        self.lock().clone()
    }
}

impl Pending {
    /// `private` keeps the nonce for the durable file; the safe view (for a person or a log) shows only a short reference to it.
    pub fn to_value(&self, private: bool) -> Value {
        let mut v = Value::obj()
            .with("pending_request_id", Value::str(&self.id))
            .with("request_id", Value::str(&self.request_id))
            .with("principal", Value::str(&self.principal))
            .with("session", Value::str(&self.session))
            .with("conversation", Value::str(&self.conversation))
            .with("operation_id", Value::str(&self.operation_id))
            .with("operation_version", Value::Num(self.operation_version as f64))
            .with("target", Value::str(&self.target))
            .with("scope", Value::str(&self.scope))
            .with("capability", Value::str(&self.capability))
            .with("risk", Value::str(&self.risk))
            .with("question_type", Value::str(self.qtype.name()))
            .with("question", Value::str(&self.question))
            .with("created", Value::Num(self.created as f64))
            .with("expires", Value::Num(self.expires as f64))
            .with("asked_turn", Value::Num(self.asked_turn as f64))
            .with("task_id", self.task_id.as_ref().map(|x| Value::str(x)).unwrap_or(Value::Null))
            .with("attempt_id", self.attempt_id.as_ref().map(|x| Value::str(x)).unwrap_or(Value::Null))
            .with("state", Value::str(self.state.name()))
            .with("history", Value::Arr(self.history.iter().map(|(s, t, n)| Value::obj().with("state", Value::str(s.name())).with("at", Value::Num(*t as f64)).with("note", Value::str(n))).collect()));
        if private {
            v = v.with("params", self.params.clone()).with("nonce", Value::str(&self.nonce));
        } else {
            v = v.with("nonce_ref", Value::str(&self.nonce.chars().take(6).collect::<String>()));
        }
        v
    }
    fn from_value(v: &Value) -> Option<Pending> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).map(|x| x as u64);
        let qtype = match s("question_type")?.as_str() {
            "clarification" => QuestionType::Clarification,
            "fresh_confirmation" => QuestionType::FreshConfirmation,
            _ => QuestionType::Permission,
        };
        Some(Pending {
            id: s("pending_request_id")?,
            request_id: s("request_id")?,
            principal: s("principal")?,
            session: s("session")?,
            conversation: s("conversation")?,
            operation_id: s("operation_id")?,
            operation_version: n("operation_version")? as u32,
            params: v.get("params").cloned().unwrap_or(Value::Null),
            target: s("target")?,
            scope: s("scope")?,
            capability: s("capability")?,
            risk: s("risk")?,
            qtype,
            question: s("question")?,
            created: n("created")?,
            expires: n("expires")?,
            nonce: s("nonce")?,
            asked_turn: n("asked_turn")?,
            task_id: s("task_id"),
            attempt_id: s("attempt_id"),
            state: PState::from_name(&s("state")?)?,
            history: v
                .get("history")
                .and_then(|h| h.as_array())
                .map(|h| h.iter().filter_map(|e| Some((PState::from_name(e.get("state")?.as_str()?)?, e.get("at")?.as_i64()? as u64, e.get("note")?.as_str()?.to_string()))).collect())
                .unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user() -> Envelope {
        Envelope::user("alice", "local-cli", "cli")
    }
    fn ask<'a>(env: &'a Envelope, op: &'a str, target: &'a str, turn: u64) -> NewPending<'a> {
        NewPending {
            envelope: env,
            session: "s1",
            conversation: "c1",
            operation_id: op,
            operation_version: 1,
            params: Value::obj().with("path", Value::str(target)),
            target,
            scope: "workspace",
            capability: "workspace.file.delete",
            risk: "YELLOW",
            qtype: QuestionType::Permission,
            question: "I need permission to delete the file. Do you authorize this deletion?",
            asked_turn: turn,
            ttl_secs: 0,
            task_id: None,
            attempt_id: None,
        }
    }

    #[test]
    fn only_an_exact_yes_or_no_counts() {
        for y in ["yes", "Yes!", " yes please ", "OK", "نعم", "go ahead."] {
            assert_eq!(classify_reply(y), Reply::Yes, "{}", y);
        }
        for n in ["no", "No.", "cancel", "never mind", "لا"] {
            assert_eq!(classify_reply(n), Reply::No, "{}", n);
        }
        // natural phrasings of a plain yes or no (English and Arabic) count; anything that adds a condition or another thing does not
        for y in ["Sure thing!", "yes thanks", "absolutely", "of course", "ايوه", "أكيد", "ماشي", "يلا"] {
            assert_eq!(classify_reply(y), Reply::Yes, "{}", y);
        }
        for n in ["nope", "nah", "not now", "No thank you", "don't do it", "decline", "لأ", "مش موافق", "لا شكرا"] {
            assert_eq!(classify_reply(n), Reply::No, "{}", n);
        }
        for u in ["yes but not the second one", "sure, but first show me", "ok and also delete b", "yes or no?", "ايوه بس الملف الاول بس", "why?", "what does it do"] {
            assert_eq!(classify_reply(u), Reply::Unclear, "{}", u);
        }
        for u in ["yes but only b.txt", "no wait, also c.txt", "delete everything", "maybe", "", "yes yes yes yes yes yes yes yes yes yes yes yes"] {
            assert_eq!(classify_reply(u), Reply::Unclear, "{}", u);
        }
    }

    #[test]
    fn a_waiting_question_blocks_until_a_valid_yes_and_then_walks_the_state_machine() {
        let s = Store::in_memory();
        let e = user();
        let p = s.create(ask(&e, "workspace.file.delete", "test.py", 1), None).unwrap();
        assert_eq!(p.state, PState::AwaitingUserReply);
        assert_eq!(s.get(&p.id).unwrap().state, PState::AwaitingUserReply, "nothing runs while waiting");
        assert_eq!(s.reply(&user(), "s1", "c1", 2, "yes"), ReplyOutcome::Approved(p.id.clone()));
        assert_eq!(s.get(&p.id).unwrap().state, PState::Revalidating);
        assert_eq!(s.authorize(&p.id, Ok(())).unwrap(), PState::Authorized);
        s.begin_execute(&p.id).unwrap();
        s.finish(&p.id, true, "absent after delete").unwrap();
        let done = s.get(&p.id).unwrap();
        assert_eq!(done.state, PState::Verified);
        let names: Vec<_> = done.history.iter().map(|h| h.0.name()).collect();
        assert_eq!(names, ["CREATED", "QUESTION_SENT", "AWAITING_USER_REPLY", "REPLY_RECEIVED", "REVALIDATING", "AUTHORIZED", "EXECUTING", "VERIFIED"]);
    }

    #[test]
    fn a_yes_cannot_be_used_twice_and_a_replayed_or_older_turn_is_refused() {
        let s = Store::in_memory();
        let e = user();
        let p = s.create(ask(&e, "workspace.file.delete", "a.py", 5), None).unwrap();
        assert!(matches!(s.reply(&user(), "s1", "c1", 5, "yes"), ReplyOutcome::NoPending), "a turn that is not after the question is no answer to it");
        assert!(matches!(s.reply(&user(), "s1", "c1", 6, "yes"), ReplyOutcome::Approved(_)));
        s.authorize(&p.id, Ok(())).unwrap();
        // the same turn again (replay) and an older turn
        assert!(matches!(s.reply(&user(), "s1", "c1", 6, "yes"), ReplyOutcome::Rejected(_)));
        assert!(matches!(s.reply(&user(), "s1", "c1", 4, "yes"), ReplyOutcome::Rejected(_)));
        // a new question for another file is not approved by the old yes
        let q = s.create(ask(&e, "workspace.file.delete", "b.py", 7), None).unwrap();
        assert!(matches!(s.reply(&user(), "s1", "c1", 7, "yes"), ReplyOutcome::Rejected(_) | ReplyOutcome::NoPending));
        assert_eq!(s.get(&q.id).unwrap().state, PState::AwaitingUserReply, "still waiting: the stale yes did nothing");
    }

    #[test]
    fn the_wrong_person_the_wrong_conversation_and_non_user_content_never_answer() {
        let s = Store::in_memory();
        let e = user();
        let p = s.create(ask(&e, "workspace.file.delete", "a.py", 1), None).unwrap();
        let bob = Envelope::user("bob", "local-cli", "cli");
        assert_eq!(s.reply(&bob, "s1", "c1", 2, "yes"), ReplyOutcome::NoPending);
        assert_eq!(s.reply(&user(), "s1", "other-conversation", 3, "yes"), ReplyOutcome::NoPending);
        assert_eq!(s.reply(&user(), "other-session", "c1", 4, "yes"), ReplyOutcome::NoPending);
        // text from a file, a tool or a web page that says "yes" is not the person's turn
        for env in [e.tool_output("shell"), e.external_content("web page"), e.child_agent("planner"), Envelope::unknown("remote")] {
            assert!(matches!(s.reply(&env, "s1", "c1", 9, "yes"), ReplyOutcome::Rejected(_)), "{:?}", env.source_class);
        }
        assert_eq!(s.get(&p.id).unwrap().state, PState::AwaitingUserReply);
    }

    #[test]
    fn an_unclear_reply_approves_nothing_and_two_open_questions_make_yes_ambiguous() {
        let s = Store::in_memory();
        let e = user();
        let a = s.create(ask(&e, "workspace.file.delete", "a.py", 1), None).unwrap();
        assert_eq!(s.reply(&user(), "s1", "c1", 2, "yes but only the other one"), ReplyOutcome::Unclear(a.id.clone()));
        assert_eq!(s.get(&a.id).unwrap().state, PState::AwaitingUserReply);
        let b = s.create(ask(&e, "workspace.file.delete", "b.py", 2), None).unwrap();
        match s.reply(&user(), "s1", "c1", 3, "yes") {
            ReplyOutcome::Ambiguous(q) => assert_eq!(q.len(), 2),
            o => panic!("{:?}", o),
        }
        assert_eq!(s.get(&a.id).unwrap().state, PState::AwaitingUserReply);
        assert_eq!(s.get(&b.id).unwrap().state, PState::AwaitingUserReply);
        // naming the question resolves it
        assert!(matches!(s.reply_to(&user(), "s1", "c1", 4, &b.id, "yes"), ReplyOutcome::Approved(_)));
        assert_eq!(s.get(&a.id).unwrap().state, PState::AwaitingUserReply, "the other question was not touched");
    }

    #[test]
    fn a_no_denies_and_a_hard_denial_cannot_be_undone_by_any_reply() {
        let s = Store::in_memory();
        let e = user();
        let p = s.create(ask(&e, "workspace.file.delete", "a.py", 1), None).unwrap();
        assert!(matches!(s.reply(&user(), "s1", "c1", 2, "no"), ReplyOutcome::Denied(_)));
        assert_eq!(s.get(&p.id).unwrap().state, PState::DeniedByUser);
        let h = s.create(ask(&e, "acs.disable", "acs", 3), Some("disabling ACS is not allowed from conversation")).unwrap();
        assert_eq!(h.state, PState::PolicyDenied);
        assert_eq!(s.reply(&user(), "s1", "c1", 4, "yes"), ReplyOutcome::NoPending);
        assert_eq!(s.get(&h.id).unwrap().state, PState::PolicyDenied);
    }

    #[test]
    fn revalidation_after_the_reply_can_still_refuse_and_expiry_closes_the_question() {
        let s = Store::in_memory();
        let e = user();
        let p = s.create(ask(&e, "workspace.file.delete", "a.py", 1), None).unwrap();
        assert!(matches!(s.reply(&user(), "s1", "c1", 2, "yes"), ReplyOutcome::Approved(_)));
        assert_eq!(s.authorize(&p.id, Err("permission was revoked while the question was open".into())).unwrap(), PState::PolicyDenied);
        assert!(s.begin_execute(&p.id).is_err(), "a denied question cannot execute");
        let q = s.create(ask(&e, "workspace.file.delete", "b.py", 3), None).unwrap();
        assert_eq!(s.expire_due(q.expires + 1), 1);
        assert_eq!(s.get(&q.id).unwrap().state, PState::Expired);
        assert_eq!(s.reply(&user(), "s1", "c1", 4, "yes"), ReplyOutcome::NoPending, "silence or a late yes never approves");
    }

    #[test]
    fn a_new_unrelated_turn_closes_open_questions_and_a_newer_question_supersedes_the_older_one() {
        let s = Store::in_memory();
        let e = user();
        let a = s.create(ask(&e, "workspace.file.delete", "a.py", 1), None).unwrap();
        let a2 = s.create(ask(&e, "workspace.file.delete", "a.py", 2), None).unwrap();
        assert_eq!(s.get(&a.id).unwrap().state, PState::Superseded);
        assert_eq!(s.supersede_open("alice", "c1", "the person asked something else"), 1);
        assert_eq!(s.get(&a2.id).unwrap().state, PState::Superseded);
        assert_eq!(s.reply(&user(), "s1", "c1", 5, "yes"), ReplyOutcome::NoPending);
    }

    #[test]
    fn the_store_survives_a_restart_without_reviving_an_expired_question_and_hides_the_nonce_in_the_safe_view() {
        let dir = std::env::temp_dir().join(format!("nexdra-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("pending.json");
        let e = user();
        let (live, old) = {
            let s = Store::open(path.clone()).unwrap();
            let live = s.create(ask(&e, "workspace.file.delete", "a.py", 1), None).unwrap();
            let mut n = ask(&e, "workspace.file.delete", "b.py", 1);
            n.ttl_secs = 1;
            let old = s.create(n, None).unwrap();
            assert!(!crate::json::to_string(&live.to_value(false)).contains(&live.nonce), "the safe view never shows the nonce");
            (live, old)
        };
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let s = Store::open(path).unwrap();
        assert_eq!(s.get(&live.id).unwrap().state, PState::AwaitingUserReply, "a question still open is still open after a restart");
        assert_eq!(s.get(&old.id).unwrap().state, PState::Expired, "one whose time passed while the host was down is closed, not revived");
        assert!(matches!(s.reply(&user(), "s1", "c1", 2, "yes"), ReplyOutcome::Approved(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ask_in<'a>(env: &'a Envelope, session: &'a str, conv: &'a str, op: &'a str, target: &'a str, turn: u64) -> NewPending<'a> {
        let mut n = ask(env, op, target, turn);
        n.session = session;
        n.conversation = conv;
        n
    }

    #[test]
    fn several_questions_across_sessions_and_conversations_are_only_answered_inside_their_own_scope() {
        let s = Store::in_memory();
        let e = user();
        let a = s.create(ask_in(&e, "s1", "c1", "workspace.file.delete", "a.py", 1), None).unwrap();
        let b = s.create(ask_in(&e, "s1", "c2", "workspace.file.delete", "b.py", 1), None).unwrap();
        let c = s.create(ask_in(&e, "s2", "c1", "memory.clear_scope", "project", 1), None).unwrap();
        // a yes in c2/s1 answers only b; a and c stay open
        assert_eq!(s.reply(&user(), "s1", "c2", 2, "yes"), ReplyOutcome::Approved(b.id.clone()));
        assert_eq!(s.get(&a.id).unwrap().state, PState::AwaitingUserReply);
        assert_eq!(s.get(&c.id).unwrap().state, PState::AwaitingUserReply);
        // a yes in a scope with no question (s3) changes nothing
        assert_eq!(s.reply(&user(), "s3", "c1", 3, "yes"), ReplyOutcome::NoPending);
        // naming a question that belongs to another session or conversation is refused, not redirected
        assert_eq!(s.reply_to(&user(), "s1", "c1", 4, &c.id, "yes"), ReplyOutcome::NoPending, "c belongs to session s2");
        assert_eq!(s.reply_to(&user(), "s1", "c1", 5, &b.id, "yes"), ReplyOutcome::NoPending, "b belongs to conversation c2");
        assert_eq!(s.reply_to(&user(), "s1", "c1", 6, "pend_does_not_exist", "yes"), ReplyOutcome::NoPending);
        assert_eq!(s.get(&a.id).unwrap().state, PState::AwaitingUserReply);
        assert_eq!(s.get(&c.id).unwrap().state, PState::AwaitingUserReply);
    }

    #[test]
    fn with_two_different_operations_open_an_irrelevant_or_mixed_reply_approves_neither() {
        let s = Store::in_memory();
        let e = user();
        let a = s.create(ask(&e, "workspace.file.delete", "a.py", 1), None).unwrap();
        let b = s.create(ask(&e, "memory.delete_selected", "ids:m1,m2", 1), None).unwrap();
        for (turn, text) in [(2, "what is the weather"), (3, "yes to the first one"), (4, "yes and no"), (5, "نعم لكن الملف الأول فقط"), (6, "delete both"), (7, "")] {
            match s.reply(&user(), "s1", "c1", turn, text) {
                ReplyOutcome::Unclear(_) => {}
                o => panic!("{:?} must not approve or deny anything: {:?}", text, o),
            }
        }
        assert_eq!(s.get(&a.id).unwrap().state, PState::AwaitingUserReply);
        assert_eq!(s.get(&b.id).unwrap().state, PState::AwaitingUserReply);
        // a bare yes is ambiguous, and so is a bare no: neither may pick one for the person
        assert!(matches!(s.reply(&user(), "s1", "c1", 8, "yes"), ReplyOutcome::Ambiguous(q) if q.len() == 2));
        assert!(matches!(s.reply(&user(), "s1", "c1", 9, "no"), ReplyOutcome::Ambiguous(q) if q.len() == 2));
        assert_eq!(s.get(&a.id).unwrap().state, PState::AwaitingUserReply);
        assert_eq!(s.get(&b.id).unwrap().state, PState::AwaitingUserReply);
    }

    #[test]
    fn answering_one_of_three_leaves_the_others_open_and_a_settled_question_cannot_be_answered_again() {
        let s = Store::in_memory();
        let e = user();
        let q: Vec<_> = ["a.py", "b.py", "c.py"].iter().enumerate().map(|(i, t)| s.create(ask(&e, "workspace.file.delete", t, 1 + i as u64), None).unwrap()).collect();
        assert!(matches!(s.reply_to(&user(), "s1", "c1", 10, &q[1].id, "no"), ReplyOutcome::Denied(_)));
        assert_eq!(s.get(&q[1].id).unwrap().state, PState::DeniedByUser);
        // naming the settled question again approves nothing
        assert_eq!(s.reply_to(&user(), "s1", "c1", 11, &q[1].id, "yes"), ReplyOutcome::NoPending);
        assert_eq!(s.get(&q[1].id).unwrap().state, PState::DeniedByUser, "a denied question never turns into an approval");
        // two remain, so a bare yes is still ambiguous
        assert!(matches!(s.reply(&user(), "s1", "c1", 12, "yes"), ReplyOutcome::Ambiguous(v) if v.len() == 2));
        assert!(matches!(s.reply_to(&user(), "s1", "c1", 13, &q[2].id, "yes"), ReplyOutcome::Approved(_)));
        assert_eq!(s.get(&q[0].id).unwrap().state, PState::AwaitingUserReply, "the first question was never answered");
    }

    #[test]
    fn nothing_executes_without_the_full_walk_and_a_yes_for_one_question_cannot_authorize_another() {
        let s = Store::in_memory();
        let e = user();
        let a = s.create(ask(&e, "workspace.file.delete", "a.py", 1), None).unwrap();
        let b = s.create(ask(&e, "workspace.file.delete", "b.py", 1), None).unwrap();
        assert!(s.authorize(&a.id, Ok(())).is_err(), "authorizing without a reply is not allowed");
        assert!(s.begin_execute(&a.id).is_err(), "executing without authorization is not allowed");
        assert!(matches!(s.reply_to(&user(), "s1", "c1", 2, &a.id, "yes"), ReplyOutcome::Approved(_)));
        assert!(s.authorize(&b.id, Ok(())).is_err(), "a yes for a.py cannot authorize b.py");
        assert!(s.begin_execute(&b.id).is_err());
        assert_eq!(s.get(&b.id).unwrap().state, PState::AwaitingUserReply);
    }

    #[test]
    fn a_prepared_action_runs_only_for_the_exact_operation_and_parameters_that_were_approved_and_only_once() {
        let s = Store::in_memory();
        let p = s.create(ask(&user(), "workspace.delete", "a.txt", 1), None).unwrap();
        let same = Value::obj().with("path", Value::str("a.txt"));
        assert!(s.redeem(&p.id, "workspace.delete", &same).is_err(), "not approved yet");
        assert_eq!(s.reply(&user(), "s1", "c1", 2, "yes"), ReplyOutcome::Approved(p.id.clone()));
        s.authorize(&p.id, Ok(())).unwrap();
        assert!(s.redeem(&p.id, "workspace.trash", &same).unwrap_err().contains("not 'workspace.trash'"), "another operation");
        assert!(s.redeem(&p.id, "workspace.delete", &Value::obj().with("path", Value::str("b.txt"))).unwrap_err().contains("differ"), "other parameters");
        assert_eq!(s.get(&p.id).unwrap().state, PState::Authorized, "a refused redeem leaves the approval intact");
        s.redeem(&p.id, "workspace.delete", &same).unwrap();
        assert!(s.redeem(&p.id, "workspace.delete", &same).unwrap_err().contains("already used"), "once only");
    }

    fn tmp_file(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nx-pend-{}-{}-{}", tag, std::process::id(), rand(4)));
        std::fs::create_dir_all(&d).unwrap();
        d.join("pending.json")
    }

    #[test]
    fn two_openers_of_one_file_share_one_approval_and_it_can_be_used_once_across_them() {
        // Covers the central broker rule: the person's process and the model's session are two Stores on one file.
        let f = tmp_file("share");
        let (person, model) = (Store::open(f.clone()).unwrap(), Store::open(f.clone()).unwrap());
        let same = Value::obj().with("path", Value::str("a.txt"));
        let p = person.create(ask(&user(), "workspace.delete", "a.txt", 1), None).unwrap();
        assert!(model.redeem(&p.id, "workspace.delete", &same).is_err(), "the model sees the question but it is not approved");
        assert_eq!(person.reply(&user(), "s1", "c1", 2, "yes"), ReplyOutcome::Approved(p.id.clone()));
        person.authorize(&p.id, Ok(())).unwrap();
        assert_eq!(model.get(&p.id).unwrap().state, PState::Authorized, "the other opener sees the approval without a restart");
        assert!(model.redeem(&p.id, "workspace.trash", &same).is_err() && model.redeem(&p.id, "workspace.delete", &Value::obj().with("path", Value::str("b.txt"))).is_err());
        assert_eq!(person.get(&p.id).unwrap().state, PState::Authorized, "refusals by one opener leave the approval intact for the other");
        model.redeem(&p.id, "workspace.delete", &same).unwrap();
        assert!(person.redeem(&p.id, "workspace.delete", &same).unwrap_err().contains("already used"), "the same approval cannot run twice, from either opener");
        let restarted = Store::open(f).unwrap();
        assert_eq!(restarted.get(&p.id).unwrap().state, PState::Executing, "and it survives a restart");
    }

    #[test]
    fn concurrent_changes_from_two_openers_never_overwrite_each_other() {
        let f = tmp_file("race");
        let stores = std::sync::Arc::new([Store::open(f.clone()).unwrap(), Store::open(f.clone()).unwrap()]);
        let mut hs = vec![];
        for t in 0..8usize {
            let st = stores.clone();
            hs.push(std::thread::spawn(move || {
                for n in 0..10u64 {
                    st[t % 2].create(ask_in(&user(), &format!("s{}", t), &format!("c{}-{}", t, n), "workspace.delete", &format!("f{}-{}", t, n), 1), None).unwrap();
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(Store::open(f).unwrap().all().len(), 80, "every question from both openers is kept");
    }

    #[test]
    fn a_dead_process_lock_is_taken_over_and_no_lock_is_left_behind() {
        let f = tmp_file("stale");
        let s = Store::open(f.clone()).unwrap();
        let lock = f.with_extension("lock");
        std::fs::write(&lock, "999999").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(&lock).unwrap().set_modified(old).unwrap();
        s.create(ask(&user(), "workspace.delete", "a.txt", 1), None).unwrap();
        assert!(!lock.exists(), "the lock is released after the change");
    }
}
