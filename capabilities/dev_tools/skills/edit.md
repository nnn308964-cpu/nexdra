# edit (tool version 1.x)

`edit` replaces exact text in an existing file. It writes atomically and keeps the file's permissions and line endings.

## Use it for
- Changing part of a file: pass the exact `old_string` (include enough surrounding lines to make it unique) and the `new_string`.

## Not for
- Creating a file or replacing its whole content (use `write`).

## Input
- `path`, `old_string` (exact, whitespace included), `new_string` (may be empty to delete text).
- `replace_all: true` changes every occurrence; `expected_replacements: N` makes the edit fail unless there are exactly N.

## Output
`replacements`, `bytes_written` and a short `diff` (lines starting `-` were removed, `+` added, with line numbers).

## Errors
No match: the message says whether the text differs only in whitespace or where a similar line is; read the file again and copy exactly. More than one match: the lines are listed; add context or use `replace_all`. Nothing is written on any error.
