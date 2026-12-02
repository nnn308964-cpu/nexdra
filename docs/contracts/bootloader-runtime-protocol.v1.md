# Bootloader ⇄ Nexdra runtime protocol, version 1

Transport: **files**, because POSIX sh and PowerShell have no sockets. The Bootloader creates the per-instance directory
`<state>/projects/<project_id>/instances/<instance_id>/` (mode 700; `requests/`, `responses/`) and passes it in the environment:
`NEXDRA_BOOT_PROTOCOL=1`, `NEXDRA_BOOT_INSTANCE_ID`, `NEXDRA_BOOT_CONTROL_DIR` (absolute), `NEXDRA_BOOT_PROJECT_ID`,
`NEXDRA_BOOT_PROJECT_ROOT`. A runtime that does not see `NEXDRA_BOOT_PROTOCOL=1` does nothing. All files are strict
`key=value` lines, never executed, written atomically (temp file + rename).

## instance.rec (written by the runtime, rewritten every ~5 s)
`protocol, instance_id, project_id, pid, started, heartbeat, health (starting|healthy|degraded), healthy_since (epoch or -),
state (running|draining|maintenance|stopping), version, capabilities (comma list)`.
- `healthy_since` is set once, after a *real* check (the host binary answers), and never cleared: "has this start worked".
- A capability is listed only if implemented. The Node runtime publishes `health,shutdown,service_info,drain,maintenance,attach`; a runtime that lacks one is reported as "unavailable" by the Bootloader and no request is sent.
- The Bootloader treats a record as **live** only if: shape valid, protocol 1, ids match, pid alive, heartbeat age ≤ 15 s
  (`heartbeat_timeout`). Dead pid or old heartbeat ⇒ *stale*; wrong project/ids/shape ⇒ *invalid*, never used.

## requests/<id>.req (Bootloader) → responses/<id>.res (runtime)
Request: `protocol, request_id (= file name), type, instance_id, created`. Response: `protocol, request_id, instance_id,
status (ok|failed), code, message`. Types: `health`, `service_info`, `shutdown`, `drain`, `resume`, `maintenance_enter`, `maintenance_exit`, `attach`. `drain`: refuse new requests, finish the current one. `maintenance_enter`: only when idle (`BL-RT-BUSY` otherwise). `resume`/`maintenance_exit`: back to running (`BL-RT-STATE` if there is nothing to leave). `attach` only *locates* the instance (pid, terminal, cwd); it cannot take over another terminal. Unknown type ⇒ `BL-RT-UNSUPPORTED`; wrong
protocol ⇒ `BL-RT-PROTOCOL`; wrong instance ⇒ `BL-RT-IDENTITY`; requests over 4 KB or whose id ≠ file name are dropped unanswered.
A missing answer is reported as a **timeout** (neither success nor proof of failure).

`shutdown`: the runtime answers `ok`, then exits (immediately if idle, after the current task if busy). The Bootloader reports
success only when the process is **gone**; if it acknowledged but still runs after `shutdown_timeout` (20 s) that is reported
as such and the process is **never killed**.

## Boot outcome
`success` only when the runtime itself reported `healthy_since`. No record and exit 0 ⇒ `unverified` (not a failure, not
known-good). Record present but never healthy, or non-zero exit ⇒ `failed`. Attempts left `incomplete` by a dead process are
counted once as failures. Failures ≥ `recovery_threshold` (default 2) ⇒ Recovery instead of a normal start.

Settings (`<state>/bootloader.settings`, integers): `recovery_threshold`, `heartbeat_timeout`, `request_timeout`,
`shutdown_timeout`, `health_timeout`.

Security limit: any process of the same OS user can write these files. The protocol gives correct behaviour and honest
reporting, not protection against a hostile same-user process.
