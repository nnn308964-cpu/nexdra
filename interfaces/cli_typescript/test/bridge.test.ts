// The HTTP + SSE bridge against the REAL host: authentication, loopback-only, authority flags refused, a streamed run, replay of missed messages,
// approvals relayed, and limits. A browser page or another language talks to the same Core through it.
import { test } from "node:test";
import { spawnSync } from "node:child_process";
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
    assert.match(await page.text(), /id="composer"/);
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
    assert.match(await page.text(), /id="composer"/);
    assert.equal((await fetch(`${u.origin}/v1/health`)).status, 401);
    const h = await fetch(`${u.origin}/v1/health`, { headers: { Authorization: `Bearer ${token}` } });
    assert.equal(h.status, 200);
    assert.equal((await h.json()).connected, true);
  } finally {
    child.kill("SIGTERM");
  }
});

test("web interface: serves the page and its files, with a strict CSP, and manages conversations through the bridge", async () => {
  const base = mkdtempSync(join(tmpdir(), "nexdra-web-"));
  writeFileSync(join(base, "script.json"), JSON.stringify([{ text: "hello there", finish_reason: "stop" }, { text: "Greeting chat", finish_reason: "stop" }]));
  writeFileSync(join(base, "providers.json"), JSON.stringify([{ name: "scripted", type: "scripted", script_file: join(base, "script.json") }]));
  const state = join(base, "state");
  const nx = new NexdraClient({ stateDir: state, hostPath: hostBinary(), env: { NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(base, "cfg"), NEXDRA_PROJECTS_DIR: join(base, "projects") } });
  await nx.connect();
  process.env.NEXDRA_CONFIG_DIR = join(base, "cfg");
  process.env.NEXDRA_PROJECTS_DIR = join(base, "projects");
  const { hostCall } = await import("../host.ts");
  const admin = (a: string[]) => {
    const r = hostCall([...a, "--state", state]);
    return { ok: r.ok, line: (r.line ?? null) as Record<string, unknown> | null, error: String(r.error ?? "") };
  };
  const bridge = new Bridge({ client: nx, trustedClient: true, webDir: join(repo, "protocols", "sdk", "web"), admin });
  const { port, token } = await bridge.listen();
  const u = (p: string) => `http://127.0.0.1:${port}${p}`;
  const auth = { Authorization: `Bearer ${token}`, "content-type": "application/json" };
  try {
    const page = await fetch(u("/"));
    const html = await page.text();
    assert.ok(html.includes("/static/app.js") && html.includes('id="composer"'), "the plain HTML page is served");
    const csp = page.headers.get("content-security-policy") ?? "";
    assert.ok(csp.includes("script-src 'self'") && !csp.includes("unsafe-eval"), "scripts only from the page's own origin");
    for (const f of ["app.js", "i18n.js", "md.js", "style.css"]) assert.equal((await fetch(u("/static/" + f))).status, 200, f);
    assert.equal((await fetch(u("/static/..%2f..%2fREADME.md"))).status, 404, "no path traversal");
    assert.equal((await fetch(u("/static/index.html.bak"))).status, 404, "only known file types");
    assert.equal((await fetch(u("/v1/conversations"))).status, 401, "the API needs the token");
    assert.equal((await fetch(u("/v1/conversations/x/delete"), { method: "POST", headers: auth, body: "{}" })).status, 400, "delete needs the explicit confirmation");
    assert.equal((await fetch(u("/v1/conversations/..%2f..%2fx"), { headers: auth })).status, 400, "ids are validated");
    // the Arabic and English dictionaries have the same keys
    const { STRINGS } = await import("../../../protocols/sdk/web/i18n.js");
    assert.deepEqual(Object.keys(STRINGS.ar).sort(), Object.keys(STRINGS.en).sort());
    // model text can never inject markup
    const { renderMarkdown } = await import("../../../protocols/sdk/web/md.js");
    const evil = renderMarkdown("<img src=x onerror=alert(1)> **b** `<script>` [x](javascript:alert(1)) https://ok.example/a");
    assert.ok(!/<img|<script/i.test(evil) && !evil.includes('href="javascript'), evil);
    assert.ok(evil.includes("<strong>b</strong>") && evil.includes('href="https://ok.example/a"'));
    // a run in its own project, then the list, rename and delete over HTTP
    const run = await fetch(u("/v1/requests"), { method: "POST", headers: auth, body: JSON.stringify({ prompt: "hello", workspace: "auto", args: ["--providers", join(base, "providers.json"), "--register", "scripted/m", "--allow-test-providers", "--no-plan"] }) });
    assert.ok(run.status === 200 || run.status === 202);
    const { id } = (await run.json()) as { id: string };
    const msgs = await sse(await fetch(u(`/v1/requests/${id}/events`), { headers: auth }));
    const result = msgs.map((m) => m[2]).find((m) => m.type === "result") as Record<string, string> | undefined;
    assert.ok(result?.conversation_id, "the run finished");
    const list = (await (await fetch(u("/v1/conversations"), { headers: auth })).json()) as { conversations: { conversation_id: string; title: string }[] };
    assert.equal(list.conversations.length, 1);
    const cid = list.conversations[0].conversation_id;
    const ren = await fetch(u(`/v1/conversations/${cid}/rename`), { method: "POST", headers: auth, body: JSON.stringify({ title: "Mine" }) });
    assert.equal(((await ren.json()) as { title: string }).title, "Mine");
    const del = await fetch(u(`/v1/conversations/${cid}/delete`), { method: "POST", headers: auth, body: JSON.stringify({ confirm: "DELETE" }) });
    assert.equal(del.status, 200);
    assert.equal(((await (await fetch(u("/v1/conversations"), { headers: auth })).json()) as { conversations: unknown[] }).conversations.length, 0);
  } finally {
    bridge.close();
    nx.close();
  }
});

test("WebSocket: needs the token in the subprotocol, runs a request, streams numbered messages, and a wrong token or foreign origin is refused", async () => {
  const f = await rig(WRITE);
  try {
    const wsUrl = `ws://127.0.0.1:${f.port}/v1/ws`;
    // wrong token: the handshake fails
    const bad = new WebSocket(wsUrl, ["nexdra.v2", "bearer.wrong"]);
    await new Promise<void>((ok) => { bad.onerror = () => ok(); bad.onclose = () => ok(); });
    assert.notEqual(bad.readyState, WebSocket.OPEN, "a wrong token is refused");
    // right token: a request, its messages in order, then the end
    const ws = new WebSocket(wsUrl, ["nexdra.v2", `bearer.${f.token}`]);
    await new Promise<void>((ok, no) => { ws.onopen = () => ok(); ws.onerror = () => no(new Error("handshake failed")); });
    assert.equal(ws.protocol, "nexdra.v2");
    const got: Record<string, unknown>[] = [];
    const ended = new Promise<void>((ok) => { ws.onmessage = (e) => { const m = JSON.parse(String(e.data)); got.push(m); if (m.type === "end") ok(); }; });
    ws.send(JSON.stringify({ type: "request", prompt: "write it", workspace: f.ws, args: f.args }));
    await ended;
    assert.equal(got[0].type, "accepted");
    const msgs = got.filter((m) => m.type === "msg");
    const seqs = msgs.map((m) => m.seq as number);
    assert.deepEqual(seqs, [...seqs].sort((a, b) => a - b), "numbered in order");
    const result = msgs.map((m) => m.message as Record<string, unknown>).find((m) => m.type === "result");
    assert.equal(result?.final_text, "done through http");
    assert.equal(readFileSync(join(f.ws, "web.txt"), "utf8"), "through the bridge");
    // a client that reconnects asks only for what it missed
    const again = new WebSocket(wsUrl, ["nexdra.v2", `bearer.${f.token}`]);
    await new Promise<void>((ok) => (again.onopen = () => ok()));
    const rest: Record<string, unknown>[] = [];
    const done2 = new Promise<void>((ok) => { again.onmessage = (e) => { const m = JSON.parse(String(e.data)); rest.push(m); if (m.type === "end") ok(); }; });
    again.send(JSON.stringify({ type: "subscribe", request: got[0].request, after: seqs[seqs.length - 2] }));
    await done2;
    assert.equal(rest.filter((m) => m.type === "msg").length, 1, "only the last message is replayed");
    ws.close(); again.close();
  } finally {
    f.stop();
  }
});

test("web interface: the project's files are listed, previewed (text only, only listed paths) and exported as a valid ZIP", async () => {
  const base = mkdtempSync(join(tmpdir(), "nexdra-webfiles-"));
  writeFileSync(join(base, "script.json"), JSON.stringify([...WRITE, { text: "Web file test", finish_reason: "stop" }]));
  writeFileSync(join(base, "providers.json"), JSON.stringify([{ name: "scripted", type: "scripted", script_file: join(base, "script.json") }]));
  const state = join(base, "state");
  process.env.NEXDRA_CONFIG_DIR = join(base, "cfg");
  process.env.NEXDRA_PROJECTS_DIR = join(base, "projects");
  const nx = new NexdraClient({ stateDir: state, hostPath: hostBinary(), env: { NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(base, "cfg"), NEXDRA_PROJECTS_DIR: join(base, "projects") } });
  await nx.connect();
  const { hostCall } = await import("../host.ts");
  const admin = (a: string[]) => { const r = hostCall([...a, "--state", state]); return { ok: r.ok, line: (r.line ?? null) as Record<string, unknown> | null, error: String(r.error ?? "") }; };
  const bridge = new Bridge({ client: nx, trustedClient: true, webDir: join(repo, "protocols", "sdk", "web"), admin });
  const { port, token } = await bridge.listen();
  const u = (p: string) => `http://127.0.0.1:${port}${p}`;
  const auth = { Authorization: `Bearer ${token}`, "content-type": "application/json" };
  try {
    const run = await fetch(u("/v1/requests"), { method: "POST", headers: auth, body: JSON.stringify({ prompt: "write", workspace: "auto", args: ["--providers", join(base, "providers.json"), "--register", "scripted/m", "--allow-test-providers", "--permission-mode", "traditional", "--allow", "READ,WRITE", "--no-plan", "--all-tools"] }) });
    const { id } = (await run.json()) as { id: string };
    await (await fetch(u(`/v1/requests/${id}/events`), { headers: auth })).text();
    const cid = ((await (await fetch(u("/v1/conversations"), { headers: auth })).json()) as { conversations: { conversation_id: string }[] }).conversations[0].conversation_id;
    const list = (await (await fetch(u(`/v1/conversations/${cid}/files`), { headers: auth })).json()) as { files: { path: string }[] };
    assert.deepEqual(list.files.map((x) => x.path), ["web.txt"]);
    const one = (await (await fetch(u(`/v1/conversations/${cid}/file?path=web.txt`), { headers: auth })).json()) as { text: string; binary: boolean };
    assert.equal(one.text, "through the bridge");
    assert.equal(one.binary, false);
    for (const p of ["..%2f..%2fcfg%2fx", "%2fetc%2fpasswd", "nope.txt"]) assert.equal((await fetch(u(`/v1/conversations/${cid}/file?path=${p}`), { headers: auth })).status, 404, "only listed paths are readable: " + p);
    const zip = Buffer.from(await (await fetch(u(`/v1/conversations/${cid}/export`), { headers: auth })).arrayBuffer());
    assert.equal(zip.readUInt32LE(0), 0x04034b50, "a ZIP local header");
    assert.equal(zip.readUInt32LE(zip.length - 22), 0x06054b50, "a ZIP end record");
    assert.ok(zip.includes(Buffer.from("through the bridge")) && zip.includes(Buffer.from("web.txt")));
    // the archive opens with a real unzip implementation when one exists on the machine
    const zf = join(base, "p.zip");
    writeFileSync(zf, zip);
    const py = spawnSync("python", ["-c", "import zipfile,sys;z=zipfile.ZipFile(sys.argv[1]);assert z.testzip() is None;print(z.read('web.txt').decode())", zf], { encoding: "utf8" });
    if (py.status === 0) assert.equal(py.stdout.trim(), "through the bridge");
  } finally {
    bridge.close();
    nx.close();
  }
});
