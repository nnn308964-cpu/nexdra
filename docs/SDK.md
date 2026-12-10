# Nexdra SDK: build another interface on the same Core

The terminal workspace is one interface. Another (a web page's backend, a phone app, a test) can use the same Core, the same saved conversations and the same
permissions without rewriting any of it, because the host is a separate process that speaks one documented protocol.

- **The contract:** [`protocols/serve-protocol.v2.md`](../protocols/serve-protocol.v2.md): requests, answers, approvals, questions, the typed messages the host sends and
  the five honest end states.
- **The TypeScript client:** [`protocols/sdk/typescript/nexdra_client.ts`](../protocols/sdk/typescript/nexdra_client.ts) (Node.js only, no dependencies).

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

**Not built (said plainly):** HTTP, WebSocket/SSE and in-process transports (only the host's standard input/output today, so no authentication is needed or provided);
Python and Rust clients; replay of missed events after a reconnect and event sequence numbers; the friendly event names of the proposal (`task.created`, `step.started`, ...)
as a separate layer (the host's own events are the vocabulary, see the contract); the optional UI component library. An interface for a network transport must add
authentication before it exists.
