# Test report — Nexdra (Alpha, current release)

> Every result below belongs to one release or commit. Where the table says "not run", it was not run. This table says which part covers what:
>
> | Section | Covers | Environment |
> |---|---|---|
> | 1-3 | The last **complete** Linux gate (`scripts/check.sh`), run on an earlier build of the 0.13-0.14 line (the exact version was not recorded in this report) | Linux x86_64, the tool versions listed in section 1 |
> | 4a | The update system as of **0.14.0** | Windows 10, Python 3.12 |
> | 4b | The **0.15.x** releases, each row naming its release or commit | Windows 10 and GitHub Actions, as listed per row |
> | 5 | What has **never** been tested, for any release | - |
> | 6 | Package verification of an earlier release archive | - |
> | 4d | Unified update routing and conservative cleanup, including the corrective follow-up to the first CI run | Linux aarch64 sandbox, tool versions in section 1 |
> | 4f | Unreleased work: MCP lifecycle, journal safety, one shared host per state folder | Linux x86_64 sandbox, rustc 1.97.0 (equals `TESTED_RUST_VERSION`), Node 22.23.5 |

Results are kept in four separate groups: **Passed**, **Failed**, **Skipped**, **Not Tested**. Nothing is counted as passed
that was not run. Earlier per-version test notes were condensed into this report; the development history is in
[CHANGELOG.md](CHANGELOG.md).

## 1. Environments

| Environment | Who ran it | What it covers |
|---|---|---|
| Linux x86_64, Ubuntu 24.04.5 LTS, kernel 6.18, rustc 1.97.0, Python 3.13.18, Node 22.23.5, dash and bash | Maintainers, 2026-12-03 (re-run after the build-board and menu changes) | The full automated gate (`bash scripts/check.sh`), below |
| Linux aarch64 sandbox, kernel 6.18.38, rustc 1.97.1, Python 3.12.3, Node 22.23.4, GNU bash 5.2.21 | Manus, 2026-12-09 | Initial full gate on the working tree based on `ebfc01325b9234126d9927af1647f8c8361d2e5d`, then a corrective full gate based on CI commit `dd6a01a6af57aefd20f6b78dfde020273befb232`; see section 4d |
| Android 32-bit / Termux (Rust stable 1.99, Node 26, as reported) | Project owner (reported, no logs in the archive) | Partial, see section 5 |

## 2. Passed (Linux x86_64, one run of `bash scripts/check.sh`, exit status 0, no step failed)

| Step | Result |
|---|---|
| Rust formatting (`cargo fmt --check`) | passed |
| Rust build (workspace, all targets) | passed |
| Rust tests (`cargo test --workspace`) | 876 passed, 0 failed, 1 ignored (101 test binaries) |
| Clippy with warnings denied | passed (compiler equals `TESTED_RUST_VERSION`) |
| Rust release build of `nexdra-host` | passed |
| Python unit tests (all suites run by the gate) | 290 ran, all passed |
| Protocol conformance, Python and TypeScript | 42 vectors each, 0 mismatches |
| CLI tests (Node) | 181 passed, 0 failed, 0 skipped |
| Distribution manifest current; design tokens in sync | passed |
| Bootstrap tests | 72 passed under dash, 72 under bash, 0 failed |
| Architecture detection | 24 passed under dash, 24 under bash |
| Bootloader tests | 73 passed under dash, 73 under bash |
| Rescue tests (dash) | 13 passed |
| Bootloader with the real runtime (pseudo-terminal) | passed |
| Bootloader menu, numbered / arrow keys at 80 columns / arrow keys at 40 columns (pseudo-terminal, screen checked with a terminal emulator) | 6 / 12 / 12 checks passed |
| Bootloader build progress board (pseudo-terminal, stand-in `cargo`: progress, elapsed time, estimates, failure, interruption, narrow terminal, plain fallback, success only after the binary check) | 30 checks passed |
| Bootloader menu follows build state (pseudo-terminal) | 4 checks passed |
| Bootloader link tests (Node) | 10 passed |
| Audit script tests, SBOM tests, SBOM no-third-party check | passed |
| Install script (installs, runs and removes a copy) | passed |
| Project audit (documents, secrets, dependencies) | passed |
| Release-check tests and version consistency | passed |

Other verification done by hand on the Linux build: every command documented in `docs/COMMANDS.md` that does not need a
live provider was run; this found and fixed three defects (see CHANGELOG), each now covered by a test. The release archive
was extracted into an empty directory and checked with `--verify` and `--diagnose` (section 6).

Note: the last change (workspace command menu window and `/inspect`) was verified by re-running the full Node CLI suite (181 passed, 0 failed) and the project audit; the complete `scripts/check.sh` gate was not repeated after it.

## 3. Failed

None in the final run. Earlier runs during release preparation failed on formatting (a source edit) and on a stale file
manifest; both were corrected and the whole gate was re-run from the start. A later run, after the build-board change, failed only the SBOM check (a new test helper module was counted as a third-party import); the check's allow-list was corrected and the gate re-run in full.

## 4. Skipped

No step of the gate was skipped. One Rust test is marked `#[ignore]` by its authors and did not run.

## 4a. Update system (0.14.0; Windows development machine, Python 3.12, not part of the Linux run above)

`python update/tests/test_update.py`, `test_strict.py` and `test_mode.py` (update mode, post-update checks, a real two-stage hand-over): 82 tests in total (`test_after.py` covers the rebuild/open decisions and the shared progress), all passing on Windows with the Linux executable-bit rule also forced on (2 skipped there). A real two-stage self-update against the real public repository was run by hand: stage 1 installed the new updater, the new updater passed its self-test and finished the update, the install verified clean afterwards. They use local
zip archives and a local mock of the GitHub API. In addition the author ran, by hand on Windows, `status`, `check`, `diff`, `apply` and
`rollback` against the real public repository and the error for a repository that does not exist (this found that CRLF checkouts looked
edited; fixed by line-ending tolerant hashing). **A real private repository, Linux and Termux were not exercised**. The
Rust additions of 0.14.0 (output continuation, loop guard, session tool memory, persistent memory, MCP environment names) and the
remaining Python and TypeScript changes were compiled and run by CI on Linux and by the author's Python and Node runs; their results
are not summarised here. Read the CI results for the exact commit.

## 4b. Releases 0.15.0 - 0.15.6 (historical results)

Sections 2 and 3 describe the last **complete** gate run, made on an earlier build (before 0.15.x); its numbers were not re-measured for 0.15.x.
For those releases, this is what was run, by whom, and what it shows:

| What | Where | Result |
|---|---|---|
| Update-system tests, including the new rate-limit tests (`update/tests/*.py`) | Windows 10, Python 3.12, maintainers' machine | All passed (1 skipped by design); the rate-limit tests include a real local HTTP server |
| TypeScript tests for compaction, the command menu, the workspace, the terminal layer, the updater | Windows 10, Node 22 | 125 passed; 1 failed (`/version`, which needs the built Rust host that this machine did not have) |
| Complete CLI test suite (`node --test`) | Windows 10, Node 22, no Rust host | 186 passed, 30 failed - the same 30 failed before the 0.15.6 changes; they run the real host and cannot pass without it |
| Rust: formatting, type-check of the whole workspace (libraries and binaries), clippy on the host crate | Windows 10, temporary Rust 1.100.1 toolchain (since removed) | Formatting passed; the whole workspace type-checked; clippy found nothing in the new code (one Windows-only unused-variable warning in older code, and `chunks_exact` lints in `memory/` from a newer clippy than the pinned one). **No Rust test was run on this machine** (no linker available) |
| Compile check for Android ARM (`armv7-linux-androideabi`, `aarch64-linux-android`) | GitHub Actions | Passed for 0.15.6. This proves the code compiles for those targets; it says nothing about running on a device |
| CLI tests on Ubuntu with the real host | GitHub Actions | Passed for 0.15.6 |
| Full check (Linux, `scripts/check.sh`) | GitHub Actions, per commit | `bb71f20` (0.15.6 line): passed. `d5135da` (0.15.7) and `c16ae73` (0.15.8): **failed** - two CLI tests (`consecutive requests continue one conversation`, `/conversations ...`) broke because the new compaction step started the real host program. `106214a` (0.15.9): **passed**, all steps of `scripts/check.sh`, including the end-to-end test of compaction with a scripted model (`host/tests/compact_e2e.rs`). Results belong to those commits; check the Actions page for the one you use |
| CLI tests on Windows | GitHub Actions | Failing by design: that job has no Rust host, so every test that needs it fails. It is informational (`continue-on-error`) and is **not** a verification of Windows |

Not run for 0.15.x by the maintainers: an Android/Termux device, Linux ARM64, macOS, live model providers, the real GitHub rate limit (it was
simulated with a local server), and the Rust unit tests on any machine other than GitHub's runners.

## 4c. Unreleased changes after 0.16.0 (request limits)

Linux x86_64, this development session, rustc 1.97.0, Python 3 and Node from the image. Result belongs to the working tree of the change that adds `host/src/admission.rs`; it is **not** a CI result until the Actions page for that commit shows one.

- **Passed:** `bash scripts/check.sh` ran to the end with every step ok (Rust: 956 tests, 0 failed; Python, TypeScript, manifests, version consistency, project audit) **except** the step "bootloader build progress board (pty)" in that run. That step sends SIGINT to a process group; the run was started in the background (`nohup ... &`), where SIGINT is ignored, so its interrupt check failed. The same step started in the foreground passed (exit 0) three times, and the same background launch fails again on demand: a launch artifact, not a defect, but this report does not claim the single-command gate was green in one run.
- **New tests:** `host/src/admission.rs` (13), `host/src/limits.rs` (6), `host/tests/admission_e2e.rs` (4, real host binary, scripted model, separate processes), `runtime/request_manager/tests/admission.rs` (+1), `interfaces/cli_typescript/test/cli.test.ts` and `repl.test.ts` (+1 test, +1 assertion). One test was shown to fail when the fix it guards is removed (`a_new_process_credits_the_time_that_passed_since_the_saved_admissions`).
- **Not tested:** a real provider; a limit combined with a real provider's own rate limit; two terminal requests running at the same instant (concurrency is not shared across processes); Windows, macOS, Android/Termux.

## 4d. Unified update routing and conservative cleanup (unreleased feature branch)

The initial full gate ran on the Linux aarch64 sandbox, kernel 6.18.38, with rustc 1.97.1, Python 3.12.3, Node 22.23.4, and GNU bash 5.2.21. Manus ran it on 2026-12-09 against the working tree based on `ebfc01325b9234126d9927af1647f8c8361d2e5d`. That run passed before the corrective follow-up described below. It reported 862 Rust tests passed, no failures, and one ignored; the Python and Node totals were 301 tests (one skipped) and 179 passed.

The first GitHub Actions run for commit `dd6a01a6af57aefd20f6b78dfde020273befb232` failed the required Linux gate. In `test_missing_upstream_and_diverged_history_are_refused`, Git could not create a local test commit because the fixture had no author identity. The Windows informational job also failed during rollback: Windows refused to replace a read-only `CHANGELOG.md`. The first follow-up sets identity only in the temporary test repository and clears a read-only destination only for atomic replacement, restoring the old mode if replacement fails. The Windows behavior has a Linux-hosted test that simulates Windows; it is not a Windows run.

The full `bash scripts/check.sh` gate passed again on the working tree based on `8af939eb6c1140f8e33726c738f260064c936a0f`, after the rollback read-only deletion fix and before the apply-time deletion fix. It ran on the same Linux aarch64 sandbox. Rust reported 956 passed, 0 failed, and 1 ignored. The general Python suite ran 301 tests with 1 skipped, and the Node CLI suite passed 179 tests. Python and TypeScript conformance each passed 42 vectors with no mismatches. Updater suites passed: snapshot update (35), unified routing and cleanup (30), strict integrity (17), mode and self-update (17), post-update (14), notes (19), update release manifest (7), and distribution manifest contract (9; one skipped). Bootstrap passed 72 tests under each of dash and bash; architecture detection passed under both shells; Bootloader passed 73 under each shell; rescue passed 13. Formatting, build, Clippy, release build, audits, installation checks, and pseudo-terminal stages passed. Clippy used rustc 1.97.1; the pinned compiler is 1.97.0. The preceding full gate after the atomic-replacement fix also passed, with 29 unified routing/cleanup tests.

GitHub Actions run `48219664519` for commit `8af939eb6c1140f8e33726c738f260064c936a0f` passed the required Linux full gate, Ubuntu CLI tests, and both ARM compile checks (compile-only, not device runs). The Windows informational job failed in `test_protect_makes_system_files_read_only_and_updates_still_work`: rollback tried to delete the newly installed read-only `app/new.py` and got `PermissionError [WinError 5]`. The follow-up clears the read-only bit before deleting a validated rollback target.

GitHub Actions run `48222628107` for commit `9785cf46064c9707f838ec36e83b6d03482df1ca` passed the Linux full gate, Ubuntu CLI tests, and both ARM compile checks. Its Windows informational job failed in the same test while apply deleted the read-only old file `app/old.py`. The current follow-up routes planned deletions through the same Windows-aware helper. On Linux aarch64, after this latest code change, the 35 snapshot updater tests and 30 unified routing/cleanup tests passed. The Windows replace and remove paths have Linux-hosted simulation tests; Windows CI for this latest code change has not yet run. macOS, Android/Termux ARM32 or ARM64, Linux ARM64 device execution, private repositories, large real snapshots, and real concurrent multi-process updates were not tested. The sandbox is Linux aarch64; it does not establish Android or device support.

## 4e. Unreleased changes after 0.16.0 (secret redaction before saving)

Windows 10 (x86_64-pc-windows-gnu), rustc 1.97.0, run by an AI assistant in a development session on the working tree that adds `kernel/src/redact.rs` and `state/src/scrub.rs`. Result belongs to that working tree; it is **not** a CI result.

- **Passed:** `cargo test -p nexdra-kernel --lib redact` (7 tests) and `cargo test -p nexdra-state --test state` (18 tests, including the 2 new ones); `cargo build -p nexdra-host` compiles.
- **Not run:** `bash scripts/check.sh` (the Rust integration tests of this project use `std::os::unix` and do not compile on Windows, and the shell and pty suites need a Unix shell), Clippy, the Python and Node suites, `scripts/release_check.py --audit`, Linux, macOS, Android/Termux. `state/tests/format_v1.rs` fails on this Windows checkout with and without the change (`core.autocrlf=true` rewrites the golden event-log fixture; the failure is unrelated to this change).
- **Shell snapshot (same Windows environment):** `cargo test -p nexdra-builtin-tools --lib journal` (10 tests, 4 new or rewritten for the shell snapshot) passed. `capabilities/builtin_tools/tests/shell_journal.rs` was rewritten but **not run** (it runs `echo` through the shell tool; Unix only), and neither was the TypeScript CLI test suite.
- **Storage and retention (same Windows environment):** `cargo test -p nexdra-host --lib storage` (4 tests) passed; the Unix-only symbolic-link test did not run. The built `nexdra-host storage show|set|prune` was run by hand once against an empty directory. `node --test interfaces/cli_typescript/test/repl.test.ts` on Windows: 31 of 32 passed; the one failure (`/version` printing the VERSION) is unrelated and was not investigated further.
- **Sandbox (same Windows environment):** `cargo test -p nexdra-builtin-tools --lib sandbox` (5 tests) passed; on Windows the sandbox is unavailable, so the live test skipped and only configuration, argument construction and the refusal path ran. `nexdra-host sandbox` printed `available: false` with the reason. **Bubblewrap itself was never run by the maintainers here**: the live test is the first real check and runs in the Linux CI only if `bwrap` and user namespaces work there.
- **Provider network guard (same Windows environment, Python 3.12):** `python -m unittest tests.test_netguard` in `intelligence/` (12 tests, real sockets on 127.0.0.1) passed. The full `intelligence` suite has 24 failing or erroring tests on this Windows machine with AND without this change (compared test by test; mostly socket-timing and Unix-only cases); they were not investigated here. A real HTTPS request through the guard (api.github.com) reached the server, and a name that resolves to 127.0.0.1 (localtest.me) was refused. Not run on Linux.
- **Shared concurrency (same Windows environment):** `cargo test -p nexdra-host --lib admission` (17 tests, 4 new) passed. The new tests use two clients on one state directory in one process, not two real processes; the existing end-to-end admission tests (`host/tests/admission_e2e.rs`) were not run (Unix only).
- **Doctor (same Windows environment):** `cargo test -p nexdra-host --lib doctor` (4 tests) passed; the built `nexdra-host doctor` ran against empty directories and listed its checks. The stored-key case is Unix only and did not run. No provider was contacted.
- **Sandbox backends and access grants (same Windows environment, rustc 1.97.0):** `cargo test -p nexdra-builtin-tools --lib` (32 tests) and `--test request_access` (1 test, real executor and permission engine with a stand-in approver) and `--test architecture` passed; `cargo test -p nexdra-host --test local_commands` (3 tests through the real binary: `--apply`, access grant/revoke/clear, doctor, sandbox) passed. **Not run:** the Linux live sandbox test (skips without `bwrap`), anything on macOS (the Seatbelt profile is only checked as text), a granted folder seen through a real sandbox on any OS.
- **Secret placeholders (same Windows environment):** `cargo test -p nexdra-builtin-tools --lib secrets_bridge` (5 tests, including every possible cut of a value across output chunks) passed. `tests/shell_secrets.rs` is Unix only and did **not run** here (0 tests on Windows). The TypeScript `nexdra secrets` command reached the host with its arguments, but the vault itself does not open on Windows (no OS random source), so storing and using a real secret was not exercised.
- **Trust (same Windows environment):** `cargo test -p nexdra-host --lib trust` (4 tests) and `--test local_commands` (4 tests through the real binary, including trust add/check/remove) passed.
- **Preset (same Windows environment):** `cargo test -p nexdra-host --lib preset` (2 tests) and `--test local_commands` (5 tests through the real binary) passed. A real session picking up the preset was **not** run.
- **CI results for commit 0b53bd0 (GitHub Actions, read from the Actions page by the author of this change):** Full check (Linux x64) passed; Full check (Linux ARM64, `ubuntu-24.04-arm`, the full `scripts/check.sh`) passed; the macOS job passed; the Windows CLI-test job still fails (it now builds the host, so what fails is real: tests that run `sh`, pty tests, config-order and registry tests). One runner image each; no physical device.
- **macOS (GitHub Actions `macos-latest`, one virtual machine, commit 1be1435):** the job "macOS sandbox and command tests" completed successfully: all `nexdra-builtin-tools` lib tests including the live Seatbelt test, `architecture`, `request_access`, `shell_secrets` and the host `local_commands` tests. The first run (commit 26f3d44) failed because the live test ran `sh` outside the workspace; fixed in the test, not in the profile. Read from the Actions page by the author of this change; not run on any other macOS version or on hardware.
- **Credentials encryption (same Windows environment):** compiles and the other host lib tests are unchanged (the 3 known Windows failures remain); the new unit test is Unix only and **did not run here**.
- **Resume check (same Windows environment):** `cargo test -p nexdra-agent-loop` : controller unit tests (15) and the two resume tests of `tests/agent.rs` passed; 3 other tests of that file fail on Windows with and without this change (they run `sh`).
- **Explain files (same Windows environment):** `python scripts/check_explain.py` (13 pages, OK), `cargo test -p nexdra-builtin-tools --lib help` (2), `--test help_tool` (1, real executor) and `-p nexdra-host --lib helpfiles` (1) passed. Registering the tool changes the tool list of every session that has `docs/explain` installed; the Linux CI is the first run of the integration tests with it.
- **Pending requests (same Windows environment):** `cargo test -p nexdra-builtin-tools --lib pending` (5), `--test request_access` and `-p nexdra-host --test local_commands` (6) passed. Not run on Linux or macOS until CI.
- **Permission styles (same Windows environment):** `cargo test -p nexdra-host --lib acs_styles` (2) passed, including a verified audit chain after applying every style. Not run on Linux until CI.
- **Style change from the conversation (same Windows environment, Node 22):** the two new tests of `interfaces/cli_typescript/test/repl.test.ts` passed; that file has 33 passing and 1 failing test (the known `/version` one on Windows).
- **install-github (same Windows environment, git on PATH):** `cargo test -p nexdra-host --lib github_install` (4) and `--test local_commands` (7, including a full install through the real binary against a local folder standing in for GitHub) passed. Never run against github.com.
- **create (same Windows environment):** `cargo test -p nexdra-host --lib create` (3) and `--test local_commands` (8, including scaffold, check and the person's install) passed. Not run on Linux until CI.
- **Not tested:** `nexdra redact-saved` through the real host binary; the redactor against real transcripts. Recognition is pattern based and has false negatives by design.

## 4f. Unreleased work: MCP lifecycle, journal safety, shared host (Linux x86_64 sandbox, 2026-12-24)

Run step by step, not as one `bash scripts/check.sh` (that script was not run as a single command, and its `--test-threads=1` Rust run was not used).

| Step | Result |
|---|---|
| `cargo fmt --all -- --check` | passed (about 40 files were reformatted first; formatting only) |
| `cargo clippy --workspace --all-targets -- -D warnings` | passed after fixing 30 findings of older code (doc indentation, needless borrows, two type aliases, `#[allow(too_many_arguments)]` on four constructors with a reason) |
| `cargo test --workspace --no-fail-fast` | 1321 passed, 0 failed |
| Node CLI/SDK suite (`node --test interfaces/cli_typescript/test/*.test.ts`) | 359 passed, 0 failed (includes 13 shared-host tests in `hostd.test.ts`) |
| Python unit tests; update tests (7 files); manifest contract; Python and TypeScript conformance; audit, installer, sbom and release-check tests; explain files; project audit; design tokens | all passed |
| Bootstrap, bootloader, rescue shell tests (dash and bash); menu, build-board and menu-state pty tests; bootlink | all passed |
| Install script test (installs a copy and runs it) | passed after fixing `install.sh`, which had not copied the TypeScript SDK or the web interface files; the test now checks for them and runs `nexdra hostd status` from the installed copy |
| Bootloader with the real runtime (`e2e_real_runtime.py`) | **failed once** (a 15 s wait for a healthy instance timed out in the middle of a long gate run) and **passed** when run alone; treat it as timing-sensitive |
| Real MCP server (`mcp_real`, ignored by default, needs npx and the npm registry) | passed when last run with `--ignored`, before the final changes; not re-run for this section |
| `lock::tests::is_held_follows_the_lock_not_the_pid_in_the_file` | failed once in a combined run; passed alone and in the full run; cause not found |

Confirmed on a real Android phone (Termux) by the project owner, reported by them, no logs in the archive: after the journal-safety fix the request "hi" works. The shared host (owner process, token, attach) was **not** run on the phone.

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
- The build board and menu on a real Termux ARM32 terminal (the pseudo-terminal tests use a stand-in `cargo` and an emulator; the 45-column test imitates a phone screen but is not one), and a long real build watched on a device.
- Real MCP servers other than one (the reference filesystem server over stdio, no sign-in), OAuth with any real provider (only a local mock provider ran),
  real resource adapters (none exist), real weak networks, real terminals other than Linux pseudo-terminals.
- The shared host (one host per state folder, section 4f) on Windows, macOS and Termux/Android, and on any 32-bit ARM device. On Linux x86_64 it ran with real sockets
  and the real host; several interfaces on one state directory are covered by `hostd.test.ts`. Not covered: a fault injected at a chosen byte of a journal write
  (only a SIGKILL of the host while clients were attached).
- A real model provider end to end in this environment (no keys, no network), and a real browser against the web interface.
- Independent security review. (The CI workflow in `.github` runs on every push; see section 4b for its state.)

## 6. Package verification

The release archive was extracted into a clean directory; `sh START-NEXDRA-UNIX.sh --verify` reported all files matching
`manifests/files.sha256`, and `--diagnose` ran. Results are listed in the release report delivered with the archive.
These checks establish integrity of the copy, not authenticity: the archive is unsigned.
