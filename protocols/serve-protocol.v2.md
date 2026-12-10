# Contract: serve protocol v2 (the interface SDK's wire contract)

Status: implemented (`nexdra-host serve`, `runtime/request_manager/src/protocol_v2.rs`); this page is the language-neutral description the
SDK clients follow. The parser is mirrored in Rust, Python and TypeScript and checked against `runtime/request_manager/tests/fixtures/protocol_v2.golden.json`.

## What it is for

One long-lived Nexdra host process, many requests at once, for ANY interface: the terminal workspace, a web page's backend, a mobile app, a
test. The host owns the model, tools, memory, permissions, workspaces and saved state; an interface only sends requests and shows what comes
back. An interface never decides a permission: it relays the person's answer to an `approval_request`, and the host enforces it.

## Transport

Today: the host's standard input and output (`nexdra-host serve --state DIR`), one JSON object per line, UTF-8, at most 1 MiB per line.
Not implemented: HTTP, WebSocket/SSE and in-process transports. A client library hides the transport behind `connect()`, so adding them later
changes no application code. There is no authentication because the connection is a child process of the interface; a network transport
must add it before it exists.

## Inbound (client -> host), every line has `"v": 2`

| type | fields | meaning |
|---|---|---|
| `request` | `id` (`ureq_...`, unique), `args` (array of strings, at most 64, each at most 64 KiB) | Start a task. `args` are the arguments of `nexdra-host run` (`--prompt TEXT --workspace DIR [--resume SESSION] ...`). |
| `cancel` | `target_id` | Cancel that request only (queued or running). |
| `approval_response` | `request_id`, `id` (the approval id), `approve` (bool), `scope` (`"session"` or omitted) | The person's answer to an `approval_request`. |
| `question_response` | `request_id`, `id`, `answers` (at most 8 strings of at most 4096 bytes) | The person's answer to a `question_request`. An empty list means nobody answered. |
| `shutdown` | | Finish and exit. |

Ids are never reused while live; an answer or cancel for an id that is not in flight is `stale` and dropped, never delivered to another request.

## Outbound (host -> client)

Lines about a request carry `"request_id"`. The host answers every `request` with `accepted` or `rejected` (`reason`: `busy` = too many in flight,
`duplicate`, `invalid`). A request always ends with `request_done`.

| type | main fields | meaning |
|---|---|---|
| `accepted` / `rejected` | `reason` | Answer to `request`. |
| `event` | `event_type`, `payload` | A real runtime event (for example `tool.execution.completed`, `permission.decided`, `agent.plan.state`). Payloads never contain secrets or file contents. |
| `delta` / `delta_reset` | `text` | Streamed model text; `delta_reset` says the provider restarted its answer and what follows replaces it. |
| `progress` / `notice` / `warning` | `chunks` / `text` | A heartbeat while waiting for the model; a notice or warning for the person. |
| `plan` | the model's plan | The plan the model submitted (steps, reasons, expected results). |
| `approval_request` | `id`, `category`, `principal`, `target`, `reason`, `risk` | The host needs the person's yes or no. Answer with `approval_response`. |
| `approval_expired` | `id` | No answer arrived in time: it counts as declined. |
| `question_request` | `id`, `question`, `options` | The model asks the person something. Answer with `question_response`. |
| `notification` | `title`, `body` | A message from the model for the person. |
| `result` | `outcome`, `completion_state`, `session_id`, `conversation_id`, `final_text`, `steps`, `tokens`, `workspace_id`, `compression`, `unverified_steps`, ... | The end of the task. `completion_state` is one of `COMPLETED_VERIFIED`, `COMPLETED_UNVERIFIED`, `PARTIALLY_COMPLETED`, `FAILED`, `CANCELLED`. |
| `cancel_ack` | | The cancel was received. |
| `stale` | | An answer or cancel referred to a request that is not in flight. |
| `error` | `message` | The request failed; `message` is the real reason. |
| `request_done` | | Nothing more will arrive for this request. |

Lines without a `request_id` (recovery notices, protocol errors) are connection-level.

## The event vocabulary of the SDK proposal, and what exists

The proposal names `task.created`, `plan.updated`, `step.started`, `assistant.message`, `tool.call.started`, `tool.call.completed`, `tool.call.failed`,
`permission.requested`, `artifact.created`, `execution.paused`, `execution.resumed`, `task.completed`, `task.failed`. They are NOT a separate layer:
the host publishes its own runtime events (`event` lines) and the typed lines above; a client library may map them to friendlier names, but the names
above are not emitted by the host and no client may rely on them. Event sequencing and replay of missed events after a reconnect are not implemented
(the request's `result` carries the saved `session_id`, and `nexdra-host inspect` reads the durable record).

## Versioning

`"v": 2` is checked on every inbound line. Adding an outbound `type` or an optional field is compatible: a client ignores types it does not know.
Removing or retyping a field needs `"v": 3` and a migration note. The SDK client states the contract version it implements.
