# Features and status

Status vocabulary used in every document of this release:

| Status | Meaning |
|---|---|
| **Implemented** | The code exists and is reachable in a stock build |
| **Tested** | Implemented, and automated tests in this repository exercise it (`scripts/check.sh`) |
| **Experimental** | Implemented and tested, but its behaviour or format is likely to change, or it is opt-in |
| **Partially Implemented** | Some of the specified behaviour exists; the gaps are listed |
| **Planned** | Not implemented; described in [ROADMAP.md](../ROADMAP.md) |
| **Not Available** | Not implemented and not planned for the Alpha |

"Tested" refers to automated tests. Unless stated otherwise those tests run on Linux x86-64, use local mock servers or
scripted models instead of live services, and therefore do **not** prove behaviour against a real provider, device or
terminal. Platform verification is described in [TEST_REPORT.md](../TEST_REPORT.md).

## Summary

| Capability | Status | Notes |
|---|---|---|
| Multi-model support | Tested (mock servers); live use reported for OpenRouter only | §1 |
| Model discovery | Tested (mock) | §1 |
| Model routing and fallback | Tested | §1 |
| Skills system | Tested | §2 |
| Autonomous agents / delegation | Tested (scripted model) | §3 |
| MCP integration | Tested against a mock server only | §4 |
| Hooks system | Tested | §5 |
| Tools system | Tested | §6 |
| Memory management | Tested; retrieval is term overlap | §7 |
| Context management | Tested; token counts are estimates | §7 |
| Permission system, ACS, Traditional, Hybrid | Tested | §8 |
| Dependency manager | Tested (shell level) | §9 |
| CLI and workspace | Tested (emulated and pseudo-terminal) | §10 |
| Event system | Tested | §11 |
| Extension architecture | Tested (fixtures) | §12 |
| Portable and installed modes | Tested (simulated storage) | §13 |
| Bootloader build progress board and menu | Tested (pseudo-terminal, stand-in Cargo); real long builds on Linux only | §13 |
| Diagnostic system | Tested | §14 |
| Configuration system | Tested | §15 |
| Resources (RAL) | Partially Implemented | §16 |
| Unified intent routing (UIRE) | Tested; interpreter opt-in (Experimental) | §17 |
| Rollback and diff | Tested | §18 |
| Crash recovery | Tested | §19 |
| Update system (`nexdra update`) | Required Linux gate passed; Windows informational CI failed on three commits, and the latest apply-time deletion fix awaits a rerun; device platforms not tested for this change | §20 |
| GitHub rate-limit countdown and retry | Tested (header parsing, stored state, a real local HTTP server); not seen against the real GitHub limit | §20 |
| Conversation compaction (`/compact`, automatic at 95% of the model window) | Tested (TypeScript and Rust unit tests; an end-to-end test with a scripted model); summary written by the model, mechanical fallback | §21 |
| Request lifecycle and journal | Tested (unit); compiled for ARM as a check, not run on a device | §22 |
| `{{secret:NAME}}` in shell commands, hidden `nexdra secrets set`, secret values removed from shell output | Tested (unit tests, including values cut across output chunks); the end-to-end shell test is Unix only and ran only in CI; the vault does not open on Windows | SECURITY.md |
| `nexdra create` (draft a skill package, check it) | Tested (unit tests and the real binary on Windows); skills only | COMMANDS.md |
| `nexdra install-github` (feature packages from a trusted GitHub repository) | Tested with real `git` against a local folder (unit tests and the real binary, on Windows); never run against github.com; data-only packages | COMMANDS.md |
| Permission styles (`nexdra acs style`) | Tested (unit tests on Windows, including the audit chain); presets of the policy, not new engine modes | COMMANDS.md |
| Pending requests (`nexdra pending`, `/pending`) | Tested (unit tests, a real-executor test and the commands through the real binary, on Windows); only folder-access requests are queued | COMMANDS.md |
| Explain files and the `nexdra_help` tool | Tested (unit tests, a real-executor test, the check script, on Windows); not run in a real session with a model; pages cover about two dozen features, not all | docs/explain/INDEX.md |
| Resume check for a step that was in flight when a run stopped | Tested (controller unit tests and an agent-loop test with a scripted model, run on Windows); one refusal, not proof | ARCHITECTURE.md |
| `nexdra config encrypt-credentials` (provider keys encrypted at rest) | Opt-in; unit test Unix only, ran in CI; not available on Windows | SECURITY.md |
| `nexdra preset` / `/preset` (permission mode per project) | Tested (unit tests and the command through the real binary on Windows); its effect on a real session was not run | COMMANDS.md |
| `nexdra trust` / `/trust` (trusted GitHub sources) | Tested (unit tests and the real binary on Windows); used by `nexdra install-github` | COMMANDS.md |
| `nexdra doctor` / `/doctor` | Tested (4 unit tests and one run of the built binary on Windows); not run on Linux; does not test live provider connections | COMMANDS.md |
| Provider network guard (`intelligence/nexdra_intel/netguard.py`) | Tested (12 Python tests with real loopback sockets, run on Windows; HTTPS and DNS-rebinding refusal checked by hand once); not run on Linux by the maintainers; provider traffic only | SECURITY.md |
| Managed Terminal: `!command`, `/terminal` sessions, output coordinator, interactive sessions on a pseudo-terminal, capability records (PCC) and enforcement states (ESM) | Tested on Linux only (Rust unit and end-to-end tests with the real binary, a real shell and a real PTY; Node tests with the real host). Interactive sessions are Experimental and read PARTIAL (Python helper, falling back to `script`). The sandbox check and a live Bubblewrap test ran on the Linux test machine. macOS, Windows, Termux and 32-bit ARM: not tested (Termux is detected) | docs/MANAGED_TERMINAL.md |
| Optional sandbox for the `sh` shell tool (`NEXDRA_SANDBOX=auto`, `nexdra sandbox`) | Partially Implemented. Linux/Bubblewrap: unit tests plus a live test that runs where `bwrap` works. macOS/Seatbelt: profile generation and escaping unit-tested, and the live test passed on one GitHub Actions macOS runner (other versions and real toolchains untested). Windows and Android/Termux: none (refused). Off by default | SECURITY.md |
| User-approved access to folders outside the sandbox (`nexdra access`, `request_access`) | Tested (unit tests, a real-executor test with a stand-in approver, command-line tests; on Windows only, where the sandbox itself is unavailable, so a granted folder was never seen through a real sandbox here); the Linux live test covers visibility, read-only and the rest of home staying hidden | SECURITY.md |
| Storage report and retention policy (`nexdra storage`, `/storage`) | Tested (unit tests on Windows; the end-to-end CLI path was smoke-tested once by hand on Windows; not run on Linux) | COMMANDS.md |
| Secret redaction before saving (`kernel/src/redact.rs`, `nexdra redact-saved`) | Partially Implemented: pattern based (unit tests, snapshot and scrub tests); misses secrets with no recognisable shape; not run on Linux or against real transcripts | SECURITY.md |
| Request limits (admission control) | Tested (unit, end-to-end with a scripted model); not run against a real provider | §22a |
| Model registry background refresh and `/models status` | Tested (Python and TypeScript unit tests); not run against live providers by the maintainers | §1 |

## 1. Multi-model support, discovery and routing

- **Description.** Providers are adapters in the Python intelligence module behind one normalised interface: Gemini,
  OpenRouter, OpenAI and any OpenAI-compatible endpoint, Anthropic, Groq, Ollama Cloud, Cloudflare Workers AI (and `custom`).
- **Behaviour.** Streaming, tool calling, image input, usage reporting, `Retry-After` handling, retry and fallback
  (`NEXDRA_FALLBACK_*`). A model registry (`model_registry.json`, locked for concurrent processes) stores tri-state
  capabilities. Discovery lists a provider's models (`/models`, `nexdra models --provider`). The router ranks candidates by
  declared capability, mode and quality tier. Model-assisted ranking of *capability search results* is a separate
  feature, on by default since 0.16.0 (`NEXDRA_MODEL_RANKING=0` or `--no-model-ranking` turns it off).
- **Usage.** `/provider`, `/models`, `/model`; or `NEXDRA_PROVIDER`, `NEXDRA_API_KEY`, `NEXDRA_MODEL`, `NEXDRA_BASE_URL`.
- **Status.** Tested against local mock servers. Live OpenRouter use (discovery, replies, conversation recall) was reported by
  the project owner on Android/Termux; no logs are included. Gemini, Anthropic, OpenAI-compatible, Groq, Ollama Cloud and
  Cloudflare have **not** been run against the live service by the maintainers. Cloudflare publishes no model-list
  endpoint, so discovery may fail there; set the model by hand.
- **Registry refresh (0.15.5).** At start Nexdra reads the registry on disk as it is (offline works) and a detached `nexdra-host models refresh`
  updates it in the background at most every 15 minutes (`NEXDRA_MODELS_REFRESH_MINUTES=0` turns it off). Changes (new models, models no longer
  listed, your selected model gone) are announced once at the next start; the selected model is never changed by a refresh. `/models status`
  shows the state per provider.
- **Limitations.** Router weights are heuristics; quality tiers are user-declared. `scripts/provider_check.py` performs a live
  smoke test with your own key.

## 2. Skills

Text files that explain how to use a capability. A skill never grants permission. Forms: a tool's usage skill
(`skills/<tool>.md`), standalone skills (`<config>/skills/<name>/{skill.json,SKILL.md}`) and skills inside feature packages.
Tools without a valid usage skill cannot be loaded in discovery mode. **Tested.** See
[EXTENDING_NEXDRA.md](EXTENDING_NEXDRA.md).

## 3. Agents and delegation

The main agent loop plus **Agent Cards** (`<config>/agents/<id>/agent.json`) for specialists. Delegation with the `task`
tool runs a child agent under a narrower principal; results follow a contract (evidence, optional required tool use and
expected files verified on disk). Children may ask the user a question (`needs_input`, up to 5, waiting up to 7 days;
encrypted at rest with OpenSSL 3). **Tested with a scripted model; no real model has delegated a task.** Tasks are not
persisted or resumed after a crash; token budgets are per child, not per task tree.

## 4. MCP integration

An extension manifest of type `mcp` declares a server command and the permission categories its tools are assumed to need.
The server is started only by the host after authorisation; tools are discovered, never trusted; each MCP tool needs its own
usage skill to be loadable. **Tested against a mock MCP server only.** No real MCP server was used. Not supported: remote
(HTTP) MCP servers are not documented or tested in this release.

## 5. Hooks

Hooks are extension processes (`pre_tool_use`, `post_tool_use`) that can only **block** a call; they fail closed. Built-in
hooks: `builtin:session-close` and `builtin:secret-in-arguments`. Disabling a hook needs a reason and is audited.
**Tested.** A hook sees the tool input, so a hook extension is trusted with it.

## 6. Tools

Built-in tools (each has a usage skill under `capabilities/*/skills/`):

| Group | Tools |
|---|---|
| Core | `read`, `write`, `shell`, `powershell` (Windows; not tested), artifact tools, `request_capability` (ACS) |
| Developer | `glob`, `grep`, `edit`, `notebook_edit`, `lsp`, `bg_start`/`bg_output`/`bg_wait`/`bg_kill`/`bg_list`, `worktree_create`/`worktree_list`/`worktree_remove`, `workflow` (up to 20 ordered calls under normal checks) |
| Coordination | `task`, `todo_write`, task-list tools, `message_send`/`message_read`/`agent_list`, `team_create`/`team_list`/`team_delete`, `schedule_create`/`schedule_list`/`schedule_delete`/`schedule_due` (records prompts; nothing runs by itself), `push_notification`, `ask_user` |
| Integration | `mcp_list_resources`, `mcp_read_resource` |
| Memory and discovery | memory tools, `discover_capabilities`, `plan` |

Each tool declares its schema and needs; the executor validates input and authorises
every need. The shell tool uses a cleared environment allow-list, bounded output, timeouts and process-group cleanup.
**Tested** (Linux). The shell tool is not tested on Windows and macOS; process-group kill uses `kill`, which is verified on
Linux only.

## 7. Memory and context

Context is assembled under an estimated token budget; memory is a local store searched by term overlap (no stemming,
synonyms or vectors; the index is in RAM). `/context`, `/memory`, `/thinking` are local read-only reports.
**Tested.** Token counts are character-based estimates (about four characters per token); summarisation is extractive, not
model-based.

## 8. Permissions: ACS, Traditional and Hybrid

Per-agent mode (see [MODES.md](MODES.md)). Rules with mandatory reasons, risk tiers, scoped delegations, audit,
configuration integrity checks, capability planning (`acs plan`, `/capabilities`), risk-tier policy ceiling
(`auto_max_risk`). **Tested** (kernel, host and CLI tests including concurrency and revocation races).
Not available: an OS-level sandbox; policy selectors for provider, sensitivity, time and usage limit; natural-language rule
proposals. The plan prediction is keyword analysis, not a model, and can miss or over-predict.

## 9. Dependency manager

`/deps` lists dependencies and what they enable; `/deps install <name>` and `/deps verify <name>` act on them. Implemented in
the Bootstrap/CLI layer. **Tested** in shell tests with simulated environments; real package installation on devices is not
covered by automated tests.

## 10. CLI and workspace

- Classic line interface (REPL, slash commands, history, paste, menu) and the full-screen workspace (default on a terminal):
  conversation view, composer, status bar, optional sidebar, inbox, in-workspace questions, failure workarounds, diff view,
  syntax highlighting of fenced code, opt-in mouse wheel (`NEXDRA_MOUSE=1`), opt-in capability-plan preview
  (`NEXDRA_PLAN_PREVIEW=1`), standard and developer views.
- **Tested** on an emulated screen and a Linux pseudo-terminal. Real terminals other than those used by the project owner
  are not verified; Arabic/right-to-left shaping and emoji are the terminal's responsibility and are not claimed.
- **Not available:** collapsible per-message execution details. Wide-character widths use a hand-written table.

## 11. Event system

Synchronous in-memory bus with subscriber isolation and a loop guard; durable, content-free event log with checksums,
segment rotation and torn-write repair. **Tested**, including a process killed during a write. Event ids are unique per
process; log opening reads every segment (no compaction or retention policy); append flushes to the OS without an `fsync` per
event, so power loss can lose recent events.

## 12. Extension architecture

Extension manifests (`extension.json`), hot load/unload/reload, tool and hook processes over module protocol v1, MCP
declarations, extension capability kinds (`service.<name>`), feature packages with dependency solving, journal and rollback,
local registries with SHA-256 integrity and optional Ed25519 signatures. **Tested with fixtures.** There is no network
registry and no real publisher. Extension processes are not sandboxed beyond a cleared environment and an authorised start.

## 13. Portable and installed modes

Portable: state beside the package. Installed: `scripts/install.sh` or the Bootstrap's "Install on this device" places the
program and creates the `nexdra` command. On limited storage (Android shared storage) the Bootstrap builds into the user's
home and keeps state there. **Tested** with simulated mount tables in `dash` and `bash`. Real-device behaviour is described in
[TEST_REPORT.md](../TEST_REPORT.md).

The Bootloader's build screen is a progress board built on the existing build monitor (status: Implemented, Tested with a stand-in `cargo` on a pseudo-terminal at 80 and 45 columns; the Termux ARM32 terminal itself was not available to the maintainers). It counts source files separately from Cargo packages ("build units"), takes the total from `cargo tree`, never shows a percentage when the total is unknown, never shows 100% before Cargo's exit status and the binary check, and estimates the remaining time only from recorded history or the live rate (otherwise `Calculating...`). It falls back to plain lines when the cursor cannot be moved. The Bootloader menu is redrawn in place (only the `>` row moves).

## 14. Diagnostics

`nexdra --diagnose` / Bootstrap `diagnose` (location, storage, mode, build state), Bootloader `status` (`build-state`,
`build-detail`), `nexdra-recover report`, `<state>/diagnostics.log` (credentials redacted), `NEXDRA_INPUT_DEBUG`,
`nexdra acs audit`, `rules audit`, `/activity`. **Tested.**

## 15. Configuration

`providers.json`, `selection.json`, `credentials.json` (plaintext, owner-only), `network.json`, `rules.json`, `acs.json`,
`features.json`, history, per-agent permission mode; environment overrides. Damaged files are set aside and the last good copy
restored (`nexdra config repair`). **Tested.** Keys in `credentials.json` are not encrypted.

## 16. Resources (RAL)

Registry with integrity checks and audit log, usage specifications, lifecycle gates, capability exposure through the catalogue,
broker, secret vault (`FileVault`, encrypted at rest with OpenSSL), network guard library. **Partially Implemented:** no
adapter ships, so no resource can reach the ACTIVE state in a stock host; verification of external results, AI-generated
adapters, and protection of secrets from other processes of the same user are Not Available.

## 17. Unified intent routing

Deterministic router with handlers for resources, tools, workflows/skills and administration commands; model
interpreter, on by default since 0.16.0 (`NEXDRA_INTENT_MODEL=0` turns it off; **Experimental**, tested with a scripted model only;
a failed answer or one slower than 8 seconds falls back to the deterministic decision). Handlers only propose. Logged by
`/intent` without request text.

## 18. Rollback and diff

Changes made with the write tool are journalled. `/diff` shows a unified diff per file while the file still matches what the
agent wrote; `/rollback` (`nexdra rollback`) restores them and refuses to overwrite later changes. Before each shell command the workspace's files are copied (limits in [problems/FILES.md](problems/FILES.md)); what the command created, changed or deleted is restored by the same rollback. **Tested** (unit and shell-tool integration tests; the integration test was not run on Windows).

## 19. Crash recovery

`nexdra-recover report|sessions|session <state>` needs only the state folder. An interrupted session is **not** resumed;
start a new request. **Tested.**

## Known technical limitations (summary)

- No OS-level isolation by default; permission decisions state `isolation: none`. An optional Bubblewrap sandbox for the `sh` shell tool is described in SECURITY.md.
- Command analysis is a name-based heuristic; path checks have a time-of-check/time-of-use window.
- Secret redaction in audit events is best effort; transcripts can contain secrets that tools returned.
- Protocol v1 has no cancel message: cancelling during a model call stops the model module process (the provider-side call
  may still complete), and a non-streaming request is bounded by its timeout.
- The host has no signal handler (standard library only): a raw SIGINT/SIGTERM ends it without cleanup; the lock is
  replaced on the next start (Linux, through `/proc`).
- Snapshots contain prompts and transcripts by design; there is no retention policy.
- TypeScript runs by Node type stripping; there is no `tsc` type check in the build.
- Child-process environment for the shell tool is an allow-list (`PATH`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`, `HOME`,
  `CARGO_HOME`, `RUSTUP_HOME`, `PREFIX`); a build tool needing another variable will not see it.

Release-level issues are in [ALPHA_RELEASE_NOTES.md](../ALPHA_RELEASE_NOTES.md).

## 20. Update system

`nexdra update` (see [UPDATES.md](UPDATES.md), [architecture/UPDATE_SYSTEM.md](architecture/UPDATE_SYSTEM.md)). **Historical tests from the 0.14.0 update-system run:** the three-way plan rules, add/update/delete, refusal on any edited, deleted or re-moded system file, `--discard-changes`, a tamper-evident record, backup and `rollback`, restore after a write failure, `recover`
after a killed update, unsafe archives (`..`, absolute paths, case collisions, missing `VERSION`), downgrade refusal,
detach/attach, read-only protection, source validation, and a full check/diff/apply cycle against a local mock of the GitHub API with a
token (`update/tests/test_update.py`). **Unified routing and cleanup:** Git checkouts use the Git engine and portable/standalone installs use the snapshot engine. Git updates require a clean checkout and fast-forward. Cleanup removes only verified updater-owned cache entries and complete, sealed snapshots beyond retention; it supports preview, reports exclusions, preserves the successful transaction, and can resume after interruption. Snapshot apply checks estimated free space before writing; rollback verifies sealed metadata and file hashes. Test details and exact commit-level results are in [TEST_REPORT.md](../TEST_REPORT.md) §4d. The first CI run for `dd6a01a6af57aefd20f6b78dfde020273befb232` failed the Linux gate on a Git fixture with no author identity and the Windows job on replacement of read-only `CHANGELOG.md`. Linux CI passed on `8af939eb6c1140f8e33726c738f260064c936a0f`, but its informational Windows job failed deleting a read-only newly installed file during rollback. The Windows job on `9785cf46064c9707f838ec36e83b6d03482df1ca` failed deleting a read-only old file during apply. The current follow-up routes both planned deletion and rollback removal through a Windows-aware helper; Linux tests simulate read-only replace and delete operations. Windows CI for this latest fix is pending. **Manual run:** `check`, `diff`, `apply`, `rollback` and a wrong repository against the real public repository, on Windows (the older update-system run). **Not tested for the unified routing and cleanup change:** Windows after the latest fix, macOS, Android/Termux ARM32 and ARM64, Linux ARM64 device execution, a real private repository, very large snapshots, concurrent use by two processes beyond the lock. **Update mode, post-update health check and two-stage self-update** are unit-tested (marker lifetime, screen, automatic undo on a failed check, reminders, a real hand-over, a failing and a sabotaged new updater). **Implemented and unit-tested with real OpenSSL:** optional Ed25519 signatures and an opt-in start-up notice; no project key is published.
**Not implemented:** scheduled background checks, delta downloads, automatic rebuild and restart.

**GitHub rate limits (0.15.6).** The updater reads `X-RateLimit-Limit/Remaining/Reset` and `Retry-After`, tells a primary limit, a secondary limit, a
rejected token (401), a refused request (403 that is not a rate limit), GitHub server errors and network errors apart, saves the reset time in
`.nexdra-install/rate_limit.json` (survives restarts; expired or damaged state is deleted), adds a 5-second margin, labels a fallback as an estimate
and sends no request during the wait (`update status` shows the time left; `update retry` checks again after it). **Tested:** classification with
valid, missing, invalid and absurd headers, stored state, and a local HTTP server that always answers "rate limited" (the second command sends nothing,
even from a new process) (`update/tests/test_ratelimit.py`). **Not tested:** the real GitHub limit, Termux. **Not implemented:** a background timer
(the retry happens when a command runs after the reset time) and a ticking countdown on screen.

## 21. Conversation compaction

`/compact` replaces everything older than the last two exchanges of the saved conversation by one summary message. The summary is **written by the
model**: `nexdra-host compact --summarize` makes one separate request resumed on the conversation (so the model sees all of it; the context budget for
that request follows the model's window), with no tools, no plan, no memory lookup, no memory archive and no curator, and without recording or clearing
an unfinished task. The older messages are then replaced by the model's text (at most 12,000 characters; the request itself is not kept) and the next
request continues from the new session. The interface (`interfaces/cli_typescript/compact.ts`) also does this before a request when the saved
conversation has reached 95% of the selected model's context window (from the model registry; 16,000 tokens if the window is unknown).
`/compact auto <1-100>|off|on` and `NEXDRA_COMPACT_PERCENT` / `NEXDRA_COMPACT_AT_TOKENS` control it. If the model request fails or returns
nothing usable, a mechanical summary (shortened questions and answers, no model call) is used and the message says so. It never touches memory, files
or settings, and a later compaction carries the earlier summary forward as part of the conversation it summarises.
**Tested:** the decision logic and messages (`interfaces/cli_typescript/test/compact.test.ts`), the summary logic (Rust unit tests), and an end-to-end
test with the real host and a scripted model (`host/tests/compact_e2e.rs`: the summary is the model's text, the request itself is not kept, the latest
exchange is kept word for word, nothing is requested below the limit). **Not tested:** a real provider, the failure fallback of the host with a failing
model (the wording is tested), very long conversations. **Limits:** it costs tokens (the whole conversation is sent once); a model's summary can omit
or distort details, and details of old messages are lost; the size is the character-based estimate of §7 and covers the saved conversation only; each
request is also trimmed by the agent's own context budget.

## 22. Request lifecycle and journal

Every request moves through recorded states (accepted, running, finished, failed, cancelled, ...) in a durable journal (`host/src/request_track.rs`
using `runtime/request_manager`). A request that was running when Nexdra stopped is reported at the next start and is never run again by itself,
because its tools may already have had effects. The scheduler (a queue with a limit on how many requests run at once, default 1) is used by `nexdra-host serve`; admission control (rate and concurrency permits) of the same crate is used for model calls **when a limit is set** (`nexdra limits`; nothing is limited by default): see §22a.
**Tested** in unit tests; compiled for ARM as a check; not run on a device.

## 22a. Request limits (admission control)

`nexdra limits` / `/limits` (`limits.json`, see [CONFIGURATION.md](CONFIGURATION.md) §3a). When a limit is set, `host/src/admission.rs` puts the admission
controller of `runtime/request_manager` in front of the model: each model call takes a one-use permit for its provider and holds it until the call
returns; a reached limit makes the call wait up to `max_wait_s`, then fail with a retryable error that names the scope and the time of the next free
slot. Rate windows are saved to `<state>/requests/admission.json` and restored by the next process, crediting the time that passed; when the clock cannot be
trusted the quota is not reset. **Tested** (Rust unit tests with a fake and a real clock, parallel callers, cancellation, restart restore; end-to-end tests with the
real host binary and a scripted model across separate processes; CLI tests). **Not tested:** a real provider, a limit hit by a real provider's own rate limit
(that is a different mechanism: the module's `Retry-After` handling). **Limits:** the unit is one model call (the module's same-provider retries and its fallback to
another model are not admitted separately); with no selected model only the global limits apply; concurrency is counted inside one process, so two terminal requests
running at the same moment do not see each other (the rate window is shared); a provider is also its account.
