# Nexdra — Alpha Release Notes (current release)

**Release:** the version in `VERSION`, channel **Alpha** (archive `nexdra-<version>.zip`, built by `scripts/release_build.sh` from `VERSION`). The authoritative version is the `VERSION`
file; `nexdra version` prints it. Internal component versions (crate manifests, protocol and contract versions) are
independent of it where documented. Test evidence: [TEST_REPORT.md](TEST_REPORT.md).

> Alpha means: experimental, interfaces and file formats may change, no support or security-fix timeline, no independent
> security review. Keep your work under version control and do not use it where loss or exposure is unacceptable.

## New in this release (0.15.x)

- **`/compact` and automatic compaction** at 95% of the selected model's context window (`/compact auto <1-100>|off` to change). Local, no model
  call to your provider: the model writes the summary in one separate request, with a mechanical fallback (see [docs/FEATURES.md](docs/FEATURES.md) §21).
- **GitHub rate-limit countdown** for `nexdra update`: how long to wait and until when, remembered across restarts, no requests during the wait,
  `/update retry` ([docs/UPDATES.md](docs/UPDATES.md)). No background timer.
- **One-step `/update`**, a persistent model registry with background refresh and `/models status`, a request lifecycle with a durable journal,
  and fixes for a leaked internal line and a duplicated greeting, "memory store is already open", and the update manifest format (BOOT-005).
- **One source of truth** for name, version and channel: `release.conf`. The command menu shows six commands at a time.
- **How these releases were verified:** unit tests on Windows (Python and Node), GitHub's automated Linux build, and a compile check for
  Android ARM. They were **not run on an Android device** by the maintainers. See [TEST_REPORT.md](TEST_REPORT.md) for the exact status, including
  checks that were failing at the time of writing.

## Earlier: new in 0.14.x

- **Update mode** for `nexdra update apply`: a progress screen, no new requests while files are replaced, an automatic health check that
  undoes a bad update, and a "what happens next" list with reminders that last until the runtime is rebuilt.
- **The update system can update itself safely**: the new updater is installed first, tested, and only then used; a failure restores the old
  one. See [docs/UPDATES.md](docs/UPDATES.md). *Tested with local archives, a mock GitHub API and a real hand-over between two updater
  versions; not run on Termux or Linux.*

## Earlier: new in 0.14.0

- **Update system** (`nexdra update`, `/update`): updates the harness from a GitHub repository without git, changing only system files, never
  yours; backup, rollback and crash recovery; follow your own fork with `update source set`. Guide: [docs/UPDATES.md](docs/UPDATES.md).
  *Tested with local archives and a mock GitHub API, and by hand once against the real public repository on Windows; not run on Termux or Linux.*
- **MCP and extensions you can manage**: `/mcp`, `/extensions`, `/skills`, a catalog that includes GitHub, model tools to suggest or scaffold an
  MCP server, read-only listing of the applications on the device. Guide: [docs/CREATING_EXTENSIONS.md](docs/CREATING_EXTENSIONS.md).
  *Catalog entries and real third-party servers are unverified.*
- **Runtime reliability**: output continuation after cut-off replies, a soft step budget that extends while work progresses, a no-progress
  guard, tool-argument repair for weaker models, output-size limits that adapt to the model, model discovery that cannot damage known
  models or be broken by large catalogues, persistent memory with explicit save, session tool memory, per-model token reporting.
- **Known limitations of this release**: the update system has no content signatures; Windows, macOS and Termux/ARM32 for the new
  features were not verified by the maintainers (`scripts/termux_verify.sh` is provided to check a device); see [CHANGELOG.md](CHANGELOG.md).

## What Nexdra is

A modular, event-driven, model-agnostic agent runtime: a language model works on one folder through tools, and a permission
engine decides what may happen. See [README.md](README.md) and [ARCHITECTURE.md](ARCHITECTURE.md).

## Platform compatibility

| Platform | Verification Status |
|---|---|
| Linux | Tested |
| Android 32-bit / Termux | Tested |
| Windows | Not Tested |
| macOS | Not Tested |

"Not Tested" does not mean incompatible; it means compatibility has not been verified for this release. What each status
rests on, including which results were obtained by the maintainers' own runs and which by the project owner on a device, is
stated in [TEST_REPORT.md](TEST_REPORT.md). Termux testing was partial.

## Capabilities (status per [docs/FEATURES.md](docs/FEATURES.md))

- Agent loop with plan gate, limits, retries, cancellation and sub-agent delegation — Implemented, Tested (scripted models;
  live-model use reported by the owner at smoke level).
- Permission system: ACS, Traditional, Hybrid; risk tiers; rules with reasons; audit chain — Implemented, Tested.
- Providers: Gemini, OpenRouter, OpenAI-compatible, Anthropic, Groq, Ollama Cloud, Cloudflare — Implemented; live-service
  verification only for some (see FEATURES.md); the rest are tested against local mock servers.
- Tools: read, write, shell, artifacts, memory, tasks, discovery, worktrees — Implemented, Tested.
- Skills, workflows, agent cards, feature packages, local signed registries — Implemented, Tested.
- Extension tools and hooks over protocol v1 — Implemented, Tested (fixtures). MCP adapter — Experimental (mock server only).
- Full-screen workspace and classic interface — Implemented; real-terminal verification is limited (Linux pseudo-terminals).
- Event log, snapshots, rollback and diff viewer, memory, crash recovery — Implemented, Tested.
- Intent routing (UIRE) — Tested; the model interpreter is opt-in, Experimental.
- Resources (RAL): registry, vault, permission path — Partially Implemented; no adapters ship.
- Network guard library — Implemented as a library; not used by any adapter yet.
- Bootstrap/Bootloader (POSIX shell), portable and installed modes — Implemented, Tested on Linux; Termux partial.

## Changes since the previous internal build

- Documentation rewritten from the code, with statuses stated explicitly.
- Fixes found while running every documented command: `nexdra acs plan --task`, `nexdra network`, and a misleading hint on
  usage errors. Regression tests added. Details: [CHANGELOG.md](CHANGELOG.md).
- Bootloader build screen is now a progress board (source files vs. Cargo build units, elapsed time, estimate, in-place updates, plain fallback); the menu no longer repeats itself on arrow keys (found on narrow terminals); the workspace gained `/acs /network /features /hooks /sessions /recover /config /version`.
- Internal hand-over files and development artefacts removed from the archive.

## Requirements

Rust toolchain (checked with the version in `TESTED_RUST_VERSION`), Python 3.10+, Node.js 22+, POSIX `sh`, a provider API
key. Optional: OpenSSL 3 command-line tool, `git`. See [docs/INSTALLATION.md](docs/INSTALLATION.md).

## Known issues and limitations

1. The project is distributed under the [GNU General Public License v3.0](LICENSE). Modified and derivative versions must
   comply with GPLv3 and retain the project attribution described in [NOTICE](NOTICE).
2. The archive is **unsigned**; verify it against checksums supplied by the publisher.
3. **No OS-level sandbox by default** (an optional, off-by-default Bubblewrap sandbox covers the `sh` shell tool on Linux only). Approved commands and extensions run with your user's rights ([SECURITY.md](SECURITY.md)).
4. API keys are stored in plaintext (owner-only file) unless supplied by environment variable; state and snapshots are not
   encrypted.
5. Windows and macOS: Not Tested. Linux ARM64: not run.
6. Live-provider coverage is incomplete; MCP has only been tested against a mock server.
7. No resource adapters; the network guard is not wired to anything.
8. Of the `request_manager` crate the host uses the lifecycle, the journal and (in `serve`) the scheduler. Admission control is used for model calls only when the person sets a limit (`nexdra limits`; see docs/FEATURES.md §22a); nothing is limited by default.
9. The CI workflow in `.github` runs on every push, but its results are not all green (see [TEST_REPORT.md](TEST_REPORT.md)): the Windows job runs
   without the Rust host, so the tests that need the host fail there by design, and it is informational.
10. First start builds `nexdra-host` from source (needs Rust and takes time, especially on phones).
11. The build board and menu fix were verified on pseudo-terminals with a stand-in Cargo (including a 45-column screen), not on a real Termux ARM32 device.
12. Termux: build in Termux's home, not shared storage (noexec); keyboard handling in the interactive interface had limited
    testing.

## Alpha warnings

Back up your work. Run untrusted projects in `ask` mode. Revoke and replace any API key that was ever displayed or logged.
Expect breaking changes before any stable release. Roadmap: [ROADMAP.md](ROADMAP.md).
