# Security

This document describes the security model of Nexdra (Alpha), what it does and does not protect against, and how to
report a vulnerability. Nexdra has **not** had an independent security review.

**The only official repository is <https://github.com/nnn308964-cpu/nexdra>.** Releases, checksums and updates come only from it. A copy,
fork or archive published anywhere else is not official; `nexdra update status` names any other update source as unofficial.

## 1. Reporting a vulnerability

Do not open a public Issue for a vulnerability. Use GitHub's private **Report a vulnerability** form at
<https://github.com/nnn308964-cpu/nexdra/security/advisories/new>. If private reporting is unavailable, contact the
repository owner before disclosure. Include the version (`nexdra version`), the platform, the smallest safe reproduction
steps, the impact, and a text-only proof of concept when necessary. Never include real API keys, passwords or private
data. Coordinate public disclosure after a fix or mitigation is available.

Supported versions: only the latest Alpha receives fixes. The Alpha channel gives no security-fix timeline.

## 2. Security model in one paragraph

A language model is untrusted. It can only ask for tool calls. Every call is validated against the tool's schema, its *needs*
(category, path, command, network target) are derived from the validated input, and each need is authorised by a single
permission engine whose default is deny. The user's policy (mode, rules, ACS policy) can only be changed by the user,
through commands that require a reason and are audited; the configuration directory is closed to every tool.

## 3. Permission architecture

| Mechanism | Role |
|---|---|
| Categories | Read, Write, Execute, Network, Delete, Install, AccessSecret, ExternalSideEffect, Administration. AccessSecret and Administration are never delegable |
| Risk tiers | GREEN, YELLOW, RED, CRITICAL, computed deterministically; shown in every approval prompt |
| Rules | allow / prompt / deny with category, pattern, priority and a mandatory reason. A matching deny always wins; rules may tighten anything but may only relax approvals the engine marks relaxable, never hidden shell constructs, paths outside the workspace, secrets or administration |
| Traditional mode | `dynamic` (reads, plus writes and build/test commands inside the workspace, each approval logged), `ask`, `read` |
| ACS mode | Read baseline plus scoped, temporary, revocable delegations within the user's policy (`auto_categories`, `auto_max_risk`, durations, limits); audit chain; configuration integrity check |
| Hybrid mode | Both must allow; a denial in either wins |
| Decision order | Fixed so that each stage can only make the answer stricter ([DECISION_ORDER.md](docs/architecture/DECISION_ORDER.md)) |

Configuration integrity: `acs.json` is vouched for by a hash-chained audit log. An edit made outside the permission commands is
ignored (not in force) until accepted with `nexdra acs adopt`. A person who can rewrite the whole audit chain as the same OS
user is **not** stopped; that cannot be prevented portably.

## 4. Execution isolation

**There is no OS-level sandbox by default.** An optional sandbox for the `sh` Shell tool is OFF until you set `NEXDRA_SANDBOX=auto` (`bwrap` or `seatbelt` name a backend; `nexdra sandbox` shows what this machine can do). When on, the filesystem is read-only, the home directory is hidden, only the workspace is writable, there is no network unless `NEXDRA_SANDBOX_NET=1`, and a command is refused (never run unisolated) if the sandbox cannot be created. **Platforms:** Linux uses Bubblewrap (tested); macOS uses Seatbelt/`sandbox-exec` (its live test passed on one GitHub Actions macOS runner: workspace writable, unshared home folder invisible, shared folder read-only, writes outside refused, no network; other macOS versions and real toolchains are untested); **Windows and Android/Termux have no sandbox**: there is nothing that can be done there without native API code or third-party tools, so shell commands are refused while the sandbox is on. **Your own files, folders and pictures** outside the workspace are invisible to an isolated command until YOU allow them: `nexdra access grant PATH [--write] [--for 2h]`, or the agent calls `request_access` and you are asked (you see the exact path, the mode and its reason; no answer means no), or you approve a command that names the path (that one path is shown to that one command, read-only). Grants are read-only unless write is approved, end by themselves (24 h by default, at most 24 h when the agent asked), can be listed and revoked at any time, and are audited in `access-audit.jsonl`; a drive root, your home directory itself, credential folders (`.ssh`, `.aws`, `.gnupg`, `.kube`, `.env`) and Nexdra's own state and configuration are never granted, whoever asks. The sandbox does not cover PowerShell, the Read and Write tools, or extensions. Permission decisions still record `isolation: none` (they are made before the command runs); the Shell tool's result carries the real `isolation` value. Not a boundary against a determined attacker: it limits what a command can reach, and a kernel or sandbox-tool flaw defeats it.

- Approved shell commands, build tools and extension processes run with the rights of your user account and can do anything
  that account can do. `dynamic` mode and ACS reduce questions; they do not confine programs. Use `ask` mode (or ACS with a
  conservative policy) for projects you do not trust.
- Paths are resolved and confined to the workspace (traversal, absolute paths, symlinks, sensitive files, empty and NUL
  paths are refused). Checks happen at use time, so a concurrent attacker with write access inside the workspace could race a
  symlink swap (time-of-check/time-of-use).
- Command analysis is a name-based heuristic. It can misjudge programs whose behaviour depends on arguments, and it does not
  understand shell aliases or functions. Commands it cannot analyse always ask.
- The shell tool runs with a cleared environment and an allow-list (`PATH`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`, `HOME`,
  `CARGO_HOME`, `RUSTUP_HOME`, `PREFIX`); credentials are never passed on. Output is bounded and process groups are cleaned up.
- The state directory is protected: tools cannot read or write it. One host runs per state directory.

## 5. External tools, extensions and MCP

- Discovery only reads manifests; it never executes extension code. Starting an extension process needs an EXECUTE
  authorisation and the process gets a cleared environment.
- Declared path arguments are confined by the kernel; the extension only sees resolved paths. NETWORK and
  EXTERNAL_SIDE_EFFECT need approval per call. `read_only` and path declarations in a manifest are trusted for scheduling.
- An extension process is not sandboxed beyond that: a started extension can use whatever the OS user can. Kernel checks apply
  to the declared tool arguments only.
- **Hooks** can only veto a call and fail closed, but they see tool input; install only hooks you trust. Built-in
  `builtin:secret-in-arguments` blocks calls whose arguments contain a credential value from your environment. Disabling a
  hook needs a reason and is audited.
- **MCP**: declared servers are started by the host only after authorisation. Their tools are assumed to need the permission
  categories you declared (never discovered from the server) and are assumed worst-case for side effects. Tested against a mock
  server only.
- **Skills and workflows** are text. They grant nothing. Feature packages are data only; only the user installs or enables them.
- **Registries**: SHA-256 digests verify package integrity; an Ed25519 signature verifies the index when a key is registered.
  A registry added with `--allow-unsigned` is shown as UNSIGNED and does not prove who published it.

## 6. Secrets and API keys

- Keys can be supplied through environment variables (`NEXDRA_API_KEY`, or a variable named with `--key-env`, stored by name
  only) or typed hidden and stored in `<config>/credentials.json`: **plaintext**, mode 0600 in a 0700 directory. It is not
  encrypted. Protect your account and backups accordingly.
- Keys never appear in events, command output lines, diagnostics logs or hook arguments (tested for provider keys). Redaction
  in audit events is best effort.
- Stored secrets can be used in a shell command as `{{secret:NAME}}` without the model seeing them: the value reaches the command as an environment variable, the command is never auto-approved, and stored values are removed from the command's output. A command that transforms the value before printing it (base64, splitting) defeats the output filter.
- The resource secret vault (`FileVault`) is encrypted at rest through OpenSSL (AES-256-CBC with PBKDF2, Ed25519 signature);
  values are never shown (`/secrets` handles aliases only). It does not protect secrets from other processes of the same user.
- If a key was ever displayed in a chat, log, recording or file, revoke it at the provider and create a new one.

## 7. Data storage and protection

| Data | Location | Protection |
|---|---|---|
| Configuration, provider list, keys, history | `$NEXDRA_CONFIG_DIR` or `$XDG_CONFIG_HOME/nexdra` or `~/.config/nexdra` | Owner-only permissions; stored provider keys are plaintext until you run `nexdra config encrypt-credentials` (then `credentials.sealed`, AES-256 + signature through OpenSSL 3; the key material is in the same directory, so this protects a copied or backed-up file, not another process of your user) |
| Sessions, conversations, events, snapshots, intent log, rollback journal | `<state>` (default `./.nexdra`, or `~/.nexdra` on limited storage) | Checksummed; closed to tools; **not encrypted**; snapshots contain prompts and transcripts (credential patterns are replaced with `[REDACTED]` when they are written); kept until removed: an optional retention policy (`nexdra storage`) can prune old snapshots, journals, checkpoints, task records and tool memory, and removes nothing until you set it |
| Waiting sub-agent conversations | `<state>/tasks`, keys in `<state>/keys` | Encrypted and signed with OpenSSL 3; without OpenSSL they last only for the session |
| Resource registry and secrets | `<state>/resources/` | Integrity-checked registry; vault encrypted |

Titles of conversations are the first request's text in plain files; do not paste secrets into prompts. Snapshots, plan checkpoints and
suspended-task records are passed through a pattern-based redactor before they are written (`kernel/src/redact.rs`): provider and
cloud keys, GitHub tokens, JWTs, `Bearer` tokens, PEM private keys, passwords in URLs and `password=`-style assignments become
`[REDACTED]`. It is a best-effort filter, not a guarantee: a secret with no recognisable shape (a short password in plain prose) is
not found, and a secret that already reached a provider or another file is not recalled. `nexdra redact-saved` (dry run; `--apply`
to write) cleans files saved earlier. Tool output kept in the event log is unchanged: the event log holds no tool input or output.

Model assistance is on by default: to order capability search results and to understand requests, short capability
summaries (names and one-line descriptions of tools, skills, workflows and resources) and the request text are sent to the selected model
provider in extra short calls. The model only reorders or proposes; it cannot grant or run anything. `NEXDRA_MODEL_ASSIST=0` turns it off.

## 8. Trust boundaries

```mermaid
flowchart LR
  M[Model output - untrusted] -->|tool calls| E[Executor + permission engine - trusted]
  E --> W[Workspace files]
  E --> X[Extension / MCP processes - trusted only as far as the OS user]
  U[User] -->|policy commands with reason| E
  C[(Config dir)] -. closed to tools .- E
  P[Provider network] <--> I[Python module - trusted by exact command]
```

Trusted: the Rust host, the Python intelligence module started by exact command, the user's own configuration. Untrusted:
model output, file contents the model reads, extension and MCP output, registry content until verified.

## 9. Known security limitations

- No OS sandbox unless you turn on the optional Bubblewrap one (Shell tool only, Linux; see above); no resource limits for child processes.
- Heuristic command analysis; time-of-check/time-of-use window on paths.
- Plaintext `credentials.json`; unencrypted state and snapshots; no retention policy.
- Best-effort redaction; transcripts may hold secrets.
- Network guard (`runtime/resources/src/netguard.rs`) is a library only; no adapter uses it yet.
- Provider network guard (`intelligence/nexdra_intel/netguard.py`, a separate Python implementation; the Rust `netguard.rs` below is still unused): every model-provider request refuses non-http(s) schemes and credentials inside the URL, refuses to send a credential header over plain `http://` except to loopback, refuses cloud-metadata/link-local/unspecified/multicast addresses always, refuses a host NAME that resolves to a loopback/private/CGNAT address (DNS rebinding; `localhost` and `NEXDRA_ALLOW_PRIVATE_HOSTS` names excepted; a literal address the person typed is allowed), connects to an address it checked, and refuses a redirect to another host or from https to http (urllib would resend the Authorization header). When an environment proxy applies the address check is skipped for that request. It guards provider traffic only: not the updater, MCP servers, extensions or shell commands.
- The model module is started by exact-command match and recorded as approved without a prompt.
- The host has no signal handler; an abrupt kill leaves a stale lock that is replaced on the next start (Linux).
- The archive is unsigned; verify it against checksums supplied by the publisher. The updater (`nexdra update`) trusts GitHub's HTTPS and the commit it names; it supports Ed25519 content signatures but the project has not published a key, so by default nothing is signed. It refuses unsafe archive paths, never touches user zones, backs up before changing, and never stores a token (an environment variable only). Pin an exact commit with `--ref <sha>` to review it first.
- Windows and macOS behaviour is untested.
- Security tests are listed in [docs/operations/SECURITY_TESTS.md](docs/operations/SECURITY_TESTS.md); they are not a substitute for an
  independent review.
