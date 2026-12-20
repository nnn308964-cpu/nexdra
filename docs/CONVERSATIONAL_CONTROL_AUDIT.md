# Conversational Harness Control: repository audit (Phase 0)

Status: read-only. No code was changed for this page. It answers section 19 of NEXDRA-CHC-SPEC-001 (revision 1.1) for the version in the `VERSION` file.
Baseline run before this audit (Linux x86-64): `cargo test --workspace` 1120 passed, 0 failed; `node --test interfaces/cli_typescript/test/*.test.ts` 323 passed, 0 failed.
Method: file headers, symbol searches and targeted reads of the files named below. It is **not** an exhaustive line-by-line review; every row says what was actually looked at. Nothing was run on Windows, macOS or Termux.

Status words follow section 19.2: **Exists and verified**, **Exists but incomplete**, **Duplicated/fragmented**, **Missing**. (No row is marked "broken": nothing was found failing; that was not hunted for.)

## 1. What already exists (preserve and extend)

| Spec need | What the repository has | Evidence |
|---|---|---|
| ACS as authority (4.3) | `PermissionEngine` returns `Allow`, `Deny(reason)` or `RequireApproval(reason)`; rules, categories, requestable categories, hash-chained `acs.audit.jsonl` | `kernel/src/permissions.rs` (`Decision`), `kernel/src/acs.rs` (hash chain ~line 831), `host/src/acs_admin.rs` |
| Model is a proposer (4.2) | Tools run through `Executor::execute`, which asks the engine first; the model cannot call anything around it | `runtime/tool_registry`, existing tests |
| Natural-language administration, inquiry vs change (6, A.3, A.5) | `harness` tool: `status`, `tools`, `diagnose` (no approval) and `select_model`, `compression` (applied only after the person's yes, then read back) | `host/src/harness_tool.rs` |
| Conversational delegation recognised by fixed rules, not the model (26.5) | "you may edit files for the whole session" is recognised on the person's own line, shown exactly, applied only after a yes; `/delegation status\|revoke` | `interfaces/cli_typescript/delegation.ts`, `ui/app.ts:539`, `test/delegation.test.ts` |
| Memory administration (9) | `memory` tool: `search`, `get`, `trace`, `related`, `pending`, `stats`, `verify`, `propose`, `approve`, `reject`, `correct`, `forget`, `erase`, `context`, `summarize`, `link`, `consolidate`; secret redaction; audit record per forget; user facts via `/memory` (`list`, `search`, `update`, `forget`) | `capabilities/memory_tools/src/lib.rs`, `host/src/usermem_cmd.rs` |
| Separate stores (4.7, 9.1) | memory engine, retrieval trace, audit, state, attachments, artifacts live in separate places | `memory/`, `kernel/src/tracelog.rs`, `host/src/storage.rs` |
| Tasks, suspension, resume (13) | suspended-task record, `orchestration` (`task.rs`, `suspend.rs`, `delegate.rs`), request manager with journal, `ApiAttempt`, `InternalTask`, `ToolInvocation` | `orchestration/src`, `runtime/request_manager/src/contracts.rs` |
| Request tracking (27) | `request_manager` contracts: `UserRequest` with `source` limited to `cli, api, scheduler, agent`; correlation ids; `host/src/request_track.rs` | `runtime/request_manager/src/contracts.rs:97-148` |
| Local API authentication (27.5) | bridge: random 32-byte bearer token, constant-time compare, loopback only, Host/Origin check | `protocols/sdk/typescript/nexdra_bridge.ts:6-7, 121, 158-166` |
| Capability discovery from live registration (8) | tool registry (`tool_ids`, `spec_of`), `harness tools`, platform/PCC records (this work), `/capabilities` | `runtime/tool_registry`, `kernel/src/capability.rs` |
| Truthful results and read-back (4.5, 16) | the harness tool reads settings back after a change; shell results carry real exit codes; memory audit records `deleted` or `FAILED` | `harness_tool.rs`, `memory_tools/src/lib.rs:330` |
| Secrets kept out of view (28) | `kernel/src/redact.rs`, memory secret check, credentials never printed (AGENTS.md rule) | `kernel/src/redact.rs` |
| Platform honesty (18) | PCC/ESM, platform declarations, sandbox verified by effect | `docs/MANAGED_TERMINAL.md` |

## 2. Gaps, by spec section

| Spec section | Finding | Status |
|---|---|---|
| 26.1, 26.6 conversation is the permission interface; no approval widgets | Approval is a **synchronous callback**: the host emits `approval_request` (numeric id) and blocks on `Ui::approve`; the terminal asks with a picker; the web UI draws an `alertdialog` card (`protocols/sdk/web/app.js:196, 404-407`). The harness tool also uses it. There is no model-asked, user-typed "yes" path for ordinary permissions. | **Duplicated/fragmented** with the spec's model; this is the largest change |
| 26.4 durable pending-authorization state machine | No `CREATED … VERIFIED` record. A pending approval lives in memory in the running host; it is not durable, has no expiry/nonce, and does not survive a restart. Binding is by the numeric request id only. | **Missing** |
| 26.2 direct execution when a grant already exists | Partly true: rules/delegations can `Allow` without asking. There is no `fresh_confirmation_policy` (`never`, `risk_based`, `always`) per operation; `RequireApproval` is the only "ask" outcome. | **Exists but incomplete** |
| 26.3 authorization metadata per operation | `ToolSpec.permissions`, `classification`, `Risk` exist. No `authorization_mode`, `fresh_confirmation_policy`, `scope_constraints`, `delegation_policy`, `reply_binding_required`. | **Exists but incomplete** |
| 7, 8 operation registry with contracts | Tools have JSON schemas, versions and platforms. Administrative actions are spread across tool actions (`memory` has 17 actions behind one tool id), host subcommands (`acs_admin`, `conv_admin`, `features_admin`, `adapters_admin`, `hooks_admin`, `rules_admin`, …) and the `harness` tool (2 changes only). There is **no registry of administrative operations** with idempotency, postcondition, rollback and audit fields. | **Duplicated/fragmented** |
| 4.1, 4.8 one control plane for chat, CLI, web | CLI commands and the web bridge call host subcommands (`hostCall`). The agent reaches a smaller set through the `harness` and `memory` tools. Same config store (`UserConfig`) in the cases checked, but each admin area has its own audit format (`acs.audit.jsonl`, `adapters/audit.jsonl`, features audit, memory audit). | **Duplicated/fragmented** |
| 9.2, 9.4 memory operations and permissions | Missing from the `memory` tool: list with pagination/filters as a distinct operation, delete-selected-by-IDs, **clear-scope**, export/backup before clearing, retention policy inspection, enable/disable capture, re-index/repair. Permissions are the coarse categories `Write` and `Delete` for the whole tool; no separate read/create/update/delete-one/delete-selected/clear-scope capabilities. | **Exists but incomplete** |
| 9.3 deletion path, verification | `forget` deletes through the engine and records the outcome; whether it re-queries the store for absence was not confirmed in this audit. | **Exists but incomplete** (to confirm) |
| 27 request identity, source classes, provenance | `UserRequest.source` has four values; no `request_kind`, `source_class`, `content_provenance`, `trust_label`, authentication/integrity result, parent request id or per-request nonce in an envelope. No labelling of tool output or retrieved content as `EXTERNAL_CONTENT`/`TOOL_OUTPUT` that travels with it to the model. | **Missing** (partial ids exist) |
| 27.1 anti-replay for remote clients | Bridge uses a long-lived bearer token plus loopback/Origin checks. No per-request nonce, expiry or MAC. For a loopback-only server this may be adequate; for remote clients it is missing. | **Missing** (remote); **Exists** (loopback token) |
| 27.5 IP never used as identity | The bridge binds loopback and does not use IP for trust. Not tested as a rule. | **Exists, untested as a property** |
| 28.1 external content is data | No code path found that marks file/web/tool content as untrusted and prevents it from approving a pending request. Today this is safe mostly because approvals are not model-readable at all (they go through the UI). Moving approval into the conversation **removes that protection** unless reply binding is built first. | **Missing** (and a design risk, see section 3) |
| 17 unified audit trace | Per-subsystem audit logs; hash-chaining for ACS only. No single correlated trace from request to verification. | **Duplicated/fragmented** |
| 13 task / attempt / process | `InternalTask`, `ApiAttempt` and suspended-task exist in the request manager and orchestration; mapping to the three-level model in the spec was not traced end to end. | **Exists but incomplete** (to confirm) |
| 10 ACS admin: pending requests, evaluate without executing, revoke delegation | `acs_admin` and `/delegation revoke`, `/rules`; "dry-run evaluate" is covered by `/capabilities <task>` (grants nothing). No "pending requests" inspection because pending state is not durable. | **Exists but incomplete** |
| 11.x other managers | Configuration (`UserConfig`), tools/skills (`features_admin`, extensions), agents (`orchestration`), models (`models.rs`, `/models`), updates (`update/`, `/updates`), logs (`inspect.rs`), workspace (`workspace_mgr.rs`) all exist as CLI/host commands. None is reachable from conversation except model selection and compression. | **Exists but incomplete** (conversational reach) |
| 12 Turbo as profile | No Turbo profile object was found by name; not searched under other names. | **Missing** (to confirm) |

## 3. Design points that need your decision

1. **Replacing approval prompts with typed replies changes the security model.** Today the model never sees or produces an approval, so a prompt injection cannot approve anything. In the spec's design a typed "yes" must be recognised and bound to one pending operation. That recognition must be done by trusted host code (a deterministic match on the person's own authenticated turn, exactly like `recognizeDelegation`), **never by the model**, with a one-time nonce, expiry, exact operation/target binding and revalidation. I propose building that binding first, keeping the current picker and web card working until the conversational path passes the section 29 tests, and only then making the card optional. Removing the card outright is a one-line change afterwards.
2. **"No widget required" versus the existing web approval card.** I would keep the card as an optional second route to the *same* pending record rather than delete it. The spec says it must not be required; it does not say it must not exist. Tell me if you want it removed.
3. **Request envelope and remote clients.** A full signed per-request envelope is justified only if remote (non-loopback) clients are a goal. The bridge is loopback-only today. I propose the envelope (ids, source class, provenance, parent id, auth result) for every request now, and nonce/MAC only for a future remote channel.
4. **Scope.** The spec is seven phases. A defensible first delivery is: operation registry and contracts (phase 1) over the existing real operations; the durable pending-authorization record with host-side reply binding and the section 29.1 tests (phase 2); and the memory slice (phase 3: list/inspect/delete-one/delete-selected/clear-scope with verification and separate capabilities). Other managers follow the same contracts.

## 4. Proposed order, smallest compatible extension each

1. `kernel`: request envelope types and source classes; provenance labels carried on tool output and retrieved content (typed, no behaviour change yet).
2. `kernel`/`host`: operation registry for administrative operations that wraps what exists (memory actions, harness changes, ACS admin, config) with the section 7 and 26.3 metadata; `nexdra-host operations` lists it with live availability.
3. `host`: durable pending-authorization store (`CREATED … VERIFIED`, nonce, expiry, principal, exact operation and target) with a deterministic reply matcher in the host; conversation turn handling in the CLI and bridge routes a reply to it before anything reaches the model; tests for stale, replayed, ambiguous, wrong-target and injected replies.
4. Memory: add `list`, `delete_selected`, `clear_scope` (with export first where supported), separate capabilities, verification by re-query.
5. Tests per section 21 and 29; documentation and gap report.

Nothing above is started. The audit is the only change in this step.
