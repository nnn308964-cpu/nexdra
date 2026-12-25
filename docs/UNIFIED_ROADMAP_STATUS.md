# Unified Architecture Roadmap and NUCS: status

"Done" means implemented and tested here. Nothing below was measured on a phone or tried against a real MCP server or a real model provider.

| Roadmap phase | Status |
|---|---|
| 1 Startup diagnostics | Done: per-start timing, `startup-report`, stage map in docs/STARTUP.md. Device numbers not measured. |
| 2 Fast startup core | Done: no compile on a normal start, batched cached fingerprints. The under-3-seconds target is not claimed. |
| 3 UIRE foundation | The existing `runtime/uire` is the base and was extended, not replaced. No separate audit document was written. |
| 4 Canonical Action Registry | Partly: `operations.rs` has English/Arabic aliases and examples for every operation that can be asked for in chat (35; the generic `tool.*` approvals and the forbidden ones are not listed), enforced by `validate()` (a missing doc, or a doc that claims a handler for something not built, fails the test), read-only `discover()` (never lists forbidden ones) and `validate()`. Each operation now has two separate fields, authorization/workflow and execution handler (file and function, or `NOT_IMPLEMENTED`), with a test that the named functions exist; see the table below. Not added: platforms and availability per platform. |
| 5 Unified Permission Engine | The existing engine, rules and ACS (modes, delegations with durations, audit) already cover grants, profiles and deny precedence and were kept as the one system. Added: Emergency Lockdown (see below). Not added: a new profiles UI. |
| 6 Migration of existing security systems | Not needed beyond 5: nothing was duplicated, so there is nothing to migrate. |
| 7 Safe action lifecycle | Partly: `Store::redeem` runs a prepared action only for the exact operation and parameters that were approved, once. Discovery is model-facing now: the harness tool's `actions` action lists matching operations with risk, authorization and whether they exist yet (read-only, forbidden ones never shown). Not built: model-facing `prepare_action` / `execute_action` tools (the `Dispatcher` exists but has no registered handler in the host) (the existing harness actions and chat approvals still do the changing). |
| 8 Natural-language permission management | Partly. Inspect: `permissions.inspect` (any mode, read-only, no approval, works under lockdown) returns per category whether the AI is allowed, must ask, is refused or can never have it, plus the folders, temporary grants and recent changes (`host/src/permissions_view.rs`, tested through the Dispatcher with a real engine). Grant and revoke: the registry now documents them with English, Arabic and Egyptian Arabic aliases and examples and routes them to the existing `request_capability` tool, where the person approves each grant with scope and duration shown. That tool exists only in ACS and Hybrid modes; in Traditional mode the AI cannot be given more in chat (it says so). Not built: widening or narrowing a grant in place (narrow = release and ask again), a bounded-duration clarification dialogue beyond what the tool asks, and any test with a real model. |
| 9 Profiles and permissions UI | Partly. Profiles: Read Only, Assistant, Developer, Autonomous (`host/src/profiles.rs`; Custom = pass `--mode/--allow/--ask` yourself). `run --profile NAME` only fills in the flags the person did not pass, so a profile never grants more than the same flags could; `nexdra-host profiles [--profile NAME]` prints each profile's effective-permission preview (per category: allowed, asks you, refused, never). Tested through the real host and bridge: read-only cannot write, developer can, an explicit `--allow` wins, an unknown profile starts nothing. Emergency Lockdown is a person-only command. AI Permissions screen (menu entry in the web interface, `protocols/sdk/web/permissions.js`): shows Emergency Lockdown state with a confirmed on/off switch, actions waiting for approval with a confirmed Withdraw button, the profile previews and recent changes. Host side verified by a real host process (`host/tests/lockdown_cli.rs`: list, withdraw so the action can never run, lockdown withdraws waiting actions); bridge routes verified by `bridge.test.ts`. Not verified: the panel in a real browser (no browser is available here). Not built: live grants outside a running session, and a revoke button for them. |
| 10 Automatic capability discovery | Partly: `Catalog::decide` and the registry's `discover()`/`validate()` (malformed registrations fail the test, recommendation files are validated and install nothing). Registry version: `operations::registry_version()` (a digest of every row, shown by `nexdra-host operations` and `permissions.inspect`); an approval recorded for an older version of an operation is cancelled and refused when used (kernel test). Developer guide: section "Registering a new operation" in `docs/CONVERSATIONAL_CONTROL.md`. Nothing else in the host currently caches registry data, so there is no further cache to invalidate. Not built: platform availability filtering per operation (no operation differs by platform today, so a filter could not be tested against real behaviour). |
| 11 Full integration | Not done. Entry points that use the same services today: the chat (stdio, serve and terminal screens) and the web bridge for approvals, prepared actions and Emergency Lockdown. Slash commands in the terminal chat: `/lockdown` (on now; off needs `confirm`), `/waiting` (+ `withdraw <id>`) and `/profiles`, running the same host commands as the web screen (REPL test with a fake host; the real host commands are covered by `host/tests/lockdown_cli.rs`). Child-agent delegation: tested through the real tool, engine, dispatcher and broker with a scripted model (`host/tests/delegated_actions.rs`): a child cannot use its parent's prepared id, its own request asks the person again under the child's principal, and the parent's approval survives and works once. Not done: desktop/Android, end-to-end performance tests (need real devices). |

**Emergency Lockdown:** while the `emergency-lockdown` file exists in the state directory (or the flag is set), every running host refuses everything except reading, and nothing can be approved, delegated or auto-acquired. Only the person turns it on or off, with the command; turning it off is listed as forbidden from chat.

| NUCS item | Status |
|---|---|
| Multi-source registry | Done: sources of one kind with different `source_id` coexist (D-170). Stable namespaced ids (`source:kind:id`, `Descriptor::qualified_id`, `Catalog::resolve`) are built and used as the knowledge-store key; they distinguish same-named capabilities only when each source sets its own `source` string. |
| Knowledge/reuse store, lifecycle states, schema fingerprints | Done in `runtime/tool_registry/src/knowledge.rs`: discovered / verified / stale / changed / retired, reuse only when verified, fresh and unchanged. Wired into the host catalogue (`capability-knowledge.json`). The fingerprint covers the descriptor (version, summary, tags, dependencies) and the tool's input schema when its source's `inspect` shows one (built-in tools do; a source that shows none is fingerprinted by the descriptor alone; tests: `a_changed_input_schema_stops_reuse…`, `a_real_tool_with_a_different_argument_list…`). The 10 reuse scenarios of the spec were not mapped one by one. |
| Catalogue ingestion and recommendations | Done offline: `ingest.rs` parses and validates a catalogue document; recommendations are searchable and install nothing; `nexdra-host recommend --file`. Fetching a catalogue over the network is not built. |
| MCP protocol client | Deliberately not duplicated: the existing MCP adapter already speaks the protocol over stdio, so a second client in Rust would be a competing system. It stays the one path, and it now speaks stdio and Streamable HTTP (rows below). |

## Maturity of each piece: Implemented, Integrated, Verified

Implemented = the code exists. Integrated = it is connected to the running host. Verified = tested through the real path from the person's request to the checked result. A piece is only called complete when all three hold. Having code or unit tests is not enough.

| Piece | Implemented | Integrated | Verified |
|---|---|---|---|
| Approval cycle closing (an approved question ends Verified or Failed, a declined one Denied) | yes | yes (stdio, serve and terminal screens) | yes: `bridge.test.ts` runs the real host, answers in chat, and reads the stored record (VERIFIED after yes, DENIED_BY_USER after no, never EXECUTING) |
| Durable approvals in served mode (one file per request under `serve-approvals/`) | yes | yes | yes, same test (before this the served host kept them in memory only) |
| Model-read yes/no replies | yes | yes | scripted model only; no real provider |
| Emergency Lockdown | yes | yes | yes (real-process tests) |
| Dispatcher (`kernel/src/dispatch.rs`) | yes (handlers receive the calling principal; a prepared id is bound to operation, exact params and principal) | YES for 7 operations: workspace.create_project, create_object, update_object, link, define_type, trash, import_file (each handler calls the workspace tool through the Executor and counts as done only if the tool's own `outcome` is a success one). NOT registered: everything else, including `workspace.delete` (its own plan flow), memory.*, harness.* | yes through the real host (see next row); other operations unverified |
| `prepare_action` / `execute_action` model tools | yes (`host/src/action_tool.rs`) | yes (registered in every session; prepared actions in `<state>/prepared-actions.json`) | yes with a scripted model through the real host and bridge (`bridge.test.ts`): the person is asked in chat, a made-up id and changed params are refused with the approval intact, the exact request runs once, the project exists when read back, the used id is closed VERIFIED, and an operation the tool declines ends FAILED. Not run with a real model. In the default ask mode the AI cannot change workspace files at all (the engine protects the workspace's data folder), so `prepare_action` now says so BEFORE asking the person (no question that can only end in a refusal; test `…refused BEFORE the person is asked`). Earlier the person could say yes and the action then failed. A child agent cannot use its parent's approval (`host/tests/delegated_actions.rs`) |
| Approval Broker for prepared actions (durable, shared, single use) | yes: `pending::Store` is multi-process safe (lock file, re-read under the lock, atomic save) | yes for `workspace.delete`: the person's `plan_approve` stores the approval in `<workspace>/prepared-actions.json` and returns `prepared_id`; the model's `plan_execute` redeems it | yes: two openers of one file, 80 concurrent writes, stale lock takeover, restart, refusals leave it intact, single use. NOT tested with two separate OS processes. Other operations do not use it yet (no handler is registered) |
| Guarded permanent delete (`workspace.delete`) | yes | yes (model `plan_execute` path) | yes with a scripted model; the prepared action now comes from the person's own approval (see the broker row) |
| config.change (only the five retention settings), logs.clear (only what the person's retention policy marks old; audit logs excluded), tools.enable_disable (installed features), skills.install (local package, validated, installed disabled) | yes (`host/src/admin_ops.rs`; each reads the result back, writes a hash-chained audit entry and returns how to undo it) | yes (registered in every session, reached through prepare_action / execute_action, fresh approval each time) | yes with a scripted model through the real host and bridge (`bridge.test.ts` "administrative operations by id"): the setting is on disk, the old file is gone and the new one stays, the package is installed disabled and enabled only by its own approval, a disallowed key ends FAILED, other parameters leave the approval intact, and the two operations without a handler are refused before anyone is asked |
| agents.manage, updates.apply | NO (kept `NOT_IMPLEMENTED` on purpose, reasons in the table below) | NO | NO |
| NUCS reuse store and catalogue ingestion | yes | yes (reuse store); ingestion is a command only | unit and CLI tests; the ten reuse scenarios are now tests (next row) |
| Reuse-or-discover decision (`Catalog::decide`, `decide` action) | yes | yes: model-facing through the discovery tool | yes: the ten spec items (24.2) are tests in `runtime/tool_registry/tests/reuse_scenarios.rs`, one each, with the real catalogue, knowledge store (on disk for restart), executor and permission engine. Sources are in-process; no real MCP server or network registry |
| HTTP MCP transport | YES | YES | PARTLY: tested against a local mock server written for the tests (`capabilities/extensions/tests/extensions.rs`): list and run tools, JSON and event-stream replies, session id, bearer token sent only to the declared address, redirect refused, https/localhost rule, `add-url` through to a loaded server. Never tried against a real MCP service or over the internet. |
| Catalogue download (MCP server catalogues) | YES: `mcp_manager.py fetch-catalog` / `/mcp fetch-catalog`; kept only when it matches a SHA-256 you give or an Ed25519 signature (`<url>.sig`) from a key you give; each entry re-validated, a downloaded entry never replaces a bundled one, installs nothing | YES for the person (command); NOT offered to the model (test) | PARTLY: local mock server only (digest, signature, wrong key, tampered file, redirect, bad entries). Not tried against a real published catalogue; there is no official catalogue address, so none is built in. |
| Phase 8 inspect (`permissions.inspect`) | yes | yes (every session, by id) | yes: real engine, all category states, lockdown |
| Phase 8 grant / revoke by chat | registry docs and aliases only (the mechanism is the existing `request_capability`) | ACS and Hybrid modes | existing tests of that tool; no new end-to-end test, no real model |
| Roadmap phases 9 to 11 | NO (see the phase table) | NO | NO |
| Real model provider, real browser, Termux and ARM | n/a | n/a | NOT DONE: cannot be run from this sandbox |

## Action registry: authorization is separate from execution

Every documented operation in `kernel/src/operations.rs` (`DOCS`) has two separate fields:

1. **Authorization / workflow**: how approval happens (a yes in chat, a previewed plan the person approves, person-only, none). Steps such as `plan_create` and `plan_approve` belong here and nowhere else.
2. **Execution handler**: the function that actually does the work, as file and function, or `NOT_IMPLEMENTED` when no such function exists yet. A test checks that each named function exists in its file, that no operation marked implemented says `NOT_IMPLEMENTED`, and that no workflow step is named as a handler.

Line numbers below were read from the code when this was written and will drift; the registry stores only file and function name.

| Operation | 1. Authorization / workflow | 2. Execution handler (file:line, function) |
|---|---|---|
| `permissions.inspect` | none: read-only | `host/src/permissions_view.rs` `view` |
| `permissions.grant` | request_capability: the person is asked each time | `capabilities/builtin_tools/src/acs.rs` `execute` (ACS and Hybrid modes only) |
| `permissions.revoke` | none: reducing authority needs no approval | `capabilities/builtin_tools/src/acs.rs` `execute` (same tool) |
| `memory.list` | none: read-only | `memory/src/lifecycle.rs:885` `Lifecycle::list` |
| `memory.create` | asks in chat; the person's yes allows one write | `memory/src/lifecycle.rs:545` `Lifecycle::propose` |
| `memory.delete_one` | asks in chat; the person's yes allows one forget | `memory/src/lifecycle.rs:873` `Lifecycle::forget` |
| `memory.clear_scope` | asks again each time, naming the scope | `capabilities/memory_tools/src/lib.rs:263` `execute (arm "clear_scope": lists the scope, then Lifecycle::forget per memory)`; the `clear_scope` arm of `execute` is at line 408 |
| `harness.select_model` | asks in chat with the exact change shown; applied only after a yes | `host/src/userconfig.rs:398` `UserConfig::select` |
| `harness.compression` | asks in chat with the exact change shown; applied only after a yes | `host/src/compression_cfg.rs:26` `set` |
| `workspace.create_project` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:905` `Workspace::create_project` |
| `workspace.create_object` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:614` `Workspace::create_object` |
| `workspace.delete` | `plan_create` previews it; only the person approves, with `plan_approve`; the person's `plan_approve` also stores a prepared action for `workspace.delete` bound to exactly the plan id and hash and returns its `prepared_id`; the model's `plan_execute` then needs Emergency Lockdown off, the approved hash and that `prepared_id`, redeemed once (`Store::redeem`) | `workspace/src/storage.rs:620` `Workspace::purge_asset_and_blobs`: `purge_asset` (`storage.rs:584`), then removal of that file's own blobs only (reached from `plan_execute` through `run_step`, `Step::Purge`) |
| `workspace.trash` | asks in chat; bulk plans (over 5 files) need plan_approve first | `workspace/src/storage.rs:543` `Workspace::trash_asset` |
| `workspace.backup` | person-only: `backup_snapshot` is in `USER_ACTIONS`, the model cannot call it (registry now says RED, asks each time, person only) | `workspace/src/backup.rs:228` `Workspace::backup_snapshot` |
| `workspace.sync` | asks again each time; person-only, started from the Sync screen or wos-serve/wos-join, never by the model | `workspace/src/net.rs:394` `sync_with` |
| `memory.inspect` | none: read-only | `memory/src/lifecycle.rs:766` `Lifecycle::get` |
| `memory.stats` | none: read-only | `memory/src/engine.rs:561` `Engine::stats` |
| `memory.update` | asks in chat; the person's yes allows one correction | `memory/src/lifecycle.rs:786` `Lifecycle::correct` |
| `memory.delete_selected` | asks again each time, listing the ids | `capabilities/memory_tools/src/lib.rs:263` `execute (arm "delete_selected": Lifecycle::forget per listed id)`; the `delete_selected` arm of `execute` is at line 374 |
| `memory.erase` | asks again each time; irreversible | `memory/src/engine.rs:303` `Engine::purge` |
| `memory.export` | prepare_action (the person says yes in chat), then execute_action | `host/src/memory_ops.rs` `memory_export` (writes an owner-only file; the memories are not shown to the AI) |
| `mcp.discover` | none: read-only | `host/src/mcp_ops.rs` `McpControl::discover` (runs `mcp_manager.py targets` over `capabilities/mcp/targets.json`) |
| `mcp.status` | none: read-only | `host/src/mcp_ops.rs` `McpControl::status` |
| `mcp.install` | prepare_action (the person says yes in chat), then execute_action | `host/src/mcp_ops.rs` `McpControl::install` (the MCP manager's `add` / `add-url`) |
| `mcp.configure` | prepare_action | `host/src/mcp_ops.rs` `McpControl::configure` (a variable NAME only) |
| `mcp.sign_in` | prepare_action | `host/src/mcp_ops.rs` `McpControl::sign_in` (begin / check) |
| `mcp.refresh` | prepare_action | `host/src/mcp_ops.rs` `McpControl::refresh` |
| `mcp.activate` | prepare_action | `host/src/mcp_ops.rs` `McpControl::activate` (`ExtensionManager::load`) |
| `mcp.deactivate` | none: reduces what runs | `host/src/mcp_ops.rs` `McpControl::deactivate` |
| `mcp.set_mode` | prepare_action | `host/src/mcp_ops.rs` `McpControl::set_mode` |
| `mcp.disconnect` | prepare_action | `host/src/mcp_ops.rs` `McpControl::disconnect` |
| `mcp.uninstall` | prepare_action (asks again each time) | `host/src/mcp_ops.rs` `McpControl::uninstall` |
| `mcp.tool_allow` | prepare_action (asks again each time) | `host/src/mcp_ops.rs` `McpControl::tool_allow` |
| `mcp.tool_restrict` | prepare_action | `host/src/mcp_ops.rs` `McpControl::tool_restrict` |
| `mcp.tool_revoke` | none: reduces authority | `host/src/mcp_ops.rs` `McpControl::tool_revoke` |
| `memory.capture_toggle` | prepare_action (the person says yes in chat), then execute_action | `host/src/memory_ops.rs` `memory_capture_toggle` (read back; stored facts kept) |
| `config.change` | prepare_action, then execute_action (the person says yes each time) | `host/src/admin_ops.rs` `config_change` |
| `tools.enable_disable` | prepare_action, then execute_action (the person says yes each time) | `host/src/admin_ops.rs` `tools_enable_disable` |
| `skills.install` | prepare_action, then execute_action (the person says yes each time) | `host/src/admin_ops.rs` `skills_install` |
| `agents.manage` | asks again each time | `NOT_IMPLEMENTED` (agents arrive inside feature packages; no control over a running agent exists from the host) |
| `updates.apply` | asks again each time | `NOT_IMPLEMENTED` (the updater with rollback is a Python command; its network path was not run end to end from the host) |
| `logs.clear` | prepare_action, then execute_action (the person says yes each time) | `host/src/admin_ops.rs` `logs_clear` |
| `workspace.read` | none: read-only | `workspace/src/lib.rs:697` `Workspace::list (also get, relations)` |
| `workspace.update_object` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:657` `Workspace::update_object` |
| `workspace.link` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:759` `Workspace::link` |
| `workspace.define_type` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:480` `Workspace::define_type` |
| `workspace.import_file` | asks in chat; only inside folders the person granted | `workspace/src/storage.rs:349` `Workspace::import_file (reference_file for references)` |
| `workspace.restore` | asks again each time; person-only (backup_restore), never the model | `workspace/src/backup.rs:169` `Workspace::backup_restore` |
| `workspace.mode` | asks again each time; person-only (mode_set), never the model | `workspace/src/mode.rs:28` `Workspace::mode_set` |

Notes that the table cannot carry:

- `workspace.delete`: the approved run removes the file's workspace records (`purge_asset`) and then the stored bytes of that file's own revisions, but only hashes that no remaining revision of any file still uses (a blob two files share stays until the last one is deleted). It never runs a general clean-up: `gc_blobs` (`workspace/src/storage.rs:801`) is reachable only through the person-only `gc_delete` action, and the model cannot call it (tested). Files that were only referenced are never touched.
- Permanent deletes by the model: refused unless the person approved that exact plan with `plan_approve`, the call names the same hash, Emergency Lockdown is off (checked by the permission engine's DELETE need and again inside the tool), and the prepared action is redeemed. Every refusal happens before anything is deleted and leaves the approval intact. Honest limit: the pending store used here lives in the session process, while the person's approval is stored in the workspace, so the prepared action is created from that stored approval at execute time and durable single use is the plan reaching `executed` (a repeat returns the recorded outcome and deletes nothing). Without the guard (for example in tests that do not set it) the model cannot permanently delete at all. The person's own `plan_execute` is unchanged.
- `memory.create`: `Lifecycle::propose` either saves a memory or records a proposal, depending on how explicit the person was; the write itself is the private `commit` in `memory/src/lifecycle.rs`.
- `memory.export` and `memory.capture_toggle` are now reachable from conversation (`host/src/memory_ops.rs`; unit tests and an end-to-end bridge test through the real host). The other memory operations are served by the memory tools directly, not through `prepare_action`.
- `memory.clear_scope` and `memory.delete_selected` have no function of their own: the logic is in the memory tool's `execute`, which calls `Lifecycle::forget` once per memory.
- Only `Dispatcher` (via `execute_action`) runs a handler by operation id, and only for the operations that have one registered (the seven workspace ones and the four administrative ones). The registry itself still only describes and authorizes.
- Two operations remain `NOT_IMPLEMENTED`: `agents.manage` and `updates.apply` (reasons in the table above). The other four of the original six now have handlers.

## Dispatch by operation id

`kernel/src/dispatch.rs` (`Dispatcher`) is the only code that runs an operation because its id was named. Order of checks (each refusal runs nothing and uses no approval): the operation exists and is not forbidden; Emergency Lockdown is off (only a GREEN read needing no approval may run during it); the documented handler is not `NOT_IMPLEMENTED`; a handler was registered; then, for anything needing approval, `Store::redeem` accepts the prepared action for exactly this operation and these parameters, once. Registration refuses forbidden operations, `tool.*`, and the six `NOT_IMPLEMENTED` operations, so none of them can be wired to model execution until a handler exists.

**Status:** the dispatcher is built and tested (success once, parameter mismatch, wrong operation, missing prepared id, lockdown, failure recording, reads under lockdown). **No handler is registered in the running host yet**, so the host does not dispatch anything through it; the one real use of the same ideas today is the guarded permanent delete above.


## MCP lifecycle, tool inventory and per-tool permissions (the "MCP 500" specification)

| Piece | Implemented | Integrated | Verified (where, and what is NOT verified) |
|---|---|---|---|
| Complete tool inventory: every page of `tools/list`, exact name, title, description, input and output schema, annotations, schema hash, server hint, `complete` flag with the reason when a page failed, stable id `server::tool`, change detection (added / removed / schema changed) | YES (`capabilities/extensions/src/mcp_policy.rs`; adapter `tools.list` no longer truncates at a fixed number of tools) | YES: stored on every start of an MCP server in `<state>/mcp-inventory/`; shown by `mcp.status` | YES against a local mock server that pages in three pages and one that fails on page two. Never against a real server. Servers that only announce a change by notification are not watched live: the list is re-read when the server is started again (activate). |
| Tool changes | `mcp.refresh` re-reads a running server's tools and reports added / removed / changed tools and the allowances that stop applying; starting a server does the same | YES | YES against a mock that changes its tools (`a_server_that_changes_its_tools_is_noticed...`). A server's own `tools/list_changed` notification is NOT watched: the change is found when the person asks, or at the next start. |
| Effect classification | Server annotations are stored as unverified hints only. Every MCP tool is still treated as external side effect. | YES | YES (a tool the server calls read-only still needs permission). There is no verified effect classification: it cannot be derived from a tool's name or a server's claim. |
| Per-tool policy (allow / deny / ask; scope project, session, task, global; lifetime persistent, time limit, once; argument limits; provenance; revoke) | YES (`PolicyStore`) | YES: `ExternalTool` checks it before asking and again immediately before every call (retries, resumed tasks, sub-agents and parallel calls all pass through it); the session approver answers from it | YES in `capabilities/extensions/tests/extensions.rs` and `host/tests/mcp_lifecycle.rs`: denial wins over allow, a sibling is not allowed, a changed schema ends an allow, scope and expiry, one-use, argument limits fail closed, revocation applies to the next call, a sub-agent is covered only by a task rule, concurrent writers lose nothing. Not tested under real concurrent load. |
| Lifecycle: discover, install, configure, sign in (begin/check), activate, deactivate, disconnect, uninstall, set mode (persistent / on demand), status | YES (`host/src/mcp_ops.rs`; 15 `mcp.*` operations) | YES through `prepare_action` / `execute_action`; the person's yes in chat (no picker); starting a server uses the approval already given for that activation | YES: `host/tests/mcp_lifecycle.rs` (real MCP manager, extension manager, adapter, permission engine against the mock server) and a bridge test through the real host and the chat-approval path. |
| Sign-in: token variable | Credentials are NAMES of environment variables set outside the chat; `check` really starts the server and lists its tools; a pending "then activate" continues only after a verified check | YES | YES against the mock; never with a real account. |
| Sign-in: OAuth 2.1 (authorization code + PKCE S256) | YES (`capabilities/mcp/mcp_oauth.py`: metadata discovery, dynamic registration, one-shot loopback listener with state check, token file 0600, renewal before expiry, revocation on disconnect; adapter reads the token per request) | YES (`mcp.install` with `oauth: true`, `mcp.sign_in` begin/check, `mcp.disconnect`) | YES against a local MOCK provider (`mockoauth`): PKCE accepted, forged state refused, forged code refused, token never in manifests or records, renewal before a call, revocation. **Not tried with any real provider** (GitHub, Google, Slack ...). Providers that do not follow the standard, need a client secret, or only offer device-code sign-in are not supported. The person opens the address in their own browser; Nexdra does not drive a browser. |
| The 500 targets | YES: `capabilities/mcp/targets.json` (500 numbered targets in 20 categories, plus the 30-item first wave), searchable with `mcp.discover`; `registry: true` asks the official MCP Registry about the best match and returns CANDIDATES to review (publisher, repository, how it is reached), or `adapter-required` when it lists nothing, or no verdict when it cannot be reached | YES | YES: count, numbering, no install command or endpoint in the file; registry lookup against a local stand-in for the registry's search (its real answer shape was written from memory of the published API and is **untried**: the registry host is not reachable from this build environment). **Every target is `unverified` except `filesystem`**, which was run end to end as a real server. Only 8 first-wave targets map to a configured catalogue entry; the rest have no verified source or install method yet and are not "supported". |
| Real MCP server | YES | `host/tests/mcp_real.rs` | YES, once: the reference filesystem server from npm (14 tools): discovery, full inventory, per-tool allow, call, process killed and restored, stop leaves no process. Not covered by a real server: authentication, a changing tool list, Streamable HTTP. Servers behind a proxy need the proxy variables named in the manifest's `env`. |
| Emergency Lockdown | YES: while the lockdown marker exists no MCP tool call passes, every standing allowance is revoked and stays revoked when the lockdown lifts | YES | YES (`emergency_lockdown_revokes_every_allowance_for_good...`). `nexdra-host lockdown on` revokes every standing MCP allowance at once (and reports how many); a lockdown switched on another way is noticed at the next MCP call or approval, which then revokes them. |
| Lifting a denial from chat | YES: `mcp.tool_unrestrict` (asks again each time; the tool is then asked about, not allowed; a remaining second denial is reported) | YES | YES |

Limits stated plainly: the specification text says 25 categories; its list has 20 (and 500 items), and the file follows the list. "Many MCP servers at once" was tested with three mock servers, not with hundreds. Nothing here was run on a phone or on 32-bit ARM.

## Shared host: one host per state folder (D-194)

| Piece | Implemented | Integrated | Verified |
|---|---|---|---|
| Lifecycle manager `protocols/sdk/typescript/nexdra_hostd.ts` (owner process, token, readiness `ping`/`pong`, serialised start, stale-file recovery, routing by request id, attach/replay, idle stop, status/stop) | yes | terminal (`repl.ts`), web (`web.ts`), `nexdra bridge`, SDK `shared: true` | Linux x86-64, real `nexdra-host` and real sockets: 12 tests in `interfaces/cli_typescript/test/hostd.test.ts` plus a manual run through `nexdra bridge` / `nexdra hostd` |
| Host side: `ping` in protocol v2, `SERVE.LOCK`, journal set-aside (`host/src/journal_open.rs`) | yes | `nexdra-host serve` | Rust tests (`host/tests/journal_open.rs`, protocol golden test); journal fix also confirmed on an Android phone by the person |

The 12 scenarios asked for are covered as follows: web and terminal on one host (test 1), many clients (2), concurrent requests (2), disconnect and reconnect (8), closing a client while the task continues (8, 11), host crash (4, 10), host restart and journal read-back (2), simultaneous starts (3), stale ownership (4, 5), independent state folders (6), unauthorized connections (7), long task outliving its client (8).

**Not done or not verified for the shared host:**
- Not run on Termux/Android, Windows or macOS. Only Linux x86-64 ran it. The person's phone run confirmed the earlier journal fix, not the owner process. The owner is started with a detached `node` child, which behaves differently on Windows and is unverified there.
- The terminal does not re-attach by itself to a request it started before a disconnect. The protocol and the owner support it (`hostd_attach`, tested); the terminal and web page do not call it yet.
- A host reads its environment once, when it starts. A client whose provider/key/config environment differs replaces an idle host, but when the host is busy (another client attached or a request running) it joins it and only gets a notice: its own environment variables do not reach that host until it is stopped.
- The SDK uses a private host unless `shared: true` is passed (so existing SDK programs and tests keep their behaviour); the terminal and web interface always use the shared one.
- The "crash during journal writes" case is a SIGKILL of the host while clients are attached, not a fault injected at a chosen byte of a write.
- The owner is a Node process, so Node is required wherever the shared host runs (it already is for the terminal interface).
- Approvals asked while no client is attached wait for the host's own approval timeout; nothing re-asks a returning client.
- Private journals (`requests-PID.journal`) from a crashed second host are not cleaned up.

## Not done yet (complete list, stated plainly)

Nothing below is hidden behind a "supported" label. If it is on this list, it was not done or not verified.

### Stage 2 gaps still open
1. **OAuth with a real provider.** Tested only against a local mock provider. Never tried with GitHub, Google, Slack or any real account. Not supported: providers that need a client secret, device-code-only sign-in, providers that do not follow the standard. Nexdra does not open a browser for the person; they open the address themselves.
2. **Real-server testing is one server.** Only the reference filesystem server (stdio, no sign-in) ran for real. Not tested with a real server: authentication, a changing tool list, Streamable HTTP, a dropped HTTP connection, an expired session, many servers at once (three mocks were used, not dozens).
3. **The 500 targets are not supported yet.** Every target is `unverified` except `filesystem`. Only 8 first-wave targets map to a catalogue entry. The other targets have no trusted source, no verification record and no real install method. The official MCP Registry lookup was never run against the real registry (the host is unreachable from the build environment; the response shape was written from memory). There is no workflow that records a reviewed candidate as verified. The specification says 25 categories but its list has 20.
4. **Tool changes are found only on request.** A server's `tools/list_changed` notification is not watched; the change is found by `mcp.refresh` or at the next start.
5. **Effect classification is a server hint only.** There is no verified read-only / write / destructive classification; every MCP tool is treated as an external side effect.
6. **Lockdown.** `nexdra-host lockdown on` revokes standing MCP allowances at once. A lockdown set another way is noticed at the next MCP call or approval. There is no separate user command to revoke all allowances outside lockdown.
7. **Proxy variables** must be named per server in the manifest `env`; there is no global setting.
8. **Transport.** Only stdio and Streamable HTTP. No legacy SSE transport.

### Bug report: Termux armv8l (32-bit), "hi" fails with "host is not running" / "runtime ended without sending a result"
- **Found and fixed from the device's own error text** (the person sent screenshots): the terminal and the web interface each started their own host on one state folder, both wrote `requests.journal`, and the next start refused it ("sequence goes backwards"). The person confirmed on the phone that the fix (set-aside of a damaged journal, `SERVE.LOCK`, host reason shown in the error) works.
- Along the way: a stale-lock cause (reused process numbers) was fixed in the memory store; an error already in the standard layout is shown once; the host's own failure reason (printed on stdout) now reaches the error message.
- Still open: the features store (`capabilities/features/src/store.rs`) checks only a process number in its lock file (it fails with a clear message, and only for feature operations).
- Still true: nothing about 32-bit ARM itself was reproduced here; the build for that target could not be downloaded in the build environment.

### Never verified on real targets
- A real model provider end to end (first request to verified result).
- A real browser against the web UI.
- macOS, Windows, Termux, 32-bit ARM, the desktop and Android apps.
- Startup-time and performance targets (no real-device measurement, so none are claimed).
- Step 8 (real integration tests across all 15 operations, the permission system and lifecycle together) is only partly done: mock servers plus one real server.

### Deliberately not built
- `agents.manage` and `updates.apply` stay NOT_IMPLEMENTED (no handlers registered, by decision).
- Platform filtering of operations is not built.
- Person-only operations (`gc_blobs`, `gc_delete`, `backup_snapshot`, `backup_restore`, `plan_approve`, `purge_file`, `sync_now`, `mode_set`) stay unavailable to the model; `acs.lockdown_off` is forbidden from chat.

### Order of work
Stage 3 must not start until the 15 MCP operations, the permission system and lifecycle management are shown to work together against real servers and a real OAuth provider (items 1–3 above).
