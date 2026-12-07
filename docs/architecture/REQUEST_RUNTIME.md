# Request runtime: repository integration map

Source: the "Technical Implementation Appendix" (Order Management), written against 0.9.0. This map was written at 0.13.0, when the baseline
claims of its section A were re-checked against the source (2026-11-24); the table below is that historical check. What changed later is in
"Wired into the host" below and in `CHANGELOG.md`.


| Appendix claim | Verified in source |
|---|---|
| `runtime/request_manager/` is a placeholder | Confirmed: it was an empty directory (now the crate `nexdra-request-runtime`) |
| TaskManager is in-memory, 4 concurrent / 64 total | Confirmed: `orchestration/src/task.rs` `TaskLimits { max_concurrent: 4, max_total: 64 }`; states Pending, Running, Completed, Failed, Rejected, Cancelled, Skipped, NeedsInput |
| Event log append flushes, `sync()` forces | Confirmed: `state/src/event_log.rs` `append` / `sync` |
| Module Protocol V1 has no cancellation message | Confirmed (D-056: cancelling kills the model module); `host/src/session.rs` has one process-wide `AtomicBool` cancel flag |
| `Event::new` ids are process-local | **Confirmed and fixed in this change**: the counter restarted at `evt_000001` every run, so ids could repeat inside one durable log. Ids now include a run epoch (`evt_<epoch>_<n>`); old ids still parse |
| Decisions D-003, 022, 026–029, 033, 036, 037, 041, 048, 051, 053, 055–058 | All present in `DECISIONS.md` with the meaning the appendix assumes |

## What exists now (built and tested in `runtime/request_manager`, crate `nexdra-request-runtime`)
| Appendix | Module | Status |
|---|---|---|
| B (contracts) | `contracts.rs` + `tests/fixtures/*.v1.json` | UserRequest, InternalTask (+ graph/cycle validation), ApiRequest, ApiAttempt, ToolInvocation; golden fixtures; Rust only |
| C (lifecycle, compare-and-transition) | `lifecycle.rs` | Table C1 verbatim, `StateStore` with expected-state transitions and an ordering sequence |
| F, G (admission, ranking) | `admission.rs` | One-lock atomic admission over global/provider/quota-group/account scopes, rolling window, concurrency, one-use permits, per-attempt records, conservative restart restore, wake notifier |
| L1 (injectable clock) | `clock.rs` | `Clock`, `SystemClock` (monotonic), `FakeClock` |

## Wired into the host (since 0.15.5)
The lifecycle (`StateStore`) and a durable `Journal` are used by `host/src/request_track.rs` for every request: states are recorded as the request
moves, an interrupted request is reported at the next start and is never re-run by itself (its tools may already have had effects). Admission
control is used by the host for model calls when the person sets a limit (`host/src/admission.rs`, settings in `limits.json`; the scheduler and the V2 protocol are used by `nexdra-host serve`; the list below says what is not built). The host takes one permit per model CALL: the intelligence module's own retries and its fallback to another model happen inside that call and are not separate attempts, so the per-attempt rule below holds for the controller itself, not for the module's internal retries. Concurrency is counted inside one host process; rate windows are saved to `<state>/requests/admission.json` and restored by the next process. This was compiled by CI (Linux, and ARM as a compile check);
it was not run on an Android device by the maintainers.

## Not built yet (in dependency order)
1. Durable acceptance (D2): `append_request_and_sync` on `state::EventLog`; request/attempt event types; recovery per D5.
2. Request Scheduler (E): bounded worker threads + channels (D-022), fairness with aging, per-session fairness.
3. Module Protocol V2 (H5) in Rust, Python and TypeScript, with golden fixtures; multiple in-flight ids, `cancel` by `target_id`.
4. Host interface (J1) and cancellation registry (J2), replacing the single `AtomicBool`.
5. Universal tool calling (I), Cloudflare adapter (I5), failover matrix (G3) in the Python layer.
6. Crash-injection suite (L4), mock transport (L2), real integration verification.

## Dependency direction (no cycles)
`nexdra-kernel` ← `nexdra-state` ← `nexdra-request-runtime` ← `nexdra-host`. The request runtime currently depends only on
`nexdra-kernel` (JSON). Orchestration does not depend on the host or on the request runtime; the host passes correlation ids
(`user_request_id`, `task_id`) to orchestration through versioned contracts.

## Rules enforced by the code that exists
- A permit is granted only if every scope has a rate token AND a concurrency slot; checks and reservations share one lock, a failed check reserves nothing.
- Every retry is a new attempt: new `api_attempt_id`, new `admission_id`, a new rate token, its own record; nothing is overwritten.
- A permit works once, only for its account and model, and not after its deadline; releasing twice frees nothing.
- Eligibility (provider, model, health, exclusions) is filtered before ranking; ranking is deterministic (least active, most remaining capacity, highest weight, id). Cross-provider failover never happens.
- After a restart with unknown downtime the saved rate use counts as "just happened": waiting too long is safe, resetting the quota is not.
- Records carry references and metadata only (no content, arguments or credentials).
