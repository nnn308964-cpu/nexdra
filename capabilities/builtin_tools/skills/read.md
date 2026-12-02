# read (tool version 1.x)

`read` reads a file range, lists a directory, or returns metadata. It never changes anything.

## Use it for
- Looking at a file before you edit it (always, for an existing file), listing a directory, checking whether a path exists and how big it is.

## Not for
- Searching text across many files (run a search command with `shell` instead), reading output that was spilled to an artifact (use `artifact`), or anything outside the authorized workspace (it is refused).

## Input
- `path` (required, string, up to 4096 chars): relative to the workspace or absolute inside it.
- `operation`: `read` (default), `list`, or `stat`.
- `offset` (integer >= 0, bytes) and `limit` (1..1048576 bytes) for `read`. One call returns at most 1 MiB; read big files in ranges.
- Example: `{"path":"src/main.rs","operation":"read","offset":0,"limit":20000}`.

## Output
An object with `operation` and `path` plus the content (`read`), the entries (`list`, at most 1000), or metadata (`stat`).

## Permissions and risk
Category READ, low risk, no side effects. Reads inside the workspace are normally allowed; anything else is decided by the permission engine and may be declined. This skill does not grant access.

## Errors
A missing path, a path outside the workspace, or a directory read as a file returns an error naming the cause. Do not retry the same path unchanged: `list` the parent directory to find the right name.

## Works with
Read before `write` (`overwrite` and `replace` are refused for an existing file you have not read). Success is the content you asked for in the result, not an assumption about it.
