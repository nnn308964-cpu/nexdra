# powershell (tool version 1.x)

`powershell` runs one command with PowerShell (`pwsh`, or Windows PowerShell) inside the authorized workspace and returns stdout, stderr and the exit code. It runs with `-NoProfile -NonInteractive`, so no profile script runs and nothing can wait for input.

## Use it for
- Windows tasks and PowerShell cmdlets; on Linux, macOS or Termux only when PowerShell is installed there.

## Not for
- Anything the `shell` tool does well on a POSIX system. Commands are never translated between `sh` and PowerShell: write PowerShell syntax here and `sh` syntax in `shell`.
- Reading or writing one file (use `read` / `write`).

## Input
- `command` (required, up to 8192 chars), `cwd` (optional, inside the workspace), `timeout_ms` (1..600000, default 30000).
- Example: `{"command":"Get-ChildItem -Name | Select-Object -First 5"}`.

## Output
Same shape as `shell`: `exit_code`, `stdout`, `stderr`, truncation flags, artifact references for large output. If PowerShell is not installed the call fails with a message saying so; nothing is run.

## Permissions and risk
Category EXECUTE. PowerShell text cannot be analysed as `sh`, so a command is never approved automatically as "read-only": by default it asks (or needs an EXECUTE delegation). Environment variables other than a small fixed set are not passed on.

## Errors and recovery
A non-zero `exit_code` is a normal result: read `stderr` and change the command. "PowerShell is not installed" means use `shell` instead, or ask the person to install it.
