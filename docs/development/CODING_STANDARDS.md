# Coding standards

- Rust: edition 2021, `cargo clippy --all-targets` must be warning-free, no `unsafe` without a recorded decision.
- Never hold a lock while calling code that may take the same lock (a deadlock of this kind was found and fixed in registry `stop_all`).
- Recover from poisoned mutexes instead of panicking; one failed subscriber or check must not take the runtime down.
- Every public contract change updates `protocols/` and bumps its version when not backward compatible.
- Every security or state-transition rule ships with a negative test.
- Platform-specific code (`target_os`, `std::os`) lives only in `platform.rs` (enforced by an architecture test).
- No dependency without an entry in DEPENDENCIES.md.
- One authoritative implementation per responsibility across Rust, Python and TypeScript.
