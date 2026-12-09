//! Admission control for the host's model calls: the controller of `nexdra_request_runtime::admission` put in front of the model.
//!
//! [`AdmittedModelClient`] wraps any [`ModelClient`]. Every `generate` call (the agent's, a delegated agent's, capability ranking, intent
//! interpretation and compaction all go through it) first takes a one-use permit for its provider, and holds it until the call returns. A
//! permit is granted only when the global scope and the provider scope both have rate capacity (a rolling 60-second window) and a free
//! concurrency slot. When one has not, the call waits, but never longer than `max_wait_s` from `limits.json`: after that it fails with
//! a retryable error that names the scope and says when to try again. Nothing is limited until the person sets a limit (`nexdra limits`).
//!
//! Scope of the guarantee (read this before relying on it):
//! * The unit is one `generate` call. The intelligence module's own same-provider retries and its fallback to another model happen
//!   INSIDE that call and are not admitted separately.
//! * The provider is the one in the request requirements (the selected model, or `NEXDRA_PROVIDER`). When the router chooses (no selection), the
//!   provider scope is `auto`; the global limits still apply.
//! * There is one credential per provider, so a provider is also its account: "per account" and "per provider" are the same limit.
//! * Concurrency limits are shared by every host process that uses the same state directory: each allowed request is one OS-locked slot file in
//!   `<state>/requests/slots/` (global scope and provider scope), held while the call runs and released by the OS when the process ends, however
//!   it ends. Two terminal requests running at the same moment therefore count against each other. This needs a filesystem that supports file
//!   locks; where a slot file cannot be created or locked, only the calls of this process are counted (a note-free fallback, not an error).
//!   Rate windows are shared too: they are saved to `<state>/requests/admission.json` after each admission and restored at start (best effort:
//!   two processes starting at the same moment can each miss the other's last entry).

use crate::limits::Limits;
use nexdra_agent_loop::{ModelClient, ModelError, ModelReply};
use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_request_runtime::admission::{Account, AdmissionController, AdmissionRequest, Outcome, Reject, ScopeKey, ScopeLimits, WaitReason};
use nexdra_request_runtime::clock::{Clock, SystemClock};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The provider scope used when no provider was selected and the router chooses.
pub const AUTO_PROVIDER: &str = "auto";
const POLL_MS: u64 = 50;
const FILE_VERSION: i64 = 1;

pub type Notice = Arc<dyn Fn(&str) + Send + Sync>;

/// The real monotonic clock, started well after zero. Every host process starts its monotonic clock at zero, and a saved admission is
/// restored as "some time ago": without room before the origin, an age larger than the process's own uptime would collapse to zero and the
/// time that passed while no process was running would not be credited (a new process would wait out a full window it had mostly
/// already waited). 24 hours is far more than any rate window.
pub struct OffsetClock {
    base: SystemClock,
    offset_ms: u64,
}
impl OffsetClock {
    pub const ROOM_MS: u64 = 24 * 3_600_000;
    pub fn new() -> OffsetClock {
        OffsetClock { base: SystemClock::new(), offset_ms: Self::ROOM_MS }
    }
}
impl Default for OffsetClock {
    fn default() -> Self {
        Self::new()
    }
}
impl Clock for OffsetClock {
    fn now_ms(&self) -> u64 {
        self.offset_ms + self.base.now_ms()
    }
}

pub struct AdmittedModelClient {
    inner: Arc<dyn ModelClient>,
    ctl: AdmissionController,
    clock: Arc<dyn Clock>,
    max_wait_ms: u64,
    provider_limits: Mutex<std::collections::BTreeMap<String, ScopeLimits>>,
    global_limits: Mutex<ScopeLimits>,
    known: Mutex<BTreeSet<String>>,
    fallback_provider: Option<String>,
    rates_file: Option<PathBuf>,
    wall_ms: Box<dyn Fn() -> u64 + Send + Sync>,
    notice: Mutex<Option<Notice>>,
    bus: Option<Arc<EventBus>>,
    seq: AtomicU64,
}

fn wall_now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// `provider/model` as the requirements carry it. The model part may itself contain slashes (`meta/llama-3`).
fn split_preferred(requirements: &Value) -> Option<(String, String)> {
    let p = requirements.get("preferred")?.as_str()?;
    let (provider, model) = p.split_once('/')?;
    (!provider.is_empty()).then(|| (provider.to_string(), if model.is_empty() { "any".into() } else { model.to_string() }))
}

fn describe(scope: &ScopeKey) -> String {
    match scope {
        ScopeKey::Global => "all providers together".into(),
        ScopeKey::Provider(p) => format!("provider {}", p),
        ScopeKey::QuotaGroup(g) => format!("quota group {}", g),
        ScopeKey::Account(a) => format!("account {}", a),
    }
}

fn seconds_up(ms: u64) -> u64 {
    ms.div_ceil(1000).max(1)
}

impl AdmittedModelClient {
    /// A client that limits nothing until limits are set. `max_wait_ms` bounds how long one call waits for a slot.
    pub fn new(inner: Arc<dyn ModelClient>, clock: Arc<dyn Clock>, max_wait_ms: u64) -> AdmittedModelClient {
        AdmittedModelClient {
            inner,
            ctl: AdmissionController::new(clock.clone()),
            clock,
            max_wait_ms,
            provider_limits: Mutex::new(Default::default()),
            global_limits: Mutex::new(ScopeLimits::default()),
            known: Mutex::new(BTreeSet::new()),
            fallback_provider: None,
            rates_file: None,
            wall_ms: Box::new(wall_now_ms),
            notice: Mutex::new(None),
            bus: None,
            seq: AtomicU64::new(1),
        }
    }

    /// The normal construction: the real clock, the person's limits, and the rate windows left by earlier processes in `rates_file`.
    pub fn from_limits(inner: Arc<dyn ModelClient>, limits: &Limits, fallback_provider: Option<String>, rates_file: Option<PathBuf>, bus: Option<Arc<EventBus>>) -> AdmittedModelClient {
        let mut c = AdmittedModelClient::new(inner, Arc::new(OffsetClock::new()), (limits.max_wait_s.max(0) as u64) * 1000);
        c.fallback_provider = fallback_provider.filter(|p| crate::limits::valid_provider_name(p));
        c.bus = bus;
        c.ctl.set_limits(ScopeKey::Global, limits.global.to_scope_limits());
        *c.global_limits.lock().unwrap_or_else(|e| e.into_inner()) = limits.global.to_scope_limits();
        for (name, spec) in &limits.providers {
            c.provider_limits.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone(), spec.to_scope_limits());
        }
        c.rates_file = rates_file;
        c.load_rates();
        c
    }

    pub fn set_global_limits(&self, l: ScopeLimits) {
        *self.global_limits.lock().unwrap_or_else(|e| e.into_inner()) = l;
        self.ctl.set_limits(ScopeKey::Global, l);
    }
    pub fn set_provider_limits(&self, provider: &str, l: ScopeLimits) {
        self.provider_limits.lock().unwrap_or_else(|e| e.into_inner()).insert(provider.to_string(), l);
        if self.known.lock().unwrap_or_else(|e| e.into_inner()).contains(provider) {
            self.ctl.set_limits(ScopeKey::Provider(provider.to_string()), l);
        }
    }
    /// Where waiting and refusals are told to the person (one short line each).
    pub fn set_notice(&self, n: Option<Notice>) {
        *self.notice.lock().unwrap_or_else(|e| e.into_inner()) = n;
    }
    pub fn set_rates_file(&mut self, p: Option<PathBuf>) {
        self.rates_file = p;
    }
    /// Tests only: the wall clock used to measure how long the process was down.
    pub fn set_wall_clock(&mut self, f: Box<dyn Fn() -> u64 + Send + Sync>) {
        self.wall_ms = f;
    }
    pub fn controller(&self) -> &AdmissionController {
        &self.ctl
    }

    fn ensure_account(&self, provider: &str) {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        if known.insert(provider.to_string()) {
            // One credential per provider: the account IS the provider.
            self.ctl.add_account(Account { id: provider.to_string(), provider: provider.to_string(), quota_group: None, models: vec![], weight: 1, healthy: true });
            if let Some(l) = self.provider_limits.lock().unwrap_or_else(|e| e.into_inner()).get(provider) {
                self.ctl.set_limits(ScopeKey::Provider(provider.to_string()), *l);
            }
        }
    }

    fn tell(&self, text: &str) {
        if let Some(n) = self.notice.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            n(text);
        }
    }
    fn publish(&self, kind: &str, provider: &str, scope: &ScopeKey, wait_ms: u64) {
        if let Some(bus) = &self.bus {
            let payload = Value::obj().with("provider", Value::str(provider)).with("scope", Value::str(&scope.label())).with("wait_ms", Value::Num(wait_ms as f64));
            let _ = bus.publish(Event::new(kind, "host", payload));
        }
    }

    // ---- rate windows on disk ---------------------------------------------------------------------------------------------------------------

    fn rate_scopes(&self) -> Vec<ScopeKey> {
        let mut v = vec![ScopeKey::Global];
        v.extend(self.provider_limits.lock().unwrap_or_else(|e| e.into_inner()).keys().map(|p| ScopeKey::Provider(p.clone())));
        v
    }

    fn load_rates(&self) {
        let Some(path) = &self.rates_file else { return };
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let Ok(v) = json::parse(&text) else { return };
        if v.get("version").and_then(|n| n.as_i64()) != Some(FILE_VERSION) {
            return;
        }
        let saved_at = v.get("saved_at_ms").and_then(|n| n.as_i64()).unwrap_or(-1);
        let now = (self.wall_ms)() as i64;
        // A saved time in the future, or none, means the wall clock cannot be trusted: the controller then counts every saved admission as
        // having just happened (waiting too long is safe; resetting the quota is not).
        let downtime = if saved_at >= 0 && now >= saved_at { Some((now - saved_at) as u64) } else { None };
        let wanted = self.rate_scopes();
        let mut saved = Vec::new();
        for e in v.get("rates").and_then(|r| r.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
            let Some(key) = e.get("scope").and_then(|s| s.as_str()).and_then(ScopeKey::parse) else { continue };
            if !wanted.contains(&key) {
                continue; // a scope that has no rate limit now keeps no history
            }
            let ages: Vec<u64> = e.get("ages_ms").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|n| n.as_i64()).filter(|n| *n >= 0).map(|n| n as u64).collect()).unwrap_or_default();
            saved.push((key, ages));
        }
        self.ctl.restore_rates(saved, downtime);
    }

    fn save_rates(&self) {
        let Some(path) = &self.rates_file else { return };
        let wanted = self.rate_scopes();
        for k in &wanted {
            let _ = self.ctl.rate_used(k); // drops admissions that left the window, so the file stays as small as the limit
        }
        let rates: Vec<Value> = self
            .ctl
            .export_rates()
            .into_iter()
            .filter(|(k, _)| wanted.contains(k))
            .map(|(k, ages)| Value::obj().with("scope", Value::str(&k.label())).with("ages_ms", Value::Arr(ages.into_iter().map(|a| Value::Num(a as f64)).collect())))
            .collect();
        let doc = Value::obj().with("version", Value::Num(FILE_VERSION as f64)).with("saved_at_ms", Value::Num((self.wall_ms)() as f64)).with("rates", Value::Arr(rates));
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        let ok = std::fs::write(&tmp, json::to_string(&doc)).and_then(|_| std::fs::rename(&tmp, path)).is_ok();
        if !ok {
            let _ = std::fs::remove_file(&tmp);
            self.publish("admission.persist_failed", "", &ScopeKey::Global, 0);
        }
    }

    // ---- the gate -----------------------------------------------------------------------------------------------------------------------------

    /// The cross-process part of the concurrency limits: one OS-locked slot file per allowed request, for the global scope and the
    /// provider's scope. `Err(scope)` names the scope whose slots are all taken by other processes (nothing stays held). Only when the
    /// client has a state directory (`rates_file`); without one, or when a slot file cannot be used, only this process is counted.
    fn try_slots(&self, provider: &str) -> Result<Vec<File>, ScopeKey> {
        let Some(dir) = self.rates_file.as_ref().and_then(|f| f.parent()).map(|d| d.join("slots")) else { return Ok(Vec::new()) };
        let global = self.global_limits.lock().unwrap_or_else(|e| e.into_inner()).max_concurrent;
        let own = self.provider_limits.lock().unwrap_or_else(|e| e.into_inner()).get(provider).and_then(|l| l.max_concurrent);
        let mut held = Vec::new();
        for (scope, max) in [(ScopeKey::Global, global), (ScopeKey::Provider(provider.to_string()), own)] {
            let Some(max) = max else { continue };
            match try_slot(&dir, &scope, max) {
                Slot::Got(f) => held.push(f),
                Slot::Full => return Err(scope),
                Slot::Unavailable => {}
            }
        }
        Ok(held)
    }

    /// Waits a little, or refuses at once when the slot cannot come within `max_wait_s`. `Ok` means: try again.
    fn wait_or_refuse(&self, reason: WaitReason, retry_at_ms: Option<u64>, now: u64, started: u64, told: &mut bool, provider: &str) -> Result<(), ModelError> {
        let (scope, what) = match &reason {
            WaitReason::RateLimited(s) => (s.clone(), "request rate limit"),
            WaitReason::ConcurrencyFull(s) => (s.clone(), "concurrent request limit"),
        };
        let waited = now.saturating_sub(started);
        let budget_left = self.max_wait_ms.saturating_sub(waited);
        let needed = retry_at_ms.map(|t| t.saturating_sub(now));
        // Refuse at once when the slot cannot come within the budget: waiting would only delay the same answer.
        let too_long = match needed {
            Some(n) => n > budget_left,
            None => budget_left == 0,
        };
        if too_long {
            self.publish("admission.refused", provider, &scope, needed.unwrap_or(0));
            let message = match needed {
                Some(n) => format!(
                    "model request refused: the {} for {} is reached; the next slot is free in {} s (try again then, or raise the limit with `nexdra limits`; it waits at most {} s: `max_wait_s`)",
                    what,
                    describe(&scope),
                    seconds_up(n),
                    self.max_wait_ms / 1000
                ),
                None => format!(
                    "model request refused: the {} for {} is reached and no slot freed up in time (it waits at most {} s: `max_wait_s`); try again when a request has finished, or raise the limit with `nexdra limits`",
                    what,
                    describe(&scope),
                    self.max_wait_ms / 1000
                ),
            };
            return Err(ModelError { message, retryable: true });
        }
        if !*told {
            *told = true;
            self.publish("admission.waiting", provider, &scope, needed.unwrap_or(0));
            match needed {
                Some(n) => self.tell(&format!("waiting about {} s: the {} for {} is reached", seconds_up(n), what, describe(&scope))),
                None => self.tell(&format!("waiting for another request to finish: the {} for {} is reached", what, describe(&scope))),
            }
        }
        let nap = needed.map(|n| n.min(POLL_MS)).unwrap_or(POLL_MS).max(1);
        std::thread::sleep(Duration::from_millis(nap));
        Ok(())
    }

    fn admit(&self, provider: &str, model: &str, cancel: &Arc<AtomicBool>) -> Result<Held<'_>, ModelError> {
        self.ensure_account(provider);
        let n = self.seq.fetch_add(1, Ordering::SeqCst);
        let req = AdmissionRequest { api_request_id: format!("model_call_{n:06}"), provider_id: provider.to_string(), model_id: model.to_string(), deadline_ms: None, excluded_accounts: vec![] };
        let started = self.clock.now_ms();
        let mut told = false;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(ModelError { message: "cancelled while waiting for a free model request slot".into(), retryable: false });
            }
            let now = self.clock.now_ms();
            // Slots shared with other host processes come first: a rate permit is spent when it is granted, so it must not be taken
            // for a call that then has to wait for a slot.
            let slots = match self.try_slots(provider) {
                Ok(s) => s,
                Err(scope) => {
                    self.wait_or_refuse(WaitReason::ConcurrencyFull(scope), None, now, started, &mut told, provider)?;
                    continue;
                }
            };
            match self.ctl.try_admit(&req) {
                Outcome::Admitted(permit) => {
                    if self.ctl.begin_dispatch(&permit.admission_id, &permit.account_id, &permit.model_id).is_err() {
                        let _ = self.ctl.release(&permit.admission_id);
                        return Err(ModelError { message: "internal error: the admission permit could not be used".into(), retryable: false });
                    }
                    self.save_rates();
                    return Ok(Held { ctl: &self.ctl, id: permit.admission_id, _slots: slots });
                }
                Outcome::Rejected(Reject::Cancelled) => return Err(ModelError { message: "cancelled while waiting for a free model request slot".into(), retryable: false }),
                Outcome::Rejected(r) => return Err(ModelError { message: format!("the model request was not admitted ({:?})", r), retryable: false }),
                Outcome::Wait { reason, retry_at_ms } => {
                    drop(slots);
                    self.wait_or_refuse(reason, retry_at_ms, now, started, &mut told, provider)?;
                }
            }
        }
    }
}

enum Slot {
    Got(File),
    Full,
    /// The slot files cannot be used here (no directory, no locking): only this process is counted.
    Unavailable,
}

fn slot_file_stem(scope: &ScopeKey) -> String {
    scope.label().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// One of `max` slots of `scope`: an exclusive OS lock on `<dir>/<scope>-<n>.slot`, held until the returned file is dropped. The OS gives the
/// lock up when the process ends, however it ends, so a crashed process cannot leak a slot.
fn try_slot(dir: &Path, scope: &ScopeKey, max: u32) -> Slot {
    if std::fs::create_dir_all(dir).is_err() {
        return Slot::Unavailable;
    }
    for i in 0..max {
        let path = dir.join(format!("{}-{}.slot", slot_file_stem(scope), i));
        let Ok(f) = OpenOptions::new().create(true).truncate(false).write(true).open(&path) else { return Slot::Unavailable };
        match f.try_lock() {
            Ok(()) => return Slot::Got(f),
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(_)) => return Slot::Unavailable,
        }
    }
    Slot::Full
}

/// Releases the permit when the call ends, however it ends (a return, an error, a panic).
struct Held<'a> {
    ctl: &'a AdmissionController,
    id: String,
    /// Locks on the cross-process slots; dropping them frees the slots.
    _slots: Vec<File>,
}
impl Drop for Held<'_> {
    fn drop(&mut self) {
        let _ = self.ctl.release(&self.id);
    }
}

impl ModelClient for AdmittedModelClient {
    fn generate(&self, requirements: &Value, request: &Value, cancel: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
        let (provider, model) = split_preferred(requirements).unwrap_or_else(|| (self.fallback_provider.clone().unwrap_or_else(|| AUTO_PROVIDER.to_string()), "any".to_string()));
        let _held = self.admit(&provider, &model, cancel)?;
        self.inner.generate(requirements, request, cancel)
    }
    fn take_side_usage(&self) -> (u64, u64) {
        self.inner.take_side_usage()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_request_runtime::admission::RateLimit;
    use nexdra_request_runtime::clock::FakeClock;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    /// Counts calls, tracks how many ran at once, and can hold each call for a while or fail it.
    struct Probe {
        calls: AtomicUsize,
        now: AtomicUsize,
        peak: AtomicUsize,
        hold_ms: u64,
        fail: bool,
        side: Mutex<(u64, u64)>,
    }
    impl Probe {
        fn new(hold_ms: u64) -> Arc<Probe> {
            Arc::new(Probe { calls: AtomicUsize::new(0), now: AtomicUsize::new(0), peak: AtomicUsize::new(0), hold_ms, fail: false, side: Mutex::new((3, 4)) })
        }
    }
    impl ModelClient for Probe {
        fn generate(&self, _r: &Value, _q: &Value, _c: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(self.hold_ms));
            self.now.fetch_sub(1, Ordering::SeqCst);
            if self.fail {
                return Err(ModelError { message: "provider said no".into(), retryable: false });
            }
            Ok(ModelReply {
                text: "ok".into(),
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
        fn take_side_usage(&self) -> (u64, u64) {
            std::mem::take(&mut *self.side.lock().unwrap())
        }
    }

    fn req(provider: &str) -> Value {
        Value::obj().with("preferred", Value::str(&format!("{}/some/model", provider)))
    }
    fn no_cancel() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }
    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-adm-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }
    fn per_minute(n: u32) -> ScopeLimits {
        ScopeLimits { rate: Some(RateLimit { max_requests: n, window_ms: 60_000 }), max_concurrent: None }
    }

    #[test]
    fn with_no_limits_every_call_passes_straight_through() {
        let p = Probe::new(0);
        let c = AdmittedModelClient::new(p.clone(), Arc::new(SystemClock::new()), 0);
        let t = Instant::now();
        for _ in 0..50 {
            assert_eq!(c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap().text, "ok");
        }
        assert_eq!(p.calls.load(Ordering::SeqCst), 50);
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(c.take_side_usage(), (3, 4), "side usage of the inner client is passed on");
    }

    #[test]
    fn a_reached_rate_limit_refuses_with_the_scope_and_the_exact_time_to_retry() {
        let clock = FakeClock::new(1_000);
        let p = Probe::new(0);
        let c = AdmittedModelClient::new(p.clone(), Arc::new(clock.clone()), 5_000);
        c.set_provider_limits("openrouter", per_minute(2));
        c.generate(&req("openrouter"), &Value::obj(), &no_cancel()).unwrap();
        clock.advance(10_000);
        c.generate(&req("openrouter"), &Value::obj(), &no_cancel()).unwrap();
        clock.advance(5_000);
        let e = c.generate(&req("openrouter"), &Value::obj(), &no_cancel()).unwrap_err();
        assert!(e.retryable, "a refusal because of a limit is worth trying again");
        // the oldest admission was 15 s ago in a 60 s window: free in 45 s, which is more than the 5 s the call may wait
        assert!(e.message.contains("provider openrouter") && e.message.contains("45 s"), "{}", e.message);
        assert_eq!(p.calls.load(Ordering::SeqCst), 2, "the refused call never reached the model");
        // after the window passes the same call is admitted
        clock.advance(46_000);
        c.generate(&req("openrouter"), &Value::obj(), &no_cancel()).unwrap();
    }

    #[test]
    fn a_call_waits_for_the_slot_when_it_frees_within_max_wait() {
        let p = Probe::new(0);
        let c = AdmittedModelClient::new(p.clone(), Arc::new(SystemClock::new()), 3_000);
        c.set_global_limits(ScopeLimits { rate: Some(RateLimit { max_requests: 1, window_ms: 300 }), max_concurrent: None });
        let told = Arc::new(Mutex::new(Vec::<String>::new()));
        let t2 = told.clone();
        c.set_notice(Some(Arc::new(move |s: &str| t2.lock().unwrap().push(s.to_string()))));
        c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
        let t = Instant::now();
        c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
        let waited = t.elapsed();
        assert!(waited >= Duration::from_millis(200) && waited < Duration::from_secs(2), "{waited:?}");
        assert_eq!(p.calls.load(Ordering::SeqCst), 2);
        let told = told.lock().unwrap();
        assert_eq!(told.len(), 1, "the person is told once per call, not on every poll: {told:?}");
        assert!(told[0].contains("waiting") && told[0].contains("all providers together"), "{}", told[0]);
    }

    #[test]
    fn the_concurrency_limit_holds_under_parallel_calls() {
        let p = Probe::new(60);
        let c = Arc::new(AdmittedModelClient::new(p.clone(), Arc::new(SystemClock::new()), 10_000));
        c.set_provider_limits("a", ScopeLimits { rate: None, max_concurrent: Some(2) });
        let hs: Vec<_> = (0..6)
            .map(|_| {
                let c = c.clone();
                std::thread::spawn(move || c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap())
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(p.calls.load(Ordering::SeqCst), 6, "all of them were served, in turn");
        assert_eq!(p.peak.load(Ordering::SeqCst), 2, "never more than two at once");
        assert_eq!(c.controller().active(&ScopeKey::Provider("a".into())), 0, "every permit was released");
    }

    #[test]
    fn a_full_concurrency_limit_refuses_after_max_wait_and_says_why() {
        let p = Probe::new(600);
        let c = Arc::new(AdmittedModelClient::new(p.clone(), Arc::new(SystemClock::new()), 100));
        c.set_global_limits(ScopeLimits { rate: None, max_concurrent: Some(1) });
        let first = {
            let c = c.clone();
            std::thread::spawn(move || c.generate(&req("a"), &Value::obj(), &no_cancel()))
        };
        std::thread::sleep(Duration::from_millis(100));
        let e = c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap_err();
        assert!(e.retryable && e.message.contains("concurrent request limit") && e.message.contains("all providers together"), "{}", e.message);
        assert!(first.join().unwrap().is_ok(), "the call that held the slot was not disturbed");
        c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
    }

    #[test]
    fn a_limit_on_one_provider_does_not_slow_another() {
        let p = Probe::new(0);
        let c = AdmittedModelClient::new(p.clone(), Arc::new(SystemClock::new()), 0);
        c.set_provider_limits("slow", per_minute(1));
        c.generate(&req("slow"), &Value::obj(), &no_cancel()).unwrap();
        assert!(c.generate(&req("slow"), &Value::obj(), &no_cancel()).is_err());
        for _ in 0..5 {
            c.generate(&req("fast"), &Value::obj(), &no_cancel()).unwrap();
        }
    }

    #[test]
    fn a_call_without_a_selected_provider_uses_the_fallback_then_auto_and_global_limits_apply() {
        let p = Probe::new(0);
        let c = AdmittedModelClient::new(p, Arc::new(SystemClock::new()), 0);
        c.set_global_limits(per_minute(2));
        c.generate(&Value::obj(), &Value::obj(), &no_cancel()).unwrap();
        c.generate(&Value::obj().with("preferred", Value::str("garbage")), &Value::obj(), &no_cancel()).unwrap();
        let e = c.generate(&req("x"), &Value::obj(), &no_cancel()).unwrap_err();
        assert!(e.message.contains("all providers together"), "{}", e.message);
        assert!(c.controller().rate_used(&ScopeKey::Global) == 2);
        assert!(c.known.lock().unwrap().contains(AUTO_PROVIDER));
    }

    #[test]
    fn cancelling_while_waiting_returns_at_once_and_is_not_retryable() {
        let p = Probe::new(0);
        let c = Arc::new(AdmittedModelClient::new(p.clone(), Arc::new(SystemClock::new()), 30_000));
        c.set_global_limits(ScopeLimits { rate: Some(RateLimit { max_requests: 1, window_ms: 20_000 }), max_concurrent: None });
        c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
        let cancel = no_cancel();
        let (c2, cancel2) = (c.clone(), cancel.clone());
        let h = std::thread::spawn(move || c2.generate(&req("a"), &Value::obj(), &cancel2));
        std::thread::sleep(Duration::from_millis(150));
        let t = Instant::now();
        cancel.store(true, Ordering::SeqCst);
        let e = h.join().unwrap().unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(!e.retryable && e.message.contains("cancelled"), "{}", e.message);
        assert_eq!(p.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_permit_is_released_when_the_model_call_fails() {
        let mut probe = Probe::new(0);
        Arc::get_mut(&mut probe).unwrap().fail = true;
        let c = AdmittedModelClient::new(probe, Arc::new(SystemClock::new()), 0);
        c.set_provider_limits("a", ScopeLimits { rate: None, max_concurrent: Some(1) });
        for _ in 0..3 {
            let e = c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap_err();
            assert_eq!(e.message, "provider said no", "the model's own error is passed through unchanged");
        }
        assert_eq!(c.controller().active(&ScopeKey::Provider("a".into())), 0);
    }

    #[test]
    fn rate_windows_survive_a_restart_and_unknown_downtime_never_resets_the_quota() {
        let dir = tmp("persist");
        let file = dir.join("requests").join("admission.json");
        let limits = |c: &AdmittedModelClient| c.set_provider_limits("a", per_minute(2));
        let wall = Arc::new(AtomicU64::new(1_000_000));
        let make = |clock: &FakeClock| {
            let mut c = AdmittedModelClient::new(Probe::new(0), Arc::new(clock.clone()), 0);
            let w = wall.clone();
            c.set_wall_clock(Box::new(move || w.load(Ordering::SeqCst)));
            c.set_rates_file(Some(file.clone()));
            limits(&c);
            c
        };
        let clock1 = FakeClock::new(10_000);
        let first = make(&clock1);
        first.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
        first.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
        assert!(file.exists(), "an admission is saved when it is granted");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("provider:a") && !text.contains("some/model"), "only scopes and ages, no request content: {text}");
        // a new process 20 s later: the two admissions still fill the window
        wall.store(1_020_000, Ordering::SeqCst);
        let second = make(&FakeClock::new(500_000));
        second.load_rates();
        assert_eq!(second.controller().rate_used(&ScopeKey::Provider("a".into())), 2);
        assert!(second.generate(&req("a"), &Value::obj(), &no_cancel()).is_err());
        // a new process 61 s later: the window has passed
        wall.store(1_061_000, Ordering::SeqCst);
        let third = make(&FakeClock::new(500_000));
        third.load_rates();
        third.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
        // the wall clock moved BACK (saved time in the future): treated as "just happened", the quota is not reset
        wall.store(1, Ordering::SeqCst);
        let fourth = make(&FakeClock::new(500_000));
        fourth.load_rates();
        assert!(fourth.controller().rate_used(&ScopeKey::Provider("a".into())) >= 1);
        // a damaged or foreign file is ignored, not fatal
        std::fs::write(&file, "{nope").unwrap();
        let fifth = make(&FakeClock::new(500_000));
        fifth.load_rates();
        fifth.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
        std::fs::write(&file, r#"{"version":99,"saved_at_ms":1,"rates":[{"scope":"provider:a","ages_ms":[1,1]}]}"#).unwrap();
        let sixth = make(&FakeClock::new(500_000));
        sixth.load_rates();
        assert_eq!(sixth.controller().rate_used(&ScopeKey::Provider("a".into())), 0, "an unknown file version is not trusted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_process_credits_the_time_that_passed_since_the_saved_admissions() {
        // The real construction (`from_limits`), the real clocks: a file written 20 s ago with two admissions, a limit of 2 per minute.
        // The next slot is free in about 40 s. (A clock that starts at zero would say 60 s: the first version of this feature did.)
        let dir = tmp("credit");
        let file = dir.join("admission.json");
        std::fs::create_dir_all(&dir).unwrap();
        let saved_at = wall_now_ms() - 20_000;
        std::fs::write(&file, format!(r#"{{"version":1,"saved_at_ms":{},"rates":[{{"scope":"global","ages_ms":[0,0]}}]}}"#, saved_at)).unwrap();
        let limits = Limits { global: crate::limits::ScopeSpec { requests_per_minute: Some(2), max_concurrent: None }, max_wait_s: 0, ..Limits::default() };
        let c = AdmittedModelClient::from_limits(Probe::new(0), &limits, None, Some(file.clone()), None);
        let e = c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap_err();
        assert!(e.message.contains("40 s") || e.message.contains("39 s"), "{}", e.message);
        // with 61 s of downtime the same file means nothing is waiting
        std::fs::write(&file, format!(r#"{{"version":1,"saved_at_ms":{},"rates":[{{"scope":"global","ages_ms":[0,0]}}]}}"#, wall_now_ms() - 61_000)).unwrap();
        let c = AdmittedModelClient::from_limits(Probe::new(0), &limits, None, Some(file), None);
        c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_offset_clock_is_monotonic_and_leaves_a_day_of_room_before_its_start() {
        let c = OffsetClock::new();
        let a = c.now_ms();
        std::thread::sleep(Duration::from_millis(5));
        assert!(c.now_ms() > a);
        assert!(a >= OffsetClock::ROOM_MS);
    }

    #[test]
    fn history_of_a_scope_without_a_rate_limit_is_not_kept_on_disk() {
        let dir = tmp("noscope");
        let file = dir.join("admission.json");
        let mut c = AdmittedModelClient::new(Probe::new(0), Arc::new(SystemClock::new()), 0);
        c.set_rates_file(Some(file.clone()));
        c.set_global_limits(ScopeLimits { rate: None, max_concurrent: Some(3) }); // concurrency only: nothing to remember
        c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap();
        let doc = json::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(doc.get("rates").unwrap().as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn two_processes(tag: &str, probe: &Arc<Probe>, wait_ms: u64, limit: ScopeLimits) -> (AdmittedModelClient, AdmittedModelClient, PathBuf) {
        // Two clients with the same state directory stand in for two host processes: nothing is shared between them in memory.
        let dir = tmp(tag);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("admission.json");
        let mk = || {
            let mut c = AdmittedModelClient::new(probe.clone(), Arc::new(SystemClock::new()), wait_ms);
            c.set_rates_file(Some(file.clone()));
            c.set_provider_limits("a", limit);
            c
        };
        (mk(), mk(), dir)
    }

    #[test]
    fn the_concurrency_limit_is_shared_between_host_processes() {
        let p = Probe::new(250);
        let (one, two, dir) = two_processes("slots", &p, 5_000, ScopeLimits { rate: None, max_concurrent: Some(1) });
        let (one, two) = (Arc::new(one), Arc::new(two));
        let hs: Vec<_> = [one.clone(), two.clone(), one.clone(), two.clone()].into_iter().map(|c| std::thread::spawn(move || c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap())).collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(p.calls.load(Ordering::SeqCst), 4, "every call was served, in turn");
        assert_eq!(p.peak.load(Ordering::SeqCst), 1, "never more than one at once ACROSS the two processes");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_slot_held_by_another_process_refuses_a_call_that_cannot_wait_and_names_the_scope() {
        let p = Probe::new(600);
        let (one, two, dir) = two_processes("slots-refuse", &p, 100, ScopeLimits { rate: None, max_concurrent: Some(1) });
        let one = Arc::new(one);
        let o2 = one.clone();
        let busy = std::thread::spawn(move || o2.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap());
        while p.calls.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let e = two.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap_err();
        assert!(e.retryable && e.message.contains("provider a") && e.message.contains("concurrent request limit"), "{}", e.message);
        busy.join().unwrap();
        two.generate(&req("a"), &Value::obj(), &no_cancel()).expect("the slot is free again once the other call ended");
        assert_eq!(p.calls.load(Ordering::SeqCst), 2, "the refused call never reached the model");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_global_limit_is_shared_across_providers_and_processes() {
        let p = Probe::new(250);
        let dir = tmp("slots-global");
        std::fs::create_dir_all(&dir).unwrap();
        let mk = || {
            let mut c = AdmittedModelClient::new(p.clone(), Arc::new(SystemClock::new()), 5_000);
            c.set_rates_file(Some(dir.join("admission.json")));
            c.set_global_limits(ScopeLimits { rate: None, max_concurrent: Some(1) });
            Arc::new(c)
        };
        let (one, two) = (mk(), mk());
        let hs: Vec<_> = [(one.clone(), "a"), (two.clone(), "b"), (one, "b"), (two, "a")]
            .into_iter()
            .map(|(c, prov)| std::thread::spawn(move || c.generate(&req(prov), &Value::obj(), &no_cancel()).unwrap()))
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(p.peak.load(Ordering::SeqCst), 1);
        assert_eq!(p.calls.load(Ordering::SeqCst), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn without_a_state_directory_nothing_is_written_and_the_in_process_limit_still_holds() {
        let p = Probe::new(30);
        let c = Arc::new(AdmittedModelClient::new(p.clone(), Arc::new(SystemClock::new()), 5_000));
        c.set_provider_limits("a", ScopeLimits { rate: None, max_concurrent: Some(1) });
        let hs: Vec<_> = (0..3)
            .map(|_| {
                let c = c.clone();
                std::thread::spawn(move || c.generate(&req("a"), &Value::obj(), &no_cancel()).unwrap())
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(p.peak.load(Ordering::SeqCst), 1);
    }
}
