# Nexdra SDK: build another interface on the same Core

The terminal workspace is one interface. Another (a web page's backend, a phone app, a test) can use the same Core, the same saved conversations and the same
permissions without rewriting any of it, because the host is a separate process that speaks one documented protocol.

- **The contract:** [`protocols/serve-protocol.v2.md`](../protocols/serve-protocol.v2.md): requests, answers, approvals, questions, the typed messages the host sends and
  the five honest end states.
- **The TypeScript client:** [`protocols/sdk/typescript/nexdra_client.ts`](../protocols/sdk/typescript/nexdra_client.ts) (Node.js only, no dependencies).
- **The Python client:** [`protocols/sdk/python/nexdra_client.py`](../protocols/sdk/python/nexdra_client.py) (standard library only; the same shape: `connect`, `send`, `Run.messages()`, `Run.result()`, `approve`, `answer`, `cancel`).
- **HTTP + Server-Sent Events:** `nexdra bridge` ([`nexdra_bridge.ts`](../protocols/sdk/typescript/nexdra_bridge.ts)) puts the same contract behind HTTP for a browser or any language: loopback only, a bearer token on every call, replay of missed messages with `Last-Event-ID`, authority flags refused.

```ts
const nx = new NexdraClient({ stateDir });
await nx.connect();
const run = nx.send("Inspect my project and explain its architecture.", { workspace: "." });
for await (const m of run.messages) if (m.type === "delta") process.stdout.write(String(m.text));
const result = await run.result;           // { completion_state: "COMPLETED_VERIFIED", session_id, workspace_id, ... }
nx.close();
```

What the client does NOT do, on purpose: it has no model, tool, memory or permission logic. When the host asks for approval (`approval_request`) the interface shows
it to the person and relays the answer with `run.approve(...)`; the host enforces it. A client cannot grant itself anything.

Tested: `interfaces/cli_typescript/test/sdk.test.ts` drives the real host with a scripted model, streams messages, reads the result and the file it wrote, continues a
conversation, and checks a failing request and a closed connection.

**Also built:** a WebSocket at `/v1/ws` (subprotocol `nexdra.v2, bearer.TOKEN`; JSON text frames: `request`, `subscribe` with `after`, `approval`, `answer`, `cancel`; server frames `accepted`, `msg` with `seq`, `end`, `error`) and a Rust client (`protocols/sdk/rust`, crate `nexdra-client`). **Not built (said plainly):** an in-process transport; TLS and any use of the bridge beyond this machine; a Rust client (the project has no external dependencies, so a standalone client would need its own JSON reader; the practical route is a small crate over the kernel's JSON); the friendly event names of the proposal (`task.created`, `step.started`, ...) as a separate layer (the host's own events are the vocabulary, see the contract); a reusable UI component library (only the reference page and the `/web` interface exist). Replay holds the last 2,000 messages of a request for ten minutes after it ends, in memory: a restarted bridge forgets them (the saved session remains available through `nexdra inspect`).

## Sharing one host between interfaces

By default `new NexdraClient({ stateDir })` starts its own `nexdra-host serve`. Pass `shared: true` (and optionally `clientName`) to attach to the one host of that
state folder instead, starting it on first use. Several interfaces (terminal, web bridge, your program) then share one host, one journal and the running requests;
a client that disconnects does not stop its requests. The terminal and the web interface always use the shared host. `nexdra hostd status` shows who is attached;
`nexdra hostd stop` stops the host. Clients of one state folder must use the same host options (for example `--config`); a different set is refused with a clear message.
Set `NEXDRA_HOSTD=0` to force a private host (diagnostics only).
