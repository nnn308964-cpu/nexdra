# Changelog

Newest first. The version is defined by the `VERSION` file. Entries below the 0.13.0 Alpha preparation record earlier
development and are kept as history; statements in them describe the state at that time. Older entries mention files that no longer exist (`NOT_DONE.md`,
`HANDOVER.md`, `KNOWN_ISSUES.md`, `IMPLEMENTATION_STATUS.md`); their current equivalents are
[ALPHA_RELEASE_NOTES.md](ALPHA_RELEASE_NOTES.md) and [docs/FEATURES.md](docs/FEATURES.md).

## Unreleased
- **Persistent behavioral rules** (`nexdra behavior`, `/behavior`, the `manage_behavior` tool). "Whenever I ask you to edit a project, check the files and dependencies first" becomes a stored rule that applies in every future conversation, separate from memory (facts) and from permission rules (what may be done). Scopes: global, per project, per kind of task, and one-conversation-only (`/behavior session TEXT`, never stored). Precedence is project, then task, then global, then priority, then newer; rules on the same topic that disagree are reported as conflicts with the winner. Every change is kept in a history, so `undo` reverts the last one; duplicates, over-long text and anything that looks like a key or password are refused. They live in `behavior.json` in the configuration folder and are added to the model's instructions with a fixed framing: they guide, never grant a permission, never override a safety rule or the current request. In ordinary language the agent calls `manage_behavior`: it shows the person the exact rule and stores it only on a yes (a no, a timeout or nobody to ask stores nothing), and reports what was actually saved. Whether the model chooses to apply a rule on a given task is up to the model; nothing forces it.
- **The agent can verify a service it started** (`verify_service`, read-only, loopback only). A sandbox may stop the agent's own shell from reaching `localhost`, so a launched server could never be confirmed. The host now does the check for it, narrowly: only `localhost`, `127.0.0.0/8` and `::1` (every resolved address must be loopback; look-alike names, private and external addresses are refused without any connection), no redirects, answers cut at 16 KiB, every wait bounded (default 3 s, at most 10 s). It reports the process (when the agent gives the pid), the port, the HTTP status, headers and a body preview separately, and `VERIFIED` only when every requested check passed (`UNVERIFIED` with what failed otherwise). Tested against real local servers: working, 404, wrong content, closed port, a server that accepts and never answers, a non-HTTP listener, a dead process. Not done: an IPv6-only listener test, and Termux ARM32 / Windows runs of the tool itself (the process check is implemented for both, tested on Windows only).
- **Honest end states.** Every result now has `completion_state`: `COMPLETED_VERIFIED` (finished and the plan was verified), `COMPLETED_UNVERIFIED` (finished, not verified), `PARTIALLY_COMPLETED` (stopped after real work), `FAILED`, `CANCELLED`; the CLI shows it as `state:`. A process that merely started is never "verified".
- **Nexdra's own files are told apart from yours and protected.** A file is a system file when it lies in an installation (a folder with `VERSION` and `update/ownership.json`) and is not in a user zone of that profile (`local/**`, `target/**`, `.git/**`, `.env*`, ...): the updater's own definition, not a guess from names. The permission engine gets a write guard installed by the host: system files can be read but not written, deleted or added to through the Write tool, an ACS write grant or a shell command whose analysed arguments name them, and the refusal tells the model and the person how to allow it on purpose (`--allow-system-edit` or `NEXDRA_ALLOW_SYSTEM_EDIT=1`, a decision only the person can make). Your own project inside the installation folder stays yours. `nexdra workspace explain PATH` / `/workspace explain PATH` says whether a file is system, agent, user or external and whether it may be changed; `workspace status` shows whether system files are in the workspace and protected. The installation is no longer refused as a workspace (Nexdra can be developed with Nexdra); its files are guarded instead. Limits: a shell command that writes through a script or redirect the analysis cannot see is not caught by this guard (the journal records it and the approval rules apply).
- **Workspace Manager** (`host/src/workspace_mgr.rs`, `nexdra workspace`, `/workspace status|list|files|switch`). Every run's folder gets a stable `workspace_id` (derived from the project id, so the same project is the same workspace from any path), recorded in `<state>/workspaces/registry.json` with its conversations, timestamps and a status (`missing` when the folder is gone). File ownership is recorded from the rollback journal, not from names: files the agent created are `agent`; files that existed and which the agent changed stay `user` and count the agent's edits. A conversation reopened with `/resume` returns to its workspace. Nexdra's own folders (installation, state, configuration) are refused as workspaces. It records identity and provenance only: it does not add a second permission system, and boundaries stay with the permission engine and the sandbox. Not done from the proposal: conversation workspaces with their own `files/artifacts/temp` folders (the state folder is protected from every tool, so they need a separate decision), `/workspace clean` and `open` (nothing real to clean yet, so they are not offered), per-subagent workspace assignment, concurrent-write conflict handling.
- **Long pastes become attachments.** A paste longer than 8,000 characters (`NEXDRA_ATTACH_THRESHOLD=N` changes it, `off` disables it) is saved exactly as pasted (UTF-8, line endings and Arabic intact, nothing truncated) as `<state>/attachments/pasted-content-NNN.txt` with a metadata file, and the input shows a short label such as `[attached pasted-content-001.txt, 12,450 chars, 18.4 KB]` instead of the text. Pasting never sends; Backspace removes a whole label; sending replaces it with a sentence naming the file and passes `--attachments` to the run. The host links each file to the conversation (so a reopened conversation still has it) and gives the agent a new read-only tool, `read_attachment` (by plain name, in pieces of up to 16,000 characters with `offset`/`limit`, refusing anything that is not a linked attachment or not UTF-8 text). The message never claims the agent has read the file: it says "not read yet". The attachments folder is inside the protected state folder, so no other tool can read it. Short pastes are inserted as text as before. Not yet: a command to list or delete attachments, binary or image attachments, and a run against a real model (covered by unit, executor and screen tests).
- **Gemini `thought_signature` is no longer lost between tool calls.** The signature (and Gemini's call id) used to live only in the adapter's in-process memory, keyed by an id it minted, so a new process, a resumed task or an emptied cache sent the call back without it and Gemini answered 400 "missing thought_signature". It now travels with the call as opaque `provider_meta` (adapter -> response JSON -> agent loop -> transcript -> next request -> adapter), is stored with the transcript so resume keeps it, stays with its own call (never moved to another one, never invented), and is ignored by every other provider. The cause was found by reading the lifecycle and is covered by mocked round-trips; it has not been run against the live Gemini API.
- **Touch scrolling no longer recalls command history** (Termux): the workspace screen asks the terminal not to turn scrolling into Up/Down arrows (DECSET 1007), and a burst of three or more identical Up/Down keys in one read is treated as a scroll gesture (wheel events), never as history navigation. A single physical Up/Down press still walks the history. The cause was reasoned from the terminal behaviour, not reproduced on a device.
- **Pasting never submits**: without bracketed paste, a read that holds text together with a newline (including a single line ending in a newline) is now a paste that is inserted into the input, not sent. Bracketed paste was already handled.
- `acs show` and `inspect` have their own readable layouts (agent and permission system, what is granted automatically, how to change it; session outcome, prompt, answer, counts of tools and denials, a hint for `--transcript`).
- Completion: values that follow their option or position (`--auto-max-risk` GREEN|YELLOW|RED, categories after `deny`, `--action`), providers after `/model`; a test checks that every subcommand offered is documented in `docs/COMMANDS.md`. `/resource` and `/intent` replies without ready text go through the readable renderer.
- Release: the git bundle listed in `SHA256SUMS` is now attached to the release too.
- **Argument completion for every slash command** (`complete.ts`): fixed lists (subcommands, categories, modes, network and limit keys), live lists read from the real replies (rules, packages, hooks, pending requests, trusted sources, folders, conversations, sessions, providers) fetched only after the subcommand is typed, and option hints such as `--reason`. A test fails when a command has neither a completion source nor a declared reason for having none. `/secrets` offers names only.
- Lists now show the columns that matter for each command (rules, sessions, conversations, packages, hooks, pending, folders, sources, providers) with a count.
- **No raw JSON for a person** (`interfaces/cli_typescript/readable.ts`): every command of the command line and every slash command that fronts one now prints readable text (tables for lists, `key: value` for objects, "(none)" for empty lists, a follow-up hint), through one generic renderer that also catches unexpected reply shapes and never shows a credential; nested values in event lines are summarised instead of printed as JSON. `--json`, typed by the person, still gives the raw reply; the host's JSON Lines contract is unchanged.

## 0.17.0 Alpha
- **Request limits are enforced** (`host/src/admission.rs`, `host/src/limits.rs`). The admission controller of the `request_manager` crate is now in front of the model: every model call (the agent's, delegated agents', capability ranking, intent interpretation, compaction) takes a one-use permit for its provider and holds it until the call returns. Limits are set with `nexdra limits [show] | set KEY VALUE | reset` (and `/limits`), stored in `limits.json`: `max_wait_s`, `global.requests_per_minute`, `global.max_concurrent`, `provider.NAME.requests_per_minute`, `provider.NAME.max_concurrent` (`off` removes one). A call waits for a free slot for at most `max_wait_s` (default 60), then fails with a retryable error that names the scope and says when the next slot is free. **Nothing is limited, wrapped or written until a limit is set.** Rate windows are saved to `<state>/requests/admission.json` and restored by the next process (each terminal request is its own process), crediting the time that passed; if the clock cannot be trusted the quota is not reset. Limits of this kind: the unit is one `generate` call (the module's own same-provider retries and its fallback to another model are not admitted separately); with no selected model the provider scope is `auto` and only the global limits apply; concurrency is counted inside one host process; a provider is also its account (one credential each).
- `ScopeKey::parse` (inverse of `label`) in `runtime/request_manager`; `limits.json` is covered by `nexdra config repair`.
- **Secrets are redacted before conversations are saved** (`kernel/src/redact.rs`, `state/src/snapshot.rs`, `state/src/scrub.rs`). Snapshots (prompt and transcript), plan checkpoints and the objective of a suspended task pass through a dependency-free, pattern-based redactor; recognised credentials become `[REDACTED]` and the snapshot checksum covers the cleaned data. New command `nexdra redact-saved [--apply]` cleans files saved earlier (dry run by default). Limit: pattern based, so a secret with no recognisable shape is not found.
- **Shell commands can be rolled back** (`capabilities/builtin_tools/src/journal.rs`). Before each shell command the workspace's regular files are copied into the session journal (content-addressed, at most 256 MiB per session, files up to 8 MiB, not `.git`/`target`/`node_modules`/`.venv`/`__pycache__`/the state directory, never files named like secrets); what the command created, changed or deleted is journaled with the same records as the Write tool, so `nexdra rollback` restores it and still leaves alone a file changed afterwards. Files that could not be copied stay listed as unrecoverable. Limits: directories, permissions, symlinks, anything outside the workspace, and a change that keeps size and modified time.
- **Storage report and retention policy** (`host/src/storage.rs`, `nexdra storage`, `/storage`). `show` reports what uses the state directory; `set KEY DAYS|off`, `reset` and `prune [--apply]` manage an optional policy in `<state>/retention.json` for five areas (snapshots, rollback journals, plan checkpoints, suspended tasks, tool memory). Nothing is removed until a policy is set and `prune --apply` is run; the event log, user memory, the secret vault and keys are never pruned; symbolic links are never followed.
- **Optional OS sandbox for shell commands** (`capabilities/builtin_tools/src/sandbox.rs`, `nexdra sandbox`). `NEXDRA_SANDBOX=bwrap` runs the `sh` Shell tool inside Bubblewrap: read-only filesystem, hidden home directory, writable workspace only, no network unless `NEXDRA_SANDBOX_NET=1`, and the command is refused (never run unisolated) if the sandbox cannot be created. Off by default; Linux only; PowerShell is refused while it is on; the Shell tool result now carries `isolation`.
- **Network guard for model-provider traffic** (`intelligence/nexdra_intel/netguard.py`, used by `http._open`). Refuses credentials in URLs, a credential over plain `http://` (except loopback), cloud-metadata/link-local addresses, a host name that resolves to a loopback or private address (override: `NEXDRA_ALLOW_PRIVATE_HOSTS`, now forwarded to the module), and any redirect to another host or from https to http; connects to an address it checked. A user-typed literal address (a LAN model server) still works.
- **Concurrency limits are shared between host processes** (`host/src/admission.rs`): every allowed request is one OS-locked slot file in `<state>/requests/slots/` (global and provider scope), so two terminal requests running at the same time count against each other; a crashed process cannot leak a slot because the OS releases the lock. Where file locks are unavailable only one process is counted.
- **`nexdra doctor` / `/doctor`** (`host/src/doctor.rs`): a local, read-only health check of the running system (state directory, storage and retention, credential-like text in saved files, providers and their keys, Python/Node/OpenSSL, sandbox, limits). Never prints a key, contacts no provider, changes nothing, and gives the fixing command for each problem.
- **Sandbox for macOS and access you approve** (`sandbox.rs`, `access.rs`, `request_access.rs`). `NEXDRA_SANDBOX=auto` picks Bubblewrap on Linux and Seatbelt (`sandbox-exec`) on macOS (experimental: never run on a real Mac); Windows and Android/Termux have no sandbox and refuse shell commands while it is on. An isolated command sees nothing of the person's own files outside the workspace until the person allows it: `nexdra access grant PATH [--write] [--for ...]`, the new `request_access` tool (the person is asked and sees the exact path, mode and reason), or approving a command that names the path (that path, read-only, for that command). Grants are read-only by default, end by themselves, can be revoked, are audited, and never cover a drive root, the home directory, credential folders or Nexdra's own storage. `PermissionEngine::ask_person` is the new way for a tool to ask the person.
- **Fix:** `--apply` (`redact-saved`, `storage prune`) was not registered as a flag of the host's argument parser, so those two commands rejected it; `--write` and `--forever` are registered with the new `access` command, and `host/tests/local_commands.rs` now runs these commands through the real binary.
- **Secrets the model never sees** (`capabilities/builtin_tools/src/secrets_bridge.rs`, `nexdra secrets`). The agent writes `{{secret:NAME}}` in an `sh` command; the command is shown to the person with the placeholder (never auto-approved), runs with the value as an environment variable, and every stored value is removed from its stdout and stderr (also across chunks). `nexdra secrets set NAME` reads the value with the keyboard echo off. Limits: a transformed value (base64, split) is not caught; values under 4 bytes are not filtered; the vault does not open on Windows.
- **`nexdra trust` / `/trust`** (`host/src/trust.rs`): the list of GitHub repositories that may be used as a source. Default: only the official repository from `release.conf`; others only when the person adds them. Nothing consults it yet (the installer from a GitHub link is still to be built).
- **`nexdra preset` / `/preset`** (`host/src/preset.rs`): a permission mode per project folder (ACS Only, Traditional, Hybrid), used when a session starts there without `--permission-mode`. Kept in the person's configuration, never inside the project. A notice tells the person when a session used it.
- **CI: a macOS job** (`.github/workflows/ci.yml`, informational like the other platform jobs) runs the Seatbelt live test (`sandbox.rs`), `request_access`, the secret-placeholder test, the architecture rules and the local-command tests on a real Mac runner. Until it has passed, the macOS sandbox stays Experimental.
- **`nexdra config encrypt-credentials`** (`host/src/userconfig.rs`): opt-in encryption of the provider keys stored with Nexdra (`credentials.sealed`; the plaintext file and its backup are removed after a verified read-back). `nexdra doctor` warns while keys are still in plaintext.
- **Resume without blind repeats** (`runtime/agent_loop`): a plan step that was in flight when a run stopped is marked uncertain; its first changing call after the restart is refused once and the agent is told to check the real state first (new `Verdict::Uncertain`, event `agent.plan.resume_check`). One refusal, not proof: the agent may still repeat an effect it did not verify.
- **Explain files and `nexdra_help`** (`docs/explain/`, `scripts/gen_explain.py`, `scripts/check_explain.py`, `capabilities/builtin_tools/src/help.rs`, `nexdra help-files`). One short page per feature added in this series, a generated index, a read-only tool that returns the index or one page on request, a switch (`nexdra help-files on|off`), and a CI check that every command a page names is documented in `docs/COMMANDS.md`. Pages for older features are still to be written.
- **macOS sandbox verified on a CI runner.** The first run of the Seatbelt live test found that the test ran `sh` in a working directory the profile does not allow; with the working directory set to the workspace, as the Shell tool does, the whole macOS job passed (commit 1be1435): the shell starts, the workspace is writable, an unshared home folder is invisible, a shared folder is read-only, a write outside is refused and there is no network. The same job also ran `request_access`, the secret-placeholder test, the architecture rules and the local-command tests on macOS.
- **Pending requests** (`capabilities/builtin_tools/src/pending.rs`, `nexdra pending`, `/pending`): `request_access` with nobody to ask is queued instead of lost. Nothing takes effect until the person approves it; one by one (no approve-all), 24-hour expiry, at most 20, audited; `nexdra doctor` and the session start say when some wait.
- **Permission styles** (`host/src/acs_styles.rs`, `nexdra acs style`): seven named presets of the ACS policy (standard, strict, read-only, edit, review, turbo, unattended), applied through the same audited path as `acs policy`. Presets of existing settings, not new engine modes; nothing above YELLOW risk is ever automatic.
- **CI: Windows host build and an ARM64 Linux job.** The Windows CLI-test job now builds the host (it used to fail on every host-dependent test with "host not found"); a new informational job runs the full `scripts/check.sh` on `ubuntu-24.04-arm`. Both are `continue-on-error`; their first results are on the Actions page.
- **Permission style from the conversation** (`interfaces/cli_typescript/repl.ts`): a typed whole line such as "switch to strict mode" is recognised by fixed rules in the interface (no model), confirmed by typing `yes` after the style's meaning and warning are shown, and never sent to the model.
- **`nexdra install-github`** (`host/src/github_install.rs`): installs a feature package from a trusted GitHub repository: quarantine, strict validation, inspection report with the exact commit, installation only with `--commit SHA --confirm` of that commit, installed disabled; uses the `git` program. Data-only packages; code is not installed this way.
- **`nexdra create scaffold|check`** (`host/src/create.rs`): drafting a data-only skill package safely (a valid skeleton, the same strict validation as installed features, nothing installed); activation stays the person's `nexdra features install` / `enable`. Skills only; no code drafts.
- Verified: see the section "Unreleased changes after 0.16.0" in TEST_REPORT.md.

## 0.16.0 Alpha
- **Model assistance on by default**: model-ordered capability search and the model-backed intent interpreter (`host/src/model_assist.rs`). Off switches: `NEXDRA_MODEL_ASSIST=0`, `NEXDRA_MODEL_RANKING=0`, `NEXDRA_INTENT_MODEL=0`, `--no-model-ranking`, `--no-model-assist` (`--model-ranking` still forces it on). The intent interpreter waits 8 s instead of 20 s before falling back. A one-time notice per state directory discloses what is sent to the provider (D-157).
- **Argument completion** after a command name in both interfaces (`menu.ts`: `argContext`, `filterArgs`, `menuEntries`; `complete.ts`: one registered source per command). Items come from the live registries: `nexdra-host complete --kind tools|workflows|hooks|adapters` (`host/src/complete.rs`) and the extension manager for MCP servers and skills. Prefix match, any letter case, alphabetical; blocked items stay listed with the reason; no model call (D-158).
- **`/adapters`** and `nexdra-host adapters list|show|add|edit|remove` (`host/src/adapters_admin.rs`): declarations in `<config>/adapters/<id>.json` (format_version 1), preview or field diff before saving, confirmation and reason required, audit log `<config>/adapters/audit.jsonl`. Declared adapters stay DRAFT: there is no runtime for them (D-159).
- **`/tools list`** and **`/workflows`**.
- **Releases**: `.github/workflows/release.yml` publishes a pre-release from a `v<version>` tag that matches `release.conf`, only in the official repository, with the archives, `SHA256SUMS` and `get-nexdra.sh`; the text says alpha, unsigned, no sandbox. `scripts/get-nexdra.sh` installs from a release after checking the checksum and runs nothing it downloaded (`scripts/test_get_nexdra.py`).
- **Official repository**: named in README and SECURITY.md; `nexdra update status` prints `UNOFFICIAL SOURCE` when the update source differs from `release.conf` (`update/tests/test_update.py` `OfficialSource`).
- **Documentation**: README leads with the problem it solves and a "Problems it solves" table with each limit; `docs/problems/` has one page per problem; `docs/INTEGRATION_STATUS.md` tracks every item of the owner's integration request of 2026-12-06.
- Verified for this release: see TEST_REPORT.md (Linux, this session). Not verified: Android/Termux, Windows, macOS, a real provider, a published GitHub release.

## 0.15.9 Alpha
- **Fix: two CLI tests failed on Linux CI since 0.15.7** (`consecutive requests continue one conversation`, `/conversations ... continues it`). The compaction step started the real host program directly, ignoring the injected host of the tests, and its start-up delayed the next request. It now goes through the dependencies (`Deps.hostCallAsync`, `asyncCall`), with the real asynchronous call only in `realDeps`.
- Not verified on Linux CI when written (the result belongs to the commit; see the Actions page). The same two tests passed locally on Windows, where the host is not built, before and after the change.

## 0.15.8 Alpha
- **Version discipline.** Stale version statements in the documents were corrected (titles with a version, "this repository is 0.13.0", an architecture note describing a release it was not written for); `TEST_REPORT.md` now opens with a table of which release and environment each section covers.
- **`AGENTS.md`**: rules for AI assistants, led by version discipline (one source of truth `release.conf`, documents never state the current version, history is labelled, every test result names its release/commit and environment, `release_check.py --audit` before finishing). `PROJECT_RULES.md`, `CONTRIBUTING.md` and `README.md` point to them.
- **`scripts/release_check.py`**: `--audit` lists every version string in the documents with file and line; the release gate and `scripts/check.sh` now also fail on a document that claims a version as current or puts one in a title (`scripts/test_release_check.py`).
- No Rust, Python-runtime or interface code changed.

## 0.15.7 Alpha
- **`/compact` and the automatic compaction now use the model.** `nexdra-host compact --summarize` asks the model for the summary in one separate request resumed on the conversation (no tools, no plan, no memory lookup/archive/curator, no task record; context budget follows the model's window); the older messages are replaced by the model's text, the latest exchanges are kept, and the conversation continues from the new session. If the request fails or returns nothing usable, the mechanical summary is used and the message says why. The wait no longer blocks the interface (`hostCallAsync`). Tests: `host/tests/compact_e2e.rs` (real host, scripted model), Rust unit tests, `interfaces/cli_typescript/test/compact.test.ts`.
- CI fixes found on the way: the compaction summary cap (a carried summary was trimmed first), the Bootloader pseudo-terminal test hiding the Rust toolchain, and a curator end-to-end test that expected a run after a very short exchange. The Linux full check was green on commit `bb71f20` for the first time since 0.15.1.
- Documentation: the scheduler is used by `nexdra-host serve` (earlier notes said it was not wired); admission control is still not used.
- Not verified: a real provider, an Android device, the failure fallback of the host with a failing model (its message is tested).

## 0.15.6 Alpha
- **`/compact` and automatic compaction.** `nexdra-host compact --resume SESSION [--keep N] [--if-over TOKENS]` (`host/src/compact.rs`): everything older than the last N exchanges becomes one summary (local, deterministic, no model call; a second compaction carries the first summary forward). The interface compacts by itself before a request when the saved conversation reaches 95% of the selected model's context window (`--percent`, window from the registry; 16000 tokens when unknown) and says so once. Control: `/compact auto <1-100>|on|off` (saved in the preferences), `NEXDRA_COMPACT_PERCENT`, `NEXDRA_COMPACT_AT_TOKENS` (exact; 0 = off) (`interfaces/cli_typescript/compact.ts`, both the classic REPL and the full-screen UI).
- **GitHub rate limit countdown.** The updater reads `X-RateLimit-*` and `Retry-After`, tells primary and secondary limits apart from bad tokens (401), refusals (403), server errors (5xx) and network errors, stores the reset time in `<install>/.nexdra-install/rate_limit.json` (survives restarts, expired state is deleted, damaged state is ignored), sends no request during the wait, adds a 5 s margin and labels an estimate as an estimate. `update retry` is new; `update status` shows the wait. Tests: `update/tests/test_ratelimit.py` (including a real HTTP server proving the second call is not sent).
- The `/` command menu shows six commands at a time instead of four (classic prompt and full-screen UI).
- Not verified: the new Rust code (`compact.rs`) was not compiled locally; CI is the compiler. No automatic background timer: the retry happens on the next check after the reset time.

## 0.15.5 Alpha
- **Fix: leaked "Nothing to store" line and duplicated greeting.** The memory curator shared the answer's stream and event bus; it now runs silently. Greetings use a compact prompt, no tools, no memory retrieval and no curator (`host/src/smalltalk.rs`, with unit tests).
- **Fix: "memory store is already open".** `Engine::open_shared`: one engine per directory per process (tests in `memory/tests/shared_open.rs`).
- **Request runtime wired into the host**: lifecycle state machine and durable journal (`host/src/request_track.rs`); interrupted requests are reported at the next start. Admission control and scheduler remain unused (one request, one account at a time).
- **Models**: `/models status`, background refresh at start with a one-time change notice, single-flight refresh, selected model reported and never swapped (`intelligence/tests/test_registry_sync.py`, `interfaces/cli_typescript/test/modelsync.test.ts`). **`/update`** alone is a guided one-step update.
- UI: repeated waiting and cancellation notices are shown once with a count. `check.sh` reports failing steps as CI annotations.
- Not verified: the new Rust code was compiled by CI (including ARM) but not run on a device; CI on `main` had been failing in `scripts/check.sh` (Linux) and CLI tests (Windows) since 0.15.1, cause not yet identified.

## 0.15.4 Alpha
- **One source of truth: `release.conf`** (product, slug, version, channel, repository). `sh scripts/set_version.sh [X.Y.Z]` derives `VERSION`, the Cargo workspace version, `Cargo.lock`, `manifests/distribution.manifest` (product and version), `docs/SBOM.json`, `manifests/files.sha256` and a template `updates/<version>/OVERVIEW.md`; the Python user agent reads it; `scripts/release_build.sh` names archives from it. `release_check.py` fails when any copy disagrees.
- Fixed: `scripts/test_release_check.py` still expected the removed user-agent check.

## 0.15.3 Alpha
- **Fix: BOOT-005 / Rescue "20 files changed" (introduced in 0.15.1).** `manifests/files.sha256` had been generated on Windows: entries as `hash *name` and fingerprints of CRLF copies. `scripts/gen_manifests.sh` now builds each line itself (`<64 lowercase hex><two spaces><path>`), never copying the tool's output, and hashes the committed LF content. The POSIX Bootstrap, Rescue and both PowerShell scripts read one format (legacy ` *name` accepted, anything else is a list-syntax error); Rescue reports list syntax / missing / changed separately.
- **Updater**: a release whose `manifests/files.sha256` does not match its own files is refused before anything is written, and the installed files are checked against it afterwards (a mismatch undoes the update). Repair of a damaged install: `update apply --discard-changes`.
- **One place for the version**: `VERSION`. Documents no longer state it, crates use `[workspace.package]`, the Python user agent reads `VERSION`; `scripts/set_version.sh` updates the derived files; `release_check.py` rejects a version in the main documents.
- Tests: `tests/distribution/test_manifest_contract.py` (independent of the generator, hashlib reference, PowerShell when available) and `update/tests/test_manifest.py` (release check, post-install check, damaged-install repair, complete update then Rescue).
- `scripts/sbom.py` knows the repository's own Python modules (it was reporting them as third-party).

## 0.15.2 Alpha
- **`/update-mode`**: type `/` and choose it (or type it) to enter update mode from the interface. It shows what would change, asks, then installs on the update screen with the update's explanation and progress bar.
- Version raised to 0.15.2 everywhere; `updates/0.15.2/OVERVIEW.md` explains this update.

## 0.15.1 Alpha
- **Every update explains itself (mandatory).** Each release carries `updates/<VERSION>/OVERVIEW.md` (plus optional other `*.md`). The updater
  refuses, before changing anything, a snapshot without it, and shows it full-screen and scrollable (Up/Down, PageUp/PageDown, Home/End) with
  the live phase and progress bar while the update installs; Enter continues when it is over. Without a terminal it is printed before the
  install. `nexdra update notes [--version X]` reads any installed one; `release_check.py` and the tests fail if the folder is missing.
- **Workspace interface** follows the new structure: a tab row (`[1] Home [2] Agents [3] Settings [4] Help`, digits switch when the input is empty), an
  Execution Details panel (progress %, checklist, tools used) on wide screens, a footer bar (version, connection, model, permissions, session,
  `? Help / Commands Esc Exit`) that drops its least important items on narrow screens, and scrollable pages: `/diff` (file header with +N -M,
  numbered coloured lines, `[R]` revert preview, `[Esc]` close) and `/help`. The update screen scrolls too.
- Version raised to 0.15.1 everywhere; `updates/0.15.1/OVERVIEW.md` explains this update.

## 0.15.0 Alpha
- **Update mode.** While `nexdra update apply` replaces files, Nexdra is in update mode: a clear screen (phases, progress bar, "do not close this
  window"), and the host, the line interface and the workspace refuse new requests until it ends. When it ends: an automatic health check
  (any failure undoes the whole update), a "what happens next" list (restart, rebuild if source files changed, how to undo, what is new), and
  reminders that survive until the runtime is rebuilt (`update status`, `update done`). `update recover` clears a crash-stale marker.
- **Updating the updater itself** is two-stage and automatic: the new update system is installed first, must pass its own self-test
  (`update selftest`), then does the rest in a separate process; a failure at either step restores the previous updater. Break-glass
  procedure documented. Old record formats are upgraded on read.
- 68 tests for the update system (`update/tests/`), including a real hand-over to a new updater and a sabotaged one.
- After an update: the runtime is rebuilt (Bootloader on Linux/macOS/Termux when Nexdra is opened; `cargo` inside update mode on Windows) and Nexdra is opened automatically in the same terminal; `--no-rebuild`, `--no-start` and `update.json` turn that off. Another open full-screen workspace shows the update's phase and progress bar. Verified once against the real GitHub repository (a real two-stage hand-over between two updater versions).
- README: the three ways to clone the repository (HTTPS, SSH, `gh repo clone`) and how they differ.
- The Python SDK's oversize guard can be switched off for the one test fixture that must send an oversized line; update tests no longer assume the executable bit.
- Version raised to 0.15.0 everywhere.

## 0.14.0 Alpha
- **Update system.** `nexdra update` (and `/update`): a git-like updater for the harness. It compares the installed, on-disk and upstream
  versions of every system file by SHA-256 and adds, changes and deletes exactly what changed upstream. User files (configuration and data
  directories, `local/`, `.nexdra-portable/`, `target/`, workspaces) are never touched; edited system files are reported and block the update
  until resolved. Staging, backup before change, journal, `rollback`, `recover`, downgrade and git-checkout refusal, safe archive checks,
  read-only protection, offline update from a zip, and a user-selectable source repository (`update source set owner/name`, stored in the
  configuration directory) so a fork can be followed. Documentation: `docs/UPDATES.md`, `docs/architecture/UPDATE_SYSTEM.md`.
  Tested with local archives and a mock GitHub API, plus one manual check/diff/apply/rollback against the real public repository on Windows.
- Update system, additions: optional Ed25519 signatures (`keygen`, `sign`, `trusted_keys`, `--require-signature`) verified through OpenSSL 3, fail closed; opt-in start-up notice (`update notify on`); line-ending tolerant hashing; real run against the public repository.
- Bundled extensions (extension manager, device apps) are off by default (`/extensions bundled on`): loading them asked for approval and produced a denial event on every start.
- Update system, stricter: **any** edited, deleted or re-moded system file now refuses the whole update (before, only files changed upstream too did), with a message naming the files and four ways out; `--discard-changes` replaces `keep`/`overwrite`; the state record is sealed against edits; `check`, `status`, `verify` and the opt-in start-up line warn before you try; `restore` can use the newest snapshot; rollback also removes files an update re-created.
- Version raised to 0.14.0 everywhere (`VERSION`, crates, lock file, SBOM, distribution manifest, user agent).
- Everything listed under "runtime intelligence" below is part of this release.

## 0.14.0 Alpha (runtime intelligence, MCP and provider hardening; entries written during development)
Written without a Rust toolchain on the author's machine: the Rust changes below have not been compiled or run by the author
(see TEST_REPORT.md for what was actually executed). The TypeScript changes were run.
- Slash menu: four visible rows, window scrolls, first Enter inserts the command and the second submits it.
- `/narration`, `/view`, `/tokens`, `/budget`, `/execution`, `/tools memory`, `/memory add|list|forget|...` (preferences in `ui.json`).
- Agent loop: default output allocation 8192 (was 2048) growing to a ceiling of 32768 after a cut-off; continuation of cut-off
  answers and refusal to run tool calls cut off mid-arguments; default steps 50 (was 20); no-progress guard for identical calls
  with identical results; an already-loaded tool is reused instead of being discovered again; per-model usage attribution.
- `session_memory.rs`: ten-slot Session Tool Reference Memory (LFU, LRU tie-break), filled during a run and reported as `tool_memory`.
- `user_memory.rs` + `nexdra-host usermem`: persistent memory with atomic writes, explicit-save detection, secret refusal,
  relevant retrieval into the system prompt before the first reply, export/import.
- MCP: catalog (GitHub and others, unverified), `/mcp`, `/extensions`, `/skills` commands and the same abilities as model tools (bundled `nexdra-mcp-manager`), custom server scaffolding, `mcp.env` variable names, extensions loaded from `<config>/extensions` without a flag, device application listing (read-only), `docs/CREATING_EXTENSIONS.md`.
- Fixed: the MCP adapter did not run on Windows (`select` on a pipe); `python3` was assumed for every extension and for model discovery (a Microsoft Store stub on Windows); model discovery failed with `protocol violation: line too long` for catalogues as large as OpenRouter's, and ignored bare-array/`models`-key lists and Anthropic's later pages.
- Not done yet: durable checkpoint/resume across restarts, plan-adherence changes beyond the existing controller, session
  persistence of the tool memory across requests, full-screen workspace use of `/view` and the token line, Termux/ARM32 checks.

## 0.13.0 Alpha (release preparation)
- Documentation rewritten from the code: README, ARCHITECTURE, SECURITY, CONTRIBUTING, ALPHA_RELEASE_NOTES, and under `docs/`
  INSTALLATION, USER_GUIDE, LEARNING_GUIDE, COMMANDS, MODES, CONFIGURATION, EXTENDING_NEXDRA, TROUBLESHOOTING, FEATURES.
- Fixed: `nexdra acs plan --task` was rejected by the TypeScript CLI; `nexdra network` was not routed to the host; usage
  errors showed a misleading "check the connection" hint. Regression tests added.
- Removed internal hand-over files and development artefacts; platform table and feature statuses stated explicitly.
- Bootloader: the build screen is now a progress board (source files detected/changed, build units completed/remaining/failed,
  warnings and errors, elapsed time, estimate from build history or the live rate, current activity), extending
  `bl_build_filter`/`bl_cargo_monitored`; updated in place, with a plain-text fallback. Cargo's exit status and the post-build
  binary check still decide success; 100% is shown only after both.
- Bootloader: fixed the menu repeating itself when an arrow key was pressed (rows wrapped on narrow terminals such as Termux, so
  the cursor-up redraw miscounted). Rows are clipped to the width and only the two affected rows are rewritten.
  PTY regression tests added (80 and 40 columns, a terminal emulator checks the screen).
- Bootloader menu lists every command (added `stop` and `restore`) with adjusted column spacing.
- Workspace: the command menu showed only the first six matches and could not scroll; it now lists every command in a window that follows the selection (Up/Down reach all of them) and adapts to the screen size.
- Workspace: slash commands `/inspect /acs /network /features /hooks /sessions /recover /config /version` added; the idle
  "PgUp/PgDn scroll · /commands" status hint was removed.
- Release gate (`scripts/audit.py`, `scripts/release_check.py`) now requires the documentation set.

## 0.13.0 (additions): syntax highlighting, default workspace, plan refresh, risk-tier policy, handlers
- Workspace: syntax highlighting in fenced code (keywords, strings, numbers, comments).
- The full-screen workspace is now the default on a terminal; `nexdra classic`, `--classic`, `NEXDRA_UI=0` or `NEXDRA_CLASSIC=1` give the classic interface. Real terminals remain UNVERIFIED.
- The capability plan is re-made after `/permission`, `/allow`, `/mode` and `/rules`.
- ACS policy: new `auto_max_risk` (default YELLOW; `nexdra acs policy --auto-max-risk GREEN|YELLOW|RED`). Automatic grants now follow the risk tier as well as the category list. Behaviour change: a RED category listed in `auto_categories` now needs approval unless the ceiling is RED (the plan already said so; the engine did not).
- UIRE: Tool, Workflow and Administration handlers over the existing catalogue and slash commands (proposals only).

## 0.13.0 (additions): intent interpreter, mouse wheel, diff colours, plan preview
- Opt-in model-backed intent interpreter (`NEXDRA_INTENT_MODEL=1`): proposal only, strictly validated, deterministic fallback; no extra call when nothing matches.
- Outbound-request guard for future network adapters (`netguard.rs`): http(s) only, no credentials, internal/metadata/disguised addresses refused, bounded redirects. Library only; no adapter uses it yet.
- CLI, REPL and workspace command errors use one layout (`renderCommandError`).
- Workspace: mouse-wheel scrolling (opt-in `NEXDRA_MOUSE=1`); diff and code blocks coloured line by line; capability plan preview before a request (`NEXDRA_PLAN_PREVIEW=1`); one error layout (`renderHostError`).

## 0.13.0 (additions): change viewer, design tokens, decisions
- `nexdra diff --session ID` and `/diff` (CLI and workspace): per-file diffs from the rollback journal; bounded; never shown for text the agent did not write.
- `design/tokens.json` + `scripts/gen_tokens.py`: shared colour codes and status labels for the shell and TypeScript sources, checked in check.sh.
- docs/architecture/DECISIONS_0_13.md records the architecture decisions (UIRE handlers deliberately not built, and why).

## 0.13.0 (additions): capability planning, workspace workarounds
- ACS capability planning: `nexdra acs plan --task "..."` and `/capabilities <task>` (prediction only; grants nothing).
- Workspace: failure workarounds (continue / no plan / no streaming) are offered inside the workspace.

## 0.13.0 (additions): menu on plain start, workspace questions and conversation list
- Plain `nexdra` on a terminal (no command, no arguments) opens the state-aware menu; `NEXDRA_START_DIRECT=1` or any command/argument starts directly.
- Workspace: the agent's `ask_user` questions are answered in place; `/conversations` and `/resume` open a filterable conversation list.

## 0.13.0 (additions): validated build state, unified errors
- Bootloader: build state is validated (runs, version, OS/CPU, SHA-256 against a build record, sources) and drives the menu (Build / Repair / Start); `repair` and `rebuild` commands; `status` shows `build-state`. A host that does not run is never recorded as a good build. Fixed: restore and the start path now honour the redirected build directory (they still looked in `target/`).
- CLI: a request whose runtime ends without a result line now ends with a clear `RUN-001` message instead of silence; `formatError` gives one error layout.
- ACS: the session line says the permission list is a starting baseline.

## 0.13.0 (additions): first real Termux report (shared storage)
- First-run screen now recommends Installed and explains why when the package is on shared storage / a noexec mount (it used to say "local user storage"); `--diagnose` labels `dist-storage` as "shared storage (limited)".
- `sh nexdra` inside the package folder starts the Bootstrap (no need to find `START-NEXDRA-UNIX.sh`; no exec bit needed).
- An unrecognised answer at the setup menu now says what to type.
- Not reproduced: "Choose a number:" shown twice. The code prints it once per read (verified in a pseudo-terminal on Linux); on the reporter's device a stray blank line could cause a silent re-prompt, which now prints a hint. Cause on Termux is UNVERIFIED.

## 0.13.0 (additions): completion guard and view modes
- Runs that end without a model answer now end with a harness-written notice (`final_synthesized` in the result line, `agent.final.synthesized` event); an output cut-off with no text is a failure, not "completed". The CLI and the workspace show final text the stream did not carry.
- `--developer` / `NEXDRA_VIEW=developer` adds engine detail to activity lines.
- Tests: 5 Rust `guard_*` tests (scripted model), node tests for `missingFinal` and view modes.

## 0.13.0 (additions): package unpacked on Android shared storage (Termux)
- The Bootstrap detects a package folder on storage that cannot run programs or hold live state (Android shared storage paths such as /sdcard and /storage/emulated/0, or a noexec mount) and then: builds into `$HOME/.nexdra/build/<project-id>/target` (`CARGO_TARGET_DIR`/`NEXDRA_TARGET_DIR`; sources are still read from the package), keeps state in the user-level directory with a plain warning instead of `.nexdra-portable`, and says so in `--diagnose` (`location`). Overrides: `NEXDRA_BUILD_DIR`, `NEXDRA_BUILD_IN_TREE=1`.
- The Bootloader and the CLI (`hostBinary()`) look for the compiled host in that directory.
- Tests simulate the situation with a fake mount table and Android path names (70 bootstrap tests, dash and bash). **UNVERIFIED on a real Android device/Termux**: the shared-storage rules are inferred from documented Android behaviour, not observed.

## 0.13.0 (additions): opt-in full-screen workspace
- `nexdra ui` (or `NEXDRA_UI=1`): responsive conversation workspace (ui/ modules), same session code and protocol as the classic REPL; emulated-terminal tests only. See docs/TUI.md.
- `SessionParams.onLine` hook, `chatHostArgs`/`hasModel` exports, PageUp/PageDown keys; removed a duplicated `/permission` case.

## 0.13.0 (additions): UIRE and RAL foundations
- New crates `nexdra-uire` (intent contract, deterministic router, handler trait, intent log) and `nexdra-resources` (registry, lifecycle, usage specifications, adapter registry, broker, secret redaction, `resource`/`adapter` discovery sources, resource tools). No new third-party dependency.
- `nexdra-host resource|secrets|intent` and REPL `/resource`, `/secrets`, `/intent`.
- Session routes requests through UIRE (deterministic, logged); ACTIVE resources become tools; encrypted `FileVault` (OpenSSL sealing) with `secrets set|list|revoke` (value via stdin only).
- Not done: no model-backed interpreter, no real adapters, vault key lives beside the data. See NOT_DONE.md.

## 0.13.0 (additions): context intelligence and model cards
- `/context [all|usage|breakdown|driver|limits|cloud|history|optimize]`: local, read-only, per-category accounting of the real request with confidence levels, reconciliation against provider counts, cached-token handling, warnings and optimization advice. Telemetry is stored apart from the transcript.
- `/models card|compare|discover|refresh|filter|free|economical|local|list|benchmark`: a card for every model of every configured provider (unknown where nothing is known), provenance per field, pricing normalization, evidence-based classes, TTL caching, local (GGUF/Ollama/manifest) discovery, authorized benchmarks.
- Router: context-, cost-, reliability- and policy-aware selection; the agent loop passes per-request token estimates.
- Providers report cached input tokens. See docs/CONTEXT_MODEL_AUDIT.md.

## Unreleased
(Intentionally empty: nothing is pending. All versions below are **local releases**: built, tagged and delivered as files; none has been published to a public repository or release page.)
## 0.13.0 (toolset, prompt fix, request runtime completion)
- Also: ACS auto-acquire (fixes read-only agents), central `NexdraPaths` + `migrate`, plan controller (strict/warn, path contracts, checkpoints, resume), permission preflight, `powershell` tool, architecture cross-check and numeric doctor versions, isolation and five-minute tests, `serve` cancel race fix.
- Added workflow, push_notification, team tools, LSP, MCP resource tools, ask_user; `serve` routes questions; TypeScript CLI uses `serve`; journal compaction; ACS default; `deps --approve` fix; single-source version checks; Bootloader Build Monitor (+tests).
- Fix: duplicated prompt lines on Termux-style terminals (diagnostics to file; terminal handoff lifecycle). Verified in a pty emulator and a real pty only, not on Termux.
- Dependency Manager (`nexdra deps`), model picker with retry, activity monitor.
- Request runtime: durable journal, scheduler, Protocol V2 (Rust/Python/TS golden parity), `serve` host command, per-request cancel, universal tool calling for models without native tools, crash-injection tests.
- Journal compaction (`Journal::compact`, atomic `Storage::replace_all`), `schedule_*`, mailbox and `ask_user` tools; host protocol `question_request`/`question_response`.
- New crate `nexdra-dev-tools`: glob, grep, edit, notebook_edit, task_create/get/list/update/stop, bg_start/output/wait/kill/list, worktree_create/list/remove (12+2 integration tests through the real Executor).

## 0.12.0 (request runtime foundation, Bootstrap/Bootloader/Rescue)
- New crate `nexdra-request-runtime` (appendix B, C, F, G, L1 foundations): contracts + golden fixtures, lifecycle compare-and-transition, atomic API admission with injectable clock (36 tests). Integration map: `docs/architecture/REQUEST_RUNTIME.md`; decisions D-120..D-124. The scheduler, durable acceptance, Protocol V2, host interface and tool-calling parts are NOT built yet.
- Fix: event ids were process-local (duplicates across restarts); they now include a run epoch.

## 0.12.0 (Universal Bootstrap, Bootloader and Rescue: POSIX sh track)
Implemented and tested on Linux x86_64 under dash and bash only. PowerShell/Windows, Bash-specific entries, macOS, Termux and ARM32 were NOT run or written (see NOT_DONE.md).
- `START-NEXDRA-UNIX.sh`: self-verifying entry (SHA-256 against `manifests/files.sha256`), platform/interpreter detection, distribution + project manifests (stable `project_id`), project discovery that never guesses, installed/portable modes with approval, user-level `nexdra` command (never overwrites a foreign file), registry, `--diagnose/--verify/--repair/--uninstall-launcher`, English/Arabic, exit code 64+BOOT.
- Bootloader (`bootloader/posix`): failed-boot tracking and Recovery threshold, project locks (stale only if owner verified dead), Environment Doctor (reports, never installs), incremental content-fingerprint build, test manager, instance list/graceful stop, last-known-good with hash-verified binary backup and approved restore, line-based menu + slash palette.
- Runtime side (`interfaces/cli_typescript/bootlink.ts`): instance record, real health, heartbeat, `health/service_info/shutdown` requests. Contract: `docs/contracts/bootloader-runtime-protocol.v1.md`.
- `START-NEXDRA-BASH.sh` (same verified code under bash); `START-NEXDRA-WINDOWS.cmd/.ps1` + `bootstrap/powershell` (written, NOT run: no PowerShell here; limited scope, no Windows Bootloader).
- Instance control `drain/resume/maintenance/maintenance-exit/attach` (runtime and Bootloader, protocol v1 extended), arrow-key menu, Arabic Rescue.
- Independent Rescue (`rescue/posix/rescue.sh`). Tests: 45 Bootstrap, Bootloader suite, 11 Rescue, 9 bootlink, 1 real-runtime pty end-to-end.
## 0.11.0 (permission system: ACS, the Autonomous Capability System, added as a mode of the one Permission Engine)
Implemented and tested locally (Linux x86_64; scripted models; real processes). Android ARM32/Termux was NOT run.
- **Three permission modes per agent**, persistent in `acs.json`: **ACS Only** (default for new agents), **Traditional Only** (the previous behaviour, unchanged), **Hybrid** (both must allow; explicit denial in either wins). One engine, one choke point (`PermissionEngine::authorize_tool`).
- **ACS**: the model asks for a capability (`request_capability` tool; open kind catalogue; scope = workspace, path prefix or glob; optional tool restriction), receives a temporary, scoped, revocable delegation automatically within the person's policy, and continues without per-step approval. Every operation is re-validated at execution time. The person is asked only for what is beyond policy; administration and secrets are never delegable; explicit DENY/PROMPT rules and invariants are never overridden.
- Absence of a grant is reported as its own kind (`missing_capability`), distinct from explicit denial, invariant, declined approval, approval required and ACS failure (`DenialKind`). Failure never implies approval.
- **Safe switching and migration**: a mode change or session start revokes all delegations; policy tightening revokes grants it no longer allows; an existing installation keeps Traditional for agent `main` (implicit migration), a fresh one defaults to ACS; unknown mode -> Hybrid; damaged config -> last good copy, else Hybrid; hot reload with out-of-process revocation.
- **Administration**: `nexdra acs show|mode|new-agent-mode|policy|revoke|revoke-all|audit` and `/permission` in the interactive CLI (reason required, validated, atomic, hash-chained `acs.audit.jsonl`). `nexdra run --permission-mode acs|traditional|hybrid --agent NAME`. The CLI no longer forces `--mode dynamic`/`--allow READ` on every request, so an ACS agent is not told its flags are ignored; `/allow` and `/mode` still set the traditional ones.
- The configuration directory (policy, mode, audit) is protected from every tool.
- Events `acs.*`; `permission.decided` gained `permission_mode`, `acs_delegations`, `denial_kind`, `tool` (additive). Contract: `protocols/acs-delegation.v1.md`. Design: `docs/architecture/ACS.md`.
- Tests added: 14 kernel unit, 33 engine integration (modes, expiry, expansion, revocation, explicit deny, missing vs explicit, failure injection, mode switching, path traversal, symlink escape, command injection, privilege escalation, cross-session/principal, expired reuse, concurrency, conflicting policies, unauthorized policy modification, hot reload), 7 tool-through-Executor, 1 extension, 11 real-host end-to-end, 3 CLI (TypeScript) and 1 REPL. Existing suites that test the Traditional system now pin it explicitly (`--permission-mode traditional`) because a fresh configuration defaults to ACS. `scripts/check_acs.sh` runs the ACS subset (for the device).
- Hardening found by review: `request_capability` rejects negative or oversized `duration_seconds`/`max_uses` instead of wrapping them; `--max-active` is range-checked on 32-bit.
- **Extensions in ACS**: a loaded extension is offered as `service.<id>` (EXTERNAL_SIDE_EFFECT, valid only through its own tools, removed with its delegations on unload).
- **Live switching verified in one running host session**: the mode is changed from another process while a session runs; the next decision already uses the new mode and nothing carries over (test `acs_e2e`). The test-only scripted provider gained `delay_ms`.
- **Configuration integrity**: `acs.json` is obeyed only when the hash-chained audit record vouches for it. A hand edit is ignored (last trusted copy, else Hybrid), reported by `acs show`/`acs audit`, and adopted only by `nexdra acs adopt --reason ...`. Tamper-evidence, not prevention against a same-user forger.
NOT done / not verified: see NOT_DONE.md ("permission system v0.11.0"): Android ARM32/Termux (not run), delegations not persisted across restarts (by design), a same-user forger who rewrites the whole audit chain.
## 0.10.1 (handover preparation; no code change)
- Added `HANDOVER.md` (repository map, first-hour procedure, conventions, verified/unverified status, known limits, checklist); README and ARCHITECTURE point to it; the audit now requires it. Version metadata only.
## 0.10.0 (security and accounting completion: encrypted waiting conversations, signed registries, ranking tokens, cheaper long runs, second built-in hook)
Implemented and tested locally (Linux x64; scripted/mocked models; real OpenSSL 3.0.13 for the crypto):
- **Encrypted waiting sub-agent conversations.** `<state>/tasks/<token>.nxs` is AES-256-CBC (PBKDF2) ciphertext, signed with Ed25519 (encrypt-then-sign: tampering or truncation is detected before decryption). Keys live in `<state>/keys` (0700; files 0600), created on first use. v0.9.0 plain `.json` files are sealed on first open and the plain copy removed. If OpenSSL 3 is missing the store is refused and waiting conversations stay in memory for that session only (never plaintext on disk).
- **Digital signatures for feature registries.** `features registry-keygen`, `registry-index --sign-key`, `registry-add --key PUBLIC.pem`. A trusted registry must carry a valid `index.sig` (Ed25519 over the exact bytes of `index.json`); a changed index, a stripped signature or a different publisher's signature is refused outright. The SHA-256 package digests remain the second link (key → index → digests → files). Adding a registry without `--key` now requires `--allow-unsigned` (audited refusal otherwise); unsigned registries are marked UNSIGNED in `registry-list` and install notes. `registry-list` shows the key fingerprint (compare it with the publisher out of band). Removing a registry removes its key.
- **Model-ranking tokens are counted.** Host-internal model calls (capability ranking) are added to the run's input/output totals and count against `max_total_tokens` (new `ModelClient::take_side_usage`). With sub-agents sharing one client the split between parent and child totals is approximate; the sum is right.
- **Cheaper long runs.** Each conversation unit's text and token estimate are computed once instead of on every step, and the unit lookup is no longer quadratic. 2,000 steps with 8 KB results: 97.5 s → 48.4 s (release, single runs). Memory is NOT reduced: it grew from +78.8 MB to +93.9 MB because the measured text is cached. Per-step cost is still O(history) because the whole retained history is assembled and sent each step.
- **Second built-in hook `builtin:secret-in-arguments`** (pre-tool; restrict-only): blocks a call whose arguments contain the VALUE of a credential held in the environment (`*_API_KEY`, `*_TOKEN`, `*_SECRET`, `*_PASSWORD`, `*_PASSPHRASE`, value >= 12 chars). The refusal names the variable, never the value. Discoverable with its skill; `hooks disable` with a reason switches it off.
- New tests: kernel/tests/ossl.rs (3), features registry signing (+5), orchestration sealed store (+2), host (+3: signed registries, secret hook through the real host, hook unit), agent-loop side-usage test, TypeScript `wrapper.test.ts` (3: signed-registry flow, hooks, six concurrent installs into one store).
- Crypto is NOT written in-house (spec: no custom cryptography): it uses the system `openssl` binary (`NEXDRA_OPENSSL` names another). OpenSSL is an optional runtime tool, not a Cargo/pip dependency. On Termux: `pkg install openssl-tool`.
NOT done / not verified: see NOT_DONE.md ("security and accounting completion v0.10.0"). Real providers, Android ARM32/Termux and real weak networks were still NOT run.
## 0.9.0 (completion phase: multi-turn children, wider child discovery, model-assisted ranking, feature registries, built-in hook, context accuracy)
Implemented and tested locally (Linux x64; scripted/mocked models and local fault-injection only):
- **Multi-turn children:** a child may end its turn with `{"status":"needs_input","question":"..."}`. The task result becomes `needs_input` with the question and a one-time `resume` token; the conversation is kept in a private store (`<state>/tasks`, 0600, max 16, 7 days, removed when the child finishes). A later `task` call with only `id`, `resume` and `reply` continues the same child (same card, tools and limits) even in a later session. Only the delegating agent may resume; the child is derived again from the caller's CURRENT permissions; at most 5 questions per child. A card with `may_speak_to_user` shows its question to the person (`agent.message`, `awaiting_reply`). The system prompt lists waiting tokens (never the question text).
- **Child discovery of all permitted kinds:** children now discover skills, workflows, features, MCP servers and hooks (read-only guidance; none activates a tool). Tools stay limited to the task's list; the agent kind stays excluded (no nested delegation).
- **Model-assisted ranking (opt-in):** `--model-ranking` / `NEXDRA_MODEL_RANKING=1`. Reorder-only; invented ids ignored; availability still first; any failure keeps the deterministic order; cached, at most 20 calls per catalogue; its model call is not streamed to the screen. Fixed along the way: a reorder could previously put an invalid hit ahead of available ones.
- **Feature registries:** local registries (`index.json` with SHA-256 package digests), `features registry-add|registry-remove|registry-list|registry-index|search|get`. `get` resolves dependencies (highest matching version, backtracking), verifies every package before installing anything, installs dependencies first, is all-or-nothing, never changes already-installed features, and enables only with `--enable`. Local paths only; no network registries; no signatures.
- **Built-in hook:** `builtin:session-close` (SPEC V1.1 "closing a session deletes its artifacts"): deletes the closing session's unpinned artifacts. Discoverable like any hook (with its skill), switchable by the person with `hooks disable`.
- **Context accuracy:** the token estimate now distinguishes prose, punctuation and non-ASCII text, and the agent loop calibrates its budget against the input-token counts providers report (this also accounts for tool definitions, which were not counted before). No tokenizer is bundled; accuracy against a real model's tokenizer is not verified.
- **Measurements:** long-run memory test (250 steps by default, 2,000 with `NEXDRA_MEMORY_STEPS`), real-socket weak-network fault injection (resets, stalls, closed connections, 503, slow healthy streams).
- `scripts/owner_verify.sh`: one script for the owner's real-provider and real-device checks; writes a report with no credentials.
- New document `docs/INTEGRATION_AUDIT_v0.9.0.md`.
NOT done / not verified: see NOT_DONE.md ("completion phase v0.9.0"). Real providers (Cloudflare Qwen), Android ARM32/Termux and real weak networks were NOT run.
## 0.8.0 (completion: delegation, all discovery kinds, feature packages, hook management)
Delegation (Agent Cards now run):
- `task` accepts `agent: "<card id>"`. The card is validated by the same code discovery uses (invalid, renamed, oversized or authority-carrying cards cannot run; versions must be `1.2.3`), its instructions are added to the child's prompt, and the child runs as that specialist. A card adds a name and instructions only: `needs_tools` are *requirements* the delegating task must list itself, and the child's permissions are still the parent's intersection (`derive_child`), so a card never widens anything. Recursion, depth, concurrency, timeout and cancellation limits are the existing task-manager ones.
- Children follow the same Harness-first rules as the main agent: each child has its own catalogue, starts with only `discover_capabilities`, loads tools from ITS allow-list, cannot see or change its parent's loaded set, cannot discover agents, and cannot reach `task`. (`--all-tools` keeps the old direct tool list.)
- `may_speak_to_user` is enforced: only a card that declares it can put a message in front of the person (`agent.message`, shown as `[agent] text`); everything else speaks to its parent through the task result. Task events carry the agent name.
- Result validation no longer counts `discover_capabilities` as work: a child whose only successful call was a lookup is rejected as "no tool call succeeded".
Discovery:
- New kinds: `skill` (standalone skills, with `version`/`requires`), `workflow` (versioned, ordered guidance with `requires`/`uses`; text only), `feature`, `mcp` (declared servers, started or not; the model cannot start one). Dependencies (`requires: kind:id`) are resolved by the catalogue: missing, unavailable or cyclic dependencies make a capability `invalid` with the reason and refuse its load. Duplicate ids inside a kind are reported (first wins); an id shared by two kinds must be disambiguated with `kind`.
- Ranking is weighted (id/name over tags over summary), stemmed, deterministic, available-first. An optional model-assisted ranker hook can only reorder the candidates and falls back to the deterministic order on any problem; **none is wired by default**.
Feature packages (new crate `nexdra-features`, data only):
- `nexdra features list|validate|install|enable|disable|upgrade|rollback|remove|recover`. A feature is a directory with `feature.json` plus `skills/`, `workflows/`, `agents/`; it cannot contain code, extensions, hooks, MCP servers, links or permission declarations. Dependencies are `{feature, version}` with `^ ~ >= > <= < =` requirements; cycles, missing/disabled dependencies, version conflicts and id collisions between enabled features are refused. Installs are staged, validated as copied, checksummed (SHA-256 per file), moved into place and committed by one atomic state write behind a journal; `recover` repairs any interruption; a tampered payload is detected, disabled and flagged. Only the person runs these commands (audited in `features/audit.log`); the model can only discover.
Hooks:
- `nexdra hooks list|disable|enable`. Disabling needs `--reason`, is audited, persists in `hooks.json`, applies to a running session on its next tool call, and an unreadable file disables nothing. Run order and overlapping hooks are visible in discovery and `hooks list`. A hook must pass a start-up probe (a boolean `allow`) or its extension is refused at load; a hook whose process died is reported `invalid`.
Other:
- Anthropic and Gemini adapters validate external data like the OpenAI-compatible one (shared `shape.py`).
- `cargo fmt --check` is now part of `scripts/check.sh` (a one-time `rustfmt.toml` + reformat touched many files without changing behaviour).
- TS CLI: `nexdra features`, `nexdra hooks`, `--agents DIR` pass-through.

## 0.7.2 (agent-loop boundary fix: the v0.6.6 `str + int` crash)
- **Root cause found and reproduced on v0.7.1** (it was NOT fixed by earlier releases): in `providers/openai_compat.py`, a streamed tool call's `arguments` was appended with `slot["args"] += fn.get("arguments") or ""`. A gateway that sends `arguments` as a number (`TypeError: can only concatenate str (not "int") to str`) or as an already-parsed object (`... not "dict"`) crashed the adapter; the non-streamed path had the same flaw for objects. Other shapes failed the same way: non-numeric tool-call `index` (`'<' not supported`), `choices`/`delta`/`tool_calls`/`function` of the wrong type (`AttributeError`), non-string `finish_reason` (`unhashable`). Whether Cloudflare's Qwen2.5-Coder really emits such a payload is **unverified** (no live Cloudflare run was possible); the adapter was wrong in any case.
- Fix at the boundary: external data is normalised and validated before it touches internal types. Object arguments are accepted, text arguments are concatenated, anything else is a structured `bad_response` error. Wrong-typed content/choices/deltas are rejected the same way; missing or odd tool-call indexes fall back to position; ids are coerced to text.
- `run_with_fallback` now guards every provider call: an unexpected exception inside any adapter becomes a recoverable `bad_response` (so retry, stream fallback and model fallback apply) instead of ending the turn; `IntelligenceService.generate` guards the rest.
- New private diagnostics log (`nexdra_intel/diag.py`): full tracebacks go to `state/diagnostics.log` (or `NEXDRA_DIAG_LOG`), owner-only (0600), credentials redacted, rotated at 1 MiB. Tracebacks and secrets are never put on the protocol stream or in the error text.
- Regression tests drive the real path (HTTP mock -> adapter -> fallback runner -> service); they fail on the v0.7.1 adapter and pass now.

## 0.7.1 (hooks have skills)
- **Hooks are a discoverable capability kind (`hook`) with their own skills**, like tools: an extension declares `"name"`, `"description"` and `"skill"` (a relative text file) on each hook in `extension.json`; `discover_capabilities` lists them as `<extension>:<name>`, shows `invalid: no usage skill` when none is declared, and `load` returns the guidance. A hook is not a tool: loading one makes nothing callable and cannot enable, disable or change it, and the skill grants nothing. Hooks vanish from discovery when their extension is unloaded.

## 0.7.0 (Harness-first discovery, tool+skill bundles, Orchestrator, Agent Cards; Linux x64, mocks only)
- **Capability discovery**: a run starts with `discover_capabilities` and `plan` only; tools are found (`search`, bounded and paged), inspected and loaded on demand. Loading returns the exact schema and the tool's own usage skill together and makes the tool callable; unloaded tools are refused without running. `--all-tools` keeps the old behavior. See docs/architecture/HARNESS_FIRST.md.
- **Tools carry skills**: built-in, extension (`"skill"` in the manifest) and MCP (`mcp.skills`) tools; a missing, empty, oversized, version-mismatched or non-naming skill makes the tool unloadable and visible as `invalid`. Found and fixed during testing: the hook wrapper hid every tool's skill.
- **Orchestrator** is the only default agent (`system/main` 3.0.0 + `agents/orchestrator`); the unused analyst/coder/researcher prompts are removed. **Agent Cards** (`<config>/agents/<id>/agent.json`, or `--agents DIR`) are validated and discoverable; a card cannot grant authority.
- The environment prompt no longer lists every tool.
- Includes everything planned as 0.6.6 notes below this entry (0.6.6 was released earlier).

## 0.6.6 (state lock on Android, Groq/Cloudflare access errors, adjustable network settings; Linux x64, mocks only)
- **State lock (Android/Termux).** The old lock decided whether a leftover LOCK file was stale by reading `/proc` only when `target_os = "linux"`; Android reports `"android"`, so a crashed run left the state directory locked for good. The lock is now an OS advisory lock (`File::try_lock`, flock on Unix incl. Android): the OS releases it when the process dies, so a crash cannot leave a stale lock. A pid-file fallback (guarded takeover, ownership token, in-process reservation) is used only on file systems without locking. Cleanup removes a pid file only if it still holds its own token; two simultaneous recoveries never both acquire. Nothing in the state directory is deleted to recover. Needs Rust >= 1.89.
- **Cloudflare Workers AI** has its own provider type (`cloudflare`): chat stays on `.../accounts/{ID}/ai/v1/chat/completions`; discovery uses `GET .../accounts/{ID}/ai/models/search` (task/search/author, pagination with safeguards, `@cf/...` ids kept byte for byte). Entries written by 0.6.5 (`openai_compat` + Cloudflare URL) are upgraded when read; nothing is rewritten or deleted.
- **Honest error classes.** 401/402 = credential; **403 is no longer always "auth"**: `forbidden` (permission/plan/region) versus `blocked` (Cloudflare error 1010 edge denial of the client, key not judged). 404/405/501 = `unsupported`, never a bad key. `forbidden`/`blocked` are not retried against the same provider but may fall back to another. Messages carry the HTTP status and a body scrubbed of the key.
- **User-Agent** `Nexdra/<version> (model-agnostic agent runtime)` on every provider request (before: none). Not a browser string; no bypass of any security control.
- **Discovery makes one model-list request** (it used to list twice). If listing is blocked or unsupported, nothing is marked unavailable or deleted, and models can still be registered and chosen by hand; they are reported as NOT verified.
- **Adjustable network settings** (`network.json`; `nexdra network show|set KEY VALUE|reset`): idle_timeout_s, total_factor, max_stream_s, retries_same, continue_min_chars, status_after_s, stream_fallback, partial_continue. Bad values are rejected on `set`; a bad or damaged file falls back to defaults with a warning and is covered by `config repair`.
- **Live status line** at a terminal: after `status_after_s` of silence, "Waiting for the model... last data Ns ago (Ctrl-C cancels)", rewritten each second, cleared on data, paused during approvals; never over streamed text; not with `--json`. Notices ("connection dropped, continuing...") are shown.
- **Partial text is kept** when a stream is cut after at least `continue_min_chars`: the next attempt gets the text as assistant context plus an instruction to continue without repeating; a repeated start is trimmed.
- **Tool memory after a connection failure:** "Continue where it stopped" resumes the FAILED session (its tool results are in the transcript) with a continue prompt, instead of starting the request over.

## 0.6.5 (confirmed workarounds; weak-connection handling; Linux x64, mocks only)
- **Workarounds are asked, not printed.** After a failure the host tags the result with `offer` (`no_plan`, `network`, `empty_reply`); the REPL (a pick list) and `nexdra run` at a terminal ask before re-running: without the plan requirement (`--no-plan`), again, or again without streaming (`--no-stream`). The choice applies to that request only, at most 3 re-runs, never with `--json`/`--yes`/no terminal, and permissions, rules and approvals still apply.
- **Truncated streams are errors.** A stream that stops without `[DONE]`/finish reason (OpenAI-compatible) or `message_stop` (Anthropic) used to be accepted as a short answer; it is now a retryable connection error (Gemini already did this).
- **Timeouts:** the stream timeout is the longest *silence*; a stream that keeps delivering may run up to 10x that (max 900 s). Before, a long answer was cut at the single timeout.
- **Retries:** a dropped or silent connection gets one more retry than other errors; if streaming keeps failing, one ordinary (non-streamed) request is tried before moving to another model (`model.stream_fallback`). Partial text from a failed stream is discarded (as before). `retries_same=0` still means none.

## 0.6.4 (recovering from mistakes; Linux x64, mocks only)
- **Empty model reply** is no longer a silent "completed": the model is told and asked again (twice), then the run stops with an explanation (`agent.model.empty_reply`).
- **A model that ignores the plan tool** is stopped after 4 refusals with nothing changed and a message naming `--no-plan`, instead of running to the step limit.
- **Damaged config files** (`providers.json`, `selection.json`, `credentials.json`): every write keeps a `.bak` of the last good version (credentials backup stays owner-only); the error names the fix; `nexdra config repair` sets the damaged file aside as `.broken-<time>` (never deleted) and restores the backup.

## 0.6.3 (Groq, Ollama Cloud, Cloudflare Workers AI; Linux x64, mocks only; no real service tried)
- New provider kinds `groq`, `ollama-cloud`, `cloudflare` (REPL `/provider`, `nexdra provider add --kind ...`, `--account-id` for Cloudflare; `NEXDRA_PROVIDER=groq|ollama-cloud`). They reuse the OpenAI-compatible adapter; endpoints taken from each service's documentation.

## 0.6.2 (secret-input fix for narrow/slow terminals; Linux x64, mocks only; NOT yet confirmed on Android Termux)
- Reported: pasting an API key at `/provider` showed "(73 characters entered)" repeatedly, counting down.
- Fixed in `tui.ts`/`keys.ts`: (1) the prompt is written once and only a short status line is repainted, so a paste that arrives one character per read no longer stacks one line per keystroke on a phone-width terminal (reproduced with the old code: 50 lines for 49 characters at 40 columns); (2) an escape sequence split between two reads (including the bracketed-paste markers) is held until its rest arrives (60 ms), instead of becoming the Escape key (cancel) plus the text `[200~` in the key; (3) opt-in `NEXDRA_INPUT_DEBUG=1` prints, to stderr, only the number of printable characters and the control bytes of each read, never the text, so the owner can see what the device actually sends.
- The key is stored exactly as before (stdin to the host, owner-only file); nothing about storage changed.

## 0.6.1 (decision order, failure causes, rollback reach; Linux x64, mocks only)
- **Decision order documented and tested** (`docs/architecture/DECISION_ORDER.md`): contextual refusals in the loop only restrict; the engine applies invariants, DENY, rules, ALLOW (waiving relaxable approvals only), id-bound approval, default deny.
- **Approvals bound to a request id with expiry** (`--approval-timeout`, default 300 s); stale, missing and expired answers decline; `approval_expired` line.
- **SHA-256 audit chain** for `rules.audit.jsonl` (`checksum::sha256_hex`, vectors checked against Python hashlib); `rules audit` reports `chain_ok`.
- **Hot reload** of `rules.json` during a session, validated, last-valid kept, each outcome audited.
- **Rollback journal**: write-tool changes recorded; `nexdra rollback SESSION [--path FILE] [--dry-run]`, `/rollback [preview]`; conflict protection; archived after use. Shell-command file changes are detected and reported as not restorable.
- **Tool errors say what to do next** (`next:`); the same failing call stops after 3; failures with the same cause stop the tool after 5 in a row.
- **Causal rule**: overwriting an existing file that was not read or created in the run is refused with a hint.
- `agent.plan.deviation`, `agent.causality.refused`, `agent.tool.repeat_blocked` events.

## 0.6.0 (execution architecture applied in place; Linux x64, mocks only)
- **Policy rules with mandatory reasons** (`rules.json`, `kernel/src/rules.rs`): action, category, pattern, priority, enabled, reason. Precedence: invariants, then any DENY, then priority, then specificity, then the more restrictive action. Every segment of a compound command is evaluated. Rules can tighten any decision but relax only approvals the engine marks relaxable; invariants cannot be relaxed. A rule without a real reason is refused at load/add/edit; removal and disabling need a reason too. Atomic validated save, last-valid fallback, audit log.
- **Dynamic Mode is now rules**: the host-side `auto_grant` list is gone; default rules (each with a reason) reproduce it and add guard rails (`.git` internals, `cargo publish/install`, `npm publish`). Ask and read modes ignore ALLOW rules.
- **Risk levels** GREEN/YELLOW/RED/CRITICAL on every decision and approval prompt.
- **`/rules`** (REPL command forms and a menu) and `nexdra rules ...` / `nexdra-host rules ...`.
- **Plan before acting**: the agent must submit a plan (objective, steps each with a reason and expected result, completion criteria, risks) through the `plan` tool before any tool that changes anything; reading is allowed first; revisions need a reason; the plan is shown to the person, re-shown to the model each step, and saved. `--no-plan` removes the rule.
- Fix: a command implying a requestable category (e.g. `pip install` with INSTALL requestable) is now an approval instead of a hard denial.
- Prompts: each standing rule states its reason; new "Plan before you act" section.
- Breaking: library users of `RunOptions.auto_grant` use `rules_relax`; `ApprovalRequest` and host `approval_request` lines gain `risk`.

## 0.5.1 (documentation audit response; Linux x64, mocks only)
- Docs: README honest status and Termux procedure, per-version status table, NOT_DONE current-state table, KNOWN_ISSUES closed/historical markers, owner-reported Termux evidence, audit response in `docs/audit/`, `docs/operations/UPGRADE_POLICY.md`.
- Shell tool environment allowlist widened (`HOME`, `CARGO_HOME`, `RUSTUP_HOME`, `PREFIX`, `LC_ALL`, `LC_CTYPE`); credentials still excluded (tested).

## 0.5.0 (completion pass; Linux x64, mocks only)
- OpenAI-compatible/OpenRouter: errors embedded in 200 replies and mid-stream are raised as classified provider errors.
- Model registry: file locking and merge-on-save (no lost updates between processes).
- REPL history persists between runs; `--context-tokens` / `NEXDRA_CONTEXT_TOKENS`.
- Dynamic Mode: input redirects, here-strings and `python3 -` are never auto-approved (found by the new fuzz tests).
- `scripts/install.sh`, `scripts/release_build.sh` (SHA256SUMS), `scripts/sbom.py` + `docs/SBOM.json`, fuzz/property tests, `scripts/bench.py`, user manual, runbook, contracts doc.
## 0.4.1
- Review follow-up: path-checked build tools in Dynamic Mode, event-rendering tests, flake-hunt record. (Details under 0.4.0 below.)
## 0.4.0
- **Dynamic Mode** is the default (`--mode dynamic|ask|read`, `/mode` in the REPL; `read` is the old behaviour). The host approves WRITE and build/test commands (cargo, python, node, make, ...) inside the workspace by itself, logs each as `permission.auto_granted`, shows it on screen, and tells the model. Deletion, network, installs, unanalyzable commands, paths outside the workspace and secrets are not auto-approved.
- `/conversations` (alias `/resume`) and `nexdra conversations [--open ID]`: list conversations (title, date, request count), open one as readable messages, continue it.
- Dynamic Mode path safety: arguments of build/test tools must resolve inside the workspace (symlinks followed); inline code (`-c`, `-e`), expansions, tildes and globs are never auto-approved.
- Kernel: `DEV_PROGRAMS` get a milder approval reason than unknown programs; `UNLISTED_COMMAND_REASON`.
## 0.3.0 (from the Termux v0.2.2 report; tested on Linux x64 with mocks only)
- Permission requests: `requestable` categories ask the user per call instead of hard-denying; "for this session" option only for the missing-permission case; ADMINISTRATION/ACCESS_SECRET never requestable (F-05).
- Conversation continuity: follow-up requests carry the earlier transcript; `--resume`, `/new`, `/resume` (F-04).
- REPL input: bracketed paste, multi-line paste as one unit, wide-character widths (F-07).
- Prompt: guidance on requestable permissions and on missing requirement vs missing permission (F-06).
- Single `VERSION` file with consistency check (F-08); `intelligence/requirements.txt` (F-02).
- Fixed: CLI chose a stale release binary over a newer debug build; clippy `items_after_test_module`.
- Real providers: Gemini and OpenRouter adapters, streaming, retry/fallback with `Retry-After`, environment configuration, `scripts/provider_check.py` (tested against local mocks only).
- Host: user configuration store, `provider`/`models`/`model` commands, session precedence (environment > saved selection > explicit file), module stderr shown on start failure, streamed deltas and cancel-during-stream, `--no-stream`, `--config`.
- Brain prompts (`system/main` v2, `system/environment`, `system/safety` v2) with real session facts filled in.
- TypeScript CLI: interactive REPL with live slash-command menu, pickers, hidden key input, provider wizard; `nexdra provider|models|model` commands.
- Fixed: the scripted test provider's stream added a trailing space to its text.
- Repository skeleton, contracts, decision records and coding standards (Phase 0).
- Std-only Rust kernel: JSON, event envelope, event bus, identity, configuration, module registry, supervisor, platform detection, kernel binary (Phase 1).
- 53 automated tests (unit, architecture, end-to-end).
- Module protocol v1: Rust codec and process host, Python and TypeScript SDKs, fixture modules, 42 shared conformance vectors (Phase 2).
- 22 additional tests: 4 unit and 18 cross-language, for 75 in total.
- Permission engine with principals, default deny, approval hook, path confinement, command analysis and audit events (Phase 3).
- Tool runtime crate (registry, schema validation, authorizing executor) and built-in Read, Write and Shell tools (Phase 3).
- Module process start now requires an EXECUTE decision; ungated spawn renamed `spawn_unchecked`.
- `platform::create_symlink` adapter. Cargo workspace now has three crates.
- V1.1 data plane: artifact manager (CRC-32, TTL, session scoping, bounded reads/search), protected paths, `Target::Artifact`, 64 KiB event limit.
- Shell output manager (spill to artifacts with summary, highlights, partial output on cancel/timeout), `artifact` tool, `ExecError::Interrupted`.
- Tool classification, scheduler and streaming executor; Shell/Write classified as exclusive, Read/Artifact as parallel-safe.
- Phase 4: Python intelligence package `nexdra_intel` (normalized model interface, OpenAI-compatible and Anthropic adapters, registry, discovery, router with fallback, Prompt Manager), prompt files, module entry point, 90 Python tests.
- Phase 7 (state crate): event log, snapshots, memory backend, context manager, recovery; 19 tests.
- Phase 5: agent loop crate (controls, trace, context integration, module model client), scripted-model tests and a Rust -> Python -> tools end-to-end test; unknown-tool calls no longer abort sibling calls.
- Phase 6: orchestration crate (task manager, `task` and `todo_write` tools, dependency waves, result validation, cancellation propagation); 21 tests.
- Phase 8: extension crate (manifests, hot-plug manager, hooks, skills, MCP adapter); `Executor::unregister/replace/get_tool`; 16 tests.
- Phase 9: host crate (`nexdra-host`, `nexdra-recover`), state lock, session persistence/inspection, TypeScript CLI; 7 Rust and 8 Node end-to-end tests.
- Phases 10-11 (partial): `scripts/check.sh`, `scripts/audit.py` (+tests), `scripts/release_check.py`, golden-file format test, CI workflow (unrun), platform notes, migrations notes, security test index.

- Memory & Context Intelligence (spec v1.0): new crates `memory` and `capabilities/memory_tools`; journal/catalog/lexical/vector/graph, hybrid retrieval, lifecycle, context manager, token analysis, job scheduler, `memory` tool, legacy import, `nexdra-mem` CLI; see docs/MEMORY_AUDIT.md and the NOT_DONE section for limits.

### 0.13.0 (additions: global command + transparency)
- Global command: portable mode now registers the `nexdra` launcher too; shell profiles are backed up before `--add-path`; relocated/broken launchers are detected and repair is offered; metadata file `command.meta`; Windows launcher + User PATH written but UNVERIFIED (see NOT_DONE.md).
- `/memory` (stats, search, recent, retrieved, inspect, sources, health) and `/thinking` (summary, plan, steps, tools, context, tokens, history): local read-only reports from the Memory Engine, a memory-retrieval log and an agent-event trace; Arabic/English; `nexdra memory|thinking` for non-interactive use.
- Provider `reasoning_summary` is carried through when supplied; new `kernel::tracelog` bounded log helper.
