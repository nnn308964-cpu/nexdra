# Architecture

This document describes how Nexdra (Alpha) is built. The approved baseline specification is
[docs/architecture/NEXDRA_SPEC_V1.md](docs/architecture/NEXDRA_SPEC_V1.md); design decisions are recorded in
[DECISIONS.md](DECISIONS.md). Feature status is in [docs/FEATURES.md](docs/FEATURES.md).

## 1. Principles

1. **One authority per responsibility.** Rust owns the kernel, permissions, tools, state, agent loop, orchestration and the
   host. Python owns providers, model discovery, routing and prompts. TypeScript owns the user interface. Shell scripts own
   bootstrapping and building.
2. **The model never decides permissions.** Every tool call is authorised by one engine; default is deny.
3. **Control plane and data plane are separate.** Events and protocol messages carry decisions and references; bulk data
   (command output, file bodies) is stored as artifacts and referenced.
4. **Events are content-free.** Events record what happened, not what was said; model text travels on a separate path to the
   screen only.
5. **Dependency direction is downward only**, and tests enforce it (`kernel/tests/architecture.rs`): kernel ← tool runtime ←
   tools and loop ← orchestration and host. OS-specific code lives only in `kernel/src/platform.rs`; process spawning must
   be authorised.

## 2. Components

```mermaid
flowchart TB
  subgraph Presentation
    CLI[interfaces/cli_typescript<br/>workspace TUI, REPL, nexdra run]
  end
  subgraph Host["host (Rust)"]
    SES[session.rs]
    ADM[admin commands<br/>acs, rules, features, hooks, resource]
    UIRE[UIRE router + handlers]
  end
  subgraph Runtime
    AL[runtime/agent_loop]
    TR[runtime/tool_registry<br/>executor, Catalog]
    RAL[runtime/resources]
  end
  subgraph Capabilities
    BT[builtin_tools]
    EXT[extensions + hooks]
    FEAT[features + registries]
    MT[memory_tools]
    MCP[mcp adapter - Python]
  end
  ORC[orchestration<br/>tasks, sub-agents]
  ST[state<br/>event log, snapshots, memory]
  K[kernel<br/>JSON, event bus, permissions, ACS, protocol, platform]
  INT[intelligence - Python<br/>providers, registry, router, prompts]
  CLI --> SES
  SES --> AL --> TR --> K
  AL -->|protocol v1| INT
  TR --> BT & EXT & MT & MCP
  SES --> ORC & ST & UIRE & ADM
  UIRE --> RAL & TR
  FEAT --> TR
```

| Path | Responsibility |
|---|---|
| `kernel/` | JSON, event bus, identity and configuration, module protocol and process host, **permission engine**, **ACS** (`acs.rs`, `acs_plan.rs`), artifacts, OpenSSL-backed sealing and signing (`ossl.rs`), platform adapter |
| `runtime/tool_registry/` | Tool contract, schema validation, authorising executor, scheduler, **Catalog** (discovery and ranking of tools, skills, workflows, agents, hooks) |
| `runtime/agent_loop/` | The agent loop over a JSON `ModelClient`, context assembly, plan gate, model-assisted ranker, completion guard |
| `runtime/resources/` | Resource Abstraction Layer (RAL): resources, usage specifications, secrets by alias, network guard library |
| `runtime/uire/` | Unified Intent routing: intent contract, deterministic router, handler and interpreter traits |
| `runtime/request_manager/` | Partially implemented library (contracts, lifecycle states, admission control, clock); the lifecycle state machine and a durable journal are used by the host for every request (`host/src/request_track.rs`, since 0.15.5); the scheduler is used by `nexdra-host serve` (default: one request at a time, the rest wait in a queue); admission control is used for model calls when the person sets a limit (`host/src/admission.rs`, `nexdra limits`; [REQUEST_RUNTIME.md](docs/architecture/REQUEST_RUNTIME.md)) |
| `capabilities/builtin_tools/` | Read, write, shell, artifact tools; rollback journal; diff |
| `capabilities/extensions/` | Extension manifests, hooks, skills, MCP declarations |
| `capabilities/features/` | Feature packages (data only), journalled store, signed local registries |
| `capabilities/memory_tools/`, `memory/` | Memory tools and memory backend |
| `capabilities/dev_tools/` | Developer-facing tools |
| `orchestration/` | Tasks, sub-agent delegation by Agent Card, multi-turn children with a sealed waiting store |
| `state/` | Checksummed append-only event log, atomic snapshots, recovery, context budgeting |
| `host/` | `nexdra-host` and `nexdra-recover` binaries, session runner, built-in hooks, admin commands |
| `intelligence/` | Python module: providers, registry, discovery, router, prompts |
| `interfaces/cli_typescript/` | `nexdra` command, workspace TUI, REPL, history, design tokens |
| `bootstrap/`, `bootloader/` | POSIX shell Bootstrap (detect, choose mode, prepare storage) and Bootloader (build, repair, start, restore) |
| `protocols/` | Wire contracts, SDKs (Python, TypeScript), conformance vectors |
| `design/` | Design tokens generating marked blocks in shell and TypeScript |

## 3. Bootstrap, Bootloader and Runtime

```mermaid
sequenceDiagram
  participant U as User
  participant S as START-NEXDRA-UNIX.sh / nexdra (Bootstrap)
  participant B as Bootloader (boot.sh, ops.sh)
  participant R as nexdra-host (Runtime)
  U->>S: sh nexdra
  S->>S: detect platform, storage, mode (portable / installed)
  S->>S: limited storage? choose build location
  S->>B: hand over with project id and control dir
  B->>B: build state: not-built, corrupted, incompatible, stale, changed, unverified, ok
  B->>B: build / repair when needed (cargo build, record build.meta)
  B->>R: start (CLI → nexdra-host)
  R-->>U: workspace or classic interface
```

- The **Bootstrap** (`bootstrap/posix`) detects the platform, finds where the project lives and whether storage can run
  programs (Android shared storage is mounted *noexec*, cannot lock files and has no symlinks), chooses portable or
  installed mode, and prepares a build location in the user's home when storage is limited.
- The **Bootloader** (`bootloader/posix`) validates the build record (`build.meta`: version, OS, architecture, SHA-256 of the
  host binary) and reports one of: `not-built`, `corrupted`, `incompatible`, `stale`, `changed`, `unverified`, `ok`. Its menu
  offers Build, Repair or Start according to that state. It also provides `repair`, `rebuild`, `status` and restore.
- The **Runtime** is `nexdra-host` (Rust) driven by the TypeScript CLI. The contract between Bootloader and Runtime is in
  [docs/contracts/bootloader-runtime-protocol.v1.md](docs/contracts/bootloader-runtime-protocol.v1.md).

## 4. Request lifecycle

```mermaid
sequenceDiagram
  participant C as CLI
  participant H as host session
  participant U as UIRE router
  participant A as Agent loop
  participant M as Model (via Python module)
  participant X as Executor
  participant P as Permission engine
  C->>H: request (prompt, workspace, options)
  H->>U: route(prompt)  [proposal only]
  H->>A: run
  loop until final answer or limit
    A->>M: generate(context, tools)
    M-->>A: text and tool calls
    A->>X: tool call
    X->>P: authorise each need
    P-->>X: allow / ask / deny (reason, risk)
    X-->>A: result (or artifact reference)
  end
  A-->>H: result, final text, usage
  H-->>C: JSON Lines (events, deltas, plan, approvals, result)
```

1. The CLI starts `nexdra-host run` and reads **JSON Lines** (`event`, `delta`, `plan`, `approval_request`, `warning`,
   `result`); the contract is in [docs/contracts/README.md](docs/contracts/README.md).
2. The host builds the session: configuration, provider module, tool set (by default only `discover_capabilities` and
   `plan`; others are discovered and loaded on demand, `--all-tools` offers everything), permission mode, rules, ACS state.
3. **UIRE** routes the request deterministically (optionally with a model proposal): it never executes or grants anything;
   the request still goes to the model.
4. The **agent loop** assembles context under a token budget, calls the model, validates tool-call arguments against
   schemas, and executes through the authorising executor. A **plan gate** refuses any change until a valid plan exists.
5. A **completion guard** ensures a run ends with a final answer, or an explicit, coded reason (`RUN-001`, `RUN-002`).
6. The session writes content-free events to the log and a snapshot, then emits the `result` line.

## 5. Layers and events

The event bus (`kernel/src/event_bus.rs`) is synchronous and in-memory; events have an envelope
([protocols/event-envelope.v1.md](protocols/event-envelope.v1.md)) with a type, source, correlation id and a payload. The
host persists them to the checksummed event log (`state/`). Subscribers are isolated (a failing subscriber cannot stop
others) and a loop guard prevents recursive publication. Event types include `tool.*`, `permission.*`, `agent.*`, `task.*`,
`catalog.*`, `acs.*`. Unknown event types must be ignored by readers.

## 6. Resource management

- **Artifacts** (`kernel`): bulk output is stored under a session-scoped artifact store with TTL and size limits and
  referenced as `artifact://session/…`.
- **Resources (RAL)** (`runtime/resources`): a *resource* is something external (mailbox, repository, API). It has a usage
  specification, secrets referenced by alias (never shown), and states (register, inspect, usage, advance, activate,
  disable, revoke). **No adapter ships**, so a resource can be registered and specified but not used. `netguard.rs` is a
  library for future adapters (SSRF and redirect rules) and is not called by anything yet.
- **Locks**: one host per state directory (`LOCK` with PID check); the model registry uses file locking.

## 7. Skills, workflows, agents and discovery

The **Catalog** (`runtime/tool_registry/src/catalog.rs`) is the single discovery surface. Sources register capabilities of
kind `tool`, `skill`, `workflow`, `agent`, `hook` with an id, summary, status and requirements. The agent starts with
`discover_capabilities`, searches, then loads one capability at a time; a tool loads together with its usage *skill* (text;
a skill never grants permission). Ranking is deterministic and is refined by a model by default (`NEXDRA_MODEL_RANKING=0`
turns it off), which can only reorder; a failed or slow answer keeps the deterministic order. See [docs/EXTENDING_NEXDRA.md](docs/EXTENDING_NEXDRA.md).

**Agents**: the main agent can delegate to specialists described by **Agent Cards** (`agent.json`). A child runs a full agent
loop under a narrower derived principal and a tool allow-list, and returns a result contract. A child needing an answer
returns `needs_input`; waiting conversations are encrypted (OpenSSL 3) in `<state>/tasks`.

## 8. Model discovery and routing

The Python module (`intelligence/`) exposes `generate`, discovery, and ranking over protocol v1. Providers are adapters
(Gemini, OpenRouter, OpenAI-compatible, Anthropic, Cloudflare). The **registry** stores models with tri-state capabilities
and is shared safely between processes. The **router** ranks candidates by declared capability, mode and quality tiers and
falls back on failure. Network behaviour (idle timeout, retries, partial-text continuation, non-stream fallback) is tuned by
`network.json`. Provider keys are never written to events or logs.

## 9. Memory and context

- **Context** (`state/src/context.rs`): requests are assembled under an estimated token budget (default 24 000, minimum
  500; `--context-tokens`, `NEXDRA_CONTEXT_TOKENS`). Oldest middle parts are summarised or dropped; the start and the newest
  request are always kept; the saved conversation is never trimmed.
- **Memory** (`memory/`, `capabilities/memory_tools`): a local store with term-overlap search; `/memory` and `/thinking`
  are local read-only reports ([docs/TRANSPARENCY_COMMANDS.md](docs/TRANSPARENCY_COMMANDS.md)).

## 10. Permission and security architecture

```mermaid
flowchart TD
  T[Tool request] --> V[Schema validation]
  V --> N[Needs derived from validated input<br/>category, path, command, network]
  N --> D{Mode}
  D -->|traditional| TR[Categories, mode dynamic/ask/read, rules]
  D -->|acs| AC[Baseline READ + scoped delegations within policy]
  D -->|hybrid| BO[Both must allow; a denial in either wins]
  TR & AC & BO --> R[Rules: DENY wins, then priority, specificity, restriction]
  R --> O{Outcome}
  O -->|allow| E[Execute with resolved paths only]
  O -->|ask| Q[Approval request: reason and risk]
  O -->|deny| X[Refuse, audit]
```

- **Categories**: Read, Write, Execute, Network, Delete, Install, AccessSecret (`ACCESS_SECRET`), ExternalSideEffect, Administration (AccessSecret and Administration
  are never delegable).
- **Risk tiers** GREEN, YELLOW, RED, CRITICAL are computed deterministically.
- **ACS** (`kernel/src/acs.rs`): a Read baseline plus scoped, expiring, revocable delegations with usage limits, parent
  propagation and a hash-chained audit. Policy keys include `auto_delegation`, `temporary_capabilities`,
  `auto_categories` and `auto_max_risk` (default YELLOW). `nexdra acs plan --task …` predicts which capabilities a task will
  need and how each would be handled; it grants nothing.
- **Decision order** is fixed so that later stages can only make an answer stricter: see
  [docs/architecture/DECISION_ORDER.md](docs/architecture/DECISION_ORDER.md) and [docs/architecture/ACS.md](docs/architecture/ACS.md).
- Details and limits: [SECURITY.md](SECURITY.md).

## 11. External integrations

| Integration | Mechanism | Status |
|---|---|---|
| Model providers | Python adapters over HTTPS | Implemented; see [docs/FEATURES.md](docs/FEATURES.md) for what ran live |
| MCP servers | Declared in an extension manifest (`mcp`), started by the host after approval | Tested against a mock server |
| Extensions | Child processes speaking module protocol v1 | Implemented, tested with fixtures |
| OpenSSL 3 | System command-line tool | Optional |
| Resources (RAL) | Adapters | No adapter ships |

## 12. Interface layer

`interfaces/cli_typescript` renders events and relays approvals; it cannot grant anything. The workspace (`ui/`) is the
default on a terminal that supports it, with the classic REPL one switch away (`nexdra classic`); it falls back by itself on
a terminal it cannot use. Design tokens in `design/tokens.json` generate the colour blocks of the shell and TypeScript
sources, and `scripts/check.sh` fails if they drift.

### 12.1 One host per state folder, many interfaces

Every interface is a client of one authoritative `nexdra-host serve` per state folder, which alone writes the request journal. A small owner process
(`protocols/sdk/typescript/nexdra_hostd.ts`, Node built-ins only) starts that host the first time any interface needs it, proves readiness with `ping`/`pong`,
and lets the terminal, the web bridge and SDK programs attach over loopback with a token. Starting is serialised, so simultaneous first starts give one host.
Closing an interface never stops the host or a running request. Protocol details: `protocols/serve-protocol.v2.md`; decision: D-194 in `DECISIONS.md`.
Defence in depth stays: the host holds `SERVE.LOCK`, and a damaged journal is set aside instead of locking the host out (`host/src/journal_open.rs`).

## 13. Intent routing (UIRE)

`runtime/uire` defines the intent contract (strictly parsed, schema version 1) and a router. Handlers are trusted code that
resolve candidates from existing subsystems: RAL resources, the capability catalogue (tools; workflows and skills) and the
administration commands. A model interpreter (on by default; `NEXDRA_INTENT_MODEL=0` turns it off) may only *propose*; a proposal is validated
and resolved by the handlers, and any failure falls back to deterministic routing. Decisions are logged without request text
(`/intent`).

## 14. Update system

`update/nexdra_update.py` updates the harness from a GitHub repository without git. It records a SHA-256 for every *system* file it
installed and, on each update, compares three versions of every file: installed (base), on disk (local) and upstream (remote). A file
changed only upstream is added, replaced or deleted; a file changed or deleted here (whether or not upstream touched it) **refuses the whole update**, naming the files and the ways out, unless the user
chooses `--discard-changes` (backed up first). Ownership is explicit (`update/ownership.json`): system files are managed, while user zones
(`local/`, `.nexdra-portable/`, `target/`) and everything outside the install folder (configuration and data directories, workspaces)
are never touched. Updates are staged, backed up before any change, journaled, and reversible (`rollback`, `recover`). The source
repository is a user setting (`update.json` in the configuration directory), so a fork can be followed. Details:
[docs/architecture/UPDATE_SYSTEM.md](docs/architecture/UPDATE_SYSTEM.md); user guide: [docs/UPDATES.md](docs/UPDATES.md).
