# Decisions

Format: ID, date, decision, rationale, status.

## D-001 (2026-11-15) Spec is the baseline
`docs/architecture/NEXDRA_SPEC_V1.md` is the authoritative architecture. Deviations are recorded here.

## D-002 (2026-11-15) Cargo workspace at repo root with a single kernel crate
Directory ownership follows the spec (`kernel/` etc.). A root Cargo workspace lists `kernel` as its only member, so later Rust crates (for example the recovery CLI) can join without restructuring. Inside `kernel/` the code is one crate (`nexdra-kernel`) with one module per component (event, event_bus, identity, config, registry, supervisor, platform, json). Further splitting is deferred until a boundary needs it.

## D-003 (2026-11-15) Zero third-party crates in Phase 1
The network allowlist blocks crates.io in the current environment, and the spec prefers std. A small purpose-built JSON module (`kernel/src/json.rs`) handles the shared protocol. Revisit and likely replace with Serde once package installs are allowed and the protocol grows (see DEPENDENCIES.md). It is not security-sensitive.

## D-004 (2026-11-15) Timestamps are Unix seconds until a calendar formatter exists
The spec asks for ISO-8601. The std library has no calendar formatting, so a small civil-date conversion in `event.rs` produces `YYYY-MM-DDTHH:MM:SSZ` from epoch seconds (UTC only). No external crate needed.

## D-005 (2026-11-15) Event bus is synchronous in-process with subscriber isolation
Phase 1 dispatch is synchronous. A panicking or erroring subscriber is caught and reported as a `system.subscriber.failed` event and does not affect other subscribers. Asynchronous delivery is deferred until the cross-language protocol exists (Phase 2). Delivery is at-least-once in intent, never claimed exactly-once.

## D-006 (2026-11-15) Registered modules are never executed in Phase 1
The registry validates manifests and tracks lifecycle state only. Process spawning arrives with the permission engine (Phase 3).

## D-007 (2026-11-15) Architecture test treats CamelCase `use` paths as local
`kernel/tests/architecture.rs` rejects `use` lines whose root is not std/crate/super/self/nexdra_kernel. Local enum imports such as `use ModuleState::*;` start with an uppercase letter and are allowed, because external crates are lowercase. Any lowercase external root still fails the test.

## D-008 (2026-11-15) Secret-looking keys are rejected in config files
Config keys containing api_key, secret, password, token or private_key make loading fail, enforcing "secrets must not be stored in ordinary configuration files". This is a heuristic guard, not a complete secret scanner.

## D-009 (2026-11-15) Module processes are spawned only from an explicit command, ungated until Phase 3
`kernel/src/process.rs` runs a child process from a `SpawnSpec` given by the caller. It never reads manifests or discovers files, and the registry still executes nothing (D-006). Spawning is not yet behind the Permission Engine, so no kernel code path calls it outside tests; wiring it to the registry requires Phase 3 first. The child environment is cleared, then PATH, SystemRoot, TMPDIR, TEMP, TMP and caller-supplied variables are added.

## D-010 (2026-11-15) Protocol is JSON Lines over stdio, host is the validating authority
Chosen for portability and zero dependencies, as the spec suggests. The Rust host kills a module on timeout, malformed output, oversized lines (over 1 MiB), mismatched response ids or module-initiated requests. Python and TypeScript SDKs are thin (decode, encode, dispatch loop) and are kept consistent through shared conformance vectors, not shared code.

## D-011 (2026-11-15) TypeScript runs without a compile step
Node 22 runs `.ts` files directly by stripping types, so TypeScript code must use erasable syntax only (no enums, namespaces or parameter properties) and import with explicit `.ts` extensions. Older Node versions would need a flag or a build step; this is unverified on Termux.

## D-012 (2026-11-15) Authorization is structural: tools execute only with a `Grant`
`PermissionEngine::authorize` is the only way to obtain a `Grant` (private fields, crate-private constructor). `Tool::execute` receives the grants and must act on their resolved paths and commands, not the raw input. The `Executor` runs: lookup, platform check, input schema, needs, declared-permission check, authorization of every need, execute, output schema. A tool that requests a category it did not declare is rejected before anything runs. A tool author in another crate cannot forge a grant.

## D-013 (2026-11-15) Default policy
Default deny. READ and WRITE are allowed inside configured roots (separate read roots and write roots). DELETE, NETWORK, INSTALL and EXTERNAL_SIDE_EFFECT require approval and the principal must hold the category. ADMINISTRATION and ACCESS_SECRET are always denied by policy. Approval turns "require approval" into allow and can never override a deny. With no approver configured, approval-required requests are denied.

## D-014 (2026-11-15) Command analysis is a heuristic, not a sandbox
Commands are split into segments and classified by program name: a short list of read-only programs is allowed without approval (their path arguments must stay inside the roots); known programs imply categories (rm -> DELETE, curl -> NETWORK, pip -> INSTALL, chmod -> ADMINISTRATION, kill -> EXTERNAL_SIDE_EFFECT); unknown programs, interpreters, variables, substitutions and redirects need approval. Fork bombs, sudo, recursive deletes of broad targets, piping into a shell, raw disk writes and power control are denied outright. There is no OS-level isolation, so every decision record states `isolation: none`. An approved program can still do anything that program can do.

## D-015 (2026-11-15) Path confinement resolves symlinks at check time
Paths are resolved with symlinks followed for the part that exists, `..` in a missing remainder is rejected, and the result must lie inside a canonical root. Sensitive names (.env, keys, .ssh, credentials and similar) need ACCESS_SECRET. Residual risk: the filesystem can change between the check and the use (time-of-check/time-of-use). Tools mitigate by using the resolved path and, for writes, atomic rename, but this is not eliminated.

## D-016 (2026-11-15) Audit events mask credentials in commands
`permission.decided` events carry a bounded summary of the target. Secret-looking `KEY=value` pairs, `--password`/`--token` values, `Bearer` and `Authorization:` values are masked. The human approver sees the unmasked command. Masking is best effort. Tool input and output are never placed in events.

## D-017 (2026-11-15) Module start is an EXECUTE request (resolves D-009)
`ModuleProcess::spawn_authorized` requires an EXECUTE decision. Interpreters are unknown programs, so starting a module always needs approval. `spawn_unchecked` is for tests and an architecture test fails if production code uses it.

## D-018 (2026-11-15) Crate layout for layers 2 and 4
`runtime/tool_registry` is crate `nexdra-tool-runtime` (registry, schema validation, executor; depends only on the kernel). `capabilities/builtin_tools` is crate `nexdra-builtin-tools` (depends on the kernel and tool runtime). Layer 2 must not depend on layer 4 (architecture test). Execution control lives in the tool runtime for now; `runtime/execution` stays empty until the agent loop needs it.

## D-019 (2026-11-15) Schema validation is a declared subset
Tool schemas support type, properties, required, additionalProperties, enum, minimum, maximum, minLength, maxLength, items, maxItems, description. Registration rejects any other keyword, so a schema never promises validation that does not happen.

## D-020 (2026-11-15) Hybrid transport: control plane and data plane (spec V1.1)
Events and module messages carry decisions and small structured data only. Bulk data lives in artifacts addressed by `artifact://<session>/<id>`. Events over 64 KiB are rejected. See `docs/architecture/SPEC_V1.1_HYBRID_TRANSPORT.md`.

## D-021 (2026-11-15) Artifact store is protected storage, reachable only by reference
The engine's `protect_path` denies every category on the store, including through Shell path arguments and working directories, even when the store lies inside an authorized root. Access goes through `Target::Artifact` (READ only). Known residual risk: an approved, non-analyzable command could still touch the directory (no OS sandbox, see KNOWN_ISSUES).

## D-022 (2026-11-15) No async runtime; bounded std threads and channels
The design discussion suggested an async runtime. Rejected: it would add a large dependency for no benefit at this scale. The data plane uses streaming reads/writes with bounded buffers; the StreamingToolExecutor uses std threads and channels.

## D-023 (2026-11-15) CRC-32 for artifact integrity
CRC-32 detects accidental corruption only. It is not a security primitive and is not used for authentication. No cryptography is implemented in this project.

## D-024 (2026-11-15) Tool classification and scheduling
Each tool declares `Classification` (effect, parallel_safe, destructive, idempotent, aborts_siblings). The scheduler never reorders calls: consecutive parallel-safe read-only calls share a batch (cap 4), everything else runs alone. A mutating call declared parallel is not trusted. Inconsistent declarations are treated as exclusive.

## D-025 (2026-11-15) Interrupted outcome keeps partial output
With an output manager, a cancelled or timed-out Shell call returns `ExecError::Interrupted` with a small summary and artifact references to what was printed so far. Without one, the old Cancelled/Timeout errors remain.

## D-026 (2026-11-15) One Python package, stdlib only, HTTP via urllib
`intelligence/nexdra_intel` replaces the empty placeholder directories. No third-party SDKs: adapters speak HTTP directly with `urllib`. Local endpoints bypass configured proxies.

## D-027 (2026-11-15) API keys only from environment variables
Provider config names an environment variable (`api_key_env`); a key written in the config file is rejected at load. Keys are sent in headers only and scrubbed from every error text.

## D-028 (2026-11-15) UNKNOWN capabilities never satisfy a mandatory requirement
The router rejects a model whose required capability, context limit or price is UNKNOWN unless the caller sets `allow_unknown`. Discovery never overwrites user-declared fields.

## D-029 (2026-11-15) Manual routing override is honoured or refused, never replaced; privacy is never relaxed by fallback
A manual override that fails a hard requirement (including privacy) returns no candidate. Fallback only chooses among candidates ranked under the same constraints.

## D-030 (2026-11-15) Prompts instruct, they do not authorize
Prompt headers accept only id, version, agent, variables, description. Unknown keys invalidate the file. The prompt module imports nothing from the permission system. Invalid edits keep the last good prompt.

## D-031 (2026-11-15) Structured output is not faked
The Anthropic adapter reports UNSUPPORTED for JSON-schema responses instead of emulating them.

## D-032 (2026-11-15) Phase 7 built before Phase 5
The agent loop needs the Context Manager and Event Log; the spec's numeric order is not a dependency order.

## D-033 (2026-11-15) File-based state, no database
Event log is JSON lines with a CRC-32 per line; snapshots and memory are plain files. A torn FINAL record is repaired; corruption anywhere else is an error because silent skipping would hide data loss.

## D-034 (2026-11-15) Memory never stores secrets and labels model output as unverified
`Sensitivity::Secret` is refused at write time. Model-produced items are `Trust::ModelClaim`, and context rendering labels non-user content.

## D-035 (2026-11-15) Context never silently drops critical content
If instructions and the active task exceed the budget, assembly fails with an error. Every dropped or summarized item is reported with a reason.

## D-036 (2026-11-16) The agent loop lives in Rust and talks to models only through JSON
`ModelClient` takes and returns JSON in the shape of the Python module's `generate`. The loop knows no providers. The Python module remains replaceable.

## D-037 (2026-11-16) Trace events never carry content; the transcript does and is persisted deliberately
`agent.*` events hold ids, counts, tool names and statuses. User text, model text and tool results live only in `AgentRun.transcript`.

## D-038 (2026-11-16) Conversation is trimmed in whole exchange units
An assistant message and its tool results form one unit, so trimming can never leave a tool result without its call. The task and the newest unit are critical: if they do not fit, the run stops with `ContextTooLarge`.

## D-039 (2026-11-16) A refused or failed tool call is information for the model, not an abort
The model receives `error (denied): ...` and decides what to do; the system prompt tells it not to work around refusals. Failed WRITE/EXECUTE calls still cancel queued siblings; unknown tool names do not (nothing ran).

## D-040 (2026-11-16) Scripted provider is test-only
The Python `scripted` provider type is refused unless `NEXDRA_ALLOW_TEST_PROVIDERS=1`.

## D-041 (2026-11-16) A child's authority is derived, never inherited wholesale
A sub-agent's principal is `derive_child` of the caller with only the categories its allowed tools can need, and `allowed_tools` additionally restricts which tools it may call. The two layers are tested separately.

## D-042 (2026-11-16) "Done" is a claim that is checked
A child's final JSON report is accepted only with evidence; optional contract rules require a successful tool call and that expected files exist (checked via the parent's `read`). Otherwise the task is Rejected, not Completed.

## D-043 (2026-11-16) Task events carry no content
`task.created/started/finished` hold ids, parent, depth and state only; objectives and results travel in the tool result.

## D-044 (2026-11-16) Extension tools get permissions from declared arguments, not from the module
A manifest names which input arguments are paths (read/write) and whether the tool needs network or side effects. The kernel authorizes exactly those; the module receives resolved paths only. Declarations beyond the manifest permissions are invalid.

## D-045 (2026-11-16) Hooks and skills can only restrict or inform
Hooks may veto an already authorized call and fail closed; they cannot authorize, change input or output. Skills are text and may not declare permissions, tools or commands.

## D-046 (2026-11-16) MCP tools are assumed to be mutating
MCP annotations are ignored. Every MCP tool is classified as mutating, non-parallel, and needs EXTERNAL_SIDE_EFFECT (plus NETWORK if the user declared it).

## D-047 (2026-11-16) Starting an extension is an EXECUTE decision of the launching principal
The launcher's roots must cover the extension directory. Discovery reads manifests only.

## D-048 (2026-11-16) The host is a machine interface; the CLI only presents
`nexdra-host` speaks JSON Lines and holds no policy. The TypeScript CLI renders events and relays approvals; it cannot grant anything.

## D-049 (2026-11-16) Approvals without a person are declined
Closed stdin, no terminal, a cancel while waiting, or a timeout all mean "declined". `--yes` exists but is explicit and off by default.

## D-050 (2026-11-16) The state directory is protected and single-owner
Tools cannot read or write it (kernel `protect_path`); a PID lock file allows one host per state directory; a dead owner's lock is replaced.

## D-051 (2026-11-16) Recovery does not guess
Opening repairs only a torn final record; mid-log corruption is an error; interrupted sessions are reported, not resumed.

## D-052 (2026-11-16) One command runs every check; nothing is skipped silently
`scripts/check.sh` runs all suites and fails if a tool is missing. The audit is a separate, tested script so its own checks cannot silently rot.

## D-053 (2026-11-16) On-disk formats are frozen by golden files
Version-1 event log and snapshot fixtures must stay readable; a format change requires a new version, a new fixture and a note in migrations/README.md.

## D-054 (2026-11-16) Unverified platforms are documented as unsupported
Windows, macOS, ARM and Termux are listed as unsupported/untested, and the CI jobs for them are experimental and allowed to fail.

## D-055 (2026-11-17) Streamed text never enters the event bus or the durable log
Events are content-free by design (D-0xx). Model text deltas therefore travel on a separate path: module notification -> host UI line. Only the final result and the snapshot carry content.

## D-056 (2026-11-17) Cancel during a model call kills the model module
The module protocol has no cancel message. Adding one would change protocol v1; killing the module is simple and always works, at the cost of a restart and possibly a billed generation.

## D-057 (2026-11-17) Keys: environment name first, plaintext file only on explicit request
The default is to store only the name of an environment variable. A key pasted into the interface is stored in `credentials.json` (0600) because a keychain needs a dependency or platform code we cannot test here; the file is listed as plaintext in docs/FEATURES.md. Keys travel to the module in its environment, never on a command line, in the providers file, events, logs or output.

## D-058 (2026-11-17) Unknown stays unknown
Model capabilities the provider did not state are shown and stored as unknown, never guessed. A selection may declare tool support explicitly; the user is warned when a model is reported without it.

## D-059 (2026-11-17) Agent instructions are files, split by how they change
`system/main` is static (character, method, standards), `system/environment` carries facts the host fills in from the real session (model, workspace, permissions, tools, platform, date), `system/safety` holds standing rules. Prompts can tell, never grant (header keys are validated).

## D-060 (2026-11-17) The slash menu is a pure core plus a thin painter
Key decoding, filtering and ranking are pure functions; drawing repaints from the block's first row on every key. This makes the behaviour testable on an emulated terminal.

## D-061 (2026-11-18) Missing permission is a request, not a wall
A principal lacking a category used to get a hard Deny, so a read-only REPL could never build anything. Categories passed as requestable now produce RequireApproval per call, never inherited by child principals, never ADMINISTRATION or ACCESS_SECRET. Session-wide approval is offered only when the reason carries a marker saying the category is merely absent from the session; every other approval reason is asked each time. Rejected: widening the default permissions (silent power), and prompt-only fixes (the model cannot grant itself anything).

## D-062 (2026-11-18) A conversation is a chain of sessions
Each request stays its own execution session (own audit trail, own limits) but carries a conversation id and the saved transcript of the previous one. History is cut at the last complete exchange so a dangling tool call never reaches a provider. Rejected: one long session (breaks per-request cancel and limits).

## D-063 (2026-11-18) One VERSION file
All Cargo packages must equal `VERSION`; `scripts/check.sh` fails otherwise.

## D-064 (2026-11-18) Dynamic Mode = automatic, bounded, audited grants (not model-decided permissions)
The project requirements asked for a default mode that grants "the appropriate permissions based on the task and understanding the model". A model must not decide its own permissions: a prompt-injected or confused model would simply ask for everything. So the decision rests on the *call*, not on the model's opinion or on guessing the intent of the task text: the permission engine already derives the category and risk of each concrete call. In Dynamic Mode the host auto-approves only (a) an absent WRITE/EXECUTE category for a call the engine otherwise allows and (b) a command made only of well-known build/test programs with nothing opaque in it. Everything else keeps its normal path (ask, or deny). Each auto-approval is an audit event and is shown to the person. Rejected: classifying the task text with keywords or a model (fragile, injectable); auto-approving all unknown programs (arbitrary code).
Known cost: interpreters and build tools execute project code, so an auto-approved `python x.py` can do anything that script does as the OS user. Dynamic Mode therefore trusts the workspace's code; use `--mode ask` for untrusted projects.

## D-065 (2026-11-18) Conversations are derived, not stored separately
`conversations` groups finished sessions by the `conversation_id` in their snapshots; no new index to corrupt. Older snapshots without it appear as one-request conversations.

## D-066 (2026-11-18) Registry saves merge instead of overwrite
A process that loaded the registry earlier must not erase what another process added since. `save()` takes an exclusive file lock, re-reads the file, applies only the records this process changed, and writes atomically. Rejected: last-writer-wins (silent data loss), a long-lived lock (a crashed holder blocks everyone; flock is released by the OS).

## D-067 (2026-11-18) Fuzzing is part of the normal test run
Deterministic, seeded, dependency-free property tests run in `cargo test` and the Python suite (seed and iteration count overridable). Rejected for now: coverage-guided fuzzers (they need external tools).


## D-068 (2026-11-19) Rules live inside the permission engine, not beside it
The spec's policy engine was applied by extending `PermissionEngine` (a rules layer applied after the engine's own evaluation) instead of adding a second decision path. One place decides, so a rule cannot be bypassed by a caller that forgets to ask it. Rules may tighten anything (DENY, PROMPT) but relax only approvals whose reason is not an invariant marker (hidden constructs, outside roots, sensitive); an ALLOW rule must name the segment's own category (an EXECUTE allow never covers `pip install`). Rejected: a separate policy service (two sources of truth); letting ALLOW override anything (it would turn an editing mistake into a security hole). Supersedes the mechanism (not the intent) of D-064.

## D-069 (2026-11-19) A rule is the rule and its reason
A rule without a reason cannot be reviewed, trusted or safely removed later, so a missing, trivially short (<15 chars, <3 words) reason is a validation error everywhere a rule enters (file load, add, edit), and removing or disabling a rule also records why. Limit: the check cannot judge whether a reason is true.

## D-070 (2026-11-19) The harness forces plan-before-acting by refusing, not by asking
Prompting alone cannot force a model. The loop refuses every tool whose classification is mutating (except the model's own todo notes) until a valid plan exists, and tells the model exactly why. Reading stays allowed so plans rest on facts. Plans are validated structurally (every step has a reason and an expected result; named tools must exist). Revisions need a reason so drift is visible. Rejected: checking later calls against plan steps (brittle; models legitimately adapt, and a mismatch check would push them to write vague plans). Limit: forces a structured plan, not a good one.

## D-071 (2026-11-19) Ask mode ignores ALLOW rules; the launcher is exempt from rules
Choosing ask mode means "ask me every time", so ALLOW rules cannot answer for the person there (DENY/PROMPT still apply). The host's own launcher (one exact command to start the intelligence module) is exempt so a user rule can neither block the runtime's startup nor appear to approve it.

## D-072 (2026-11-19) One documented decision order; contextual checks restrict, never grant
Decision: the order is fixed and written down (`docs/architecture/DECISION_ORDER.md`): contextual refusals in the agent loop (availability, repeat limits, causal rule, plan gate), then in the engine invariants, explicit DENY, other rules, ALLOW (only waiving relaxable approvals), the person's id-bound expiring approval, default deny. Rationale: three mechanisms deciding the same call is only safe if each can only make the answer stricter; a stage that can grant is the only one that needs scrutiny, and there is exactly one. Status: accepted. Known difference: stage 0 can speak before a DENY does (same outcome, different first message), documented.

## D-073 (2026-11-19) Repeated failures are counted by cause, not by spelling
Decision: besides the literal-call limit (3), failures of the same tool with the same error kind and message (ignoring digits, case, spacing) are counted together (5 in a row) and the tool is refused until it succeeds once. Causal refusals count as failures. Rationale: models vary one character and believe the attempt is new. Cost: a tool can be refused after five similar but legitimately different failures; the refusal says what to do next and another tool still works. Status: accepted.

## D-074 (2026-11-19) Causal rule: overwrite needs a prior read (write tool only)
Decision: `write` `overwrite` of an existing file the run has neither read nor created is refused with `next: read it first`. Rationale: overwriting unseen content loses information. False refusals (a file reached by another path) are the safe direction. Not covered: shell commands that change files. Status: accepted.

## D-075 (2026-11-19) The rollback journal sees shell effects but does not pretend to undo them
Decision: while the journal is active, each shell command is bracketed by a bounded directory scan (5000 files, depth 8, no .git/target/node_modules) and created/modified/deleted files are recorded as `unrecoverable`. `rollback --path FILE` undoes one file only. Rationale: restoring a command's effects would need a copy taken before every command; claiming to would be false. Seeing them lets the person decide. Status: accepted; limits in NOT_DONE.

## D-076 (2026-11-19) Hot reload is written to the hash-chained audit log
Decision: each reload outcome (applied or rejected) appends an audit line. Rationale: a rule change that takes effect mid-session must be traceable to the moment it applied. Status: accepted. The chain has no external anchor.

## D-077 (2026-11-21) The state lock is an OS advisory lock, not a PID guess
Decision: `File::try_lock` is the mechanism; the OS drops it with the process. A pid file with a guarded takeover is the fallback only where locking is unsupported. Rationale: the Android defect came from deciding staleness by platform-specific `/proc` checks. Cost: Rust >= 1.89. No state is deleted to recover. Status: accepted; Android behaviour unverified.

## D-078 (2026-11-21) 403 is not "bad key"; edge denials and wrong methods are their own classes
Decision: `forbidden`, `blocked` (Cloudflare 1010) and `unsupported` (404/405/501) are separate from `auth`; blocked/forbidden are not retried on the same provider but allow fallback. A descriptive User-Agent is sent; Nexdra never imitates a browser and never tries to bypass a provider's security. Status: accepted.

## D-079 (2026-11-21) Cloudflare gets its own provider type; discovery is one request
Decision: `cloudflare` type with separate search endpoint; discovery lists once; a blocked or unsupported listing never marks models unavailable. Legacy `openai_compat` Cloudflare entries are upgraded on read. Status: accepted; live behaviour unverified.

## D-080 (2026-11-21) Network limits are configuration; continuation keeps partial text
Decision: limits live in `network.json` with validation and safe fallback; a cut stream is continued from its partial text; "continue" after a failure resumes the failed session. Rationale: the numbers were guesses, and restarting wastes tokens and tool memory. Status: accepted; values and join quality unmeasured.

## D-081 (2026-11-21) Harness-first: one catalogue, one meta-tool, skills paired with tools
Decision: the model starts with `discover_capabilities` and `plan`; every other capability is found and loaded through one catalogue contract with per-kind sources. A tool is loadable only with a valid, version-compatible skill, delivered with its schema in one result. Finding and loading never authorize. Rationale: no full manual in context, one place to add capability kinds, no half-loaded tools. Cost: one or two extra model steps before the first real action, and weak models may struggle (`--all-tools` is the escape hatch). Status: accepted; unmeasured with real models.

## D-082 (2026-11-21) The Orchestrator is the only built-in agent; specialists are Agent Cards
Decision: no analyst/coder/researcher roles ship. Agent Cards are data, validated, discoverable, and cannot carry authority keys. Status: accepted; delegation with cards is not fully wired (NOT_DONE).

## D-083 Validate provider data at the adapter boundary; never let a raw exception end a turn
Context: the v0.6.6 `str + int` crash came from trusting the type of a field from an external gateway. Decision: adapters validate and normalise every external field before use; the fallback runner treats any unexpected adapter exception as a recoverable `bad_response` and writes the traceback only to a private, redacted, size-capped diagnostics log. Consequence: a malformed reply costs a retry or a model fallback, not the session. The guard is deliberately broad; a genuine bug in an adapter is therefore visible in the diagnostics log rather than as a crash, and the tests must keep asserting specific shapes.

## D-084 Agent Cards run through `task`; a card supplies identity and instructions, never authority
`task` gains an `agent` field resolved with the same validator as discovery. `needs_tools` are requirements, not grants; the child's principal is still `derive_child`(parent). The alternative (a separate delegation tool or a card-defined tool set) would have created a second path to authority. Consequence: a card can make a delegation fail (missing tool, invalid card) but can never make it more powerful.
## D-085 Children get their own catalogue, bound by principal id
One `discover_capabilities` tool is registered; which catalogue it uses is looked up from the caller's principal id (`Bindings`). A child's catalogue lists only its allow-list's tools, has no agent source and cannot reach `task`, so delegation depth cannot grow through discovery. Children discover tools only (not skills, workflows, features, MCP): extra kinds can be added when a need is shown.
## D-086 Feature packages are data only and administered by the person
No code, extension, hook or MCP payload in a feature, so enabling one cannot add executable behaviour or authority. Lifecycle commands exist only in the host CLI (no tool), are audited, and use a write-ahead journal with a single atomic commit. A feature that could install extensions would need the permission model extended; that was deliberately not done.
## D-087 Hooks: disabling is a user-only administrative act; no built-in hooks
A hook can only restrict, so disabling removes a safety check: CLI only, reason required, audited, effective live. A broken settings file keeps hooks ON. No built-in hooks exist because no approved design requires one; adding one later is a normal `Hook` implementation. A start-up probe checks protocol conformance only; it cannot prove a hook's logic is correct, and the skill text is never treated as proof.
## D-088 Model-assisted routing is an optional reorder-only hook
`Catalog::set_ranker` can reorder the already-filtered, deterministically ranked candidates and nothing else (no additions, no hiding, no status or permission effect). Not wired by default because no model-backed ranker has been measured; deterministic ranking is the behaviour that is tested.

## D-089 Waiting children are resumed by token, persisted privately, and never widen authority
A child that needs an answer returns `needs_input`; its transcript is stored (0600) under a one-time token and resumed by a later `task` call from the same delegating agent. On resume the child is derived again from the caller's current permissions and its stored tool list, so waiting cannot widen anything. The question text is never put in the system prompt (it is the child's own words, possibly steered by what it read); only tokens are. Limits: 16 waiting, 7 days, 5 questions per child. Replies are routed by the delegating agent (the person never talks to a child directly), preserving the single permission path.
## D-090 Children discover read-only kinds, not agents
Children get the parent's skill/workflow/feature/MCP/hook sources. They activate nothing (text only), so they cannot widen a child's tools. The agent kind stays out so there is no nested delegation.
## D-091 Model-assisted ranking is opt-in and reorder-only
Wired behind `--model-ranking`; off by default because it costs a model call per distinct search and sends capability summaries to the model provider. Availability still sorts first after the model's order is applied (a bug found while testing).
## D-092 Feature registries are local, digest-checked and all-or-nothing
No network registry: a registry is a directory the person can inspect. The digest detects a package that does not match its index; it does not authenticate a publisher (no signatures). Dependencies come from installed features first (never modified) and then registries. Installation stages and verifies every package before the first install and undoes this call's installs on failure.
## D-093 The only built-in hook is the design's session-close cleanup
No approved document defines any pre/post-tool built-in hook, so none was invented. SPEC V1.1 names a session-close hook for artifacts; it is a lifecycle hook (`Hook::lifecycle`), discoverable and switchable like any hook. Pinned artifacts survive (pinning is explicit retention). Other sessions' artifacts are unreachable anyway, so the deletion cannot affect a resumed conversation.
## D-094 Token budgeting is calibrated by provider feedback, not by a bundled tokenizer
A vocabulary file would add a third-party asset per model family. Instead the estimate is conservative and the loop scales the budget by the provider-reported/estimated ratio of the previous request (never loosening, capped at 4x).


## D-095 Cryptography comes from the system OpenSSL, never from our code
The spec forbids custom cryptography and the project forbids third-party crates. The only primitive source left is the platform's OpenSSL 3 CLI (`kernel/src/ossl.rs`). Secrets are passed only through 0600 files in a 0700 directory or pipes; plaintext never touches disk; if OpenSSL is missing or older than 3, every operation fails closed (sealed store refused, trusted registry refused) rather than degrading to plaintext or to an unverified check.
## D-096 Waiting conversations are sealed (encrypt-then-sign) with a key beside the data
Protects against copying the state directory's task files, tampering, and truncation. It does NOT protect against someone who can read the whole state directory including `keys/` (same machine, same user); that would need a passphrase or OS keystore, which is not implemented.
## D-097 A registry is trusted by an Ed25519 key, and unsigned needs explicit consent
`registry-add` requires `--key` or `--allow-unsigned`. The signature covers the exact bytes of the index; the index still carries per-package SHA-256. Key rotation is remove + re-add (deliberately manual so the new fingerprint is checked). No revocation list or expiry exists.
## D-098 Internal model calls are accounted through the model client
`take_side_usage` returns and resets the tokens of quiet (internal) calls; the loop adds them before each budget check and before the final event. Cheaper than threading usage through the catalogue and keeps the ranker hook signature unchanged.
## D-099 The second built-in hook only restricts and only looks at what the agent sends
`builtin:secret-in-arguments` compares tool arguments with the values of credential-looking environment variables. It does not protect the state directory (the permission engine already does) and cannot detect a secret that is not in the environment or one the model transforms (encoded/split). Known limit: the saved transcript still holds whatever the model sent before a refusal; the durable event log does not.

## D-100 ACS is a mode of the existing Permission Engine, not a second engine
One choke point, one audit trail, one set of invariants. `authorize_tool` reads the agent's mode; Traditional runs the unchanged path. A second engine would give two places to get a check wrong and two answers for one call.
## D-101 The coverage gate comes after invariants and rules
A delegation can waive only a relaxable approval. It can never waive an invariant, an explicit DENY or a PROMPT rule, so a person's own prohibition cannot be granted around. `explicit_deny_protection` is written to the file for the reader but is always true when loaded.
## D-102 Hybrid is a conjunction, Traditional first
Both must allow; neither supplies what the other withholds. The Traditional decision runs first so a Traditional denial is reported as such; a missing delegation is reported before the person is asked, because the model can simply request it.
## D-103 Absence of a grant is its own denial kind
`missing_capability` is the only denial that invites `request_capability`; explicit denial, invariants and ACS failure say so and never suggest asking. This keeps the model from retrying its way around a prohibition and lets the person's tools tell the cases apart.
## D-104 Delegations are held in memory and bound to a session
Persisting them would turn temporary authority into stored authority and create a revival path after a clock change or crash. Baseline and policy persist; the model asks again in a new session. The ledger also keeps a monotonic high-water clock so a clock set back cannot revive a grant.
## D-105 Migration is an implicit `main` profile, decided on first touch
An installation with any legacy config file keeps Traditional; a fresh one defaults new agents to ACS. This satisfies "new agents default to ACS" and "existing behaviour preserved" without asking and without a flag day.
## D-106 Unknown or damaged settings fail toward the strictest known mode
Unknown mode -> Hybrid; damaged `acs.json` -> last good copy, else Hybrid; invalid policy values are clamped or rejected and never widen anything. A raw engine built by library code is Traditional (compatibility); only the host reads the configuration.
## D-107 The model has exactly one ACS tool and it can only ask
`request_capability` can request, list and revoke the caller's own delegations and list kinds. It cannot name another principal, change policy or mode, or reach the configuration directory (protected from every tool). Policy and mode are changed only by the person, with a reason, audited.
## D-108 Live control by file and epoch, not by a socket
A CLI in another process tightens or revokes a running session by writing `acs.json` (validated, atomic); the engine re-reads before its next decision. Out-of-process revocation uses `revoke_epoch`/`revoked_ids`. No new listening port, no new trust boundary.
## D-109 Traditional-system tests pin Traditional explicitly
A fresh configuration defaults to ACS, so tests of the Traditional system pass `--permission-mode traditional` and a private `NEXDRA_CONFIG_DIR`, rather than relying on what the default happens to be. The ACS suites cover the default.
## D-110 An extension is offered as `service.<id>`, valid only through its own tools
The model asks for a capability by name; an extension's tools cannot be classified by the engine, so the kind is EXTERNAL_SIDE_EFFECT (the person is asked) and carries a tool restriction the model cannot widen. Unloading revokes it. Without this an approved extension grant would have covered any tool.
## D-111 The configuration is trusted only when the audit record vouches for it
Because the tools cannot reach the configuration directory but the same OS user can, `acs.json` is obeyed only if the hash-chained audit's last line carries its digest. A mismatch is ignored (last trusted copy, else the strictest mode) and reported; the person re-adopts explicitly with a reason. We state plainly that this is tamper-evidence: a same-user forger who rewrites the chain is not stopped, and no portable mechanism on Android/Termux would stop one.
## D-112 Bootloader/Bootstrap: POSIX sh track first, other tracks declared not implemented
The spec asks for POSIX, Bash and PowerShell implementations. This sandbox has only dash and bash and cannot run PowerShell, macOS, Windows, Termux or ARM32, so only the POSIX track (`START-NEXDRA-UNIX.sh`, `bootstrap/posix`, `bootloader/posix`, `rescue/posix`) is written and tested. The others are listed in docs/FEATURES.md; no platform is advertised as verified without a passing test on it.
## D-113 Integration protocol is a file spool, not sockets
sh and PowerShell have no sockets. Instance record + request/response files in a 700-mode per-instance directory (`docs/contracts/bootloader-runtime-protocol.v1.md`). Capabilities are listed only when implemented (v1: health, shutdown, service_info); maintenance/drain are reported unavailable instead of simulated.
## D-114 Data files are parsed, never executed; no eval anywhere in the shell code
Manifests, state, registry are strict key=value/TSV read by loops; arguments are re-ordered with `set --` rotation instead of building a string for eval. Static tests fail the build if `eval`, sourcing of data files, or package-install/sudo commands appear.
## D-115 "Healthy" comes only from the runtime
A start counts as success only when the runtime wrote `healthy_since` after a real host check. A runtime without the protocol yields `unverified` (not a failure, not known-good). Shutdown is success only when the process is gone; it is never killed.
## D-116 Rescue is self-contained
`rescue/posix/rescue.sh` sources nothing from Bootstrap/Bootloader and works with them deleted; restore of the known-good host binary needs a hash-verified backup and explicit approval.
## D-117 Windows entry is limited and labeled unverified
A PowerShell entry was written (verify, discover, diagnose, start the Node CLI) because it is better than nothing, but it cannot be run here, so it is documented as unverified and does not claim the Bootloader features. The .cmd never passes -ExecutionPolicy, so Group Policy is not bypassed.
## D-120 Request runtime crate: `nexdra-request-runtime` in `runtime/request_manager/`
One authoritative Rust owner for request contracts, lifecycle tables and API admission. Depends only on `nexdra-kernel` (internal path, D-003); std only, no async runtime (D-022). Orchestration never depends on it or on the host.
## D-121 Content never lives in request records
`UserRequest.content_ref` points into the protected transcript/artifact store (D-037, D-055); no contract has a content, argument or credential field (tested).
## D-122 Compare-and-transition is the only way to change a lifecycle state
The central tables (appendix C1) are code; a stale worker's transition fails without changing the record. The ordering reference is a sequence number that the durable layer replaces with the event-log sequence.
## D-123 API admission: one lock, strict rolling window, per-attempt permits
Rate (admissions per rolling window, monotonic clock) and concurrency are separate limits on four scopes. Retries consume new tokens. Quota groups are explicit. Cross-provider failover is disabled. The clock is injectable (`FakeClock`) so no test waits.
## D-124 Event ids carry a run epoch
`evt_<epoch>_<counter>` replaces `evt_<counter>`: the counter restarted every run, so a durable log could hold duplicate ids. Ids are opaque strings, so existing logs stay readable (tested); the on-disk schema version is unchanged.

## D-130 Terminal diagnostics go to a file, never to the terminal
The repeated prompt line came from per-key debug text written to the tty the painter was drawing on. Diagnostics are JSON lines in a file (no typed text); terminal ownership follows an explicit handoff lifecycle with stty save/restore.

## D-131 Dependency Manager is approval-gated and verifies by function
It never escalates privileges, verifies a dependency by using it (OpenSSL seal/unseal/tamper round trip) and degrades a capability instead of falling back to plaintext.

## D-132 Request runtime: write-ahead journal, conservative recovery
Validate, append, sync, then visible, then ack. Corruption fails closed. A request found Running after a crash goes to Reconciliation and is never re-run.

## D-133 Developer tools are one crate with its own regex engine
`capabilities/dev_tools` (Glob, Grep, Edit, NotebookEdit, task_*, bg_*, worktree_*). No third-party crates (D-003), so Grep uses a small backtracking regex with a step budget. Tools act only on permission-confined paths; none is a web tool. `todo_write` and `task` (sub-agent) stay in orchestration.

## D-134 Schedules and mailbox record, they do not execute
`schedule_due` reports and advances; the driver of the session runs the prompt. A mailbox message is seen when the recipient reads it. Both are plain JSON files under the state directory, so no daemon is needed and nothing runs unattended without the person's setup.

## D-135 Journal compaction rewrites atomically and drops only old finished requests
Unfinished requests are always kept with their state (stored in the `accepted` record). A dropped id can be accepted again, so a number of finished requests is kept for client retries.

## D-136..D-139 (0.13.0 close-out)
- D-136: The TypeScript CLI talks to one `nexdra-host serve` per state directory; `NEXDRA_NO_SERVE=1` restores `run`.
- D-137: ACS is the default; only an explicit `acs mode` choice is kept; carried-over profiles are replaced with a warning and an audit record.
- D-138: VERSION is the single version source; manifests are generated from it and release_check verifies them.
- D-139: The Build Monitor reports only what Cargo prints (no invented percentages); Cargo's exit status decides; a build whose process vanished without a status is reported as interrupted, never as success.
- D-140: A refusal that is only a missing ACS delegation triggers an engine-made request for that one capability over the workspace (auto-acquire, on in the host, off in the raw engine). Explicit deny rules and out-of-workspace paths are unaffected.
- D-141: Data locations come from `kernel::paths` and never from the current directory; an old `./.nexdra` is used only until a central directory exists and is never copied or deleted.
- D-142: The plan is enforced per tool and step by a deterministic controller (default warn, strict opt-in); only tool-boundary success is evidence.
- D-143: Preflight runs when the plan is submitted and rejects only on `denied`; `missing`/`will-ask` are reported, not blocking (the person may still approve at the call).
- D-144: The `powershell` tool is a separate tool id, never a translation of `sh`; its command text is classified as an unknown program so nothing auto-approves.
- D-145: Migration is an explicit command that copies and verifies; the old directory is never moved or deleted by Nexdra.
- D-146: Architecture sources are split into CPU/ABI and userspace facts; disagreement is reported, never resolved by a description.
- D-147: The final-answer gate bounces at most twice, then the harness states the unverified steps itself; it never blocks a run forever and never lets an answer overstate.
- D-148: Checkpoints belong to the conversation and survive only until a run completes; automatic resume ignores anything older than a week.
- D-149: Path limits on shell commands are proof-based (refuse what cannot be shown safe), not heuristic-allow.


## D-memory-1: Memory & Context Intelligence is a separate file-based engine; the old FileMemory is removed (D-memory-2)
Journal is the authority; catalog/lexical/vector/graph are derived and rebuildable. No database engine or third-party crate (D-003). The model decides NONE/CONTEXT_ONLY/MEMORY_ONLY/BOTH/CLARIFY; code only executes it. Durable deletes go through the permission engine (Delete need), never through a flag the model can set. Retrieved text is always labelled untrusted data.

## D-memory-2: FileMemory removed, memory.jsonl migrated
Owner instruction: replace the old storage method. `state::memory` is deleted; `memory.jsonl` is imported once and deleted only after verified read-back (kept if secrets or unreadable lines remain). `StateDir` no longer has a `memory` field.

## D-memory-3: the model is the author of memory (autonomy by default)
Owner instruction: AI is fully responsible for managing and authoring memory. Model-authored memories commit without confirmation and a post-run curator pass runs by default; deletion stays user-authorized because it is irreversible and is the main lever for a prompt-injected model to cause harm. Both defaults are switchable (`NEXDRA_MEMORY_AUTONOMY=supervised`, `NEXDRA_MEMORY_CURATOR=off`).
## D-157 Model assistance is on by default (supersedes the "off by default" part of D-091)
Since 0.16.0 model-ordered capability search and the model-backed intent interpreter are on unless `NEXDRA_MODEL_ASSIST=0`,
`NEXDRA_MODEL_RANKING=0` or `NEXDRA_INTENT_MODEL=0` (or `--no-model-ranking` / `--no-model-assist`). Their limits are unchanged: ranking
only reorders, the interpreter only proposes, trusted code validates, nothing is granted or run, and a failure or a slow answer (10 s for
ranking, 8 s for intent) falls back to the deterministic result. The cost (extra short calls, capability summaries sent to the provider)
is disclosed once per state directory by a notice and in SECURITY.md.
## D-158 Argument completion is local and comes from the registries
The items a command offers after its name are read from the same registries the runtime uses (`nexdra-host complete`, the extension
manager), never from a hand-written list and never from the model. Each command registers one source (`complete.ts`); an unusable item is
listed with the reason instead of being hidden.
## D-159 Declared adapters are data in the user area and stay DRAFT
`/adapters add|edit` writes a declaration (`<config>/adapters/<id>.json`, format_version 1) with secret aliases, hosts and operation
effects, shows it or the field-by-field difference first, and saves only with a confirmation and a reason (audited). There is no runtime for
declared adapters yet, so a declaration can never reach ACTIVE; executing one needs netguard-enforced networking and a connection test,
which do not exist yet.
## D-160 The Managed Terminal is a host mode, not a second execution system
`nexdra-host terminal` runs the normal session set-up and then serves a JSON Lines protocol instead of the agent loop. Every operation goes
through the Executor and the Permission Engine as principal `agent` (same rules, approvals and events), and can reach only an allowlist of tools
(`host/src/terminal.rs::tool_for`). It has its own state folder so sessions outlive individual chat requests. Sessions are the existing
background commands; nothing new owns processes. A command is run by the person only through the explicit `!` prefix; a multi-line paste
is refused. A running command is never replayed after a restart.
## D-161 Interactive sessions use a Python standard-library helper, behind a start-up check
Rust's standard library cannot create a pseudo-terminal, and this project forbids `unsafe` and third-party crates, so `pty_helper.py` (Python
standard library) owns the terminal and relays bytes; the host keeps permission, buffers, limits and process accounting by reusing the
background-command registry. The `pty_*` tools are registered only in terminal mode and only after `pty::probe` has really created a
terminal, run a command on it and read its output and exit code. Reported as PARTIAL (experimental, tested on Linux only), never AVAILABLE.
Since then the chain is Python helper → `script` program → not available (each after a real check), and the helper finds the shell on `PREFIX`/`PATH` for Termux.
Alternative rejected: `unsafe` FFI to `posix_openpt`/`forkpty` (adds the project's first unsafe code and per-platform bindings).
## D-162 Capability records carry evidence; enforcement has states
`kernel/src/capability.rs` (PCC) and `kernel/src/enforcement.rs` (ESM) hold the contract; probes live next to what they check and are run on
request (`nexdra-host capabilities`). A declaration cannot make a capability AVAILABLE, an old answer reads UNKNOWN, and an enforcement
state reaches VERIFIED only through APPLYING with evidence and scope. The sandbox is verified by attempting a forbidden write; if it was
requested and does not isolate, the command is refused. The stale fixed declarations in `platform.rs` were corrected.
## D-163 Permission questions can be answered in conversation; the host, not the model, judges the answer
The question is an ordinary chat message (`question` on `approval_request`); the person's typed answer (`approval_reply`) is judged by deterministic code
(`kernel/src/pending.rs`: exact yes/no words, nothing else counts), bound to a durable pending record (principal, session, conversation, operation,
target, expiry, one-time nonce, turn order) and revalidated before anything runs. The old card/picker stays as a second route settling the same
record, so the two cannot disagree. Operations are declared in `kernel/src/operations.rs` with typed metadata; irreversible or bulk ones ask every time
and cannot be granted for a session; the layer that checks approvals (ACS, audit log, credentials) is closed to conversation. Alternative rejected:
letting the model read "yes" from the transcript and call the tool (it would make the model the authority and is what prompt injection attacks).
## D-164 Workspace OS is a domain layer over the existing memory engine, with the model behind validated calls
`nexdra-workspace` keeps projects, folders, notes, ideas, decisions, resources and user-defined types as versioned records in the existing memory engine
(own directory `<state>/workspace-os/`), so there is no second database, task system, permission system or event store (audit in
`docs/WORKSPACE_OS_AUDIT.md`). Each mutation is one atomic batch (change + audit event + idempotency record), read back before success is reported.
Projects are never created because a request said "new": the Intent and Context Resolver (deterministic) decides reuse versus create; structure size is capped
by declared complexity; an agent's work is labelled proposed/inferred, never user_confirmed. Alternative rejected: a template catalog (the spec forbids it) and
letting the model write records directly (no validation, no isolation). A bug was fixed in the engine on the way: deleting a relationship left its edge visible.
## D-165 Workspace OS: one write path, state-based replication, the person approves, nothing is deleted by a side effect
Every replicated write goes through `Workspace::commit`, which numbers it per device, stamps a version vector and records a change entry in the same atomic batch;
sync exchanges "changes since a cursor" and applies the *current state* of each named record by comparing vectors (older: ignore, newer: apply, concurrent: keep
both and open a conflict with a winner every device computes identically). Files are content-addressed blobs plus revision records, so a conflict never loses bytes.
File operations by agents are plans stored and previewed before anything runs; the approval is the person's and is bound to the plan hash (through the tool it is the
DELETE permission prompt; the model has no action that approves, enables a rule, resolves a conflict, starts a sync or deletes for good). Grants, not the model, decide
which folders are readable or writable. The transport is plain HTTP with signed requests because the project allows no third-party dependencies and has no TLS
implementation; the limitation is stated in the product (Sync screen, docs) rather than hidden. Alternatives rejected: operation-based replication (needs reliable causal
delivery and a log that never compacts), last-writer-wins without a conflict record (silent data loss), a second database for files.

## D-166 Workspace OS: encrypt the sync transport ourselves, mode and restore belong to the person
The sync transport is now encrypted, not only signed: ChaCha20-Poly1305 (RFC 8439) implemented in `nexdra_kernel::aead`, because the project allows no third-party code and has no TLS. The
key is derived from the shared secret by HMAC; every message has a fresh random nonce and binds method, path, timestamp and request nonce as associated data; the HMAC signature is then
computed over the encrypted bytes; plaintext is refused (no downgrade). Not provided: forward secrecy, hiding sizes or addresses. The implementation is small and checked against the RFC
vectors, tamper tests on every byte, and a recording-relay test; a reviewed TLS library would still be preferable if the dependency rule ever changes. The autonomy mode (`suggest`, `ask`,
`auto_safe`) and restore are person-only actions: the model's schema has no such action, so the model cannot raise its own freedom. `auto_safe` only removes the prompt for ordinary
in-workspace edits. Pairing uses two host commands (`wos-serve`, `wos-join`) rather than a daemon, so no false claim of background sync is made; the secret is read from the environment or
stdin, never an argument. Alternatives rejected: keeping signatures only (readable data on the network), a Diffie-Hellman handshake written by us (more unreviewed crypto, and the shared secret
already exists), a background sync service (not requested, would need lifecycle and failure handling we cannot test here).

## D-167 Permission questions are asked in the chat only
The person asked for no picker, menu or card: the assistant asks in the conversation and the person answers in their own words. The first-party interfaces (CLI, web, terminal screen) now show the host's question as a chat message and send the typed words with `approval_reply`; the host still judges them (a plain yes or no, widened to common English and Arabic phrasings; any added condition approves nothing). The environment switch added earlier was removed so nothing can bring a menu back. End of input answers no. Cost: "allow for the rest of the session" is no longer a one-click choice. The `approval_response` button path remains in the host protocol for third-party clients and settles the same record.

## D-168 A normal start does not compile
Startup was dominated by hashing every source file with one process each, several times per start, and by compiling whenever sources differed. The Bootloader now launches an existing host that runs, matches platform and version and is the recorded file, and only says when sources changed; recovery states still build or recover and a bad binary is never launched. Fingerprints use one batched hash with identical output. Alternative rejected: skipping the checksum/version checks (they are what keeps a corrupted host from running). The under-3-seconds target is not claimed: only this x86 sandbox was measured.

## D-169 The model reads typed permission answers
Typed answers to a permission question are read by a short model call (question + reply in, one word out: YES, NO or UNCLEAR) instead of matching fixed phrases. It is a reader, not a decider: it sees only those two texts, cannot grant or run anything, and anything but exactly YES or NO keeps the question open ("yes, but only a.txt" is UNCLEAR). The call runs outside the store's lock, replies over 400 characters are never sent, and it is skipped when several questions are open (the judge would read the wrong one) and for the card buttons (already exact). If the model cannot answer (offline, timeout, unusable output) the old exact yes/no lists apply, so a failure never approves more than a plain "yes" would; those lists remain only as that fallback. Cost: one small call per typed answer, sent to the same provider as the run; `NEXDRA_REPLY_JUDGE=0` (or `NEXDRA_MODEL_ASSIST=0`) turns it off. Not tested here against a real provider: the tests use a scripted model.

## D-170 Catalogue sources are keyed by kind and source id; operations get aliases
`Catalog::add_source` replaced any source of the same kind, so two MCP servers or catalogues could not coexist. `CapabilitySource::source_id()` (default: the kind) now scopes replacement, so every existing source behaves as before. Inspect and load go to the source that lists the id. Operations gained English/Arabic aliases and a read-only `discover()` plus `validate()`; authorization still comes only from `REGISTRY`. Alternative rejected: a second registry for discovery (it would drift from the one that authorizes).

## D-171 Emergency Lockdown, redeem, knowledge, recommendations
Lockdown is a file the person creates with a command, checked at the start of every authorization, so it works across running processes at once and cannot be lifted by the model (lifting is a forbidden-from-chat operation). `redeem` binds an approval to the exact operation and parameters and to one use. The knowledge store records what sources list, keyed by source, with a fingerprint and a lifecycle, and the catalogue verifies on a successful load. Catalogue documents are offered as recommendations that load as text only. Rejected: a new permission engine (the existing one already has grants, durations, profiles and deny precedence) and a network fetcher inside the kernel crates (zero-dependency rule; the host already shells out for HTTPS).

## D-172 Workflow and execution handler are separate registry fields
An operation's documentation named workflow steps (plan_create, plan_approve) and guessed tool actions as "where it runs". Each documented operation now carries `workflow` (how approval happens) and `handler` (the function that does the work, or `NOT_IMPLEMENTED`). A test checks that every named function exists in its file, that nothing marked implemented is NOT_IMPLEMENTED, and that no workflow step is named as a handler. This exposed that `workspace.delete` removes records, not stored bytes (that is `gc_blobs`, person-only), and that the registry has no executor that dispatches by operation id.

## D-173 Guarded permanent delete and dispatch by operation id
A permanent delete planned by the model removes workspace records and then only that file's own unshared blobs (`purge_asset_and_blobs`); `gc_blobs` stays person-only. The model's `plan_execute` of a purge plan is refused unless the person approved that exact plan, Emergency Lockdown is off and a prepared action is redeemed; refusals delete nothing and keep the approval. (Superseded by D-175: the prepared action now comes from the person's approval.) `Dispatcher` runs operations by id with the same checks and refuses to register the six NOT_IMPLEMENTED operations; it is not wired to any handler in the host yet. 

## D-174 Approval cycle closes on the tool's end event
Each Ui remembers which question numbers the current thread approved (`Conversational::track`) and closes them when the executor reports `tool.execution.completed` or `.failed` on that thread (`settle_thread`). Only those two events count; subscribing to the wildcard and treating everything else as failure closed approved questions as failed. Served requests use a per-request durable store so the record can be checked and survives a restart. Honest limit: "Verified" means the tool finished without error; the result is not re-checked. The approval store is still per process (no central broker yet).

## D-175 One durable approval store shared by the person's process and the model's session
The person's approval is the only way a prepared action becomes authorized. `pending::Store` re-reads its file under a lock-file on every change, so two processes never overwrite each other. For `workspace.delete` the person's `plan_approve` creates the authorized record in `<workspace>/prepared-actions.json` (bound to plan id and hash) and returns `prepared_id`; the model redeems it once. A changed plan has a different hash and no longer matches; refusals leave the record usable; a used one is closed. The model cannot create one: `plan_approve` is person-only. Limit: tested with several openers in one process, not two OS processes; other operations do not use the broker until their handlers exist.

## D-176 Reuse is a decision the catalogue makes, not a side effect
`Catalog::decide(query, now, refresh)` picks the best listed match and answers from the catalogue and the knowledge store only: reuse (already loaded, or verified, fresh and unchanged), revalidate (changed fingerprint or version, aged, never verified: only that capability), discover (no match, or an explicit refresh), needs-setup, or blocked (disabled, invalid, retired). It never loads or grants anything, so authorization stays per call (tested against the real permission engine). Limits: it re-lists the in-process sources on each call (cheap, local), there is no network discovery to avoid yet, and the fingerprint covers descriptor fields, not full input schemas.

## D-177 Operations by id: one path to each change
`prepare_action` asks the person (engine approver, same yes/no reading) and only a yes records the prepared action; `execute_action` goes through `Dispatcher::execute` (registry, lockdown, handler registered, single-use redeem). Handlers call the tool that already owns the change through the Executor as the calling principal, so no second implementation exists and the permission engine still decides. Prepared ids are bound to the principal, so a child agent cannot use its parent's. A handler succeeds only when the tool's `outcome` is a success one: the first real run showed the workspace tool answering "not_created" as an ordinary result, which would have been recorded as VERIFIED. Limits: seven operations only; the six NOT_IMPLEMENTED ones and memory/harness operations have no handler yet; a scripted model, not a real one.

## D-178 Administrative operations are thin layers over what exists
Each of the four handlers calls code that already existed (`storage::set`, `storage::prune`, the features store) and adds only what was missing for model use: a list of permitted settings, a requirement that a retention policy exists before anything counts as old, validation before install, install-disabled with enabling as its own approval, read-back, a hash-chained audit entry and an undo hint. "Tool" in `tools.enable_disable` means an installed feature; built-in tools are not switched this way, and the registry text now says so. `agents.manage` and `updates.apply` were left NOT_IMPLEMENTED: there is no control over a running agent from the host, and the updater's network path has not been run end to end from the host, so making it model-callable would be claiming more than was tested.

## D-179 Permissions by chat: reuse the ACS tool, add the missing view
Grant and revoke already existed as `request_capability` (ACS and Hybrid modes, person approves each grant with scope and duration, the model cannot approve itself). Writing a second grant path would have been a competing system, so the registry only documents it, with aliases in three registers. What was missing was a read-only answer to "what can you do right now"; `permissions.inspect` is that, computed from the live engine, never from the model's belief. Not done and stated: named profiles, the AI Permissions screen, and live grants outside the running session.

## D-180 Profiles are names for existing flags
A profile is a row of (`--mode`, `--allow`, `--ask`) and nothing else; explicit flags win, so there is no new authority path and nothing to migrate. Administration and secrets can never appear in one (tested). The screen that would show pending approvals and revoke buttons is not built.

## D-181 The permissions screen shows and withdraws; it never grants
The screen reads `permissions-screen` and can only do two things, both the person's and both confirmed: switch Emergency Lockdown and withdraw a waiting prepared action. It cannot approve anything, so no new way to give the AI authority exists. Turning Lockdown on withdraws every waiting action for good, so lifting it later does not revive an old approval. Temporary grants live only in a running chat, so the screen points there instead of faking a list.

## D-182 A changed operation voids its old approvals
Approvals already stored the operation's version but nothing compared it. `Dispatcher::execute` now cancels and refuses an approval whose stored version differs from the registry's, because the person agreed to a different definition. The registry digest is informational only; it grants nothing. Platform filtering was not added: no operation differs by platform, so there is nothing real to test it against.

## D-183 The schema comes from the source's own inspect
Rather than add a field to the 25 places that build a descriptor, the catalogue asks the source's existing `inspect` for `input_schema` when it fingerprints. No new interface; sources that show no schema keep the old fingerprint, so nothing already learned is invalidated by upgrading. MCP sources are not covered until their `inspect` shows the server's schema.

## D-184 HTTP MCP lives in the existing adapter, not a second client
The stdio adapter (`capabilities/mcp/mcp_adapter.py`) gained an HTTP client with the same interface, chosen by `--url`. The manifest, permissions model, tool discovery and approvals are unchanged: a remote server is the same kind of extension with a different way to reach it. The token is a variable NAME in the manifest; redirects are refused so it cannot be handed to another address; plain http is allowed only for loopback.

## D-185 A downloaded catalogue must prove itself and stays the person's choice
A catalogue entry is later written as a manifest that starts a program, so a catalogue is accepted only with a SHA-256 the person obtained elsewhere or an Ed25519 key (fail closed, no unchecked option). Entries are validated again with the rules for hand-written manifests, a downloaded id never replaces a bundled one, and the model-facing manager has no way to download. No catalogue address is built in: there is no official one to point at.

## D-186 Refuse before asking, do not pre-approve
The suspected double question in ask mode was a different problem: the engine refuses the workspace write outright, so the person said yes and the action then failed. A one-use pre-approval was written and removed again because it would not have helped (the refusal is an invariant, not a question). Instead `prepare_action` reads the target tool's own needs and the engine's fixed rules and declines before asking.

## D-187 Server activation and tool permission are two stores, enforced in the tool itself
The tool policy lives in its own file (`mcp-tool-policy.json`) and is checked inside `ExternalTool` (before asking, and immediately before every call), not in the model-facing layer, so every caller goes through it. An allowance only removes the per-call question: the engine, the principal's categories and Emergency Lockdown still apply first. A server-wide allow cannot be stored, a group can only be denied, and an allow carries the tool's schema hash so a changed tool asks again. Alternative rejected: reading the server's own annotations to decide; a server could lie.

## D-188 Lifecycle operations reuse the MCP manager and the extension manager
Install, configure and uninstall call `mcp_manager.py`; start and stop call `ExtensionManager`; state is re-read from them after each step. The only new files are the operations layer (`host/src/mcp_ops.rs`), the policy store and a small per-server record (mode, pending sign-in). Approval for starting a server's process is the person's chat approval of that activation (`McpGovernance::authorize_start`, valid only while the activation runs), so no second question is asked.

## D-189 The 500 are targets, not servers
`targets.json` lists what to reach, marked `unverified`, with no commands or addresses. Only an entry with a configured catalogue id is called installable. This keeps the file from claiming that servers exist.

## D-190 OAuth is a separate helper whose only output is a private token file
`mcp_oauth.py` does the standard flow; the adapter asks it for the token on every request (so renewal is picked up) and nothing else holds the token: not the manifest, not an argument, not the environment, not the audit log. Sign-in is started by an operation, but the person's browser does the approving. Rejected: pasting a code into the chat (a one-time secret) and driving a browser for the person.

## D-191 Emergency Lockdown reaches the MCP policy through the policy's own read path
Lockdown is a marker file written by another process, so the policy store checks for it on every evaluation and revokes the standing allowances then. Allowances are never restored by lifting the lockdown.

## D-192 A stopped host explains itself
The web bridge, the CLI and the SDK keep the host's exit code, the last error line it sent and the end of its stderr, and say them. A version check (`nexdra-host version` against `VERSION`) names an older or wrong program as the likely cause. `unknown command` from the host is a version problem, not "not found".

## D-193 One journal writer per state folder; a damaged journal is set aside, never a permanent lock-out

- Problem seen on a device: two `serve` hosts (web bridge and terminal) shared `requests.journal`; interleaved sequence numbers made the file unreadable and the host refused to start, with its reason hidden (it is printed on stdout, and the client showed only stderr).
- Decision: `serve` holds `SERVE.LOCK` (the existing `StateLock`, now `acquire_named`). A second host keeps a private journal and says so, accepting that its requests have no crash recovery, instead of refusing to serve a person who has two interfaces open. An unreadable journal is quarantined, not deleted; it holds ids and states only, never prompts, so what is lost is the recovery notice for requests that were running.
- Not done: private journals left by a crashed second host are not cleaned up automatically; sharing one host between the interfaces would be the better design and is not built.

## D-194 One authoritative host per state folder; interfaces are clients

- Problem: D-193 stopped the corruption but not its cause: the terminal and the web bridge each started their own host on the same state folder, so there were two writers, two sets of running requests, and no owner of the lifecycle.
- Decision: a lifecycle manager (`protocols/sdk/typescript/nexdra_hostd.ts`) owns exactly one `nexdra-host serve` per state folder. Interfaces attach over loopback TCP with a token kept in a 0600 file in the state folder. Readiness is an explicit `ping`/`pong` (never a connection probe, which could consume a one-shot listener). Starts are serialised by an atomic folder. A stale file is never trusted: a client handshakes, and removes the file only if it was the one that failed.
- Why an owner process and not the host listening itself: the host would need a multi-client rewrite of its serve loop (about 1700 lines); the owner reuses the host unchanged apart from `ping`, and keeps one host implementation. If the host later gains a listener, the owner can go; the client protocol would not change.
- Why TCP on 127.0.0.1: it works on Android/Termux, Linux, macOS and Windows with no per-platform code (Unix sockets have a short path limit that long Termux paths can exceed; Windows needs named pipes). Cost: any local process can try to connect; it needs the token, which is as protected as the state folder.
- Why loopback is not enough on its own: a wrong token, a wrong state folder, or a wrong instance is refused; a connection that says nothing is dropped after 5 s.
- Closing a client never stops a request. The host stops only when asked, when it dies, or after idle time with no client and no unfinished request.
- Kept: `SERVE.LOCK` and the journal set-aside from D-193, now a last line of defence instead of the main mechanism. Private fallback journals remain only for the abnormal case of two hosts (for example `NEXDRA_HOSTD=0`).
- The host reads its environment once, when it starts (provider, model, API-key variable names and their values, config folder). So the owner records a fingerprint (SHA-256, never the values) of the variables that matter (`NEXDRA_*`, `XDG_*`, home, proxy, and names that look like a key, token, secret or password). A client with a different fingerprint replaces an idle host (nobody attached, nothing running), or, if the host is busy, joins it and is told. Found when a terminal test inherited the previous test's provider settings from a still-running host. Idle time before an unused host stops: 120 s (`NEXDRA_HOSTD_IDLE_SECS`).
- Not done (see UNIFIED_ROADMAP_STATUS.md): the terminal does not yet re-attach by itself to a request it started before a disconnect; a busy host keeps the environment of the client that started it (clients are told); Windows, macOS and Termux have not run the owner (only the earlier journal fix was confirmed on a phone); the web page itself does not reconnect after the owner restarts.

## D-195 A message is always read; only the owner of a rule changes it

- Problem: while an approval waited, anything that was not yes or no got a fixed notice and never reached the model (a request to speak Arabic was lost).
- Decision: a plain yes or no is still read first by the existing strict path. Everything else goes to the model, which returns a typed intent (chat, modify, cancel). There is no approve intent. The running agent receives the words before its next model call.
- A message can answer only a question that existed when the message arrived.
- Restrictions from chat only add DENY and PROMPT rules. Editing other rules from chat stays forbidden (`acs.edit_policy`). Lifting a restriction is asked every time, names the path, and no delegation or session grant answers it.
- Approval-store locking uses the operating system's file lock, which is released when its holder dies, so no age-based stale recovery is needed. Lease or fencing locks were not added: no existing owner needs one.
- Exceptions are part of the rules file, not new ALLOW rules: each names one restriction, one folder and optionally one agent card, and only stops
  that restriction's file rules from matching there. The engine learns a child's card from the delegation code. A program older than this ignores
  exceptions, which is the stricter reading.

