//! Atomic API admission (appendix F) and deterministic account selection (appendix G).
//!
//! Every actual outbound provider attempt, including each retry, must obtain a one-use [`Permit`] here. A permit is granted
//! only if EVERY applicable scope (global, provider, shared quota group, account) has both rate capacity (a strict rolling
//! window) and a free concurrency slot; all checks and all reservations happen under one lock, so two callers can never
//! take the same final slot, and a failed check leaves nothing reserved. There is no artificial delay: a refusal says
//! exactly why and when to ask again, and a release wakes the scheduler immediately through the optional notifier.
use crate::clock::Clock;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ScopeKey {
    Global,
    Provider(String),
    QuotaGroup(String),
    Account(String),
}
impl ScopeKey {
    pub fn label(&self) -> String {
        match self {
            ScopeKey::Global => "global".into(),
            ScopeKey::Provider(p) => format!("provider:{p}"),
            ScopeKey::QuotaGroup(g) => format!("quota_group:{g}"),
            ScopeKey::Account(a) => format!("account:{a}"),
        }
    }
    /// The inverse of [`ScopeKey::label`]; `None` for anything that is not a label (used when rate windows are read back from disk).
    pub fn parse(label: &str) -> Option<ScopeKey> {
        if label == "global" {
            return Some(ScopeKey::Global);
        }
        let (kind, name) = label.split_once(':')?;
        if name.is_empty() {
            return None;
        }
        match kind {
            "provider" => Some(ScopeKey::Provider(name.to_string())),
            "quota_group" => Some(ScopeKey::QuotaGroup(name.to_string())),
            "account" => Some(ScopeKey::Account(name.to_string())),
            _ => None,
        }
    }
}

/// `max_requests` admissions per rolling `window_ms` (for example 10 per 60 000).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimit {
    pub max_requests: u32,
    pub window_ms: u64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScopeLimits {
    pub rate: Option<RateLimit>,
    pub max_concurrent: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub id: String,
    pub provider: String,
    /// Accounts that share a provider quota name the same group: its limits apply to all of them together.
    pub quota_group: Option<String>,
    /// Models this account can serve; empty means any.
    pub models: Vec<String>,
    pub weight: u32,
    pub healthy: bool,
}

#[derive(Clone, Debug)]
pub struct AdmissionRequest {
    pub api_request_id: String,
    pub provider_id: String,
    pub model_id: String,
    pub deadline_ms: Option<u64>,
    /// Accounts already tried and excluded for this request (never retried on the same account by mistake).
    pub excluded_accounts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Permit {
    pub admission_id: String,
    pub api_attempt_id: String,
    pub attempt_number: u32,
    pub api_request_id: String,
    pub provider_id: String,
    pub account_id: String,
    pub quota_group: Option<String>,
    pub model_id: String,
    pub deadline_ms: Option<u64>,
    pub scopes: Vec<ScopeKey>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitReason {
    RateLimited(ScopeKey),
    ConcurrencyFull(ScopeKey),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reject {
    NoCompatibleAccount,
    DeadlineExpired,
    Cancelled,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Admitted(Permit),
    /// Nothing was reserved. `retry_at_ms` is when a rate window frees a slot (None: a concurrency slot must be released).
    Wait {
        reason: WaitReason,
        retry_at_ms: Option<u64>,
    },
    Rejected(Reject),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptStatus {
    Admitted,
    Dispatched,
    Finished,
}
#[derive(Clone, Debug)]
pub struct AttemptRecord {
    pub api_attempt_id: String,
    pub attempt_number: u32,
    pub account_id: String,
    pub model_id: String,
    pub status: AttemptStatus,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PermitError {
    Unknown,
    AlreadyUsed,
    /// The caller tried to use the permit for a different account or model than it was issued for.
    Mismatch,
    DeadlineExpired,
}

/// Something that happened that may let a waiting request proceed; the scheduler re-evaluates on receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    Released,
    Cancelled,
}

#[derive(Default)]
struct Scope {
    limits: ScopeLimits,
    /// Admission times (monotonic ms), oldest first.
    admissions: VecDeque<u64>,
    active: u32,
}

struct LivePermit {
    permit: Permit,
    dispatched: bool,
}

struct State {
    scopes: BTreeMap<ScopeKey, Scope>,
    accounts: BTreeMap<String, Account>,
    live: HashMap<String, LivePermit>,
    attempts: HashMap<String, Vec<AttemptRecord>>,
    cancelled: HashSet<String>,
    next_id: u64,
}

pub struct AdmissionController {
    clock: Arc<dyn Clock>,
    st: Mutex<State>,
    notify: Mutex<Option<SyncSender<Wake>>>,
}

impl State {
    fn purge(&mut self, now: u64) {
        for sc in self.scopes.values_mut() {
            if let Some(r) = sc.limits.rate {
                while let Some(&t) = sc.admissions.front() {
                    if now >= t.saturating_add(r.window_ms) {
                        sc.admissions.pop_front();
                    } else {
                        break;
                    }
                }
            }
        }
    }
    fn scopes_of(a: &Account) -> Vec<ScopeKey> {
        // stable order: the same order is used by every caller
        let mut v = vec![ScopeKey::Global, ScopeKey::Provider(a.provider.clone())];
        if let Some(g) = &a.quota_group {
            v.push(ScopeKey::QuotaGroup(g.clone()));
        }
        v.push(ScopeKey::Account(a.id.clone()));
        v
    }
    /// None: this scope allows one more now. Some: the reason and (for rate) when it frees.
    fn blocker(&self, k: &ScopeKey) -> Option<(WaitReason, Option<u64>)> {
        let sc = self.scopes.get(k)?;
        if let Some(c) = sc.limits.max_concurrent {
            if sc.active >= c {
                return Some((WaitReason::ConcurrencyFull(k.clone()), None));
            }
        }
        if let Some(r) = sc.limits.rate {
            if r.max_requests == 0 {
                return Some((WaitReason::RateLimited(k.clone()), None)); // a zero limit admits nothing, ever
            }
            if sc.admissions.len() as u32 >= r.max_requests {
                let idx = sc.admissions.len() - r.max_requests as usize;
                let at = sc.admissions[idx].saturating_add(r.window_ms);
                return Some((WaitReason::RateLimited(k.clone()), Some(at)));
            }
        }
        None
    }
}

impl AdmissionController {
    pub fn new(clock: Arc<dyn Clock>) -> AdmissionController {
        AdmissionController {
            clock,
            st: Mutex::new(State { scopes: BTreeMap::new(), accounts: BTreeMap::new(), live: HashMap::new(), attempts: HashMap::new(), cancelled: HashSet::new(), next_id: 1 }),
            notify: Mutex::new(None),
        }
    }
    pub fn set_notifier(&self, tx: SyncSender<Wake>) {
        *self.notify.lock().unwrap() = Some(tx);
    }
    fn wake(&self, w: Wake) {
        // try_send: a full channel already holds a pending wake-up, which is enough
        if let Some(tx) = self.notify.lock().unwrap().as_ref() {
            let _ = tx.try_send(w);
        }
    }
    pub fn set_limits(&self, k: ScopeKey, l: ScopeLimits) {
        self.st.lock().unwrap().scopes.entry(k).or_default().limits = l;
    }
    pub fn add_account(&self, a: Account) {
        self.st.lock().unwrap().accounts.insert(a.id.clone(), a);
    }
    pub fn set_health(&self, account: &str, healthy: bool) {
        if let Some(a) = self.st.lock().unwrap().accounts.get_mut(account) {
            a.healthy = healthy;
        }
    }
    pub fn cancel(&self, api_request_id: &str) {
        self.st.lock().unwrap().cancelled.insert(api_request_id.to_string());
        self.wake(Wake::Cancelled);
    }

    /// Stage 1 (eligibility) then stage 2 (ranking): an account with a better score is never used if it is incompatible,
    /// unhealthy, excluded or out of capacity. Ranking is deterministic: fewest active, most remaining rate capacity,
    /// highest weight, then account id.
    pub fn try_admit(&self, req: &AdmissionRequest) -> Outcome {
        let now = self.clock.now_ms();
        let mut st = self.st.lock().unwrap();
        if st.cancelled.contains(&req.api_request_id) {
            return Outcome::Rejected(Reject::Cancelled);
        }
        if let Some(d) = req.deadline_ms {
            if now >= d {
                return Outcome::Rejected(Reject::DeadlineExpired);
            }
        }
        st.purge(now);
        let mut cands: Vec<Account> = st
            .accounts
            .values()
            .filter(|a| a.provider == req.provider_id && a.healthy && !req.excluded_accounts.contains(&a.id) && (a.models.is_empty() || a.models.contains(&req.model_id)))
            .cloned()
            .collect();
        if cands.is_empty() {
            return Outcome::Rejected(Reject::NoCompatibleAccount);
        }
        let rank = |st: &State, a: &Account| -> (u32, i64, u32) {
            let sc = st.scopes.get(&ScopeKey::Account(a.id.clone()));
            let active = sc.map(|s| s.active).unwrap_or(0);
            let remaining = match sc.and_then(|s| s.limits.rate.map(|r| (s, r))) {
                Some((s, r)) => r.max_requests as i64 - s.admissions.len() as i64,
                None => i64::MAX,
            };
            (active, -remaining, u32::MAX - a.weight)
        };
        cands.sort_by(|x, y| rank(&st, x).cmp(&rank(&st, y)).then(x.id.cmp(&y.id)));
        let mut best_wait: Option<(WaitReason, Option<u64>)> = None;
        for a in &cands {
            let scopes = State::scopes_of(a);
            let blocked = scopes.iter().find_map(|k| st.blocker(k));
            if let Some((reason, at)) = blocked {
                // keep the soonest-available explanation across candidates
                let better = match (&best_wait, at) {
                    (None, _) => true,
                    (Some((_, None)), Some(_)) => true,
                    (Some((_, Some(old))), Some(new)) => new < *old,
                    _ => false,
                };
                if better {
                    best_wait = Some((reason, at));
                }
                continue;
            }
            // every check passed under the lock: reserve everything, issue the permit, nothing can interleave
            for k in &scopes {
                let sc = st.scopes.entry(k.clone()).or_default();
                sc.active += 1;
                if sc.limits.rate.is_some() {
                    sc.admissions.push_back(now);
                }
            }
            let n = st.next_id;
            st.next_id += 1;
            let list = st.attempts.entry(req.api_request_id.clone()).or_default();
            let attempt_number = list.len() as u32 + 1;
            let permit = Permit {
                admission_id: format!("admission_{n:06}"),
                api_attempt_id: format!("attempt_{n:06}"),
                attempt_number,
                api_request_id: req.api_request_id.clone(),
                provider_id: a.provider.clone(),
                account_id: a.id.clone(),
                quota_group: a.quota_group.clone(),
                model_id: req.model_id.clone(),
                deadline_ms: req.deadline_ms,
                scopes,
            };
            list.push(AttemptRecord { api_attempt_id: permit.api_attempt_id.clone(), attempt_number, account_id: a.id.clone(), model_id: req.model_id.clone(), status: AttemptStatus::Admitted });
            st.live.insert(permit.admission_id.clone(), LivePermit { permit: permit.clone(), dispatched: false });
            return Outcome::Admitted(permit);
        }
        let (reason, retry_at_ms) = best_wait.expect("at least one candidate was blocked");
        Outcome::Wait { reason, retry_at_ms }
    }

    /// The one moment a permit becomes an outbound call. Works once, only for the account and model it was issued for.
    pub fn begin_dispatch(&self, admission_id: &str, account_id: &str, model_id: &str) -> Result<(), PermitError> {
        let now = self.clock.now_ms();
        let mut st = self.st.lock().unwrap();
        let lp = st.live.get_mut(admission_id).ok_or(PermitError::Unknown)?;
        if lp.dispatched {
            return Err(PermitError::AlreadyUsed);
        }
        if lp.permit.account_id != account_id || lp.permit.model_id != model_id {
            return Err(PermitError::Mismatch);
        }
        if let Some(d) = lp.permit.deadline_ms {
            if now >= d {
                return Err(PermitError::DeadlineExpired);
            }
        }
        lp.dispatched = true;
        let (rid, aid) = (lp.permit.api_request_id.clone(), lp.permit.api_attempt_id.clone());
        if let Some(r) = st.attempts.get_mut(&rid).and_then(|l| l.iter_mut().find(|x| x.api_attempt_id == aid)) {
            r.status = AttemptStatus::Dispatched;
        }
        Ok(())
    }

    /// Frees the concurrency slots (rate usage stays counted until its window passes). Releasing twice, or releasing an
    /// unknown permit, is an error and frees nothing, so a stale worker cannot release someone else's capacity.
    pub fn release(&self, admission_id: &str) -> Result<(), PermitError> {
        {
            let mut st = self.st.lock().unwrap();
            let lp = st.live.remove(admission_id).ok_or(PermitError::Unknown)?;
            for k in &lp.permit.scopes {
                if let Some(sc) = st.scopes.get_mut(k) {
                    sc.active = sc.active.saturating_sub(1);
                }
            }
            let (rid, aid) = (lp.permit.api_request_id.clone(), lp.permit.api_attempt_id.clone());
            if let Some(r) = st.attempts.get_mut(&rid).and_then(|l| l.iter_mut().find(|x| x.api_attempt_id == aid)) {
                r.status = AttemptStatus::Finished;
            }
        }
        self.wake(Wake::Released);
        Ok(())
    }

    /// Earliest moment at which a rate-blocked scope frees a slot; the scheduler sleeps until then (or until a Wake).
    pub fn next_wakeup(&self) -> Option<u64> {
        let now = self.clock.now_ms();
        let mut st = self.st.lock().unwrap();
        st.purge(now);
        st.scopes
            .values()
            .filter_map(|sc| {
                let r = sc.limits.rate?;
                if r.max_requests > 0 && sc.admissions.len() as u32 >= r.max_requests {
                    Some(sc.admissions[sc.admissions.len() - r.max_requests as usize].saturating_add(r.window_ms))
                } else {
                    None
                }
            })
            .min()
    }
    pub fn attempts_of(&self, api_request_id: &str) -> Vec<AttemptRecord> {
        self.st.lock().unwrap().attempts.get(api_request_id).cloned().unwrap_or_default()
    }
    pub fn active(&self, k: &ScopeKey) -> u32 {
        self.st.lock().unwrap().scopes.get(k).map(|s| s.active).unwrap_or(0)
    }
    pub fn rate_used(&self, k: &ScopeKey) -> usize {
        let now = self.clock.now_ms();
        let mut st = self.st.lock().unwrap();
        st.purge(now);
        st.scopes.get(k).map(|s| s.admissions.len()).unwrap_or(0)
    }

    /// Admission ages (ms before now) for persistence. On restart, [`AdmissionController::restore_rates`] rebuilds the windows.
    pub fn export_rates(&self) -> Vec<(ScopeKey, Vec<u64>)> {
        let now = self.clock.now_ms();
        let st = self.st.lock().unwrap();
        st.scopes.iter().filter(|(_, s)| !s.admissions.is_empty()).map(|(k, s)| (k.clone(), s.admissions.iter().map(|t| now.saturating_sub(*t)).collect())).collect()
    }
    /// Conservative restoration after a restart. `saved` holds ages (ms since each admission, measured at save time plus the
    /// downtime when it is known). If the downtime is unknown or the wall clock looks wrong (`downtime_ms` is None), every
    /// saved admission is treated as having just happened: waiting too long is safe, resetting the quota is not.
    pub fn restore_rates(&self, saved_ages_ms: Vec<(ScopeKey, Vec<u64>)>, downtime_ms: Option<u64>) {
        let now = self.clock.now_ms();
        let mut st = self.st.lock().unwrap();
        for (k, ages) in saved_ages_ms {
            let sc = st.scopes.entry(k).or_default();
            for age in ages {
                let effective_age = match downtime_ms {
                    Some(d) => age.saturating_add(d),
                    None => 0,
                };
                sc.admissions.push_back(now.saturating_sub(effective_age));
            }
            sc.admissions.make_contiguous().sort_unstable();
        }
    }
}
