# Managed Terminal, output coordinator, capability contract and enforcement states

This page describes what was built for the CLI presentation and Managed Terminal specification, what was tested, and what was not.
It describes the version in the `VERSION` file.

## What it is

| Part | What it does | Where |
|---|---|---|
| Output coordinator | One writer for lines that can arrive while you type or while an answer streams. Categories: chat, terminal.stdout, terminal.stderr, status, activity, approval, system, diagnostic. Output of a command is treated as data: control sequences (cursor moves, window titles, screen clears) are removed; colour is kept only when colour is on. A line that arrives while you are typing is printed above the prompt and the prompt is redrawn. Status and activity lines wait while a request streams. | `interfaces/cli_typescript/output.ts` |
| Explicit shell route | `!command` runs a command now; `!&command` starts a background session. Only a line that starts with `!` is a command. A multi-line paste is refused. `!!text` is an ordinary message. | `terminal_cmd.ts`, `repl.ts` |
| Managed sessions | `/terminal sessions\|open\|focus\|logs\|wait\|stop\|status`. Sessions are the existing background commands (`bg_*`) plus interactive ones (`pty_*`). States: CREATED, STARTING, RUNNING, WAITING, STOPPING, COMPLETED, FAILED, TERMINATED; a stale status update is ignored, and STOPPING lasts until the process is confirmed gone. | `host/src/terminal.rs` |
| Host terminal process | `nexdra-host terminal`: JSON Lines on stdin/stdout. It runs the normal session set-up and then serves the terminal protocol instead of the agent loop. Every operation is executed through the Executor and the Permission Engine as principal `agent`: the same rules, the same approvals, the same events. Only the listed tools can be reached. It uses its own state folder (`<state>/terminal`), so sessions stay alive while chat requests run. | `host/src/terminal.rs`, `host/src/session.rs` |
| Interactive sessions (PTY) | `pty_start/read/write/resize/stop/list`, registered only in terminal mode and only when a real check passes. They reuse the background-command registry (bounded 1 MiB buffer, cursor reads, reaper, limits, stop on exit); only the process differs. | `capabilities/dev_tools/src/pty.rs`, `pty_helper.py` |
| Platform Capability Contract (PCC) | A record per capability: status AVAILABLE / PARTIAL / UNSUPPORTED / UNKNOWN / FAILED, how it was established (declared < observed < probed < verified), the evidence text, when, probe version, scope and lifetime. An old record reads as UNKNOWN. AVAILABLE and PARTIAL cannot be created from a declaration. | `kernel/src/capability.rs`, `nexdra-host capabilities`, `/terminal status` |
| Enforcement State Machine (ESM) | The life of a control: REQUESTED → AUTHORIZED → APPLYING → VERIFIED, with PARTIALLY_APPLIED, UNSUPPORTED, FAILED, PENDING_RESTART and UNKNOWN. Only listed moves are accepted; VERIFIED and PARTIALLY_APPLIED need evidence and the scope it covers; each accepted move is an `enforcement.state_changed` event; history is bounded (256). | `kernel/src/enforcement.rs` |

## Rules that hold, and the tests that show it

* **Authorization is not enforcement; application is not verification; unknown is not verified; partial is not complete.** `kernel/src/enforcement.rs` tests: REQUESTED/AUTHORIZED cannot jump to VERIFIED, VERIFIED needs evidence and a scope, UNKNOWN is not enforced, no edge from a never-applied state into a proven state.
* **A declaration is not evidence.** `kernel/src/capability.rs` tests: `Record::new` refuses AVAILABLE/PARTIAL for a declaration; an expired record reads as UNKNOWN; a crashing probe is FAILED, not a guess. The old fixed list in `platform.rs` that wrongly said "no isolation adapter" and "tool execution unsupported" was corrected, and its test now says a declaration is never `Supported` for an optional feature.
* **The sandbox is checked by its effect.** `sandbox::verify_isolation` attempts a write the sandbox must refuse and requires that the file does not appear. If the sandbox was asked for (`NEXDRA_SANDBOX`) and does not isolate, the command is **not run** (fail closed). The enforcement state is VERIFIED only after that check, and its scope says what the check covers: write protection of the `sh` Shell tool, not network or process limits. The ESM mapping is unit-tested; the live sandbox check itself could **not** be run here because Bubblewrap is not installed in the test environment (the record reads UNSUPPORTED with that reason).
* **No second permission, event or process system.** The terminal host calls `Executor::execute`; interactive sessions are built on the background-command registry; events are ordinary events.
* **No replay.** A command that was running when the host stopped is not started again. On shutdown the host stops what is still running; nothing is re-run on start.
* **Bounded.** Input lines: 1 MiB (an oversized line is refused and drained, the terminal keeps working). Output per session: 1 MiB kept, older bytes dropped and counted. At most 16 background and 4 interactive sessions. ESM history: 256.
* **The Bootloader was not changed.** The classic prompt gained hooks (`Terminal.promptHooks`, `Painter.clear`). In the full-screen workspace a line starting with `!` takes the same hand-over path as other REPL commands (the screen is released, the command runs, "Press Enter to return"); `!!text` is a message. Tested with the real host terminal on an emulated screen (`workspace.test.ts`); not tried in a real terminal on Termux, ARM32 or Windows.

## Interactive sessions: how and where

A pseudo-terminal needs system calls Rust's standard library does not have. The project has no `unsafe` code and no third-party crates, so there is a **fallback chain**, each step chosen only after a real check (create a terminal, run a command, read its output and exit code):

1. a small Python standard-library helper (`pty_helper.py`): host → helper frames (`D` data, `R` resize, `K` stop), helper → host raw output; full features;
2. the `script` program (util-linux): a real terminal, typed input and exit code; **no resize after start**, and stop ends the process tree (the tool says so when you ask to resize);
3. neither: the `pty_*` tools are **not registered** and `/terminal open` says why, with both reasons.

The helper finds the shell itself (`/bin/sh`, then `$PREFIX/bin/sh`, then `PATH`), because Termux has no `/bin/sh`. See `DECISIONS.md`.

Input you type into an interactive session is not separately approved: the command was approved when it started, and the keys are yours. The agent has no access to these tools (they exist only in terminal mode, which has no model).

## What was tested, and where

| Claim | Test |
|---|---|
| Terminal protocol: foreground command, approval accepted and declined, background session with state and stop = TERMINATED, interactive session with typed input and exit code, oversized line, unknown operation | `host/tests/terminal_e2e.rs` (real binary, real shell, real PTY) |
| Session state rules, stale update ignored, only allowed tools reachable | unit tests in `host/src/terminal.rs` |
| PTY: terminal is a real tty, exit code, typed input, resize, stop ends the group, limit enforced, nothing outlives the registry, missing directory fails visibly | `capabilities/dev_tools/src/pty.rs` tests |
| PCC and ESM invariants | `kernel/src/capability.rs`, `kernel/src/enforcement.rs`, `capabilities/builtin_tools/src/sandbox.rs` tests |
| `!`/`/terminal` route, multi-line refusal, approval and decline, background list/stop/logs, status, focus with ordered keys and Ctrl-], `!!` | `interfaces/cli_typescript/test/terminal_route.test.ts` |
| Output sanitising and prompt-safe printing | same file (coordinator tests) |

**Platforms.** Everything above was run on **Linux x86-64 only** (the fallback and the live sandbox tests too). Termux is *detected* (`platform.android`, from `PREFIX` and its data folder) and the shell lookup is Termux-aware, but nothing was run on Termux. Interactive sessions are marked experimental and are reported as PARTIAL, never AVAILABLE. macOS, Windows, Termux/Android and 32-bit ARM were **not tested**; on Windows the helper cannot start, so the capability reads UNSUPPORTED and interactive sessions are absent.

## Known limits

* `!command` has a 30 second limit; use `!&command` for longer work. Waiting for a pattern in an interactive session is not supported (`wait` reads what is there); use `/terminal logs`.
* `/terminal sessions` shows sessions of this terminal host only; a second Nexdra CLI using the same state folder cannot start its own terminal host (the state lock) and says so.
* Output from commands is shown sanitised; programs that draw full screens belong in an interactive session (`/terminal open`), where output is passed through unchanged.
* In the interactive CLI the output streams handed to the rest of the code are wrapped (`through()` in `output.ts`), so a write cannot bypass the coordinator. The one-shot commands (`nexdra version`, `nexdra doctor`, and so on) print directly: they run alone, with no prompt and nothing concurrent. The coordinator is a single JavaScript writer, not a Rust channel: Node runs it on one thread, and the Rust host does not write to your screen.
* The sandbox is optional, off by default, covers the `sh` Shell tool only (the live test covers write protection; network and process limits are in the unit tests of the arguments). Without it Nexdra is **not** an operating-system sandbox: a command can do what your user account can do.
