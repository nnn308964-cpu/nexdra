//! Conversational approvals (CHC spec 4, 5, 26.4) for the host's two interfaces.
//!
//! A permission question is an ordinary chat message: `approval_request` carries `question` (plain text, ending in "Reply yes or no")
//! and `pending_request_id`. The person answers by typing, sent as `approval_reply {text}`. The buttons of the old card still work
//! (`approval_response`) and settle the SAME pending record, so the two routes cannot disagree.
//! The words are read by a model reader (`reply_judge`), with `classify_reply` as the fallback: the model never produces or grants
//! an approval; it only reads the person's words. After a yes the record is revalidated and moves AUTHORIZED -> EXECUTING; the tool's own result then closes it.

use crate::reply_judge::Intent;
use crate::session::{ApprovalAsk, ApprovalScope};
use nexdra_agent_loop::ModelClient;
use nexdra_kernel::envelope::Envelope;
use nexdra_kernel::json::Value;
use nexdra_kernel::operations::{self, AuthMode};
use nexdra_kernel::pending::{NewPending, PState, Pending, QuestionType, ReplyOutcome, Store};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub struct Conversational {
    store: Store,
    principal: String,
    channel: String,
    conversation: String,
    session: String,
    turn: AtomicU64,
    ids: Mutex<HashMap<u64, String>>,
    /// Approvals the person said yes to whose tool call has not finished yet, by the thread running that call.
    running: Mutex<HashMap<std::thread::ThreadId, Vec<u64>>>,
    /// The model that reads messages which are not a yes or a no, and words the permission questions.
    model: Mutex<Option<Arc<dyn ModelClient>>>,
    /// The task and what was said during it, newest last: context for the reader above.
    said: Mutex<Vec<String>>,
    /// Messages the running agent has not seen yet.
    inbox: Mutex<Vec<String>>,
    /// Orders messages against questions: a message can only answer a question that was asked before it arrived.
    seq: AtomicU64,
    asked: Mutex<HashMap<u64, u64>>,
}

/// What the interface must do after an inbound line.
#[derive(Debug, PartialEq)]
pub enum Settle {
    /// Answer approval `.0` with `.1`.
    Answer(u64, ApprovalScope),
    /// Tell the person something and keep waiting; nothing was approved.
    Notice(String),
    /// Say `.0` to the person. Nothing was approved; waiting requests stay waiting.
    Say(String),
    /// The person changed what they want: approval `.0` is declined, say `.1`, and the agent re-plans with their words.
    Change(u64, String),
    /// Stop the task and say `.0`.
    Stop(Vec<u64>, String),
}

const SAID_KEEP: usize = 12;
const COMPOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(8);
/// A longer message is shortened before it is kept or shown to the interpreter.
const SAID_MAX_CHARS: usize = 2000;

pub fn question_text(a: &ApprovalAsk, op: &operations::Operation) -> String {
    let again = if op.auth == AuthMode::FreshEachTime { " This needs your confirmation every time." } else { "" };
    format!("I need your permission to {} on {}. Reason: {}. Risk: {}.{} Reply \"yes\" to allow this once, or \"no\" to decline.", a.category.to_lowercase(), a.target, a.reason, a.risk, again)
}

impl Conversational {
    /// `state` makes the pending questions durable (`<state>/pending-authorizations.json`); without one they live in memory.
    pub fn new(state: Option<PathBuf>, channel: &str) -> Conversational {
        let store = state.and_then(|d| Store::open(d.join("pending-authorizations.json")).ok()).unwrap_or_else(Store::in_memory);
        let r = |n| nexdra_kernel::ossl::random_hex(n).unwrap_or_else(|_| "x".into());
        Conversational {
            store,
            principal: "local-user".into(),
            channel: channel.into(),
            conversation: format!("conv_{}", r(6)),
            session: format!("sess_{}", r(6)),
            turn: AtomicU64::new(0),
            ids: Mutex::new(HashMap::new()),
            running: Mutex::new(HashMap::new()),
            model: Mutex::new(None),
            said: Mutex::new(Vec::new()),
            inbox: Mutex::new(Vec::new()),
            seq: AtomicU64::new(1),
            asked: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_model(&self, model: Option<Arc<dyn ModelClient>>) {
        *self.model.lock().unwrap_or_else(|e| e.into_inner()) = model;
    }
    fn model(&self) -> Option<Arc<dyn ModelClient>> {
        self.model.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// Remembers a line of this request's conversation (the task, what the person said, what was answered).
    pub fn heard(&self, line: &str) {
        let mut s = self.said.lock().unwrap_or_else(|e| e.into_inner());
        if s.len() >= SAID_KEEP {
            s.remove(1); // the first line is the task and stays
        }
        s.push(line.chars().take(SAID_MAX_CHARS).collect());
    }
    /// What the person said since the agent last looked. Each message is handed out once.
    pub fn take_messages(&self) -> Vec<String> {
        std::mem::take(&mut *self.inbox.lock().unwrap_or_else(|e| e.into_inner()))
    }
    fn waiting(&self) -> Vec<(u64, Pending)> {
        let ids = self.ids.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut w: Vec<(u64, Pending)> = ids.into_iter().filter_map(|(n, pid)| self.store.get(&pid).filter(|p| p.state == PState::AwaitingUserReply).map(|p| (n, p))).collect();
        w.sort_by_key(|(n, _)| *n);
        w
    }
    fn context(&self) -> String {
        let mut c = self.said.lock().unwrap_or_else(|e| e.into_inner()).join("\n");
        for (n, p) in self.waiting() {
            c.push_str(&format!("\nWaiting request {}: {}", n, p.question));
        }
        c
    }

    /// One message from the person while a request is in progress. A plain yes or no settles the waiting question exactly as
    /// before; everything else is conversation: it is answered, kept for the agent, and approves nothing.
    pub fn message(&self, named: Option<u64>, text: &str) -> Settle {
        self.message_at(self.stamp(), named, text)
    }

    /// A position in time. Take it when a message arrives, not when it is read.
    pub fn stamp(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::SeqCst)
    }

    pub fn message_at(&self, arrived: u64, named: Option<u64>, text: &str) -> Settle {
        // Without a waiting question there is nothing to settle, so the words are never offered to the approval reader.
        // A question asked after the message arrived cannot be what the person was answering.
        // The lock is held from the check to the answer, so no question can appear in between.
        let settled = {
            let asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
            let waiting = self.waiting();
            let newer = waiting.iter().any(|(n, _)| named.is_none_or(|m| m == *n) && asked.get(n).is_some_and(|a| *a > arrived));
            (!newer && (!waiting.is_empty() || named.is_some())).then(|| self.typed(named, text))
        };
        if let Some(Settle::Answer(n, scope)) = settled {
            self.heard(&format!("Person: {}", text));
            // A "no" may carry what they want instead; the agent hears the words.
            if scope == ApprovalScope::Deny {
                self.inbox.lock().unwrap_or_else(|e| e.into_inner()).push(text.to_string());
            }
            return Settle::Answer(n, scope);
        }
        let waiting = self.waiting();
        let read = self.model().and_then(|m| crate::reply_judge::interpret(m.as_ref(), &self.context(), &text.chars().take(SAID_MAX_CHARS).collect::<String>()));
        self.heard(&format!("Person: {}", text));
        let keep = |line: String| self.inbox.lock().unwrap_or_else(|e| e.into_inner()).push(line);
        let Some(read) = read else {
            keep(text.to_string());
            return match settled {
                Some(Settle::Notice(m)) => Settle::Notice(m),
                _ => Settle::Say("Noted. I will take that into account at the next step.".into()),
            };
        };
        self.heard(&format!("Assistant: {}", read.reply));
        match read.intent {
            Intent::Chat => {
                keep(format!("{}\n\n(Said by the person while you were working. They were already answered: {})", text, read.reply));
                Settle::Say(read.reply)
            }
            Intent::Cancel => {
                let gone = waiting.iter().filter(|(_, p)| self.store.cancel(&p.id, "the person cancelled the task").is_ok()).map(|(n, _)| *n).collect();
                Settle::Stop(gone, read.reply)
            }
            Intent::Modify => {
                // Only a request that is clearly the one meant is declined: the one named, or the only one waiting.
                let target = named.or(read.approval_id).or((waiting.len() == 1).then(|| waiting[0].0));
                keep(format!("{}\n\n(The person changed what they want while you were working. Re-plan to match; anything that needs permission will be asked again.)", text));
                match waiting.iter().find(|(n, _)| Some(*n) == target) {
                    // It may have been answered while the message was being read: then nothing is claimed to be withdrawn.
                    Some((n, p)) => match self.store.cancel(&p.id, "the person changed the request") {
                        Ok(_) => Settle::Change(*n, read.reply),
                        Err(_) => Settle::Say("That request had already been decided, so it could not be withdrawn. I will take your message into account from here.".into()),
                    },
                    None => Settle::Say(read.reply),
                }
            }
        }
    }
    fn envelope(&self) -> Envelope {
        Envelope::user(&self.principal, &self.channel, "host")
    }
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Records the question for engine approval `num`. Returns the question text to show and the record.
    pub fn ask(&self, num: u64, a: &ApprovalAsk) -> (String, Pending) {
        let op = operations::for_category(&a.category);
        let facts = question_text(a, op);
        // The model words the question in the person's language; the exact action and target are always shown after it.
        // Bounded here: a slow model must not delay the question itself.
        let worded = self.model().and_then(|m| {
            let (tx, rx) = std::sync::mpsc::channel();
            let (context, facts) = (self.context(), facts.clone());
            std::thread::spawn(move || {
                let _ = tx.send(crate::reply_judge::compose_question(m.as_ref(), &context, &facts));
            });
            rx.recv_timeout(COMPOSE_WAIT).ok().flatten()
        });
        let text = match worded {
            Some(q) => format!("{}\n[{} | {} | yes / no]", q, a.category, a.target),
            None => facts,
        };
        // Held until the question can be seen, so an answer is never checked against half of it.
        let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        asked.insert(num, self.stamp());
        let p = self
            .store
            .create(
                NewPending {
                    envelope: &self.envelope(),
                    session: &self.session,
                    conversation: &self.conversation,
                    operation_id: op.id,
                    operation_version: op.version,
                    params: Value::obj().with("principal", Value::str(&a.principal)).with("reason", Value::str(&a.reason)),
                    target: &a.target,
                    scope: "this_request",
                    capability: op.capability,
                    risk: &a.risk,
                    qtype: if op.auth == AuthMode::FreshEachTime { QuestionType::FreshConfirmation } else { QuestionType::Permission },
                    question: &text,
                    asked_turn: self.turn.load(Ordering::SeqCst),
                    ttl_secs: 0,
                    task_id: None,
                    attempt_id: None,
                },
                op.hard_denied().as_deref(),
            )
            .expect("a new question always starts in CREATED");
        self.ids.lock().unwrap_or_else(|e| e.into_inner()).insert(num, p.id.clone());
        drop(asked);
        (text, p)
    }

    fn num_of(&self, pid: &str) -> Option<u64> {
        self.ids.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(_, v)| v.as_str() == pid).map(|(k, _)| *k)
    }

    /// A typed reply (`approval_reply`). `named` is the approval id when the client says which question it answers.
    pub fn typed(&self, named: Option<u64>, text: &str) -> Settle {
        self.typed_inner(named, text, false)
    }

    /// Typed replies are read by `judge` (a model reading the question and the reply) instead of the exact-word lists.
    pub fn set_judge(&self, judge: Option<nexdra_kernel::pending::ReplyJudge>) {
        self.store.set_judge(judge);
    }

    fn typed_inner(&self, named: Option<u64>, text: &str, exact: bool) -> Settle {
        let turn = self.turn.fetch_add(1, Ordering::SeqCst) + 1;
        let env = self.envelope();
        let out = match named {
            Some(n) => match self.ids.lock().unwrap_or_else(|e| e.into_inner()).get(&n).cloned() {
                Some(pid) if exact => self.store.reply_to_exact(&env, &self.session, &self.conversation, turn, &pid, text),
                Some(pid) => self.store.reply_to(&env, &self.session, &self.conversation, turn, &pid, text),
                // The client named a question this host never asked: never fall back to "whatever is waiting".
                None => return Settle::Notice("No such question is waiting, so nothing was approved.".into()),
            },
            None => self.store.reply(&env, &self.session, &self.conversation, turn, text),
        };
        match out {
            ReplyOutcome::Approved(pid) => {
                let ok = self.store.authorize(&pid, self.revalidate(&pid));
                match (ok, self.num_of(&pid)) {
                    (Ok(PState::Authorized), Some(n)) => {
                        let _ = self.store.begin_execute(&pid);
                        Settle::Answer(n, ApprovalScope::Once)
                    }
                    (Ok(_), Some(n)) => Settle::Answer(n, ApprovalScope::Deny),
                    _ => Settle::Notice("That question can no longer be approved.".into()),
                }
            }
            ReplyOutcome::Denied(pid) => match self.num_of(&pid) {
                Some(n) => Settle::Answer(n, ApprovalScope::Deny),
                None => Settle::Notice("Declined.".into()),
            },
            ReplyOutcome::Unclear(_) => Settle::Notice("I did not take that as an answer, so nothing was approved. Reply \"yes\" to allow or \"no\" to decline.".into()),
            ReplyOutcome::Ambiguous(q) => Settle::Notice(format!(
                "{} questions are waiting, so \"yes\" is not clear enough. Answer the one you mean by its id: {}",
                q.len(),
                q.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>().join(", ")
            )),
            ReplyOutcome::NoPending => Settle::Notice("No question is waiting for an answer, so nothing was approved.".into()),
            ReplyOutcome::Rejected(why) => Settle::Notice(format!("That reply was not accepted: {}.", why)),
        }
    }

    /// The old card's buttons: settle the same record. A "session" grant is not allowed for operations that ask every time.
    pub fn card(&self, num: u64, approve: bool, session: bool) -> ApprovalScope {
        let pid = self.ids.lock().unwrap_or_else(|e| e.into_inner()).get(&num).cloned();
        let Some(pid) = pid else {
            return if approve {
                if session {
                    ApprovalScope::Session
                } else {
                    ApprovalScope::Once
                }
            } else {
                ApprovalScope::Deny
            };
        };
        let fresh = self.store.get(&pid).and_then(|p| operations::lookup(&p.operation_id)).map(|o| o.auth == AuthMode::FreshEachTime).unwrap_or(false);
        match self.typed_inner(Some(num), if approve { "yes" } else { "no" }, true) {
            Settle::Answer(_, ApprovalScope::Once) if session && !fresh => ApprovalScope::Session,
            Settle::Answer(_, s) => s,
            _ => ApprovalScope::Deny,
        }
    }

    fn revalidate(&self, pid: &str) -> Result<(), String> {
        let p = self.store.get(pid).ok_or("the question is gone")?;
        if operations::lookup(&p.operation_id).and_then(|o| o.hard_denied()).is_some() {
            return Err("policy no longer allows this from conversation".into());
        }
        if nexdra_kernel::capability::now() >= p.expires {
            return Err("the question expired".into());
        }
        Ok(())
    }

    /// The tool call that asked approval `num` was allowed and is now running on this thread. The executor reports when it ends,
    /// and `settle_thread` then closes the record, so an approved question never stays "executing".
    pub fn track(&self, num: u64, scope: ApprovalScope) {
        if scope != ApprovalScope::Deny {
            self.running.lock().unwrap_or_else(|e| e.into_inner()).entry(std::thread::current().id()).or_default().push(num);
        }
    }

    /// A tool call on this thread ended: close every approval it was running under. `ok` is whether the call returned without error;
    /// that is what is recorded, not an independent re-check of the result.
    pub fn settle_thread(&self, ok: bool) {
        let nums = self.running.lock().unwrap_or_else(|e| e.into_inner()).remove(&std::thread::current().id()).unwrap_or_default();
        for n in nums {
            self.close(n, ok, if ok { "the tool finished without error (the result was not re-checked)" } else { "the tool failed after it was approved" });
        }
    }

    /// The engine finished (or refused) the approved action: close the record truthfully.
    pub fn close(&self, num: u64, ok: bool, note: &str) {
        if let Some(pid) = self.ids.lock().unwrap_or_else(|e| e.into_inner()).get(&num).cloned() {
            let _ = self.store.finish(&pid, ok, note);
        }
    }
    /// The wait ended without an answer (timeout, cancel, closed input).
    pub fn lapse(&self, num: u64, why: &str) {
        if let Some(pid) = self.ids.lock().unwrap_or_else(|e| e.into_inner()).get(&num).cloned() {
            if self.store.get(&pid).map(|p| p.state == PState::AwaitingUserReply).unwrap_or(false) {
                let _ = self.store.cancel(&pid, why);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ask(c: &Conversational, n: u64, cat: &str, target: &str) -> Pending {
        c.ask(n, &ApprovalAsk { principal: "agent".into(), category: cat.into(), target: target.into(), reason: "the task needs it".into(), risk: "YELLOW".into() }).1
    }
    struct Says(&'static str);
    impl ModelClient for Says {
        fn generate(&self, _r: &Value, request: &Value, _c: &std::sync::Arc<std::sync::atomic::AtomicBool>) -> Result<nexdra_agent_loop::ModelReply, nexdra_agent_loop::ModelError> {
            // the question composer and the message reader are told apart by their instructions
            let composing = request.get("system").and_then(|s| s.as_str()).unwrap_or("").starts_with("Write the permission question");
            Ok(nexdra_agent_loop::ModelReply {
                text: if composing { r#"{"question":"هل أحذف؟"}"#.into() } else { self.0.to_string() },
                tool_calls: vec![],
                finish_reason: "stop".into(),
                input_tokens: None,
                output_tokens: None,
                cached_tokens: None,
                reasoning_summary: None,
                model: "m".into(),
                model_changed: false,
            })
        }
    }

    #[test]
    fn speak_arabic_while_a_deletion_waits_is_answered_and_approves_nothing() {
        let c = Conversational::new(None, "stdio");
        let p = ask(&c, 1, "DELETE", "memory/all");
        c.set_model(Some(Arc::new(Says(r#"{"intent":"chat","reply":"حسنًا. الطلب ما زال معلقًا.","approval_id":null}"#))));
        assert_eq!(c.message(None, "Speak Arabic."), Settle::Say("حسنًا. الطلب ما زال معلقًا.".into()));
        let now = c.store().get(&p.id).unwrap();
        assert_eq!((now.state, now.target.clone(), now.question.clone()), (PState::AwaitingUserReply, p.target.clone(), p.question.clone()), "unchanged");
        assert!(c.take_messages().iter().any(|m| m.starts_with("Speak Arabic.")), "the agent gets the message");
        assert_eq!(c.message(None, "yes"), Settle::Answer(1, ApprovalScope::Once), "and it can still be approved");
    }

    #[test]
    fn the_reader_can_decline_or_stop_but_never_approve_and_a_broken_reader_keeps_the_question() {
        let c = Conversational::new(None, "stdio");
        let a = ask(&c, 1, "DELETE", "a");
        for bad in [r#"{"intent":"approve","reply":"ok"}"#, "sure, approved"] {
            c.set_model(Some(Arc::new(Says(bad))));
            assert!(matches!(c.message(None, "whatever"), Settle::Notice(_)), "{}", bad);
            assert_eq!(c.store().get(&a.id).unwrap().state, PState::AwaitingUserReply);
        }
        c.set_model(Some(Arc::new(Says(r#"{"intent":"modify","reply":"Only the project's.","approval_id":null}"#))));
        assert_eq!(c.message(None, "delete only this project's memory"), Settle::Change(1, "Only the project's.".into()));
        assert_eq!(c.store().get(&a.id).unwrap().state, PState::Cancelled);
        assert!(matches!(c.typed(Some(1), "yes"), Settle::Notice(_)), "the replaced request cannot be approved later");
        let b = ask(&c, 2, "DELETE", "b");
        let d = ask(&c, 3, "DELETE", "d");
        assert_eq!(c.message(None, "not that one"), Settle::Say("Only the project's.".into()), "two waiting and none named: neither is touched");
        c.set_model(Some(Arc::new(Says(r#"{"intent":"cancel","reply":"Stopped.","approval_id":null}"#))));
        assert_eq!(c.message(None, "stop everything"), Settle::Stop(vec![2, 3], "Stopped.".into()));
        for p in [&b, &d] {
            assert_eq!(c.store().get(&p.id).unwrap().state, PState::Cancelled);
        }
    }

    #[test]
    fn a_yes_that_arrived_before_the_question_does_not_answer_it() {
        let c = Conversational::new(None, "stdio");
        let early = c.stamp();
        let p = ask(&c, 1, "DELETE", "a");
        assert!(!matches!(c.message_at(early, None, "yes"), Settle::Answer(..)));
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::AwaitingUserReply);
        assert_eq!(c.message(None, "yes"), Settle::Answer(1, ApprovalScope::Once));
    }

    #[test]
    fn a_model_worded_question_always_carries_the_exact_action_and_target() {
        let c = Conversational::new(None, "stdio");
        c.set_model(Some(Arc::new(Says("unused"))));
        let p = ask(&c, 1, "DELETE", "/tmp/old");
        assert!(p.question.starts_with("هل أحذف؟") && p.question.contains("DELETE | /tmp/old"), "{}", p.question);
    }

    #[test]
    fn a_typed_yes_approves_exactly_the_waiting_question_once() {
        let c = Conversational::new(None, "stdio");
        let p = ask(&c, 1, "WRITE", "notes.txt");
        assert_eq!(p.state, PState::AwaitingUserReply);
        assert_eq!(c.typed(None, "yes"), Settle::Answer(1, ApprovalScope::Once));
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::Executing);
        assert!(matches!(c.typed(None, "yes"), Settle::Notice(_)), "the same yes cannot approve again");
        c.close(1, true, "done");
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::Verified);
    }
    #[test]
    fn unclear_words_and_a_wrong_question_id_approve_nothing() {
        let c = Conversational::new(None, "stdio");
        let p = ask(&c, 1, "WRITE", "a.txt");
        assert!(matches!(c.typed(None, "yes but also delete b.txt"), Settle::Notice(_)));
        assert!(matches!(c.typed(Some(99), "yes"), Settle::Notice(_)));
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::AwaitingUserReply);
        assert_eq!(c.typed(None, "no"), Settle::Answer(1, ApprovalScope::Deny));
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::DeniedByUser);
    }
    #[test]
    fn two_waiting_questions_make_a_bare_yes_ambiguous_but_a_named_one_works() {
        let c = Conversational::new(None, "stdio");
        let _a = ask(&c, 1, "WRITE", "a.txt");
        let b = ask(&c, 2, "WRITE", "b.txt");
        match c.typed(None, "yes") {
            Settle::Notice(m) => assert!(m.contains("2 questions")),
            o => panic!("{:?}", o),
        }
        assert_eq!(c.typed(Some(2), "yes"), Settle::Answer(2, ApprovalScope::Once));
        assert_eq!(c.store().get(&b.id).unwrap().state, PState::Executing);
    }
    #[test]
    fn the_card_and_the_typed_route_settle_the_same_record_and_fresh_questions_never_get_a_session_grant() {
        let c = Conversational::new(None, "stdio");
        let p = ask(&c, 1, "WRITE", "a.txt");
        assert_eq!(c.card(1, true, true), ApprovalScope::Session);
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::Executing);
        let d = ask(&c, 2, "DELETE", "/tmp/x");
        assert_eq!(c.store().get(&d.id).unwrap().qtype, QuestionType::FreshConfirmation);
        assert_eq!(c.card(2, true, true), ApprovalScope::Once, "an every-time operation cannot be granted for the session");
        let e = ask(&c, 3, "WRITE", "b.txt");
        assert_eq!(c.card(3, false, false), ApprovalScope::Deny);
        assert_eq!(c.store().get(&e.id).unwrap().state, PState::DeniedByUser);
    }
    #[test]
    fn a_lapsed_wait_closes_the_record_and_the_text_names_what_is_asked() {
        let c = Conversational::new(None, "stdio");
        let (text, p) = c.ask(1, &ApprovalAsk { principal: "agent".into(), category: "DELETE".into(), target: "/tmp/old".into(), reason: "cleanup".into(), risk: "RED".into() });
        assert!(text.contains("delete") && text.contains("/tmp/old") && text.contains("every time") && text.contains("yes"));
        c.lapse(1, "timed out");
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::Cancelled);
        assert!(matches!(c.typed(None, "yes"), Settle::Notice(_)), "a late yes approves nothing");
    }

    #[test]
    fn irrelevant_text_and_mismatched_ids_approve_nothing_even_with_several_questions_open() {
        let c = Conversational::new(None, "stdio");
        let a = ask(&c, 1, "WRITE", "a.txt");
        let b = ask(&c, 2, "EXECUTE", "make build");
        let d = ask(&c, 3, "DELETE", "/tmp/old");
        for text in ["sure, whatever you think", "yes to 1 and 2", "ok but not the delete", "what are you asking?", "نعم للأول"] {
            assert!(matches!(c.typed(None, text), Settle::Notice(_)), "{}", text);
        }
        assert!(matches!(c.typed(Some(4), "yes"), Settle::Notice(_)), "no such approval id");
        assert!(matches!(c.typed(Some(0), "yes"), Settle::Notice(_)));
        assert!(matches!(c.typed(None, "yes"), Settle::Notice(m) if m.contains("3 questions")));
        for p in [&a, &b, &d] {
            assert_eq!(c.store().get(&p.id).unwrap().state, PState::AwaitingUserReply, "{} was touched", p.target);
        }
        // naming one answers only that one, once
        assert_eq!(c.typed(Some(3), "no"), Settle::Answer(3, ApprovalScope::Deny));
        assert!(matches!(c.typed(Some(3), "yes"), Settle::Notice(_)), "a settled question cannot be reopened by a later yes");
        assert_eq!(c.store().get(&d.id).unwrap().state, PState::DeniedByUser);
        assert_eq!(c.store().get(&a.id).unwrap().state, PState::AwaitingUserReply);
    }

    use nexdra_kernel::pending::{Reply, ReplyJudge};
    fn judge_of(f: impl Fn(&str, &str) -> Option<Reply> + Send + Sync + 'static) -> ReplyJudge {
        std::sync::Arc::new(f)
    }
    #[test]
    fn with_a_judge_the_judges_reading_decides_and_unclear_keeps_the_question_open() {
        let c = Conversational::new(None, "stdio");
        c.set_judge(Some(judge_of(|_q, r| {
            Some(if r.contains("only") {
                Reply::Unclear
            } else if r.contains("sure") {
                Reply::Yes
            } else {
                Reply::No
            })
        })));
        let p = ask(&c, 1, "WRITE", "a.txt");
        assert!(matches!(c.typed(None, "sure, but only a.txt"), Settle::Notice(_)), "a condition is unclear");
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::AwaitingUserReply, "still open");
        assert_eq!(c.typed(None, "sure thing, go for it"), Settle::Answer(1, ApprovalScope::Once));
    }
    #[test]
    fn the_judge_is_given_the_question_text_and_the_reply() {
        let c = Conversational::new(None, "stdio");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let s2 = seen.clone();
        c.set_judge(Some(judge_of(move |q, r| {
            s2.lock().unwrap().push((q.to_string(), r.to_string()));
            Some(Reply::No)
        })));
        ask(&c, 1, "WRITE", "notes.txt");
        assert_eq!(c.typed(None, "nah"), Settle::Answer(1, ApprovalScope::Deny));
        let v = seen.lock().unwrap();
        assert!(v[0].0.contains("notes.txt") && v[0].1 == "nah");
    }
    #[test]
    fn a_judge_that_cannot_answer_falls_back_to_exact_words_only() {
        let c = Conversational::new(None, "stdio");
        c.set_judge(Some(judge_of(|_, _| None)));
        let p = ask(&c, 1, "WRITE", "a.txt");
        assert!(matches!(c.typed(None, "yes but also b.txt"), Settle::Notice(_)));
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::AwaitingUserReply);
        assert_eq!(c.typed(None, "yes"), Settle::Answer(1, ApprovalScope::Once));
    }
    #[test]
    fn the_buttons_never_consult_the_judge_and_several_open_questions_are_never_judged() {
        let c = Conversational::new(None, "stdio");
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c2 = calls.clone();
        c.set_judge(Some(judge_of(move |_, _| {
            c2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Reply::Yes)
        })));
        ask(&c, 1, "WRITE", "a.txt");
        assert_eq!(c.card(1, true, false), ApprovalScope::Once);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "a button is already exact");
        ask(&c, 2, "WRITE", "b.txt");
        ask(&c, 3, "WRITE", "c.txt");
        assert!(matches!(c.typed(None, "yes"), Settle::Notice(m) if m.contains("2 questions")));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "a judge reading the wrong question is meaningless");
    }

    #[test]
    fn an_approved_question_is_closed_when_the_tool_call_ends_and_a_denied_one_is_not_tracked() {
        let c = Conversational::new(None, "stdio");
        let p = ask(&c, 1, "WRITE", "a.txt");
        assert_eq!(c.typed(None, "yes"), Settle::Answer(1, ApprovalScope::Once));
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::Executing);
        c.track(1, ApprovalScope::Once);
        c.settle_thread(true);
        assert_eq!(c.store().get(&p.id).unwrap().state, PState::Verified, "closed, not left executing");
        let q = ask(&c, 2, "WRITE", "b.txt");
        assert_eq!(c.typed(None, "yes"), Settle::Answer(2, ApprovalScope::Once));
        c.track(2, ApprovalScope::Once);
        c.settle_thread(false);
        assert_eq!(c.store().get(&q.id).unwrap().state, PState::Failed);
        c.track(3, ApprovalScope::Deny);
        c.settle_thread(true); // nothing tracked, nothing happens
    }
}
