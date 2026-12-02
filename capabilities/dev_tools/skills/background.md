# bg_start / bg_output / bg_wait / bg_kill / bg_list (tool version 1.x)

Run a long command without blocking the conversation (a dev server, a watcher, a slow build).

- `bg_start {command, cwd?}` starts it (same permission as `shell`) and returns an `id` such as `bg1`.
- `bg_output {id, cursor?}` returns output produced since `cursor` (stdout and stderr combined) and a new `cursor`. Pass the new cursor next time so nothing repeats. `bytes_dropped` > 0 means the 1 MiB buffer overflowed and older output was lost.
- `bg_wait {id, pattern?, cursor?, timeout_ms?}` blocks (up to 120 s) until a new output line matches `pattern`, the command ends, or time runs out; `matched`, `timed_out` and `status` say which.
- `bg_kill {id}` stops the command and its children. `bg_list` shows all commands.
- At most 16 run at once. All are stopped when the session ends.
