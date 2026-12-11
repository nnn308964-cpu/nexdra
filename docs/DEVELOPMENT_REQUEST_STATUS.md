# Development request of 2026-12-04 to 2026-12-09: status per item

The owner's development request (Agent Workspace, touch scrolling, execution and network capabilities, live execution, permission control, paste and
attachments, the Gemini signature bug, natural-language management and the core evolution, the SDK, and NACL) is answered here item by item. A row is
**Done** only when a test named in it shows it; **Partial** says what is missing; **Open** is not started. Updated with every release; written against 0.20.0.

## Bugs

| Item | State | What and where |
|---|---|---|
| Touch scrolling recalls command history (Termux) | **Partial: not verified on a phone** | Cause found in Termux's source: on the alternate screen a swipe is sent as Up/Down arrow keys. Now Up/Down scroll the conversation on Termux through a smooth controller (`ui/scroll.ts`), history is Ctrl+P/N (`NEXDRA_ARROWS`). `/scroll test` shows what a device really sends. Tests: `scroller.test.ts`, `scrolling.test.ts`, `workspace.test.ts`. |
| Pasting submits the message | **Done** | Text with a newline in one read is a paste and is never submitted (`keys.ts`, `scrolling.test.ts`); pty drivers send Enter separately. |
| Long text pasted | **Done** | Over 8,000 characters (`NEXDRA_ATTACH_THRESHOLD`) it becomes an attachment saved exactly, read by the agent through `read_attachment` in pieces (`attachments.test.ts`, `attachment_tool.rs`). Missing: a command to list or delete attachments, images and binary files. |
| Gemini `thought_signature` lost | **Done in mocks, not run live** | The signature travels with its call through the whole round trip and the saved transcript (`provider_meta`; `test_providers.py`, `agent.rs` test). |

## Agent Workspace

| Item | State |
|---|---|
| Workspace identity, registry, persistence across restarts and updates | **Done** (`workspace_mgr.rs`, `cli.test.ts`) |
| File ownership (system, user, agent, external) from reliable metadata | **Done**: agent/user from the rollback journal, system from `update/ownership.json`, external by location (`workspace explain`) |
| System files protected from the agent, authorised only by the person | **Done** (permission engine write guard, `--allow-system-edit`); not covered: a shell command that writes through a script the analysis cannot see |
| `/workspace` status, list, files, explain, clean, switch | **Done** (`clean` removes only the agent's own files in `.nexdra/scratch`) |
| Conversation reopens its workspace | **Done** (`/resume`) |
| Separate conversation workspaces with `files/artifacts/temp` folders | **Partial**: every conversation has its own project folder outside the state folder (`~/nexdra-projects`, restored on reopening, deleted with the conversation only when Nexdra made it); no fixed `files/artifacts/temp` subfolders inside it |
| Subagents with explicit workspace assignment, concurrent-write conflict handling | **Open** |

## Execution and network capabilities

| Item | State |
|---|---|
| Verify a local service (process, port, HTTP, content), loopback only, bounded | **Done** (`verify_service`, tested against real local servers) |
| Honest end states `COMPLETED_VERIFIED`, `COMPLETED_UNVERIFIED`, `PARTIALLY_COMPLETED`, `FAILED`, `CANCELLED` | **Done** (`completion_state`) |
| Separate capability for external network with domain/port policy, redirect validation, audit | **Partial**: the provider traffic guard and the sandbox network switch exist; a per-destination policy for agent HTTP does not |
| IPv6 loopback test, Termux ARM32 and Windows runs of the tool | **Open** |

## Live execution interface

| Item | State |
|---|---|
| Model-authored plan shown before work, step status, tool activity, three detail levels (`/view`) | **Done earlier** (plan gate, activity monitor, narration); this work added readable output for every command |
| Model narration between steps; streaming | **Done earlier**; whether a model narrates is up to the model |
| Dynamic plan revisions visible | **Done earlier** (plan revisions) |

## Permission control

| Item | State |
|---|---|
| One decision engine for commands, chat, ACS, Traditional, Hybrid | **Done earlier** (the permission engine); nothing new competes with it |
| Session delegation in ordinary language (Arabic and English), bounded, logged, revocable | **Done** (`delegation.ts`, `delegationRequest`, audit file) |
| Interactive approval requests during work, once/session scopes | **Done earlier** (approval prompt with session scope) |
| Replying "allow once / for this session" in free text to a prompt | **Open** (the prompt keeps its keys) |
| A unified `/access ...` command family | **Not built on purpose**: `/acs`, `/rules`, `/allow`, `/mode`, `/access` (sandbox folders) already cover it |
| Delegation to subagents with cascading revocation; cancelling a running command when a grant is withdrawn | **Open** |

## Core evolution

| Item | State |
|---|---|
| Persistent behavioral rules (global, project, task, conversation), precedence, conflicts, undo | **Done** (`nexdra behavior`, `manage_behavior`) |
| Natural-language Harness control: inquiries and changes, verified | **Partial** (`harness` tool: status, tools, diagnose, select model, compression; each change needs a yes and is read back). Open: refresh registries, enable/disable tools, restart runtime |
| Memory management in conversation | **Done earlier** (the memory tool); rules and memory are kept apart |
| Model capability adaptation | **Partial, earlier**: declared tool calling and a prompt-based fallback for models without it exist; capability discovery and automatic adaptation do not |
| Environment resilience | **Partial, earlier**: retries, network tuning, checkpoints and resume, honest failure reports |
| Script-based execution | **Partial**: the model chooses scripts when they fit (prompt guidance) and runs them through the same shell tool, with the same permissions, journal and output handling; no separate runner or parallel execution |
| Artifact manager | **Partial**: created files are tracked with owner, listed (`workspace files`), diffed (`/diff`) and undone (`rollback`); the web interface lists a conversation's project files, previews text, Markdown and HTML (HTML in a script-free sandboxed frame) and exports a ZIP (`bridge.test.ts`). No images preview, and no versions as such |
| User adaptation | **Partial**: behavioral rules, preferences (view, narration) and attachments settings; no learning from repeated behaviour (deliberately: nothing is inferred as a permanent rule) |
| Independent critical reasoning | **Done earlier in the prompt** (calibration, disagreement once with reasons, no sycophancy); it is the model's behaviour and cannot be enforced |

## SDK

| Item | State |
|---|---|
| Written, versioned contract | **Done** (`protocols/serve-protocol.v2.md`) |
| TypeScript client, a second interface on the same Core | **Done** (`nexdra_client.ts`, `sdk.test.ts` against the real host) |
| Python client | **Done** (`protocols/sdk/python/nexdra_client.py`, tested against the real host) |
| Rust client | **Done** (`protocols/sdk/rust`, crate `nexdra-client`, `host/tests/rust_client_e2e.rs` against the real host) |
| HTTP + Server-Sent Events, WebSocket, authentication (bearer token, loopback only), event replay | **Done** (`nexdra_bridge.ts`; `bridge.test.ts`: token, origin, replay with `Last-Event-ID`, WebSocket with the token in the subprotocol and replay with `subscribe`) |
| In-process transport | **Open** (a client in the same process as the Core would need the Core as a library; the host is a separate program by design) |
| UI component library | **Partial**: the web interface (`protocols/sdk/web`) has its small pieces (safe Markdown, i18n, dialogs, approvals) as plain modules, but no separately published component set |

## NACL (compression)

| Item | State |
|---|---|
| Keep long tool results whole; safe shortening of command output with errors protected and verified; retrieval | **Done** (`nacl.rs`, `retrieve_output`, tests) |
| Switch and totals | **Done** (`nexdra compression`) |
| Input and history compression, semantic compression, prompt-cache ordering, tokenizer-aware counting, budget manager, security layer for untrusted content, self-learning, benchmark lab, a measured token saving | **Open**; no token saving is claimed |
