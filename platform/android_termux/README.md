# Android / Termux

Status: **Tested** (project owner's runs on Android 32-bit / Termux; Rust stable 1.99, Node 26 as reported). The exact device
and results, and what they cover, are in [TEST_REPORT.md](../../TEST_REPORT.md). Test coverage on Termux was partial: it
does not include every provider or every interactive feature.

Known pitfalls (found during the Termux tests):
1. **Do not build or test in shared storage** (`/storage/emulated/0/...`, `~/storage/...`). Android mounts it `noexec`,
   so test binaries fail with `Permission denied (os error 13)`. Copy the project to Termux's own home (`~/nexdra`).
   `scripts/check.sh` warns when it detects a `noexec` mount.
2. **Compiler version**: `TESTED_RUST_VERSION` names the compiler (1.97.0) the project was checked with. On a different
   compiler `scripts/check.sh` still runs clippy but does not fail on its findings (set `NEXDRA_STRICT_CLIPPY=1` to
   make them fatal). With rustup you can pin it: `rustup override set 1.97.0`. New lints on newer compilers are expected.
3. **Node linker errors** such as `library "libicui18n.so.79" not found` mean Termux's node and its libraries are out
   of step: run `pkg upgrade` or reinstall `nodejs`. This is an environment problem.
4. Termux's on-screen keyboard and escape sequences have had limited testing in the interactive interface.
5. Shell commands get a minimal environment (`PATH`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`, `HOME`, `CARGO_HOME`,
   `RUSTUP_HOME`, `PREFIX`).
6. Use a separate, empty workspace for experiments rather than the Nexdra source tree.

Installation steps: [docs/INSTALLATION.md](../../docs/INSTALLATION.md) and [docs/TERMUX.md](../../docs/TERMUX.md).
