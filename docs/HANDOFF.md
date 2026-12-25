# Developer handoff

For the developer taking over this repository. Read this first, then [AGENTS.md](../AGENTS.md) (the working rules) and
[UNIFIED_ROADMAP_STATUS.md](UNIFIED_ROADMAP_STATUS.md) (what is built, what is verified, and, stated plainly, what is not).
This file does not state the product version: it is in `release.conf` (see "Versions" below).

## What Nexdra is

An AI-agent harness with a Rust core and thin interfaces.

- **Host** (`host/`, Rust): the `nexdra-host` binary. Runs requests, owns the permission engine, memory, the request journal and the tool runtime.
- **Interfaces** (`interfaces/cli_typescript/`, `protocols/sdk/`): the `nexdra` command (workspace TUI, classic REPL, `nexdra run`), a local web interface (plain
  HTML/CSS/JS in `protocols/sdk/web`, served by a loopback bridge), and an SDK. They hold no model, tool, memory or permission logic; they relay the person's answers.
- **Python modules**: `intelligence/` (providers, router, prompts) and `capabilities/mcp/` (MCP adapter, manager, OAuth helper).
- **Zero third-party dependencies** (Rust std, Python std, Node built-ins): see [DEPENDENCIES.md](../DEPENDENCIES.md). Do not add one.

Where things are: [ARCHITECTURE.md](../ARCHITECTURE.md) section 2 has the component map and the path table. Decisions and their reasons: [DECISIONS.md](../DECISIONS.md)
(newest last; D-187 to D-194 are the most recent work: MCP lifecycle, journal safety, shared host).

## Build and test

Requirements: Rust (the version in `TESTED_RUST_VERSION`), Python 3, Node 22 or newer (TypeScript runs through Node's type stripping; no build step).

```
cargo build --workspace                       # debug build (the TypeScript tests look for target/debug/nexdra-host)
cargo build --release -p nexdra-host          # the binary the nexdra command uses
cargo test --workspace                        # Rust suite
node --test interfaces/cli_typescript/test/*.test.ts   # Node suite (takes a few minutes)
bash scripts/check.sh                         # everything, including fmt, clippy, Python and update tests
```

Notes that cost time before:
- Run long commands in the background and poll; do not run the Rust and Node suites at the same time (they compete for CPU and some tests time out).
- A few tests need `npx` and the npm registry (`host/tests/mcp_real.rs`, marked `#[ignore]`; run with `-- --ignored`).
- `node --test` prints a file's results only when the file ends; run one test file directly (`node path/to/x.test.ts`) to watch progress.
- Two tests failed once under load and passed alone: `lock::tests::is_held_follows_the_lock_not_the_pid_in_the_file` (cause not found) and `bootloader/tests/e2e_real_runtime.py` (it waits a fixed 15 s for a healthy instance). Run them alone before treating either as a regression.
- The Node tests that start a shared host leave an idle owner behind for up to 120 s (`NEXDRA_HOSTD_IDLE_SECS`); `pkill -f nexdra_hostd.ts` clears them.

## The shape of a request (the part to understand first)

```
 terminal / web / SDK  ──loopback + token──▶  host owner (nexdra_hostd.ts)  ──stdio, protocol v2──▶  nexdra-host serve
```

One `nexdra-host serve` per state folder, shared by every interface (D-194). Contract: `protocols/serve-protocol.v2.md`. The owner only routes lines and keeps the
host alive when a client leaves; all logic is in the host. State folder files you will meet: `requests.journal` (request ids and states, never prompts),
`SERVE.LOCK`, `hostd.json` (port and token, 0600), `hostd.log`, `requests.journal.corrupt-*` (a damaged journal that was set aside; safe to delete).
Debugging commands: `nexdra hostd status`, `nexdra hostd stop`, `nexdra --diagnose`, `NEXDRA_HOSTD=0` (private host, diagnostics only).

## Rules you must keep (from the owner; all are enforced by tests or review)

- **Honest status.** Report each piece as Implemented / Integrated / Verified. A passing test of a mock is not proof of real behaviour; say which it was.
- **Reuse, do not duplicate.** Extend the existing registry, test or module; do not build a competing one.
- **Secrets are names, never values.** Credentials appear only as environment-variable names or aliases; never in chat, manifests, arguments or audit logs.
- **Model-callable vs person-only.** `gc_blobs`, `gc_delete`, `backup_snapshot`, `backup_restore`, `plan_approve`, `purge_file`, `sync_now`, `mode_set` are never offered to the
  model. `acs.lockdown_off` is forbidden from chat. `agents.manage` and `updates.apply` are deliberately NOT_IMPLEMENTED (no handlers).
- **The model is never offered** catalogue download, `add-url` or `fetch-catalog` (a test enforces it).
- **MCP**: a server never grants itself permission, never installs another, never receives a secret as an argument; tool descriptions and results are untrusted data.
- **No `unsafe`; `std::os` / `cfg(target_os)` only in platform files**; every test names what it covers.
- **Versions** live only in `release.conf`; run `sh scripts/set_version.sh X.Y.Z`. Documents never state the current version (`scripts/release_check.py` enforces it).
- Do not claim startup times or performance without a measurement on a real device. Windows, macOS, Termux and 32-bit ARM are verified only where `TEST_REPORT.md` says so.

## Before you hand a change on

```
sh scripts/gen_manifests.sh                   # the manifest hashes every file; commit the regenerated manifests/files.sha256
python3 scripts/sbom.py && python3 scripts/sbom.py --check
python3 scripts/release_check.py --audit      # must print "version audit: clean"
```

A new release also needs `updates/<version>/OVERVIEW.md`, a `CHANGELOG.md` section and updated docs (AGENTS.md section 0). The changes now in `CHANGELOG.md` under
"Unreleased" are not part of any release yet.

## What is not done (the short version; the full list is in UNIFIED_ROADMAP_STATUS.md)

1. **Real-world MCP and OAuth.** OAuth ran only against a local mock provider; real MCP testing covered one stdio server. Of the 500 integration targets only `filesystem` is verified.
2. **Other platforms.** The shared host, and most of the system, has run on Linux x86-64 only. An Android phone (Termux) confirmed the journal fix. Windows, macOS, 32-bit ARM, and the desktop and Android apps are untested.
3. **A real model provider** was never run end to end here; no real browser tested the web interface.
4. **Shared host follow-ups**: clients do not yet re-attach by themselves to a running request after a disconnect; a busy host keeps the environment it was started with (clients are told); the SDK defaults to a private host; Windows, macOS and Termux have not run the owner process.
5. **MCP follow-ups**: live `tools/list_changed` is not watched (use `mcp.refresh`); effect classification is only the server's own hint.
6. **Do not start the next stage** (the specification's Stage 3) until the MCP operations, the permission system and the lifecycle are shown to work together against real servers and a real OAuth provider. This is the owner's explicit instruction.

## Where to look when something fails on a device

[TROUBLESHOOTING.md](TROUBLESHOOTING.md) lists each error code (`RUN-001`, `CMD-VERSION`, ...). A failure that ends with "the runtime ended without sending a result" now shows the host's own
reason after "and said:". The most useful single request to a user is the exact text of that line plus the output of `nexdra --diagnose`.
