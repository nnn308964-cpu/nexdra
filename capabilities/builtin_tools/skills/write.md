# write (tool version 1.x)

`write` creates, overwrites, appends to or patches one file inside the authorized workspace.

## Use it for
- `create` a new file, `overwrite` a whole file you have read, `append` text, `replace` one exact snippet (`old` -> `content`).

## Not for
- Running commands or deleting files (use `shell`; deletion asks for approval), or paths outside the workspace.

## Input
- `path` (required) and `operation` (required): `create`, `overwrite`, `append`, `replace`.
- `content` (string, up to 4 MiB): the new text (for `replace`, the replacement).
- `old` (string, required for `replace`): the exact text to replace; it must be found.
- `create_dirs` (boolean): create missing parent directories.
- Example: `{"path":"notes.txt","operation":"create","content":"hello\n","create_dirs":true}`.

## Output
`operation`, `path`, `bytes_written`. A successful call is recorded in the rollback journal so the person can undo it.

## Permissions and risk
Category WRITE, changes state. A plan is required before the first change in a plan-gated run, and the permission engine may ask the person for approval. This skill grants nothing.

## Errors and recovery
- `create` on an existing file fails: read it, then `overwrite` or `replace`.
- `overwrite` of an existing file you have not read is refused with `next: read it first`: call `read`, then retry.
- `replace` fails when `old` is not found or matches ambiguously: re-read the file and copy the exact text.
- Do not repeat an identical failing call; after three the loop stops it.

## Works with
`read` first, `shell` afterwards to build or test. Success is the reported `bytes_written` plus a later `read` or test showing the intended content.
