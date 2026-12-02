# glob (tool version 1.x)

`glob` finds files by name pattern. It never reads file contents and never changes anything.

## Use it for
- Locating files by name or extension (`**/*.rs`, `src/**/test_*.py`, `*.{ts,tsx}`), newest first.

## Not for
- Searching inside files (use `grep`) or listing one directory with sizes (use `read` with `operation: list`).

## Input
- `pattern` (required): `*` (within one directory level), `**` (any depth), `?`, `[a-z]`, `[!a-z]`, `{a,b}`. A pattern with no `/` matches the file name at any depth.
- `path`: directory to search (default `.`, the workspace). `sort`: `modified` (default) or `path`. `limit`: 1..1000 (default 200).
- `.git`, `node_modules`, `target`, `build`, `dist`, `.venv` and hidden files are skipped; `include_ignored` / `include_hidden` turn that off.

## Output
`files` (paths relative to `path`), `count` (all matches), `truncated`. Symbolic links are never followed.

## Errors
A bad pattern (for example an unclosed `{`) or a path outside the workspace is refused with the reason.
