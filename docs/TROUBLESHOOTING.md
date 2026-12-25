# Troubleshooting

Each entry: symptom, verified cause, fix. Error codes come from the program's own messages. For installation and
Bootloader problems start with `sh START-NEXDRA-UNIX.sh --diagnose`; for a run, check `<state>/diagnostics.log`
(credentials are redacted).

## Installation and start

| Symptom | Cause | Fix |
|---|---|---|
| `[FAILED] BOOT-005 Incomplete or damaged distribution: damaged or changed: <file>` | A file no longer matches `manifests/files.sha256` (edited, truncated or partially extracted) | Extract the archive again; `sh START-NEXDRA-UNIX.sh --verify` confirms. The independent Rescue entry (`rescue/`) still runs |
| `BOOT-004 Invalid distribution manifest` | `manifests/` is missing or malformed | Re-extract |
| `BOOT-002/003` interpreter unavailable or unsupported | No compatible `python3`, `node` (22+) or shell found | Install the named tool yourself; Nexdra never installs anything automatically |
| `BOOT-006 Nexdra project not found` | The launcher cannot find a project | Run from inside the package or pass `--project PATH` |
| `BOOT-007 Project identity conflict` | Two projects claim the same identity | Choose explicitly with `--project` |
| `BOOT-008 Storage inaccessible` | The state or build directory cannot be created or written | Check permissions and free space; `--state-dir DIR` |
| `BOOT-012 Runtime prerequisite missing` | `cargo`, Python or Node missing | Install it; see [INSTALLATION.md](INSTALLATION.md) |
| `BOOT-013/014` Bootloader or Rescue entry unavailable | Incomplete distribution | Re-extract |
| `BOOT-015 Unsupported protocol version` | Bootstrap and Bootloader come from different releases | Use files from one package |
| `Permission denied (os error 13)` when building or running tests | The package is on Android shared storage (`noexec`) | Copy it to Termux's home (`~/`) or let Nexdra build into `~/.nexdra/build/<id>` (limited-storage handling) |
| `nexdra: command not found` right after unpacking | The command exists only after installation | Use `sh nexdra` from the package folder, then choose installed mode |
| `nexdra-<version>/nexdra-<version>` nesting | Extracted into a folder with the same name | `cd` into the inner folder containing `START-NEXDRA-UNIX.sh` |
| `library "libicui18n.so.<n>" not found` | Termux Node is out of step with its libraries | `pkg upgrade` or reinstall `nodejs` |
| `node: bad option` / TypeScript syntax errors | Node older than 22 | Install Node 22 or newer |
| Build is very slow | Compiling Rust on a phone | Let it finish; stopping and restarting is safe |
| `clippy` errors on a newer compiler (development only) | Compiler differs from `TESTED_RUST_VERSION` | `scripts/check.sh` still runs clippy but does not fail on it unless `NEXDRA_STRICT_CLIPPY=1`; pin with `rustup override set 1.97.0` |

## Build state (`sh START-NEXDRA-UNIX.sh --command status`)

| `build-state` | Meaning | Fix |
|---|---|---|
| `not-built` | No host binary for this project | Start (it builds) or `--command build` |
| `corrupted` | The recorded binary does not match its checksum, or does not run | `--command repair` or `rebuild` |
| `incompatible` | Built for another OS or architecture (for example copied between devices) | Rebuild |
| `stale` | Sources are newer than the build, or the version differs | Rebuild |
| `changed` | The binary changed after it was recorded | Rebuild or restore the last known good (`--command restore`, `lkg`) |
| `unverified` | A binary exists but has no build record | Rebuild to record one |
| `ok` | Matches its record | — |

## Providers and models

| Symptom | Cause | Fix |
|---|---|---|
| `ERR-AUTH` (401/403, "API key not valid") | Key missing, wrong, expired or out of credit; "forbidden" means the key is known but not allowed (plan, region, scope); "blocked" (for example Cloudflare error 1010) means the provider's edge refused Nexdra itself | Re-run `/provider`; check plan and scope. Keys are never shown. If a key was ever displayed anywhere, revoke it |
| `ERR-LIMIT` (429, quota) | Rate limit, including limits reported inside an otherwise successful reply | Wait; choose another model with `/models`; configure `NEXDRA_FALLBACK_*` |
| `ERR-NETWORK` (timeout, DNS, refused) | Connection problem | Check the connection; tune `nexdra network` (for example `nexdra network set idle_timeout_s 30`); on a weak link choose "Try again without streaming" |
| `ERR-MODEL` | No model selected | `/models` or `nexdra model select` |
| "context_length_exceeded" | Conversation too large for the model | `--context-tokens 12000` or `/new` |
| The model ignores tools or only writes text | The model may not support tool calling | Choose another model; `nexdra model select ... --no-tools` marks one that cannot |
| "did not submit a plan" or "empty reply" | The model does not cope with the plan requirement or returned nothing | Pick another model; the workaround offer re-runs once without the plan requirement (`--no-plan`; permissions still apply) |
| Model listing fails (Cloudflare, or a blocked edge) | The service offers no list endpoint or blocks it | Register the model by hand: `/model provider/model-id` (unverified until a request succeeds) |
| `providers.json`/`selection.json`/`credentials.json` reported damaged | Interrupted write or manual edit | `nexdra config repair` (keeps the damaged file as `<name>.broken-<time>` and restores the last good copy) |

## Updates

| Symptom | Cause | Fix |
|---|---|---|
| "GitHub API Rate Limit ... Retry available in N minutes" | GitHub allows about 60 anonymous requests per hour; the limit was reached (or GitHub asked for a pause) | Wait for the time shown (it survives restarts), then `/update retry`. For a larger allowance put a token in `NEXDRA_UPDATE_TOKEN`. Nothing is sent to GitHub during the wait ([UPDATES.md](UPDATES.md)) |
| "GitHub did not accept the token ... (401)" | The token is wrong, expired or revoked | Create a new one and set it in the variable named in the message |
| "GitHub refused the request (403), and it is not a rate limit" | A private repository without a token, or a token without access | Use a token with read access to the repository |
| "GitHub had a problem on its side (5xx)" | GitHub is having an outage | Try again in a few minutes; nothing was changed |
| "cannot reach ..." | No network | Check the connection; nothing was changed |

## Context

| Symptom | Cause | Fix |
|---|---|---|
| The conversation answers slowly or the model complains about length | The saved conversation has grown large | `/compact` shrinks it now (the model writes a summary in a separate request). Nexdra also does it by itself at 95% of the model's context window; change that with `/compact auto <1-100>` or turn it off with `/compact auto off` |
| "Conversation compacted ... summarized mechanically because the model could not do it" | The model's summary request failed (network, limit, model error); the reason is in the message | The conversation was still shrunk, with shortened questions and answers. A later `/compact` would summarise that mechanical text, so the older detail is already gone |
| "Conversation compacted ..." appeared | The automatic step ran | Older messages are now a summary (the last two exchanges are unchanged). Memory and files were not touched. To keep full history, turn the automatic step off and use `/new` yourself |
| `/compact` says "Nothing to compact" | The conversation has no more than two exchanges, or a summary would not be smaller | Nothing to do |

## Runs and results

| Symptom | Cause | Fix |
|---|---|---|
| `RUN-001 the runtime ended without sending a result` | The runtime process died or was killed before its last line | Run the request again; check `<state>/diagnostics.log`; `nexdra --diagnose` |
| `the nexdra host is not running: exited (code N); it reported: ...; it said: ...` (web page or TUI) | The `nexdra-host` program stopped; the message now carries its exit code, the last error it sent and the end of its stderr | Read the reason. If it says the host is older than the CLI (`CMD-VERSION`, or "version X but this CLI is Y"), rebuild: `cargo build --release -p nexdra-host`. The web page restarts the host for you: send the message again after a moment |
| `[CMD-VERSION] unknown command 'serve'` | The `nexdra-host` file found is an older build than the CLI (the CLI picks the newest of `target/release` and `target/debug`, or `NEXDRA_HOST_BIN`) | `cargo build --release -p nexdra-host`; check `nexdra-host version` against the `VERSION` file |
| `RUN-002 the request finished but no answer text was returned` | The model produced no final text | Ask again, or choose another model |
| A run ends on a limit or cancellation | Step, deadline or token limit, or Ctrl-C | The final message names the reason; raise `--max-steps`/`--deadline` or continue the conversation |
| "state directory is in use by process N" / "could not acquire the state lock" | Another host runs on this state directory | Wait for it. A dead owner's lock is replaced on Linux automatically; elsewhere confirm no host runs and delete `<state>/LOCK` |
| "could not lock the model registry" | Another process held the registry lock for over 15 s | Check for a hung `nexdra-host`; the OS releases the lock when it dies |
| A session was interrupted | Crash, power loss, killed terminal | `nexdra-recover report ./.nexdra`; an unfinished session is not resumed; start a new request |
| The agent keeps asking for permission | Dynamic mode asks for deletion, network, installs, commands it cannot analyse (substitutions, `python -c`, redirections) and anything outside the workspace | Answer once, or use `read` mode to stop all requests; do not use `--yes` casually |
| The agent changed a file you did not want changed | — | `/rollback preview`, then `/rollback` (write-tool changes only; files changed by commands are listed but cannot be restored) |
| A warning says `acs.json` was changed outside the permission commands | The edit is **not in force** | Inspect the file; accept it with `nexdra acs adopt --reason "why"` if it is yours |
| An old binary runs after a rebuild | The CLI uses the newest of `target/release` and `target/debug` | Rebuild the other profile or run `scripts/check.sh` |

## Interface

| Symptom | Fix |
|---|---|
| The full-screen workspace does not suit your terminal | `nexdra classic`, `nexdra --classic`, `NEXDRA_UI=0` or `NEXDRA_CLASSIC=1`. It also falls back by itself when the output is not a terminal, `TERM=dumb` or `TERM` is unset |
| Colours or box characters look wrong | `NO_COLOR=1` disables colour; the workspace uses ASCII borders when Unicode is unavailable |
| Mouse wheel does not scroll | Wheel support is opt-in: `NEXDRA_MOUSE=1` or `/scroll mouse on`; text selection then usually needs Shift, and on Termux the keyboard no longer opens on tap |
| Scrolling does nothing (Termux or another phone terminal) | Run `/scroll test` in the workspace and swipe for 8 seconds: it shows whether wheel events, arrow keys or nothing arrive and what to do. `/scroll mouse on` or `off` switches mouse reporting for the session; Page keys (Termux extra keys) always scroll |
| Termux: swiping scrolls the conversation, but old commands should be on Up | On Termux a swipe is a stream of Up/Down arrow keys, so there they scroll; the command history is Ctrl+P / Ctrl+N (or `NEXDRA_ARROWS=history` to put it back on the arrows) |
| Termux: the on-screen keyboard does not appear when I tap | Mouse reporting makes Termux send the tap to the program instead. It is off by default now; if you turned it on (`NEXDRA_MOUSE=1` or `/scroll mouse on`), `/scroll mouse off` or restart without it |
| Keys do not register on Termux | `NEXDRA_INPUT_DEBUG=1` records input categories (never text) to `<config>/logs/input-debug.log` |
| Pasted multi-line text | A paste arrives as one block (`[pasted N lines]`); typed multi-line input is not supported |
| `Choose a number:` shown twice on a device | Reported once on Termux; not reproduced. A hint now appears for blank or invalid input. Please report with `--diagnose` output |

## Backups and cleanup

Conversations and audit events live in `<state>` (copy the folder to back it up). Config and keys: `~/.config/nexdra`
(owner-only; contains keys). There is no command to delete a conversation; delete the `session-*` snapshots by hand (their
events remain in the log).

## Build progress board

- **The numbers show "unknown" or "n/a".** Cargo could not report the total number of packages (`cargo tree` failed or is missing). Source-file counts are still shown; no percentage is invented.
- **"Source files changed: unknown (no earlier record)".** No earlier good build recorded its file list (`fingerprints/files.list` in the project state). It appears after the next successful build.
- **Estimated remaining stays "Calculating...".** There is no usable history yet and fewer than two units have finished. The estimate is rough because packages differ greatly in size.
- **The completed count is lower than it feels.** With parallel jobs Cargo does not say when a package finishes, so a package counts as done once Cargo has moved on; the figure is a lower bound.
- **The board looks wrong on a terminal.** Use `NEXDRA_BUILD_UI=plain`. The full output is in the build log named at the start of the build.
- **After Ctrl-C** the build is reported as interrupted, nothing is marked as built, and the next build continues where Cargo stopped.


The bootloader (`boot.sh`) runs the CLI as its child and the CLI runs `nexdra-host` as its child: a chain of three processes in `ps` is the normal shape, not a loop. An empty place where `nexdra-host` should be means it exited; the messages above say why.


Note: an error that is already in the one error layout (`error: … [CODE]`, with affected / why / completed / next lines) is shown once. Earlier builds formatted it a second time, which printed `error: error:`, ran the lines together and added a wrong `[CMD-NOTFOUND]` code. The real cause of a `RUN-001` / "runtime process exited with code 1" is shown after "and said:" when the host wrote anything to stderr; if nothing follows, the host exited silently and `nexdra --diagnose` is the next step.

Note: `request journal: Corrupt { … "sequence goes backwards" }` came from two hosts writing one `requests.journal`. This version sets such a file aside as `requests.journal.corrupt-SECONDS` (in the state folder) and starts a new one, and tells you so. The old file can be deleted once you no longer need it.

Note: the terminal and the web interface share one host per state folder. `nexdra hostd status` shows it and who is attached; `nexdra hostd stop` stops it (the next interface starts a new one). Its start-up log is `hostd.log` in the state folder. "cannot reach the nexdra host: ..." means the owner could not start the host; the log's last lines say why. "running with different options" means two interfaces asked for different `--config`; use the same one or stop the host. If a stale `hostd.json` is left after a crash it is detected and replaced by the next interface; nothing needs to be deleted by hand. `NEXDRA_HOSTD=0` starts a private host (diagnostics only).
