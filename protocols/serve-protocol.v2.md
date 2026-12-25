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

### The shared host (one host per state folder, several interfaces)

The terminal and the web interface do not each start a host. `protocols/sdk/typescript/nexdra_hostd.ts` keeps **one** `nexdra-host serve` per state
folder. A small owner process starts it, waits for `pong`, and publishes `STATE/hostd.json` (loopback port, random token, instance id; mode 0600).
A client connects to that port over TCP on 127.0.0.1 and speaks this same protocol, after one extra first line:

| client first line | owner answer |
|---|---|
| `{"type":"hostd_hello","token":T,"state":DIR,"instance":ID,"client":"terminal"}` | `hostd_ready` (with `host_pid`, `host_args`, and `notices`: what the host said before this client came, for example a damaged journal that was set aside) or `hostd_refused` (wrong token, or another state folder or instance) |

After the hello the owner routes by request id: a request's output goes to the client that started it, lines with no request id go to every client.
A client that leaves does not stop the host or its running requests; their output is kept (at most 5000 lines each, for ten minutes after the end) and another
client can send `{"type":"hostd_attach","request_id":ID}` to receive it. A client may not cancel or answer a request it neither started nor attached to.
`shutdown` from a client only detaches that client. Other owner messages: `hostd_status`, `hostd_stop`. The owner stops the host when no client is attached and
no request is unfinished for `NEXDRA_HOSTD_IDLE_SECS` (default 120), when asked, or when the host dies (every client is told why; the next client starts a fresh owner).
`NEXDRA_HOSTD=0` makes a client start a private host as before (a diagnostic mode).

## Inbound (client -> host), every line has `"v": 2`

| type | fields | meaning |
|---|---|---|
| `request` | `id` (`ureq_...`, unique), `args` (array of strings, at most 64, each at most 64 KiB) | Start a task. `args` are the arguments of `nexdra-host run` (`--prompt TEXT --workspace DIR [--resume SESSION] ...`). |
| `cancel` | `target_id` | Cancel that request only (queued or running). |
| `approval_response` | `request_id`, `id` (the approval id), `approve` (bool), `scope` (`"session"` or omitted) | The person's answer to an `approval_request`. |
| `approval_reply` | `request_id`, `text`, `id` (optional: the question it is about) | Words the person typed, at any time during a request. Only a clear yes or no to a question that already existed can settle it; anything else is read by the model. |
| `question_response` | `request_id`, `id`, `answers` (at most 8 strings of at most 4096 bytes) | The person's answer to a `question_request`. An empty list means nobody answered. |
| `ping` | | Readiness check: the host answers `{"v":2,"type":"pong","pid":N}` once it is running. Changes nothing. |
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
| `approval_notice` | `kind` (`reply` or `notice`), `message` | `reply`: the model's answer to typed words. `notice`: the words did not settle anything. |
| `approval_settled` | `id`, `approved` | Typed words answered that question: close its card. |
| `approval_withdrawn` | `id` | The person changed or cancelled the task: the question is closed and nothing was approved. |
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
