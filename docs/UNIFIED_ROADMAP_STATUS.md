# Unified Architecture Roadmap and NUCS: status

"Done" means implemented and tested here. Nothing below was measured on a phone or tried against a real MCP server or a real model provider.

| Roadmap phase | Status |
|---|---|
| 1 Startup diagnostics | Done: per-start timing, `startup-report`, stage map in docs/STARTUP.md. Device numbers not measured. |
| 2 Fast startup core | Done: no compile on a normal start, batched cached fingerprints. The under-3-seconds target is not claimed. |
| 3 UIRE foundation | The existing `runtime/uire` is the base and was extended, not replaced. No separate audit document was written. |
| 4 Canonical Action Registry | Partly: `operations.rs` has English/Arabic aliases and examples for every operation that can be asked for in chat (32; the generic `tool.*` approvals and the forbidden ones are not listed), enforced by `validate()` (a missing doc, or a doc that claims a handler for something not built, fails the test), read-only `discover()` (never lists forbidden ones) and `validate()`. Each operation now has two separate fields, authorization/workflow and execution handler (file and function, or `NOT_IMPLEMENTED`), with a test that the named functions exist; see the table below. Not added: platforms and availability per platform. |
| 5 Unified Permission Engine | The existing engine, rules and ACS (modes, delegations with durations, audit) already cover grants, profiles and deny precedence and were kept as the one system. Added: Emergency Lockdown (see below). Not added: a new profiles UI. |
| 6 Migration of existing security systems | Not needed beyond 5: nothing was duplicated, so there is nothing to migrate. |
| 7 Safe action lifecycle | Partly: `Store::redeem` runs a prepared action only for the exact operation and parameters that were approved, once. Discovery is model-facing now: the harness tool's `actions` action lists matching operations with risk, authorization and whether they exist yet (read-only, forbidden ones never shown). Not built: model-facing `prepare_action` / `execute_action` (the existing harness actions and chat approvals still do the changing). |
| 8 Natural-language permission management | Not built beyond the existing chat approvals (now read by the model, D-169). |
| 9 Profiles and permissions UI | Not built (Emergency Lockdown is a command, `nexdra-host lockdown on|off|status`, person-only). |
| 10 Automatic capability discovery | Partly: see NUCS knowledge store. |
| 11 Full integration | Not done. |

**Emergency Lockdown:** while the `emergency-lockdown` file exists in the state directory (or the flag is set), every running host refuses everything except reading, and nothing can be approved, delegated or auto-acquired. Only the person turns it on or off, with the command; turning it off is listed as forbidden from chat.

| NUCS item | Status |
|---|---|
| Multi-source registry | Done: sources of one kind with different `source_id` coexist (D-170). Stable namespaced ids are not built. |
| Knowledge/reuse store, lifecycle states, schema fingerprints | Done in `runtime/tool_registry/src/knowledge.rs`: discovered / verified / stale / changed / retired, reuse only when verified, fresh and unchanged. Wired into the host catalogue (`capability-knowledge.json`). The fingerprint covers the descriptor (version, summary, tags, dependencies), not the tool's full input schema. The 10 reuse scenarios of the spec were not mapped one by one. |
| Catalogue ingestion and recommendations | Done offline: `ingest.rs` parses and validates a catalogue document; recommendations are searchable and install nothing; `nexdra-host recommend --file`. Fetching a catalogue over the network is not built. |
| MCP protocol client | Deliberately not duplicated: the existing MCP adapter already speaks the protocol over stdio, so a second client in Rust would be a competing system. It stays the one path. HTTP MCP transport is not supported. |

## Action registry: authorization is separate from execution

Every documented operation in `kernel/src/operations.rs` (`DOCS`) has two separate fields:

1. **Authorization / workflow**: how approval happens (a yes in chat, a previewed plan the person approves, person-only, none). Steps such as `plan_create` and `plan_approve` belong here and nowhere else.
2. **Execution handler**: the function that actually does the work, as file and function, or `NOT_IMPLEMENTED` when no such function exists yet. A test checks that each named function exists in its file, that no operation marked implemented says `NOT_IMPLEMENTED`, and that no workflow step is named as a handler.

Line numbers below were read from the code when this was written and will drift; the registry stores only file and function name.

| Operation | 1. Authorization / workflow | 2. Execution handler (file:line, function) |
|---|---|---|
| `memory.list` | none: read-only | `memory/src/lifecycle.rs:885` `Lifecycle::list` |
| `memory.create` | asks in chat; the person's yes allows one write | `memory/src/lifecycle.rs:545` `Lifecycle::propose` |
| `memory.delete_one` | asks in chat; the person's yes allows one forget | `memory/src/lifecycle.rs:873` `Lifecycle::forget` |
| `memory.clear_scope` | asks again each time, naming the scope | `capabilities/memory_tools/src/lib.rs:263` `execute (arm "clear_scope": lists the scope, then Lifecycle::forget per memory)`; the `clear_scope` arm of `execute` is at line 408 |
| `harness.select_model` | asks in chat with the exact change shown; applied only after a yes | `host/src/userconfig.rs:398` `UserConfig::select` |
| `harness.compression` | asks in chat with the exact change shown; applied only after a yes | `host/src/compression_cfg.rs:26` `set` |
| `workspace.create_project` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:905` `Workspace::create_project` |
| `workspace.create_object` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:614` `Workspace::create_object` |
| `workspace.delete` | asks again each time: plan_create previews it, the person approves with plan_approve, then plan_execute runs it | `workspace/src/storage.rs:584` `Workspace::purge_asset (reached from plan_execute through run_step, Step::Purge)` |
| `workspace.trash` | asks in chat; bulk plans (over 5 files) need plan_approve first | `workspace/src/storage.rs:543` `Workspace::trash_asset` |
| `workspace.backup` | registry: asks in chat; the workspace tool itself exposes `backup_snapshot` only as a person action | `workspace/src/backup.rs:228` `Workspace::backup_snapshot` |
| `workspace.sync` | asks again each time; person-only, started from the Sync screen or wos-serve/wos-join, never by the model | `workspace/src/net.rs:394` `sync_with` |
| `memory.inspect` | none: read-only | `memory/src/lifecycle.rs:766` `Lifecycle::get` |
| `memory.stats` | none: read-only | `memory/src/engine.rs:561` `Engine::stats` |
| `memory.update` | asks in chat; the person's yes allows one correction | `memory/src/lifecycle.rs:786` `Lifecycle::correct` |
| `memory.delete_selected` | asks again each time, listing the ids | `capabilities/memory_tools/src/lib.rs:263` `execute (arm "delete_selected": Lifecycle::forget per listed id)`; the `delete_selected` arm of `execute` is at line 374 |
| `memory.erase` | asks again each time; irreversible | `memory/src/engine.rs:303` `Engine::purge` |
| `memory.export` | asks in chat (not reachable from conversation yet; /memory export only) | `memory/src/user_memory.rs:392` `UserMemory::export` |
| `memory.capture_toggle` | asks in chat (not reachable from conversation yet; /memory on or off only) | `memory/src/user_memory.rs:190` `UserMemory::set_enabled_in` |
| `config.change` | asks in chat | `NOT_IMPLEMENTED` |
| `tools.enable_disable` | asks again each time | `NOT_IMPLEMENTED` |
| `skills.install` | asks again each time | `NOT_IMPLEMENTED` |
| `agents.manage` | asks again each time | `NOT_IMPLEMENTED` |
| `updates.apply` | asks again each time | `NOT_IMPLEMENTED` |
| `logs.clear` | asks again each time | `NOT_IMPLEMENTED` |
| `workspace.read` | none: read-only | `workspace/src/lib.rs:697` `Workspace::list (also get, relations)` |
| `workspace.update_object` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:657` `Workspace::update_object` |
| `workspace.link` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:759` `Workspace::link` |
| `workspace.define_type` | asks in chat; the person's yes allows one write | `workspace/src/lib.rs:480` `Workspace::define_type` |
| `workspace.import_file` | asks in chat; only inside folders the person granted | `workspace/src/storage.rs:349` `Workspace::import_file (reference_file for references)` |
| `workspace.restore` | asks again each time; person-only (backup_restore), never the model | `workspace/src/backup.rs:169` `Workspace::backup_restore` |
| `workspace.mode` | asks again each time; person-only (mode_set), never the model | `workspace/src/mode.rs:28` `Workspace::mode_set` |

Notes that the table cannot carry:

- `workspace.delete`: `purge_asset` removes the workspace records (the file object, its revisions and its relations). It does not delete the stored bytes from disk. That is `Workspace::gc_blobs(delete = true)` in `workspace/src/storage.rs`, reached only through the person-only `gc_delete` action. Files that were only referenced are never touched.
- `memory.create`: `Lifecycle::propose` either saves a memory or records a proposal, depending on how explicit the person was; the write itself is the private `commit` in `memory/src/lifecycle.rs`.
- `memory.export` and `memory.capture_toggle` have handlers, but only the `/memory` command reaches them; nothing in conversation does yet.
- `memory.clear_scope` and `memory.delete_selected` have no function of their own: the logic is in the memory tool's `execute`, which calls `Lifecycle::forget` once per memory.
- The registry has no executor that takes an operation id and runs its handler. Each handler is reached through its own tool or command; the registry describes and authorizes, it does not dispatch.
- The six `NOT_IMPLEMENTED` operations (`config.change`, `tools.enable_disable`, `skills.install`, `agents.manage`, `updates.apply`, `logs.clear`) cannot be done from conversation at all today.
