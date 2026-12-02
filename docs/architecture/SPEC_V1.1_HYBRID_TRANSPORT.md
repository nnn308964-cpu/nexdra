# Nexdra Spec V1.1 amendment: hybrid transport (control plane / data plane)

Status: data plane foundation IMPLEMENTED (kernel); Output Manager, classification, scheduler and
streaming executor are tracked in docs/FEATURES.md.

## Golden rule
The control plane carries decisions, requests, small structured results and artifact references.
The data plane carries bulk bytes. Bulk data never travels inside JSON messages or events.

## Control plane
JSON Lines (module protocol v1) and the event bus. Events are limited to 64 KiB serialized
(`MAX_EVENT_BYTES`); a larger publish is rejected with an error telling the caller to use an artifact.

## Data plane: artifacts
- Reference: `artifact://<session>/<id>` (id = `art_` + 32 hex). Never a filesystem path.
- Stored under a configurable root; the root is registered with `PermissionEngine::protect_path`, so
  no tool can read/write it by path, even inside its roots. Access is by reference only
  (`Target::Artifact`, category READ).
- Session scoped: another session's reference is `AccessDenied`. Closing a session deletes its artifacts.
- TTL since last access (default 1 h), pinnable. Size limits per artifact and per store; exceeding a
  limit fails the write loudly and removes partial data.
- Writes are streamed to a temp file and become visible atomically (rename + metadata). Interrupted
  writes are cleaned at next open.
- Reads are bounded: byte ranges, line ranges (checkpoint index), tail, literal search. Lines longer
  than 4 KiB are cut and flagged. Integrity: CRC-32 (accident detection only, not security).
- Events: `artifact.created`, `artifact.deleted` carry metadata only, never content.

## Honest limits
- References are not capabilities; isolation relies on session scoping inside one trusted runtime.
- No OS-level isolation of the store (see SECURITY.md).

## Terminal Output Manager (implemented in the Shell tool)
Output is consumed in chunks. Up to 16 KiB per stream stays inline. Beyond that the stream is spilled to an
artifact and the result carries: a 2 KiB tail preview, `<stream>_ref`, byte and line counts, up to 10
highlighted lines (error/panic/failed/fatal/warning), and `<stream>_store_error` if storing stopped early.
On cancel or timeout the partial output is kept: `ExecError::Interrupted` with the same summary.

## Tool classification and scheduling
`Classification { effect, parallel_safe, destructive, idempotent, aborts_siblings }` per tool.
Worked example: `[read a, read b, write c, read d, shell "cargo build"]` -> batches `[a b] [c] [d] [shell]`.
Calls are never reordered. `StreamingToolExecutor` yields results in submission order as they complete
(status Queued, Executing, Completed, Yielded); a failing call with `aborts_siblings` cancels running
neighbours and skips queued calls; `cancel()` stops everything.

## Not yet implemented
Config-driven artifact root and limits, automatic TTL timer and session-close hook, approval mapping
from classification, artifact access for Python/TypeScript modules.
