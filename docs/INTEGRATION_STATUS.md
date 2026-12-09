# Integration request of 2026-12-06: status per item

The owner's request "complete the Nexdra wiring" (written against 0.15.9, commit 9acbf0c) lists many items. This page records, for every
acceptance criterion, what was done, in which release, and what is still open with its dependency. It is a working document: update a row
when its state changes, and never mark a row done without the test that shows it.

Status words: **Done** (implemented and covered by an automated test named in the row), **Partial** (part of the row is done; the rest is
named), **Open** (not started), **Blocked** (cannot be done safely before another row; the blocker is named).

## Done in 0.16.0

| Criterion | What was done | Tests |
|---|---|---|
| A new install runs tool ranking and intent understanding with no setup | Both are on by default; `NEXDRA_MODEL_ASSIST=0`, `NEXDRA_MODEL_RANKING=0`, `NEXDRA_INTENT_MODEL=0`, `--no-model-ranking`, `--no-model-assist` turn them off. A one-time notice (per state directory) says what is sent to the provider and that cost and latency can grow | `host/src/model_assist.rs` unit tests; `host/tests/host.rs` `model_assisted_ranking_is_on_by_default_through_the_real_host_and_can_be_turned_off` |
| A model failure does not stop the system | Unchanged mechanism, shorter wait: a failed or slow intent answer (8 s, was 20 s) falls back to the deterministic router; ranking keeps the deterministic order on failure or after 10 s | existing `intent_model.rs` and ranker tests |
| `/mcp ge`, `/adapters ge` after the space list that command's items starting with `ge` | `menu.ts` (`argContext`, `filterArgs`, `menuEntries`), `complete.ts` (one registered source per command), both interfaces | `interfaces/cli_typescript/test/complete.test.ts` (logic, sources, emulated terminal) |
| A new tool, skill, adapter or MCP server appears in completion with no setup | Sources read the live registries: `nexdra-host complete --kind tools|workflows|hooks|adapters`, the extension manager for MCP servers and skills | `host/src/complete.rs` tests; `complete.test.ts` |
| `/adapters` lists, shows, adds and edits from the interface | `nexdra-host adapters list|show|add|edit|remove`; `/adapters` asks step by step, previews, saves only after confirmation with a reason; audit log in `<config>/adapters/audit.jsonl` | `host/src/adapters_admin.rs` tests |
| Releases page with zip and checksums, published by a workflow on a tag | `.github/workflows/release.yml` (tag must equal `release.conf`; runs only in the official repository; marks alpha as pre-release; states "unsigned" and "no sandbox") | The workflow has **not run yet**: it runs when the owner pushes the tag |
| One install command from GitHub that checks the checksum before anything runs (Linux, Termux) | `scripts/get-nexdra.sh` (POSIX sh; refuses a mismatched or unlisted archive; never runs what it downloaded) | `scripts/test_get_nexdra.py` (good, tampered, unlisted, existing directory) on Linux; **not run on Termux** |
| README starts with the problem sentence; each main feature is paired with its problem and its limit | README rewritten; "Key capabilities" became "Problems it solves" (three columns); Philosophy follows it | review only |
| A short page per problem in docs, English only | `docs/problems/` (seven pages) | review only |
| The official repository is named as the only one in README, SECURITY and the release text; unofficial update sources are flagged | README, SECURITY.md, release workflow text; `nexdra update status` prints `UNOFFICIAL SOURCE` when the source differs from `release.conf` | `update/tests/test_update.py` `OfficialSource` |

## Done after 0.16.0 (not yet in a release)

| Criterion | What was done | Tests |
|---|---|---|
| Admission control in the host: limits per provider and overall on requests, concurrency and rate | `host/src/admission.rs` puts the `request_manager` admission controller in front of every model call (agent, delegated agents, ranking, intent, compaction); `host/src/limits.rs` and `nexdra limits` / `/limits` set `limits.json`; a reached limit waits up to `max_wait_s`, then refuses with the scope and the time of the next free slot; rate windows persist across host processes and credit the time that passed. Nothing is wrapped or written until a limit is set | `host/src/admission.rs` and `host/src/limits.rs` unit tests; `host/tests/admission_e2e.rs` (real host, scripted model, separate processes); `runtime/request_manager/tests/admission.rs` `scope_labels_round_trip_and_garbage_is_not_a_scope`; `interfaces/cli_typescript/test/cli.test.ts` and `repl.test.ts` |

Not part of this row (stays Open): admitting each retry the module makes, and "per user" beyond the single local user (a provider is also its account). Concurrency shared across host processes is a separate row below.

## Partial

| Criterion | Done | Still open |
|---|---|---|
| `/adapters` ... the model can prepare a draft with the user's approval | `--origin model-draft` is recorded; a draft never activates | A model tool that proposes a draft as a pending request (needs the pending-request cards below) |
| A blocked item is shown marked in completion | Disabled hooks, servers missing an environment variable, draft adapters and tools not supported on this OS are marked | Marking items denied by the permission rules themselves (rules match category and target, not item names, so this needs a per-item permission query) |
| `/mcp add`, `/skills add`, `/hooks add`: unified list/show/add/edit for every kind | `/adapters` has the full set; `/mcp add`, `/mcp new`, `/skills new` exist | `show`/`edit` for MCP servers, skills, hooks and workflows; `/skills add`, `/hooks add` |
| Redacting secrets from conversations and snapshots before they are saved, and a command that cleans saved ones | Snapshots, plan checkpoints and suspended-task objectives are redacted when written (`kernel/src/redact.rs`, `state/src/snapshot.rs`); `nexdra redact-saved [--apply]` cleans earlier files (`state/src/scrub.rs`). Tests: `kernel/src/redact.rs` unit tests, `state/tests/state.rs` (2) | Pattern based, so secrets with no recognisable shape are missed; tool output that reaches a transcript is covered only by the same patterns; redaction of `/memory` and user-memory stores; a `/redact` slash command in the interfaces; not run on Linux or through the real host binary |
| Snapshot of the workspace before shell commands, restore in one command | Before each command the workspace files are copied (`capabilities/builtin_tools/src/journal.rs`); the existing `nexdra rollback` restores what the command created, changed or deleted, with the same conflict rule. Tests: 4 new unit tests, `tests/shell_journal.rs` (rewritten) | Not a full-filesystem snapshot: 256 MiB/8 MiB limits, secret-named files, directories, permissions and changes outside the workspace are not restored; a change keeping size and mtime is not seen; shell integration test not run on Windows; no OS isolation, so a command can still change anything the user can |
| Retention policy and `/storage` | `nexdra storage show|set|reset|prune [--apply]` and `/storage` (`host/src/storage.rs`): usage report and an optional age-based policy for five areas; off by default. Tests: 4 unit tests in `storage.rs` (a fifth, for symbolic links, is Unix-only and was not run) | No size-based limit and no automatic pruning on a schedule (the person runs `prune`); the event log is never pruned, so it still grows; the TypeScript wrapper tests for `/storage` were not run on Linux; no `/storage` completion entries |
| OS sandbox (Bubblewrap on Linux, a different answer per platform; the person's files only through approved grants) | Optional sandbox for the `sh` shell tool (`capabilities/builtin_tools/src/sandbox.rs`): Bubblewrap on Linux, Seatbelt on macOS; read-only filesystem, hidden home, writable workspace only, no network by default, fail closed; `nexdra sandbox` reports status. User-approved access to outside folders (`access.rs`, `request_access.rs`, `nexdra access`). Tests: sandbox unit tests, one live Linux test that skips without `bwrap`, `tests/request_access.rs`, `host/tests/local_commands.rs` | Off by default; macOS Seatbelt never run on a real Mac (Experimental); **Windows and Android/Termux have no sandbox** (they need native API code or third-party tools, which the project forbids; commands are refused while it is on); covers the shell tool only, not PowerShell, Read/Write tools or extensions; no resource limits; the live test has not been run on a real host by the maintainers; the rows that wait for it (installing from GitHub, `create`) stay Blocked until it is the default or required |
| All tool and adapter connections through netguard | Model-provider traffic only: `intelligence/nexdra_intel/netguard.py` (scheme, credentials-in-URL, credential over plain http, metadata/link-local and rebinding-style addresses, redirects) is applied in the one function every provider request goes through (`http._open`). Tests: `intelligence/tests/test_netguard.py` (12, real sockets on loopback); the HTTPS path and a rebinding name were also checked by hand once against real hosts | The Rust `netguard.rs` is still unused (no adapter runtime); the updater, MCP servers, extension processes and shell commands are not behind any guard; with an environment proxy the address check is skipped; the 24 other `intelligence` tests that fail on Windows were not investigated |
| Admission control: concurrency shared by several host processes | OS-locked slot files in `<state>/requests/slots/` for the global and provider scopes (`host/src/admission.rs`); released by the OS when a process ends. Tests: 4 new unit tests (two clients on one state directory stand in for two processes) | Not tested with real separate processes or on Linux; needs a filesystem with file locks (otherwise only one process is counted); per-attempt permits are still open; a limit raised or lowered while calls run takes effect for new calls only |
| `/doctor` inside Nexdra (providers, connections, secrets) | `nexdra doctor` and `/doctor` (`host/src/doctor.rs`): state directory, storage and retention, saved secrets, providers and key availability, endpoint rules, Python/Node/OpenSSL, sandbox, limits; each problem names its fix. Tests: 4 unit tests | No live connection test (a provider that is configured is not contacted, so `ok` does not mean it answers); MCP servers, adapters and the update source are not checked; the stored-key case was not run (Unix only); no `/doctor` completion entries |
| README: screenshot or short recording; repository Topics; good-first-issue Issues | | Needs the owner: a real recording, and repository settings (Topics, Issues) that this change cannot make |

## Open (in the order the request gives, security first)

| Priority | Item | Dependency or note |
|---|---|---|
| 1 | Admission control: per-attempt permits inside the intelligence module | Per-call admission is done (see "Done after 0.16.0"). The module's same-provider retries and its fallback to another model still happen inside one permit; admitting each attempt needs a host callback from the Python module, which does not exist |
| 2 | Real adapters (GitHub, mail, public APIs) reaching ACTIVE | Needs the netguard-enforced adapter runtime |
| 2 | Resuming a plan after a crash without repeating an effectful step | |
| 2 | Scheduler as a permanent service under the same permissions | Verify the `serve` wiring first |
| 2 | `/trust` (trusted GitHub sources; default: the official repository only) | Part of installing from GitHub |
| 3 | Semantic memory search (embeddings), graph search in normal runs | Must stay dependency-free |
| 3 | MCP tested against real servers (disconnects, slowness, hostile servers, version skew) | |
| 3 | Live tests per provider | Needs keys; results go to TEST_REPORT.md with release and environment |
| 3 | Windows, macOS, Linux ARM64 testing; recording the owner's Android run in TEST_REPORT.md | The owner's Android run must be recorded with the release, device and Termux versions before it can be listed |
| 3 | `/preset` (ACS mode per project folder) | After the ACS modes |
| - | Hidden secret entry window, `{{secret:NAME}}` substitution, redaction of secret values from tool output, encrypting `credentials.json` | FileVault exists; the window and the substitution do not |
| - | `/connections` screen (start/stop without restart, login by token or device code, test, missing programs, per-tool switches, filters) | Hot start/stop of MCP servers is the first piece |
| - | Installing from a GitHub link (quarantine, inspection, commit pinning, update/remove/undo) | **Blocked** by the OS sandbox |
| - | `create` commands (model builds an item into a draft folder, tested, activated on approval) | Generated code runs only after the sandbox exists |
| - | System files vs user files for every new feature; data format versions and migration; name collisions between user and system items; the update test that creates one item of every kind and runs apply/rollback/restore | Declared adapters already live in `<config>/adapters/` with `format_version`; the cross-feature test needs the other features |
| - | ACS modes (Standard, Strict, Read-only, Edit, Review, Turbo, Unattended) and Turbo's limits | Turbo depends on the shell snapshot; before the sandbox it stays inside the workspace and warns `isolation: none` |
| - | Mode changes from the conversation (Host-side recognition, keyboard-only confirmation cards, model proposals as pending requests, injection test) | Design accepted in the request; the confirmation card must be drawn by the host |
| - | Pending requests shown inside the conversation (`/pending`, counter, expiry, no bulk approval of relaxations) | Same host-drawn card |
| - | Explain files (one per feature, generated index, read-only `nexdra_help` tool, CI check against COMMANDS.md, `/help-files on|off`, token measurement) | |
