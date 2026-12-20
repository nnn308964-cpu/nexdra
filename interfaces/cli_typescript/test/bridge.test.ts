// The HTTP + SSE bridge against the REAL host: authentication, loopback-only, authority flags refused, a streamed run, replay of missed messages,
// approvals relayed, and limits. A browser page or another language talks to the same Core through it.
import { test } from "node:test";
import { spawnSync } from "node:child_process";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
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

// Covers: chat approval through the bridge (what the web page does). The host's question arrives with its text; an unclear reply approves nothing and
// the question stays open; a plain "yes" typed by the person lets the write happen; a plain "no" (in another run) stops it. The bridge only relays words.
for (const [reply, expectFile] of [["yes", true], ["no", false]] as const) {
  test(`chat approval through the bridge: an unclear reply keeps the question open and "${reply}" ${expectFile ? "allows" : "declines"} the write`, async () => {
    const r = await rig(WRITE);
    try {
      const args = [...r.args.map((a, i, all) => (all[i - 1] === "--allow" ? "READ" : a)), "--mode", "ask"];
      const start = await fetch(r.url("/v1/requests"), { method: "POST", headers: r.auth, body: JSON.stringify({ prompt: "write a file", workspace: r.ws, args }) });
      assert.equal(start.status, 202);
      const { id } = await start.json();
      const res = await fetch(r.url(`/v1/requests/${id}/events`), { headers: r.auth });
      const reader = res.body!.getReader();
      let buf = "", asked: Record<string, unknown> | null = null, notices = 0;
      const post = (body: unknown) => fetch(r.url(`/v1/requests/${id}/approval`), { method: "POST", headers: r.auth, body: JSON.stringify(body) });
      const deadline = Date.now() + 30_000;
      let sentUnclear = false, sentFinal = false;
      while (Date.now() < deadline) {
        const { value, done } = await reader.read();
        if (done) break;
        buf += new TextDecoder().decode(value);
        for (const block of buf.split("\n\n")) {
          const data = /^data: (.*)$/m.exec(block);
          if (!data) continue;
          let m: Record<string, unknown>;
          try { m = JSON.parse(data[1]); } catch { continue; }
          if (m.type === "approval_request" && !asked) asked = m;
          if (m.type === "approval_notice") notices++;
        }
        if (asked && !sentUnclear) { sentUnclear = true; assert.equal(typeof asked.question, "string", "the question text comes from the host"); assert.equal((await post({ id: asked.id, text: "yes, but only the second one" })).status, 202); }
        if (sentUnclear && notices > 0 && !sentFinal) { sentFinal = true; assert.equal(existsSync(join(r.ws, "web.txt")), false, "an unclear reply approved nothing"); assert.equal((await post({ id: asked!.id, text: reply })).status, 202); }
        if (buf.includes("request_done")) break;
      }
      assert.ok(asked && notices > 0 && sentFinal, `asked, refused the unclear words, then took the plain answer: asked=${!!asked} notices=${notices} final=${sentFinal} stream=${buf.slice(-1500)}`);
      assert.equal(existsSync(join(r.ws, "web.txt")), expectFile);
      // malformed replies are refused by the bridge itself
      assert.equal((await post({ text: "x".repeat(5000) })).status, 400);
      assert.equal((await post({ id: "7", text: "yes" })).status, 400);
    } finally {
      r.stop();
    }
  });
}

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
    for (const f of ["nexdra-logo.png", "nexdra-icon.png", "nexdra-banner.jpg"]) assert.match((await fetch(u("/static/" + f))).headers.get("content-type") || "", /^image\//, f);
    for (const f of ["ibm-plex-sans-latin-400-normal.woff2", "ibm-plex-mono-latin-400-normal.woff2", "ibm-plex-sans-arabic-arabic-400-normal.woff2"]) assert.equal((await fetch(u("/static/" + f))).headers.get("content-type"), "font/woff2", f);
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

test("web command catalog: listed with support states, completion from the real registries, and ONLY fixed read-only host calls run (refused otherwise)", async () => {
  const r = await rig([]);
  r.stop();
  const calls: string[][] = [];
  const nx = new NexdraClient({ stateDir: join(r.base, "state2"), hostPath: hostBinary(), env: { NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(r.base, "cfg") } });
  await nx.connect();
  const admin = (a: string[]) => (calls.push(a), { ok: true, line: { type: "version", note: "api_key=sk-abcdefghijklmnop12345678" } as Record<string, unknown>, error: "" });
  const completion = (c: string, w: string[]) => (c === "/tools" ? [{ name: "read", kind: "tool", description: "reads", ...(w.length ? {} : {}) }] : null);
  const bridge = new Bridge({ client: nx, trustedClient: true, admin, completion });
  const { port, token } = await bridge.listen();
  const u = (p: string) => `http://127.0.0.1:${port}${p}`, auth = { Authorization: `Bearer ${token}`, "content-type": "application/json" };
  try {
    assert.equal((await fetch(u("/v1/commands"))).status, 401);
    const cat = await (await fetch(u("/v1/commands"), { headers: auth })).json() as { commands: Array<{ name: string; web: { state: string }; webRead?: unknown }> };
    assert.ok(cat.commands.length > 50 && cat.commands.every((c) => !("webRead" in c)), "host argument lists are not published");
    assert.equal(cat.commands.find((c) => c.name === "/rollback")!.web.state, "not-exposed");
    assert.equal((await (await fetch(u("/v1/commands/completion?command=/tools"), { headers: auth })).json() as { items: unknown[] }).items.length, 1);
    assert.equal((await fetch(u("/v1/commands/completion?command=/nope"), { headers: auth })).status, 404);
    const ex = (b: unknown) => fetch(u("/v1/commands/execute"), { method: "POST", headers: auth, body: JSON.stringify(b) });
    const ok = await ex({ id: "version" });
    assert.equal(ok.status, 200);
    const out = JSON.stringify((await ok.json() as { output: unknown }).output);
    assert.ok(!out.includes("sk-abcdefghijklmnop") && out.includes("[redacted]"), "secret-like text in output is redacted");
    assert.deepEqual(calls, [["version"]]);
    for (const b of [{ id: "network", args: ["set", "a", "1"] }, { id: "rollback" }, { id: "web" }, { id: "doctor", args: ["--state", "/x"] }, { id: "pending", args: ["approve", "x"] }]) assert.equal((await ex(b)).status, 403, JSON.stringify(b));
    assert.equal((await ex({ id: "nope" })).status, 404);
    assert.equal((await ex({ id: "doctor", args: "x" })).status, 400);
    assert.deepEqual(calls, [["version"]], "nothing refused ever reached the host");
  } finally { bridge.close(); nx.close(); }
});

test("web settings and attachments: typed calls only, every change confirmed, secrets only on stdin and never returned, attachments are text saved as sent", async () => {
  const r = await rig([]);
  r.stop();
  const calls: Array<{ args: string[]; stdin?: string }> = [];
  const saved: Array<{ text: string; source: string }> = [];
  const nx = new NexdraClient({ stateDir: join(r.base, "state3"), hostPath: hostBinary(), env: { NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(r.base, "cfg") } });
  await nx.connect();
  const admin = (args: string[], stdin?: string) => (calls.push({ args, stdin }), { ok: true, line: { type: "ok", text: "stored `A` encrypted", key: "stored" } as Record<string, unknown>, error: "" });
  const saveAttachment = (text: string, source: string) => (saved.push({ text, source }), { name: "pasted-content-001.txt", chars: text.length, bytes: Buffer.byteLength(text) });
  const bridge = new Bridge({ client: nx, trustedClient: true, admin, saveAttachment });
  const { port, token } = await bridge.listen();
  const u = (p: string) => `http://127.0.0.1:${port}${p}`, auth = { Authorization: `Bearer ${token}`, "content-type": "application/json" };
  const post = (p: string, b: unknown) => fetch(u(p), { method: "POST", headers: auth, body: JSON.stringify(b) });
  try {
    assert.equal((await post("/v1/settings/model", { provider: "p", model: "m" })).status, 400, "a change without confirm is refused");
    assert.equal((await post("/v1/settings/model", { confirm: true, provider: "--yes", model: "m" })).status, 400, "an option-like value is refused");
    assert.equal((await post("/v1/settings/model", { confirm: true, provider: "p", model: "a b" })).status, 400);
    assert.equal((await post("/v1/settings/trust", { confirm: true })).status, 404, "no authority-granting route exists");
    assert.deepEqual(calls, [], "nothing refused reached the host");
    assert.equal((await post("/v1/settings/model", { confirm: true, provider: "openrouter", model: "vendor/m-1:free" })).status, 200);
    assert.deepEqual(calls.pop(), { args: ["model", "select", "--provider", "openrouter", "--model", "vendor/m-1:free"], stdin: undefined });
    const key = "sk-abcdefghijklmnopqrstuvwxyz0123";
    const add = await post("/v1/settings/provider", { confirm: true, kind: "openai", name: "mine", key });
    assert.equal(add.status, 200);
    const sent = calls.pop()!;
    assert.deepEqual(sent.args, ["provider", "add", "--name", "mine", "--kind", "openai", "--key-stdin"]);
    assert.equal(sent.stdin, key + "\n");
    assert.ok(!sent.args.join(" ").includes(key) && !JSON.stringify(await add.json()).includes(key), "the key is on stdin only and never returned");
    assert.equal((await post("/v1/settings/provider", { confirm: true, kind: "openai", keyEnv: "sk-abcdefghijklmnopqrstuvwxyz0123-not a name" })).status, 400, "an env var field must be a name");
    assert.equal((await post("/v1/settings/provider", { confirm: true, kind: "custom", key })).status, 400, "custom needs a url");
    assert.equal((await post("/v1/settings/secret", { confirm: true, alias: "TOKEN_1", value: "v@lue\n" })).status, 200);
    assert.deepEqual(calls.pop(), { args: ["secrets", "set", "TOKEN_1"], stdin: "v@lue" });
    assert.equal((await post("/v1/settings/secret/revoke", { confirm: true, alias: "TOKEN_1" })).status, 200);
    assert.equal((await fetch(u("/v1/settings/secrets"), { headers: auth })).status, 200);
    assert.equal((await fetch(u("/v1/settings/secret"), { headers: auth })).status, 405);
    // the generic command route still refuses the commands that need these dialogs
    for (const id of ["provider", "secrets"]) assert.equal((await post("/v1/commands/execute", { id })).status, 403);
    // memory manager: reads are free, every change is confirmed, options and odd ids are refused, an import goes through a private temporary file
    calls.length = 0;
    const mem = (route: string, b: unknown) => post("/v1/settings/memory/" + route, b);
    assert.equal((await mem("add", { text: "x" })).status, 400); assert.equal((await mem("forget", { id: "../x", confirm: true })).status, 400);
    assert.equal((await mem("clear", { confirm: true })).status, 400, "clear needs the word CLEAR, not just true");
    assert.equal((await mem("report", { sub: "search", q: "--state /x" })).status, 400); assert.equal((await mem("report", { sub: "rm" })).status, 400);
    assert.equal((await mem("list", { scope: "all" })).status, 400);
    assert.deepEqual(calls, [], "nothing refused reached the host");
    assert.equal((await mem("add", { confirm: true, text: "  prefers tabs " })).status, 200); assert.deepEqual(calls.pop()!.args, ["usermem", "add", "--text", "prefers tabs"]);
    assert.equal((await mem("update", { confirm: true, id: "m1_a", text: "new" })).status, 200); assert.deepEqual(calls.pop()!.args, ["usermem", "update", "--id", "m1_a", "--text", "new"]);
    assert.equal((await mem("forget", { confirm: true, id: "m1_a" })).status, 200); assert.deepEqual(calls.pop()!.args, ["usermem", "forget", "--id", "m1_a"]);
    assert.equal((await mem("clear", { confirm: "CLEAR" })).status, 200); assert.deepEqual(calls.pop()!.args, ["usermem", "clear", "--confirm"]);
    assert.equal((await mem("enable", { confirm: true, on: false })).status, 200); assert.deepEqual(calls.pop()!.args, ["usermem", "off"]);
    assert.equal((await mem("list", { scope: "user" })).status, 200); assert.deepEqual(calls.pop()!.args, ["usermem", "list", "--scope", "user"]);
    assert.equal((await mem("report", { sub: "search", q: "tabs vs spaces" })).status, 200); assert.deepEqual(calls.pop()!.args, ["memory", "search", "tabs", "vs", "spaces"]);
    assert.equal((await fetch(u("/v1/settings/memory/status"), { headers: auth })).status, 200); assert.deepEqual(calls.pop()!.args, ["usermem", "status"]);
    assert.equal((await mem("export", {})).status, 200); calls.pop();
    // Workspace OS: reads are free, changes need confirm, unknown actions never reach the host, the request travels on stdin as JSON (never as options)
    calls.length = 0;
    const wos = (b: unknown) => post("/v1/settings/wos", b);
    assert.equal((await wos({ action: "trash_file", id: "fil_x" })).status, 400, "a change needs confirm");
    assert.equal((await wos({ action: "rm -rf", confirm: true })).status, 400);
    assert.equal((await wos({})).status, 400);
    assert.deepEqual(calls, [], "nothing refused reached the host");
    assert.equal((await wos({ action: "search", text: "--state /x" })).status, 200);
    let c = calls.pop()!; assert.deepEqual(c.args, ["wos"]); assert.deepEqual(JSON.parse(c.stdin!), { action: "search", text: "--state /x" }, "text stays data on stdin");
    assert.equal((await wos({ action: "trash_file", id: "fil_x", confirm: true })).status, 200);
    c = calls.pop()!; assert.deepEqual(JSON.parse(c.stdin!), { action: "trash_file", id: "fil_x" }, "confirm is consumed by the bridge");
    // the new person-only actions: mode and restore need confirm, mode_get/simulate are reads
    assert.equal((await wos({ action: "mode_set", mode: "suggest" })).status, 400);
    assert.equal((await wos({ action: "backup_restore", path: "/b", dest: "/c" })).status, 400);
    assert.deepEqual(calls, [], "unconfirmed changes never reached the host");
    assert.equal((await wos({ action: "mode_get" })).status, 200);
    assert.equal((await wos({ action: "simulate", steps: [] })).status, 200);
    assert.equal((await wos({ action: "mode_set", mode: "suggest", confirm: true })).status, 200);
    c = calls.pop()!; assert.deepEqual(JSON.parse(c.stdin!), { action: "mode_set", mode: "suggest" });
    calls.length = 0;
    const { existsSync, readFileSync } = await import("node:fs");
    let seen = "";
    const admin2 = bridge as unknown as { o: { admin: (a: string[], s?: string) => unknown } };
    const orig = admin2.o.admin;
    admin2.o.admin = (args: string[], stdin?: string) => { const f = args[args.indexOf("--file") + 1]; seen = existsSync(f) ? readFileSync(f, "utf8") : "missing"; const r = orig(args, stdin) as unknown; const last = calls[calls.length - 1]; last.args = last.args.map((x) => (x === f ? "<file>" : x)); return r; };
    assert.equal((await mem("import", { confirm: true, data: '{"facts":[]}', overwrite: true })).status, 200);
    assert.equal(seen, '{"facts":[]}', "the host reads the uploaded data from a temporary file");
    assert.deepEqual(calls.pop()!.args, ["usermem", "import", "--file", "<file>", "--confirm"]);
    // attachments
    assert.equal((await post("/v1/attachments", { text: "" })).status, 400);
    assert.equal((await post("/v1/attachments", { text: "a\u0000b" })).status, 400, "binary is refused");
    const a = await post("/v1/attachments", { filename: "../notes.md", text: "hello" });
    assert.equal(a.status, 201);
    const aj = await a.json() as { name: string; reference: string };
    assert.deepEqual(saved, [{ text: "hello", source: "web_upload:.._notes.md" }], "the text is saved exactly as sent, the file name is sanitised");
    assert.match(aj.reference, /pasted-content-001\.txt/);
    assert.equal((await post("/v1/attachments", { text: "x".repeat(3_000_000) })).status, 201, "an attachment has no size limit (a JSON body is otherwise capped at 1 MB)");
    assert.equal(saved.pop()!.text.length, 3_000_000);
    assert.equal((await post("/v1/requests", { prompt: "x", workspace: "auto", attachments: ["a,b"] })).status, 400, "attachment names are validated");
  } finally { bridge.close(); nx.close(); }
});
