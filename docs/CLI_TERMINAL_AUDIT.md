# Classic CLI, Managed Terminal, PCC and ESM: repository audit (Phase 0)

> Later update: you then asked for everything to be implemented. What was built, and what was tested, is in `docs/MANAGED_TERMINAL.md`. This page is the original read-only audit and is kept as written; where it says a feature is missing or undecided, that page has the current state.

Status: read-only audit of the working tree in this repository (the version in the VERSION file). No code was changed for it. It answers the "inspect before implementing" step of the two specifications you supplied, and lists what is already there, what is a confirmed gap, and what needs your decision. Everything below was read from the source; nothing was run on Windows, macOS or Termux.

## 1. Managed Terminal and Classic CLI

| Spec item | What the code shows | Verdict |
|---|---|---|
| Input line, paste, editing | `interfaces/cli_typescript/tui.ts` (`Terminal`, `readLine`, `Painter`), width handling in `menu.ts`; long pastes become attachments (`attachments.ts`, now above 1,000 characters) | Exists. Reuse |
| Output formatters | `render.ts` is pure (no writes). `activity.ts` (`ActivityMonitor`) has no writes either | Exists. Reuse |
| Where text is written | Direct writes in `session.ts` (29 `write(` calls), `repl.ts` (8), `tui.ts` (9) and 31 `console.*` calls in `nexdra.ts`; `updater.ts` has one | **Gap: no single output owner.** This is the "CPM" gap. A thin coordinator should own ordering; the formatters stay |
| Display density | `prefs.ts` compact / normal / detailed | Exists. Reuse |
| Route for user-typed OS commands | No `!` prefix, no `/terminal`, `/bash` or `/shell` in `repl.ts`, `complete.ts` or the shared command catalog. The Shell tool is reachable only by the agent | **Gap.** Ordinary text goes to the agent; nothing lets the person run a command directly |
| Foreground shell | `capabilities/builtin_tools/src/shell.rs`: stdout and stderr separate, output cap 64 KiB, default timeout 30 s, maximum 600 s, own process group, permission-engine needs | Exists. Reuse |
| Background commands | `capabilities/dev_tools/src/background.rs`: `bg_start`, `bg_output`, `bg_wait`, `bg_kill`, `bg_list`; at most 16 running and 64 kept; 1 MiB per command, dropped bytes reported; read by cursor; stdin is `Stdio::null()`; the two pipes feed ONE buffer (stdout and stderr are merged); runs in a process group and is stopped with `kill_tree` | Exists, matches the spec's description. They are agent tools only; no user-facing session commands |
| PTY | None in the host or TypeScript. Only the Python test helpers in `bootloader/tests` use a PTY | **Gap, as the spec says.** Needs native code per platform (no third-party code is allowed by the project rules) |
| Permission path | One engine in `kernel/src/permissions.rs`; every tool call goes through it | Exists. Any new route must use it |
| Web workspace | Shows the agent's tool calls and results; has no user shell route either | Same gap as the CLI |

Smallest plan that fits "do not duplicate": (1) one output coordinator in the CLI that `session.ts`, `repl.ts` and `nexdra.ts` call instead of writing directly; (2) an explicit command route, sent to the host as a normal Shell tool request so the permission engine decides; (3) `/terminal sessions|logs|status|wait|stop` as thin commands over the existing `bg_*` tools (these names do not collide with anything in the catalog today); (4) PTY last, per platform, behind a capability check.

## 2. PCC (platform capability contract) and ESM (enforcement state machine)

| Spec item | What the code shows | Verdict |
|---|---|---|
| Platform detection | `kernel/src/platform.rs`: `PlatformInfo` (os, arch, pointer width, Termux) and `Support` (supported, with limitations, optional, unsupported) | Exists. Extend, do not replace |
| Declared capabilities | `platform::capability()` returns fixed declarations for six names. It says `process_isolation` is "Unsupported: no OS isolation adapter implemented yet" and `tool_execution` is unsupported | **Out of date.** Both exist now (below). It is a declaration with no evidence, which is exactly the spec's complaint |
| Probing with evidence | `capabilities/builtin_tools/src/sandbox.rs`: `availability()` runs a bounded self-test (5 s) once per process and returns `Ready` or `Unavailable(reason)` | The nearest thing to PCC. Process-wide cache, no evidence record, no expiry |
| Fail closed | The same file: when the sandbox was requested and cannot be used the command is not run and the reason is given | Matches spec invariant 6 for the Shell tool |
| Authorization versus enforcement | Permission decisions are made before the command runs and record `isolation: none`; the tool result carries the real `isolation` value (`sandbox.rs` header, `kernel/src/permissions.rs`) | Partly there: the two are already separated, but there is no lifecycle or history |
| Enforcement state machine | Nothing with states such as requested, applying, verified, partially applied | **Gap** |
| Events | `kernel/src/event_bus.rs`, `event.rs` | Exists. Reuse for state-change events |

Also note: the CLI specification says to keep stating that Nexdra is not an operating-system sandbox. The repository has an optional sandbox (Bubblewrap on Linux, Seatbelt on macOS), OFF by default, covering only the `sh` Shell tool, with no equivalent on Windows or Android/Termux. The accurate wording is "not a sandbox unless you turn that one on, and then only for shell commands".

Smallest plan: give `platform::capability()` real records (status, evidence, probe version, time checked) fed by probes like the existing sandbox self-test, then add a small state type for enforcement operations that reuses the event bus. The spec itself says implementation is NOT authorised, so this is a plan only.

## 3. Decisions I need from you

1. Which to build first: the CLI output coordinator and explicit command route (smallest, no new native code), or PCC/ESM?
2. The explicit shell syntax: `!command` (the spec's suggestion, nothing uses it today) or a slash command?
3. Is PTY in scope now? It needs native Linux code first and cannot be tested here on Termux ARM32, Windows or macOS, so it would be marked "experimental, Linux only".
4. PCC/ESM: you wrote "design only". Should I write the interface and state-transition design for your review, with no code?

Not done here: any change to the Workspace TUI, the Bootloader, or any permission behaviour.
