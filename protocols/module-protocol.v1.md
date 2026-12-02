# Contract: module protocol v1

Transport: UTF-8 JSON Lines over the module process's stdin (host to module) and
stdout (module to host). One JSON object per line, terminated by `\n`.
stderr is free-form diagnostics and is never parsed.

Authority: the Rust host validates every line it receives and treats any
violation as fatal for that module process (the process is killed).

## Limits
- A line must not exceed 1 MiB (1,048,576 bytes), excluding the newline.
- Hosts apply a per-request timeout; on expiry the module process is killed.

## Envelope
Every message has `protocol_version` (integer, currently `1`) and `kind`.
Unknown extra fields are ignored (forward compatibility).

| kind | required fields | rules |
|---|---|---|
| request | `id`, `method`, optional `params` | `id` non-empty string, `method` non-empty string, `params` object (default `{}`) |
| response | `id`, `result` | `result` may be any JSON value |
| error | `id`, `error` | `error` is `{"code": non-empty string, "message": string}` |
| notification | `method`, optional `params` | must not contain `id`; no reply is sent |

Rejected: non-JSON text, empty lines, non-object top level, other protocol
versions, non-string ids, unknown kinds, NaN and Infinity.
Unspecified: duplicate object keys (the Rust host rejects them, other languages may not),
and numeric spellings such as `1.0` for the version.

## Direction
The host sends requests; the module sends responses, errors and notifications.
A module-initiated request is a protocol violation in v1.

## Built-in methods
- `hello` params `{"protocol_version": 1, "host": string}` -> result
  `{"protocol_version": 1, "module_id": string, "methods": [string]}`.
  Must be the first request. A host aborts if versions or the expected `module_id` differ.
- `shutdown` params `{}` -> result `{"ok": true}`, after which the module exits.

## Standard error codes
`method_not_found`, `handler_error`, `invalid_request`, `unsupported_protocol_version`.

## Conformance
`protocols/conformance/messages.v1.jsonl` holds wire lines with the expected
accept or reject outcome. The Rust, Python and TypeScript decoders must all agree
with it (tests in `kernel/tests/protocol.rs`).

## Compatibility
Adding optional fields or methods is backward compatible. Any other change
requires `protocol_version` 2 and a migration note.
