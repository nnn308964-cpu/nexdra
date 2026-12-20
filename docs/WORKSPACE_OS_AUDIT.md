# Workspace OS: Phase 0 audit (reuse map)

Audit for `Nexdra_Workspace_OS_Engineering_Specification_v1.11.md`. The version is the one in the `VERSION` file. Written before any Workspace OS code.

## What already exists and what Workspace OS does with it
| Need (spec) | Existing code | Decision |
|---|---|---|
| Durable, versioned, atomic records; stable ids; journal; verify; purge (BN-01, 5, 9.1) | `memory/` engine: journal, catalog, `put_batch` (all-or-none), versions, `expect_ver`, `verify`, snapshots of the store | **Reuse as the persistence layer.** Workspace OS opens its own engine directory (`<state>/workspace-os/`), so its records never mix with memory scopes. No second database. |
| Typed relationships, bounded traversal (BN-07) | `memory/src/graph.rs` (`rel` records, adjacency, `traverse`, `neighbors`) | **Reuse.** Workspace OS adds endpoint/type/cycle validation in front of it. |
| Lexical search, filters (BN-11) | `memory/src/hybrid.rs`, lexical index (kinds are filterable) | **Reuse** (search wiring is a later slice). |
| Task list (BN-06 tasks) | `capabilities/dev_tools/src/tasks.rs` (`task_*`), `orchestration` (task, delegate, todo) | **Reuse.** Workspace OS stores a *task reference* (id + status snapshot), never a second task system. `todo_write` stays per-run. |
| Resources and secrets (BN-06 resources) | `runtime/resources` (registry, `FileVault`, broker) | **Reuse.** A Workspace resource object holds a `secret_ref` only. |
| Event log (BN-14, 15) | `kernel/src/event*.rs`, `state/src/event_log.rs`; engine versions + audit records | Workspace mutations write an *audit event record in the same atomic batch* as the change; the kernel bus is not duplicated. |
| Permissions, approvals (BN-15) | `kernel/src/permissions.rs`, ACS, conversational approvals (`pending.rs`, `operations.rs`) | **Reuse and extend.** Workspace operations are registered as operations (risk, authorization mode); deletion/bulk ask every time. |
| Workspace folder identity and file provenance | `host/src/workspace_mgr.rs` (registry of folders an agent works in) | Different concern (which folder a coding agent works in). Kept; Workspace OS does not replace it. |
| Scheduler | `schedule_*` tools only *record* what is due; no daemon | Watcher runs on events and on startup/refresh; **no background execution is claimed.** |
| Sync (BN-17, 18) | Nothing for workspace data. The only network code is the bridge/serve (loopback) and RAL netguard | **Gap, to be built** (change journal, protocol, one real transport). Not in this slice. |
| UI | Web UI (`protocols/sdk/web`), Workspace TUI, CLI | Extend, later slice. |

## Duplicate risks found and how they are avoided
- A second store: avoided (same engine, own directory). A second task system: avoided (task references). A second permission/approval system: avoided. A second event store: avoided (audit records live in the engine journal, same atomic batch).
- Two senses of "workspace": `workspace_mgr.rs` (agent working folder) versus Workspace OS (the user's knowledge/project space). Named differently in code (`nexdra-workspace` crate, `workspace-os` state folder).

## Decisions (see DECISIONS.md D-164)
Ids are random-hex with a type prefix, never paths. Objects share one logical shape (type, fields validated against a versioned schema, provenance label, tags, optional project). Custom types are schema records, not code. Every mutation is one `put_batch` of the change plus its audit event, then read back. An intent resolver decides create-versus-use-existing before any plan exists.

## Not in this slice (stated up front)
Storage providers and file operations, search wiring, memory/context packages, portfolio and watcher, sync, backup/restore, UI, and the conversational tool. The foundation, relationship rules, design validation and the Intent and Context Resolver come first because everything else depends on them.
