# UIRE / RAL — Phase 0 architecture audit and integration design

Status vocabulary: IMPLEMENTED, TESTED, EXTERNALLY VERIFIED, UNVERIFIED, PARTIALLY IMPLEMENTED, NOT IMPLEMENTED.
This document was written from the source (not from the specification) before any UIRE/RAL code. Section 8 lists the conflicts found.

## 1. Existing interfaces that are reused (nothing below is duplicated)

| Spec need | Existing mechanism (file) | How it is reused |
|---|---|---|
| Capability discovery: search / inspect / load / unload, bounded results, dependency checks | `CapabilitySource`, `Descriptor`, `Bundle`, `Catalog`, `DiscoverTool` (`runtime/tool_registry/src/catalog.rs`) | RAL adds ONE new `CapabilitySource` (kind `resource`) and one for `adapter`. `capability` and `tool` stay under the existing `tool` source: a resource capability is a real `Tool`. No second catalogue. |
| Execution + authorization of every call | `Executor::register/unregister/execute`, `Tool::needs` → `Need{category,target}` → permission engine (`runtime/tool_registry/src/executor.rs`, `tool.rs`) | A resource capability is registered as a `Tool` whose `needs()` returns `Category::ExternalSideEffect` (or `Read`) with `Target::Command("resource:<id>/<capability>")`. Loading a capability never authorizes it; the engine still decides at call time. |
| Rules (ALLOW/PROMPT/DENY, priority, mandatory reason, audit) | `kernel/src/rules.rs` (`Rule{category,pattern,…}`, `glob_match`) | Resource-specific rules are ordinary rules in category `Execute` (the engine treats the command-style target `resource:<id>/<capability>` as an unlisted command; an ALLOW must name that category) whose pattern is `resource:<id>/<capability>` (globs allowed: `resource:gmail-01/*`). No engine change, so legacy `rules.json` is untouched and DENY precedence is the engine's own. |
| Permission authority, delegation, child ≤ parent | `kernel/src/acs.rs`, `permissions.rs` (open `CapabilityKind` catalogue; kind `service.access` → `ExternalSideEffect`) | Existing kind `service.access` is used; no parallel permission engine. `AccessSecret` and `Administration` are already non-delegable (`acs::delegable`). |
| Events, correlation ids | `EventBus` (kernel), event names `agent.*`; `kernel::tracelog` (added in 0.13.0) | `intent.*` and `resource.*` events are written through `tracelog` (bounded, pruned) and are references/metadata only. |
| Centralized paths / state | state dir given to the host (`--state`), `state/` crate, atomic-write helpers, `kernel::checksum::sha256_hex` | Registry lives in `<state>/resources/`, versioned file + sha256 integrity line, atomic rename. Not tied to the project directory. |
| Command dispatch | REPL `COMMANDS` table + `nexdra-host <command>` (`interfaces/cli_typescript/repl.ts`, `host/src/bin/nexdra-host.rs`) | `/resource …`, `/intent …` follow the `/context`, `/memory` pattern: host sub-command, REPL passthrough. |
| Model routing | `intelligence/…/router.py` | Used only to pick the LLM. UIRE never touches it; resource state never touches the model registry (spec test V). |

## 2. Missing interfaces (new, justified)

1. **UIRE** (`runtime/uire`, crate `nexdra-uire`): intent contract, deterministic command fast path, handler trait, router, ambiguity/clarification, intent trace. Nothing like it exists (the REPL only matches `/commands`; everything else goes to the model).
2. **RAL** (`runtime/resources`, crate `nexdra-resources`): registry, lifecycle, usage specification, adapter registry, broker, secret store, `ResourceSource`. Depends on `nexdra-uire` only for the handler trait. UIRE does not depend on RAL (separate responsibilities, spec constraint 3).
3. Neither crate adds a third-party dependency.

## 3. Mapping of the UIRE pipeline onto what exists

```
REPL line ── "/x" ─────────────► existing command handler (fast path, no model call)           [exists]
          └─ other ─► UIRE router
                        ├─ interpreter (optional; model proposes a structured Intent)         [trait; model-backed impl NOT IMPLEMENTED]
                        ├─ deterministic alias/name matching by handlers                      [new]
                        ├─ handler.resolve(): trusted code validates every id the proposal names  [new]
                        │     ├─ RAL handler  ─► validated operation proposal ─► (agent loop calls the resource Tool)
                        │     ├─ tool / workflow / administration / conversation handlers: route descriptors only
                        │     │     (execution stays in Agent Loop, Executor, Orchestration, host admin APIs)
                        └─ Ambiguous / NeedInfo / Unavailable ─► ask the user (never guess)
execution ── Executor (Rules Engine + ACS) ── adapter via Broker ── events ── verification      [exists + new Tool]
```
UIRE does not execute anything. It resolves and proposes; the existing Agent Loop executes. No second loop, no second executor.

## 4. Data contracts (summary; code is the authority)
* Intent v1: `schema_version, intent_type, destination, action, candidate{kind,id}, arguments, missing_information[], requires_clarification, reason_summary`. Strict parse: unknown schema version, unknown destination, oversize fields are rejected; a candidate id is untrusted until a handler resolves it.
* Resource: `id, name, aliases, type, provider, description, sensitivity, auth{method}, adapter, scope, status, spec_version, version, created, modified, validation`. Lifecycle: REGISTERED → SPECIFICATION_REQUIRED → SPECIFICATION_ACQUIRED → SPECIFICATION_VALIDATED → ADAPTER_RESOLVED → CAPABILITIES_MAPPED → POLICIES_EVALUATED → READY → ACTIVE; plus DISABLED, UNAVAILABLE, INVALID, NEEDS_REVALIDATION, REVOKED, FAILED. Activation is a gate: spec validated AND adapter resolved AND every spec capability mapped to an adapter operation.
* Usage specification v1: `resource_id, version, source{type,reference,retrieved_at}, description, authentication{method, secret_exposure:"never"}, capabilities[{id,description,input_schema,output_schema,effect}], constraints[], validation{status,issues[]}, assumptions[]`. `effect` ∈ read_only | write | external_side_effect | destructive.
* Adapter manifest v1: `id, version, resource_types, auth_methods, operations[{id,input_schema,output_schema,effect,idempotent}], permissions, timeout_ms, platforms, restrictions`.

## 5. Authorization flow
`discover/inspect/load` (no authority) → Tool call → `Executor`: input schema check → `Tool::needs` → Rules Engine (explicit DENY wins, then resource patterns) → ACS (principal grants, delegation chain) → user prompt if PROMPT → `Tool::execute` → **Broker re-checks** status/revocation, spec, adapter, input schema, then calls the adapter with the credential injected internally → output validated, bounded, redacted → event.

## 6. Threat model (what is and is not covered)
Covered by code in this change: invented ids (trusted resolution), activation without spec, stale loaded handle after revocation (broker checks status on every call), secrets in events/errors (redaction + references only), oversize/malformed specs and intents (strict bounds), non-idempotent retry (broker never retries `idempotent:false`; timeout ⇒ outcome `unknown`).
NOT covered / not claimed: OS-level sandboxing (application-level authorization only), SSRF/redirect handling (no network adapter exists yet), AI-generated adapters (NOT IMPLEMENTED), prompt-injection resistance of a model-backed interpreter (none exists yet), secret protection against a same-user process (see vault status in docs/FEATURES.md).

## 7. Migration / storage
New directory `<state>/resources/` only; nothing existing is rewritten. `rules.json` is unchanged. A resource file with an unknown newer `schema_version` is refused, never overwritten. Removing a resource never deletes secrets without an explicit `secrets revoke`.

## 8. Architectural conflicts found before implementation
1. **Rules selectors.** The spec asks for typed selectors (resource id, provider, sensitivity…). `Rule` has only `{category, pattern}`. Adding fields would change the legacy `rules.json` format. Decision: encode resource and capability in the pattern (`resource:<id>/<capability>`), which the engine already matches with globs. Provider/sensitivity/time/usage-limit selectors are NOT IMPLEMENTED.
2. **Capability kind.** The spec lists `capability` and `tool` as separate discovery kinds. Because a capability is a Tool, a separate `capability` source would be a second registry (forbidden). Decision: `resource` and `adapter` are new kinds; capabilities are found as tools.
3. **Vault.** The project has no cryptography dependency policy exception. Encryption at rest needs either an OS keystore (not reachable from pure std on all targets) or in-tree crypto. See docs/FEATURES.md for what was done and what is claimed.
4. **AI-assisted parts** (intent interpretation, usage-spec extraction from documentation, adapter generation, natural-language rule authoring) need a model-backed implementation behind traits. The traits and the trusted validation around them are in scope; the model-backed implementations are listed per part in docs/FEATURES.md.
5. **Composite requests.** A tracked plan with dependencies exists in the agent loop (plans). UIRE emits plan *proposals* in the intent contract; it does not own execution.
