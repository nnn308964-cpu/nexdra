# shell (tool version 1.x)

`shell` runs one command with `sh -c` inside the authorized workspace and returns stdout, stderr and the exit code.

## Use it for
- Building, testing, searching (`grep -rn`), listing, version control, running scripts.

## Not for
- Reading or writing a single file (use `read` / `write`, which are safer and undoable), interactive programs (no input is available), long-running servers, or reaching outside the workspace.

## Input
- `command` (required, up to 8192 chars).
- `cwd` (optional): a directory inside the workspace.
- `timeout_ms` (1..600000, default 30000). The call is stopped at the timeout and the partial output kept.
- Example: `{"command":"cargo test -q","timeout_ms":300000}`.

## Output
`exit_code`, `stdout`, `stderr`, `stdout_truncated`, `stderr_truncated`. Large output is kept as an artifact and the result gives a reference you can inspect with `artifact`. Only a small, fixed set of environment variables is passed on; secrets in the environment are not.

## Permissions and risk
Category EXECUTE, the highest-risk built-in. Commands that are clearly read-only and inside the workspace may run automatically in the default mode; anything the engine cannot analyze, or that deletes, installs or uses the network, asks the person. Approval is a decision outside this skill.

## Errors and recovery
A non-zero `exit_code` is a normal result: read `stderr`, fix the cause, change the command. Changes a command makes to files are detected but cannot be undone by the rollback journal. If the same failure repeats, stop and change approach.

## Works with
`artifact` for large output, `read` to confirm results. Success is exit code 0 plus the output you expected, not the absence of an error message.
