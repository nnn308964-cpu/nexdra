// The HTTP + SSE bridge against the REAL host: authentication, loopback-only, authority flags refused, a streamed run, replay of missed messages,
// approvals relayed, and limits. A browser page or another language talks to the same Core through it.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { request as httpRequest } from "node:http";
import { NexdraClient } from "../../../protocols/sdk/typescript/nexdra_client.ts";
import { Bridge } from "../../../protocols/sdk/typescript/nexdra_bridge.ts";
import { hostBinary } from "../host.ts";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "..", "..", "..");

async function rig(script: unknown[], trusted = true) {
  const base = mkdtempSync(join(tmpdir(), "nexdra-bridge-"));
  const ws = join(base, "ws");
  mkdirSync(ws);
  writeFileSync(join(base, "script.json"), JSON.stringify(script));
  writeFileSync(join(base, "providers.json"), JSON.stringify([{ name: "scripted", type: "scripted", script_file: join(base, "script.json") }]));
  const nx = new NexdraClient({ stateDir: join(base, "state"), hostPath: hostBinary(), env: { NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(base, "cfg") } });
  await nx.connect();
  const page = readFileSync(join(repo, "protocols", "sdk", "web", "index.html"), "utf8");
  const bridge = new Bridge({ client: nx, trustedClient: trusted, page });
  const { port, token } = await bridge.listen();
  const url = (p: string) => `http://127.0.0.1:${port}${p}`;
  const auth = { Authorization: `Bearer ${token}`, "content-type": "application/json" };
  const args = ["--providers", join(base, "providers.json"), "--register", "scripted/m", "--allow-test-providers", "--permission-mode", "traditional", "--allow", "READ,WRITE", "--no-plan", "--all-tools"];
  const stop = () => (bridge.close(), nx.close());
  return { base, ws, port, token, url, auth, args, stop };
}

/** Reads a whole SSE response into [seq, type, message] triples. */
async function sse(r: Response): Promise<Array<[number, string, Record<string, unknown>]>> {
  const out: Array<[number, string, Record<string, unknown>]> = [];
  const text = await r.text();
  for (const block of text.split("\n\n")) {
    const id = /^id: (\d+)$/m.exec(block), ev = /^event: (.*)$/m.exec(block), data = /^data: (.*)$/m.exec(block);
    if (id && ev && data) out.push([Number(id[1]), ev[1], JSON.parse(data[1])]);
  }
  return out;
}

const WRITE = [
  { tool_calls: [{ id: "t1", name: "write", arguments: { path: "web.txt", operation: "create", content: "through the bridge" } }], finish_reason: "tool_calls" },
  { text: "done through http", finish_reason: "stop" },
];

test("every API call needs the token, and the bridge answers only to its own machine and its own page", async () => {
  const r = await rig(WRITE);
  try {
    assert.equal((await fetch(r.url("/v1/health"))).status, 401);
    assert.equal((await fetch(r.url("/v1/health"), { headers: { Authorization: "Bearer wrong" } })).status, 401);
    assert.equal((await fetch(r.url("/v1/health"), { headers: { Authorization: `Bearer ${r.token}x` } })).status, 401);
    const ok = await fetch(r.url("/v1/health"), { headers: r.auth });
    assert.equal(ok.status, 200);
    assert.equal((await ok.json()).contract, 2);
    // a web page on another site cannot drive it, even holding the token
    assert.equal((await fetch(r.url("/v1/health"), { headers: { ...r.auth, Origin: "https://evil.example" } })).status, 403);
    assert.equal((await fetch(r.url("/v1/health"), { headers: { ...r.auth, Origin: `http://127.0.0.1:${r.port}` } })).status, 200);
    // the page itself needs no token and holds none
    const page = await fetch(r.url("/"));
    assert.equal(page.status, 200);
    assert.match(await page.text(), /reference web interface/);
    assert.match(page.headers.get("content-security-policy") ?? "", /frame-ancestors 'none'/);
    // a forged Host header (DNS rebinding) is refused
    const bad = await new Promise<number>((res) => {
      const q = httpRequest({ host: "127.0.0.1", port: r.port, path: "/v1/health", headers: { ...r.auth, Host: "evil.example" } }, (m) => res(m.statusCode ?? 0));
      q.end();
    });
    assert.equal(bad, 403);
  } finally {
    r.stop();
  }
});

test("a run through HTTP: streamed with sequence numbers, the result is honest, and a client that lost the connection replays exactly what it missed", async () => {
  const r = await rig(WRITE);
  try {
    const start = await fetch(r.url("/v1/requests"), { method: "POST", headers: r.auth, body: JSON.stringify({ prompt: "write a file", workspace: r.ws, args: r.args }) });
    assert.equal(start.status, 202);
    const { id } = await start.json();
    const all = await sse(await fetch(r.url(`/v1/requests/${id}/events`), { headers: r.auth }));
    const seqs = all.map((x) => x[0]);
    assert.deepEqual(seqs, seqs.map((_, i) => i + 1), "sequence numbers are 1, 2, 3, ... with no gaps");
    assert.equal(all.at(-1)![1], "request_done");
    const result = all.find((x) => x[1] === "result")![2];
    assert.equal(result.outcome, "completed");
    assert.match(String(result.completion_state), /^COMPLETED_/);
    assert.equal(readFileSync(join(r.ws, "web.txt"), "utf8"), "through the bridge");
    // replay: reconnecting after message 3 gives messages 4..n exactly, with the same numbers
    const after = await sse(await fetch(r.url(`/v1/requests/${id}/events`), { headers: { ...r.auth, "Last-Event-ID": "3" } }));
    assert.deepEqual(after.map((x) => x[0]), seqs.slice(3));
    assert.deepEqual(after.map((x) => x[1]), all.slice(3).map((x) => x[1]));
    const viaQuery = await sse(await fetch(r.url(`/v1/requests/${id}/events?after=${seqs.length - 1}`), { headers: r.auth }));
    assert.equal(viaQuery.length, 1);
    // unknown ids
    assert.equal((await fetch(r.url("/v1/requests/ureq_nope/events"), { headers: r.auth })).status, 404);
  } finally {
    r.stop();
  }
});

test("flags that grant authority are refused unless the bridge is trusted; bad bodies and oversized bodies are refused", async () => {
  const r = await rig(WRITE, false);
  try {
    for (const flag of ["--yes", "--allow-system-edit", "--delegate", "--allow-test-providers"]) {
      const x = await fetch(r.url("/v1/requests"), { method: "POST", headers: r.auth, body: JSON.stringify({ prompt: "hi", workspace: r.ws, args: [flag, "WRITE"] }) });
      assert.equal(x.status, 403, flag);
      assert.match((await x.json()).error, /grants authority/);
    }
    assert.equal((await fetch(r.url("/v1/requests"), { method: "POST", headers: r.auth, body: "{not json" })).status, 400);
    assert.equal((await fetch(r.url("/v1/requests"), { method: "POST", headers: r.auth, body: JSON.stringify({ prompt: "no workspace" }) })).status, 400);
    assert.equal((await fetch(r.url("/v1/requests"), { method: "POST", headers: r.auth, body: JSON.stringify({ prompt: "x".repeat(2 * 1024 * 1024), workspace: r.ws }) })).status, 413);
    const bad = await fetch(r.url("/v1/requests/ureq_x/approval"), { method: "POST", headers: r.auth, body: "{}" });
    assert.equal(bad.status, 404);
  } finally {
    r.stop();
  }
});

test("nexdra bridge starts, prints a URL with a private token for 127.0.0.1 only, serves the page and the API, and stops on SIGTERM", async () => {
  const { spawn } = await import("node:child_process");
  const base = mkdtempSync(join(tmpdir(), "nexdra-bridge-cli-"));
  const child = spawn(process.execPath, [join(here, "..", "nexdra.ts"), "bridge", "--port", "0", "--state", join(base, "state")], { env: { ...process.env, NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(base, "cfg") }, stdio: ["ignore", "pipe", "pipe"] });
  try {
    const line = await new Promise<string>((res, rej) => {
      let buf = "";
      const t = setTimeout(() => rej(new Error("no URL printed: " + buf)), 20_000);
      child.stdout!.on("data", (d) => {
        buf += String(d);
        const m = /Open:\s+(http:\/\/127\.0\.0\.1:\d+\/#token=[0-9a-f]{64})/.exec(buf);
        if (m) {
          clearTimeout(t);
          res(m[1]);
        }
      });
      child.once("exit", () => rej(new Error("exited early: " + buf)));
    });
    const u = new URL(line);
    const token = u.hash.replace("#token=", "");
    assert.equal(u.hostname, "127.0.0.1");
    const page = await fetch(`${u.origin}/`);
    assert.match(await page.text(), /reference web interface/);
    assert.equal((await fetch(`${u.origin}/v1/health`)).status, 401);
    const h = await fetch(`${u.origin}/v1/health`, { headers: { Authorization: `Bearer ${token}` } });
    assert.equal(h.status, 200);
    assert.equal((await h.json()).connected, true);
  } finally {
    child.kill("SIGTERM");
  }
});
