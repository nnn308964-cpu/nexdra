# artifact (tool version 1.x)

`artifact` inspects a stored artifact by reference. Large tool output (for example from `shell`) is kept as an artifact and only a reference enters your context.

## Use it for
- Looking at part of a big output: `info` (size, lines), `lines` (a window), `tail` (the end), `search` (matching lines).

## Not for
- Reading ordinary files (use `read`) or creating artifacts (the Harness does that).

## Input
- `ref` (required): the reference string from the earlier result.
- `operation` (required): `info`, `lines`, `tail`, `search`.
- `start` (>= 1) and `count` (1..2000) for `lines` / `tail`.
- `patterns` (array of strings) and `case_insensitive` for `search`.
- Example: `{"ref":"<ref from the result>","operation":"search","patterns":["error","FAILED"]}`.

## Output
`operation`, `ref`, and the requested lines or info. Output is bounded; ask for a narrower window if it is cut.

## Permissions and risk
Category READ, no side effects. Only artifacts of the current session can be read. This skill grants nothing.

## Errors and recovery
An unknown or expired `ref` is an error: do not guess references, rerun the command that produced the output. Start with `info`, then `search` or `tail` instead of loading everything.

## Works with
`shell` produces the artifacts. Success is the lines you needed appearing in the result.
