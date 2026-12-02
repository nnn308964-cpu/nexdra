# Test report — Nexdra 0.13.0 (Alpha)

Results are kept in four separate groups: **Passed**, **Failed**, **Skipped**, **Not Tested**. Nothing is counted as passed
that was not run. Earlier per-version test notes were condensed into this report; the development history is in
[CHANGELOG.md](CHANGELOG.md).

## 1. Environments

| Environment | Who ran it | What it covers |
|---|---|---|
| Linux x86_64, Ubuntu 24.04.5 LTS, kernel 6.18, rustc 1.97.0, Python 3.13.18, Node 22.23.5, dash and bash | Maintainers, 2026-12-03 | The full automated gate (`bash scripts/check.sh`), below |
| Android 32-bit / Termux (Rust stable 1.99, Node 26, as reported) | Project owner (reported, no logs in the archive) | Partial, see section 5 |

## 2. Passed (Linux x86_64, one run of `bash scripts/check.sh`, exit status 0, no step failed)

| Step | Result |
|---|---|
| Rust formatting (`cargo fmt --check`) | passed |
| Rust build (workspace, all targets) | passed |
| Rust tests (`cargo test --workspace`) | 876 passed, 0 failed, 1 ignored (101 test binaries) |
| Clippy with warnings denied | passed (compiler equals `TESTED_RUST_VERSION`) |
| Rust release build of `nexdra-host` | passed |
| Python unit tests (intelligence module) | 276 passed (plus the smaller Python suites run by later steps) |
| Protocol conformance, Python and TypeScript | 42 vectors each, 0 mismatches |
| CLI tests (Node) | 163 passed, 0 failed, 0 skipped |
| Distribution manifest current; design tokens in sync | passed |
| Bootstrap tests | 72 passed under dash, 72 under bash, 0 failed |
| Architecture detection | 24 passed under dash, 24 under bash |
| Bootloader tests | 73 passed under dash, 73 under bash |
| Rescue tests (dash) | 13 passed |
| Bootloader with the real runtime, menus (pseudo-terminal) | passed |
| Bootloader link tests (Node) | 10 passed |
| Audit script tests, SBOM tests, SBOM no-third-party check | passed |
| Install script (installs, runs and removes a copy) | passed |
| Project audit (documents, secrets, dependencies) | passed |
| Release-check tests and version consistency | passed |

Other verification done by hand on the Linux build: every command documented in `docs/COMMANDS.md` that does not need a
live provider was run; this found and fixed three defects (see CHANGELOG), each now covered by a test. The release archive
was extracted into an empty directory and checked with `--verify` and `--diagnose` (section 6).

## 3. Failed

None in the final run. Earlier runs during release preparation failed on formatting (a source edit) and on a stale file
manifest; both were corrected and the whole gate was re-run from the start.

## 4. Skipped

No step of the gate was skipped. One Rust test is marked `#[ignore]` by its authors and did not run.

## 5. Not Tested

- Windows and macOS (the PowerShell and CMD launchers are present but were never run).
- Linux ARM64.
- A complete `scripts/check.sh` run on Termux: not recorded. The owner reported, for an older version (0.4.1) on a real
  device with a real OpenRouter model: model discovery, replies, conversation recall, dynamic-mode write, an approved
  command. The owner also reported environment problems (noexec shared storage, compiler lint on 1.99, node library
  mismatch) that are documented in [platform/android_termux/README.md](platform/android_termux/README.md). This is the
  basis of the "Tested" status for Termux; it is partial and predates 0.13.0.
- Live provider requests from the maintainers' environment: none (no keys, no network to providers). Providers are exercised
  against local mock servers. The owner reported live OpenRouter use only.
- Real MCP servers (mock server only), real resource adapters (none exist), real weak networks, real terminals other than
  Linux pseudo-terminals, concurrent use by several hosts on one state directory beyond lock tests.
- Independent security review and the CI workflow in `.github` (never executed).

## 6. Package verification

The release archive was extracted into a clean directory; `sh START-NEXDRA-UNIX.sh --verify` reported all files matching
`manifests/files.sha256`, and `--diagnose` ran. Results are listed in the release report delivered with the archive.
These checks establish integrity of the copy, not authenticity: the archive is unsigned.
