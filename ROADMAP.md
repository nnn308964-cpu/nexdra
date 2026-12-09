# Roadmap

Only **Planned** items are listed; nothing here exists in the current release. There are no dates. Priorities may change.
Implemented features and their statuses are in [docs/FEATURES.md](docs/FEATURES.md).

The owner's integration request of 2026-12-06 is tracked item by item, with what is done and what each open item depends on, in
[docs/INTEGRATION_STATUS.md](docs/INTEGRATION_STATUS.md).

## Before a stable release
1. Signed release archives and published checksums (the project is licensed under GPLv3; see `LICENSE`).
2. A green full check on every platform claimed as supported. A workflow runs in `.github`; its Linux full check and the Windows command-line
   tests have not been consistently green since 0.15.1 (see [TEST_REPORT.md](TEST_REPORT.md)).
3. Independent security review.
4. Run the newest releases on a real Android/Termux device (they were only compile-checked for ARM).

## Platforms
- Verify Windows and macOS (currently Not Tested); record exact environments.
- Verify ARM64 Linux.

## Reliability
- Persistent execution plans, checkpoints and true task resume (conversation resume exists; plan resume does not).
- Live-provider regression tests (need keys), provider circuit breaker and rate-limit awareness.
- Model-based summarisation and a real tokenizer for context budgeting (budgeting and a mechanical `/compact` exist; sizes are estimated).
- A background timer for the GitHub rate-limit retry and for update checks (today the retry happens when a command is run after the reset time).

## Security
- Publish a project release-signing key and sign releases for the update system (the verification mechanism exists; no key is shipped yet).
- OS-level isolation for approved commands and extensions: an optional sandbox for the `sh` shell tool exists (Linux Bubblewrap; macOS Seatbelt, live test passed on a CI runner; off by default; the person's own folders are visible only through approved grants); still planned: Windows and Android/Termux (no known approach within the no-dependency rule), verifying macOS on other versions and real toolchains, PowerShell, extensions, the Read and Write tools, resource limits, and making it the default.
- Encryption of stored credentials and of state/snapshots; retention policy.
- Wire the network guard (`netguard.rs`) into real adapters. (Model-provider traffic already has its own guard in the Python module; the updater, MCP servers and extensions do not.)

## Extensibility
- Real resource adapters (mail, repositories, APIs) on top of RAL.
- Verification against real MCP servers.
- Admission control: per-attempt permits inside the intelligence module (today the host admits one permit per model call; the module's retries and fallback are not separate attempts), and a quota-group setting. (Concurrency limits are shared across host processes through OS-locked slot files.) The lifecycle and journal (0.15.5), the scheduler in `serve` and per-call admission with `nexdra limits` are wired.
