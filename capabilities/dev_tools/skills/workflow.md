# workflow (tool version 1.x)

Runs up to 20 tool calls in order in one call. Each step `{id, tool, input, on_error?}` goes through the normal permission checks under your own permissions, so a workflow can do nothing you could not do directly (it cannot start another workflow).

- A string in `input` that is exactly `$stepid.field.sub` is replaced by that value from an earlier step's result (`$stepid.items.0` indexes arrays). Write `$$x` for a literal `$x`.
- A failing step stops the workflow (`stopped_at`), unless it has `on_error: "continue"`. Steps after a stop are not run (`skipped`).
- The result lists every step with `ok`, `result` or `error`.
