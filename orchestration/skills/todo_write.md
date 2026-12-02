# todo_write (tool version 1.x)

`todo_write` replaces your own task list so a long job stays organized. It has no effect outside this run.

## Use it for
- Multi-step work: list the steps, mark one `in_progress`, mark steps `completed` as you verify them.

## Not for
- A single quick action, or recording facts for the future (it is not memory), or delegating (use `task`).

## Input
- `todos` (required): an array of `{"content": string (1..300), "status": "pending"|"in_progress"|"completed"}`. At most one item may be `in_progress`. Every call replaces the whole list.
- Example: `{"todos":[{"content":"read config","status":"completed"},{"content":"fix parser","status":"in_progress"},{"content":"run tests","status":"pending"}]}`.

## Output
The accepted list. An invalid list (two `in_progress`, empty content) is rejected with the reason; fix it and resend.

## Permissions and risk
No permission category; no side effects beyond the list. Not subject to the plan requirement.

## Works with
Pair with real work: mark `completed` only after the result is checked. Success is a list that matches the real state of the work.
