# Roadmap

Only **Planned** items are listed; nothing here exists in 0.14.0. There are no dates. Priorities may change.
Implemented features and their statuses are in [docs/FEATURES.md](docs/FEATURES.md).

## Before a public release
1. Choose and add a `LICENSE` (owner decision).
2. Signed release archives and published checksums.
3. Run the full check on every platform claimed as supported, on CI that has actually executed (a workflow exists in
   `.github`; it has not been run).
4. Independent security review.

## Platforms
- Verify Windows and macOS (currently Not Tested); record exact environments.
- Verify ARM64 Linux.

## Reliability
- Persistent execution plans, checkpoints and true task resume (conversation resume exists; plan resume does not).
- Live-provider regression tests (need keys), provider circuit breaker and rate-limit awareness.
- Model-based summarisation and a real tokenizer for context budgeting (budgeting exists, estimated).

## Security
- Signed release manifests for the update system (verify an Ed25519 signature on the snapshot before applying it), reusing the feature registry's key handling.
- OS-level isolation for approved commands and extensions (no sandbox exists today).
- Encryption of stored credentials and of state/snapshots; retention policy.
- Wire the network guard (`netguard.rs`) into real adapters.

## Extensibility
- Real resource adapters (mail, repositories, APIs) on top of RAL.
- Verification against real MCP servers.
- Wire the `request_manager` crate into the host.
