# task_create / task_get / task_list / task_update / task_stop (tool version 1.x)

A persistent task list for multi-step work. Tasks have an id, `subject`, `description`, `status` (pending, in_progress, completed, stopped) and `blocked_by` ids.

## Rules
- At most one task is `in_progress`; finish or stop it before starting another.
- A task cannot start or complete while a task it is blocked by is unfinished.
- `task_list` returns `open` and `total` counts; filter with `status`.
- `task_stop` marks a task stopped (with an optional `reason`); a completed task cannot be stopped.
