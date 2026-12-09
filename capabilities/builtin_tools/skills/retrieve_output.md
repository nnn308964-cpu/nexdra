# retrieve_output (tool version 1.x)

`retrieve_output` gives you back the part of a long tool result that you were not shown. When a result is too long you get a shorter version, or a cut-off one, with a note such as `[full output kept as out-3: retrieve_output ...]`. The shorter version keeps every error and warning line as it was; what was left out is only repetition and progress noise, and `[... lines 41-1243 omitted ...]` markers say which lines. It never changes anything.

## Use it for
- Reading the lines a marker says were omitted, or the rest of a cut-off result.
- Finding where something appears: `{"id":"out-3","contains":"error[E0308]"}` returns only the matching lines, numbered.

## Not for
- Reading files (use `read`) or running anything.

## Input
- `id` (optional): the id from the note. Without it the tool lists the ids that exist.
- `from_line`, `to_line` (optional, 1-based, inclusive), `contains` (optional text), `max_lines` (1 to 500, default 200).
- Example: `{"id":"out-3","from_line":41,"to_line":120}`.

## Output
`status` `ok` with numbered `text`, `total_lines`, `more` (ask again with a later `from_line`); `unknown_id` with the ids that exist (an output is only kept for the running session and is dropped when many are stored).

## Permissions and risk
No category, no side effects. The text is exactly what the command printed.

## Errors
After `unknown_id` run the command again if you still need the output; do not guess its content.
