// The SDK client against the REAL host: a second interface (this test) uses the same Core and the same saved state as the terminal, with no
// model, tool, memory or permission code of its own.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, writeFileSync, existsSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { NexdraClient, CONTRACT_VERSION } from "../../../protocols/sdk/typescript/nexdra_client.ts";
import { hostBinary } from "../host.ts";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "..", "..", "..");

function fixture(script: unknown[]) {
  const base = mkdtempSync(join(tmpdir(), "nexdra-sdk-"));
  const ws = join(base, "ws");
  mkdirSync(ws);
  writeFileSync(join(base, "script.json"), JSON.stringify(script));
  writeFileSync(join(base, "providers.json"), JSON.stringify([{ name: "scripted", type: "scripted", script_file: join(base, "script.json") }]));
  return { base, ws, state: join(base, "state"), providers: join(base, "providers.json") };
}

const common = (f: ReturnType<typeof fixture>) => ["--providers", f.providers, "--register", "scripted/m", "--allow-test-providers", "--permission-mode", "traditional", "--allow", "READ,WRITE", "--no-plan", "--all-tools"];

test("the client contract version is the serve protocol's", () => {
  assert.equal(CONTRACT_VERSION, 2);
});

test("a second interface drives the real host: messages stream, the result carries the honest end state, and the work is on disk", async () => {
  const f = fixture([
    { tool_calls: [{ id: "t1", name: "write", arguments: { path: "hello.txt", operation: "create", content: "from the sdk" } }], finish_reason: "tool_calls" },
    { text: "wrote hello.txt", finish_reason: "stop" },
  ]);
  const nx = new NexdraClient({ stateDir: f.state, hostPath: hostBinary(), env: { NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(f.base, "cfg") } });
  await nx.connect();
  try {
    const run = nx.send("write a file", { workspace: f.ws, args: common(f) });
    const types: string[] = [];
    for await (const m of run.messages) types.push(m.type);
    const result = await run.result;
    assert.ok(types.includes("event") && types.includes("result") && types.at(-1) === "request_done", types.join(","));
    assert.equal(result.outcome, "completed");
    assert.equal(result.final_text, "wrote hello.txt");
    assert.match(String(result.completion_state), /^COMPLETED_/);
    assert.equal(readFileSync(join(f.ws, "hello.txt"), "utf8"), "from the sdk");
    assert.match(String(result.workspace_id), /^ws-[0-9a-f]{12}$/);
    // a second request on the same connection, continuing the same conversation
    const next = nx.send("again", { workspace: f.ws, resume: String(result.session_id), args: common(f) });
    for await (const _ of next.messages) void _;
    // the scripted model has nothing left to say, so this request may end with the host's own error: what matters is that it ends, on the same connection
    await next.result.then(() => null, () => null);
    assert.ok(nx.connected, "the connection is still usable after a request that failed");
  } finally {
    nx.close();
  }
});

test("a request the host cannot run ends with its real message, and a closed connection says so", async () => {
  const f = fixture([{ text: "x", finish_reason: "stop" }]);
  const nx = new NexdraClient({ stateDir: f.state, hostPath: hostBinary(), env: { NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(f.base, "cfg") } });
  await nx.connect();
  const bad = nx.request(["--prompt", "hi", "--workspace", join(f.base, "does-not-exist")]);
  await assert.rejects(bad.result, /./);
  nx.close();
  await new Promise((r) => setTimeout(r, 300));
  assert.throws(() => nx.request(["--prompt", "x"]), /not connected/);
  const missing = new NexdraClient({ stateDir: f.state, hostPath: join(f.base, "no-such-host") });
  await assert.rejects(missing.connect(), /cannot start/);
  assert.ok(!existsSync(join(f.ws, "x")));
});
