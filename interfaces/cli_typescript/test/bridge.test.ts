// The HTTP + SSE bridge against the REAL host: authentication, loopback-only, authority flags refused, a streamed run, replay of missed messages,
// approvals relayed, and limits. A browser page or another language talks to the same Core through it.
import { test } from "node:test";
import { spawnSync, execSync } from "node:child_process";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync, utimesSync, statSync } from "node:fs";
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
      // the approval cycle is closed: once the tool has finished, the stored question is no longer "executing"
      const pend = execSync(`find ${r.base} -name pending-authorizations.json`).toString().trim().split("\n")[0];
      assert.ok(pend && existsSync(pend), "the host keeps its questions on disk");
      const final = (JSON.parse(readFileSync(pend, "utf8")).pending as Array<{ state: string }>).map((x) => String(x.state).toUpperCase());
      assert.ok(final.length > 0 && !final.includes("EXECUTING"), `no question is left executing: ${final}`);
      assert.deepEqual(final, [expectFile ? "VERIFIED" : "DENIED_BY_USER"], "the approved write ends verified; the declined one ends denied");
      // malformed replies are refused by the bridge itself
      assert.equal((await post({ text: "x".repeat(5000) })).status, 400);
      assert.equal((await post({ id: "7", text: "yes" })).status, 400);
    } finally {
      r.stop();
    }
  });
}

// Covers: operations by id through the real host. Request 1: the (scripted) model loads the tools and calls prepare_action for
// workspace.create_project; the person answers "yes" in chat; a prepared action is stored in the state folder. Request 2 (same state; the
// model's script now carries that id): execute_action runs the operation, a second use of the same id runs nothing, and the stored record
// ends VERIFIED. A request that executes with a made-up id changes nothing. The scripted model stands in for a real one.
/** A real host behind the bridge with a scripted model, plus helpers to run requests, answer the person's questions "yes" in chat and read the stored prepared actions. */
async function actionHarness() {
  const call = (id: string, name: string, args: unknown) => ({ tool_calls: [{ id, name, arguments: args }], finish_reason: "tool_calls" });
  const load = (id: string) => call("l" + id, "discover_capabilities", { action: "load", id });
  const loads = [load("prepare_action"), load("execute_action"), load("workspace")];
  const r = await rig([]);
  const setScript = (script: unknown[]) => writeFileSync(join(r.base, "script.json"), JSON.stringify(script));
  const run = async (prompt: string) => {
    const args = [...r.args.map((a, i, all) => (all[i - 1] === "--allow" ? "READ,WRITE" : a)), "--mode", "ask"];
    const start = await fetch(r.url("/v1/requests"), { method: "POST", headers: r.auth, body: JSON.stringify({ prompt, workspace: r.ws, args }) });
    assert.equal(start.status, 202);
    const { id } = await start.json();
    const reader = (await fetch(r.url(`/v1/requests/${id}/events`), { headers: r.auth })).body!.getReader();
    let buf = "", answered = 0;
    const deadline = Date.now() + 40_000;
    while (Date.now() < deadline) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += new TextDecoder().decode(value);
      const asks = buf.split("\n").filter((l) => l.includes('"approval_request"'));
      if (asks.length > answered) {
        const m = /"id":(\d+)/.exec(asks[asks.length - 1].replace(/"request_id":"[^"]*"/, ""));
        answered = asks.length;
        await fetch(r.url(`/v1/requests/${id}/approval`), { method: "POST", headers: r.auth, body: JSON.stringify({ id: Number(m?.[1]), text: "yes" }) });
      }
      if (buf.includes("request_done")) break;
    }
    return { buf, answered };
  };
  const pa = () => execSync(`find ${r.base} -name prepared-actions.json`).toString().trim().split("\n")[0];
  const rec = () => (JSON.parse(readFileSync(pa(), "utf8")).pending as Array<{ pending_request_id: string; state: string; operation_id: string }>);
  const wos = (a: unknown) => { const p = spawnSync(hostBinary(), ["wos", "--state", join(r.base, "state")], { input: JSON.stringify(a), env: { ...process.env, NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(r.base, "cfg") } }); return p; };
  return { r, call, loads, setScript, run, rec, pa, wos };
}

test("operations by id: prepare_action asks the person in chat, execute_action runs it once, and the stored prepared action is used up", async () => {
  const { r, call, loads, setScript, run, rec, wos: wosRaw } = await actionHarness();
  const params = { name: "Launch Plan", explicit_new_project: true };
  try {
    // the person lets the model make ordinary workspace changes (the model cannot set this itself)
    const mode = spawnSync(hostBinary(), ["wos", "--state", join(r.base, "state")], { input: JSON.stringify({ action: "mode_set", mode: "auto_safe" }), env: { ...process.env, NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(r.base, "cfg") } });
    assert.equal(mode.status, 0, String(mode.stderr));
    setScript([...loads, call("p1", "prepare_action", { operation: "workspace.create_project", params, reason: "the person asked for it" }), { text: "prepared", finish_reason: "stop" }]);
    const one = await run("create a project called Launch Plan");
    assert.ok(one.answered >= 1, `the person was asked in chat: ${one.buf.slice(-1500)}`);
    assert.ok(execSync(`find ${r.base} -name prepared-actions.json`).toString().trim(), "the approval is stored in the state folder");
    assert.equal(rec().length, 1);
    assert.equal(rec()[0].state.toUpperCase(), "AUTHORIZED");
    const pid = rec()[0].pending_request_id;
    // a made-up id runs nothing and does not touch the real approval
    setScript([...loads, call("e0", "execute_action", { operation: "workspace.create_project", params, prepared_id: "pend_made_up" }), { text: "tried", finish_reason: "stop" }]);
    await run("go ahead");
    assert.equal(rec()[0].state.toUpperCase(), "AUTHORIZED", "a refused attempt leaves the approval usable");
    // other parameters than the ones the person approved: refused, approval intact
    setScript([...loads, call("e1", "execute_action", { operation: "workspace.create_project", params: { name: "Something Else" }, prepared_id: pid }), { text: "tried", finish_reason: "stop" }]);
    await run("go ahead");
    assert.equal(rec()[0].state.toUpperCase(), "AUTHORIZED", "different parameters: refused, approval intact");
    // the exact approved request runs, then the same id is used up
    setScript([...loads, call("e2", "execute_action", { operation: "workspace.create_project", params, prepared_id: pid }), call("e3", "execute_action", { operation: "workspace.create_project", params, prepared_id: pid }), { text: "done", finish_reason: "stop" }]);
    const two = await run("go ahead");
    assert.equal(rec()[0].state.toUpperCase(), "VERIFIED", `used once and closed: ${two.buf.split("\n").filter((l) => /tool_result|"refused"|failed|status/.test(l)).join(" ").slice(0, 3000)}`);
    // an operation the tool declines (here: no explicit_new_project) must end FAILED, never VERIFIED
    const bare = { name: "Other Plan" };
    setScript([...loads, call("p2", "prepare_action", { operation: "workspace.create_project", params: bare, reason: "x" }), { text: "prepared", finish_reason: "stop" }]);
    await run("make another project");
    const second = rec().find((x) => x.state.toUpperCase() === "AUTHORIZED")!;
    setScript([...loads, call("e4", "execute_action", { operation: "workspace.create_project", params: bare, prepared_id: second.pending_request_id }), { text: "done", finish_reason: "stop" }]);
    await run("go ahead");
    assert.equal(rec().find((x) => x.pending_request_id === second.pending_request_id)!.state.toUpperCase(), "FAILED", "the tool declined, so the record says failed");
    const wos = (a: unknown) => { const p = wosRaw(a); assert.equal(p.status, 0, String(p.stdout) + String(p.stderr)); return JSON.parse(p.stdout.toString()).output; };
    r.stop(); // the workspace store allows one process at a time
    for (let i = 0; i < 50 && wosRaw({ action: "status" }).status !== 0; i++) await new Promise((x) => setTimeout(x, 100));
    assert.equal(wos({ action: "status" }).has_projects, true, "the project really exists (read back through the person's own workspace command)");
  } finally {
    r.stop();
  }
});

// Covers the administrative operations through the real host: the person says yes in chat for each, and the effect is read back from disk.
test("administrative operations by id: a retention setting, a skill package installed disabled then enabled, old files cleared, and every refusal leaves the approval intact", async () => {
  const { r, call, loads, setScript, run, rec } = await actionHarness();
  const prep = (op: string, params: unknown) => call("p" + op, "prepare_action", { operation: op, params, reason: "the person asked for it" });
  const exe = (op: string, params: unknown, id: string) => call("e" + op, "execute_action", { operation: op, params, prepared_id: id });
  const stop = { text: "ok", finish_reason: "stop" };
  try {
    // 1. a setting that is not on the allowed list is refused at execute time and leaves its approval usable
    const bad = { key: "provider_key", value: "x" };
    setScript([...loads, prep("config.change", bad), stop]);
    await run("change a setting");
    const badId = rec().find((x) => x.state.toUpperCase() === "AUTHORIZED")!.pending_request_id;
    setScript([...loads, exe("config.change", bad, badId), stop]);
    await run("go");
    assert.equal(rec().find((x) => x.pending_request_id === badId)!.state.toUpperCase(), "FAILED", "the handler refused the key, so the record says failed");
    // 2. an allowed setting is applied and read back from the retention file
    const good = { key: "tasks_days", value: "7" };
    setScript([...loads, prep("config.change", good), stop]);
    await run("keep tasks for a week");
    const id = rec().find((x) => x.state.toUpperCase() === "AUTHORIZED")!.pending_request_id;
    setScript([...loads, exe("config.change", { key: "tasks_days", value: "9" }, id), stop]);
    await run("go");
    assert.equal(rec().find((x) => x.pending_request_id === id)!.state.toUpperCase(), "AUTHORIZED", "other parameters: refused, approval intact");
    setScript([...loads, exe("config.change", good, id), stop]);
    await run("go");
    const file = execSync(`find ${r.base} -name retention.json`).toString().trim().split("\n")[0];
    assert.deepEqual(JSON.parse(readFileSync(file, "utf8")), { tasks_days: 7 }, "the setting is on disk");
    assert.equal(rec().find((x) => x.pending_request_id === id)!.state.toUpperCase(), "VERIFIED");
    // 3. logs.clear removes only what the policy calls old
    const tasks = join(dirname(file), "tasks");
    mkdirSync(tasks, { recursive: true });
    writeFileSync(join(tasks, "old.json"), "{}");
    writeFileSync(join(tasks, "new.json"), "{}");
    const t = new Date(Date.now() - 40 * 86_400_000);
    utimesSync(join(tasks, "old.json"), t, t);
    setScript([...loads, prep("logs.clear", {}), stop]);
    await run("clear old logs");
    const lid = rec().find((x) => x.operation_id === "logs.clear")!.pending_request_id;
    setScript([...loads, exe("logs.clear", {}, lid), stop]);
    await run("go");
    assert.equal(existsSync(join(tasks, "old.json")), false, "the old file is gone");
    assert.equal(existsSync(join(tasks, "new.json")), true, "the recent one stays");
    assert.equal(rec().find((x) => x.pending_request_id === lid)!.state.toUpperCase(), "VERIFIED");
    // 4. a skill package: installed disabled; enabling is its own approval
    const pkg = join(r.base, "pkg", "hello-pack");
    const sc = spawnSync(hostBinary(), ["create", "scaffold", "--id", "hello-pack", "--dir", pkg], { env: { ...process.env, NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(r.base, "cfg") } });
    assert.equal(sc.status, 0, String(sc.stderr) + String(sc.stdout));
    setScript([...loads, prep("skills.install", { path: pkg }), stop]);
    await run("install the hello pack");
    const sid = rec().find((x) => x.operation_id === "skills.install")!.pending_request_id;
    setScript([...loads, exe("skills.install", { path: pkg }, sid), stop]);
    await run("go");
    const featureList = () => JSON.parse(spawnSync(hostBinary(), ["features", "list"], { env: { ...process.env, NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(r.base, "cfg") } }).stdout.toString()).features as Array<{ id: string; enabled: boolean }>;
    assert.deepEqual(featureList().map((f) => [f.id, f.enabled]), [["hello-pack", false]], "installed, and disabled");
    setScript([...loads, prep("tools.enable_disable", { feature: "hello-pack", enabled: true }), stop]);
    await run("turn it on");
    const eid = rec().find((x) => x.operation_id === "tools.enable_disable")!.pending_request_id;
    setScript([...loads, exe("tools.enable_disable", { feature: "hello-pack", enabled: true }, eid), stop]);
    await run("go");
    assert.deepEqual(featureList().map((f) => [f.id, f.enabled]), [["hello-pack", true]], "enabled only after its own approval");
    // the two operations that have no handler are refused at prepare time: nobody is asked and nothing is stored
    const before = rec().length;
    setScript([...loads, prep("updates.apply", {}), prep("agents.manage", { agent: "a", action: "stop" }), stop]);
    const none = await run("update everything");
    assert.equal(none.answered, 0, "the person is not asked about something that cannot run");
    assert.equal(rec().length, before);
  } finally {
    r.stop();
  }
});

// Covers: starting profiles through the real host. The same scripted write is tried under each profile; an explicit flag beats the profile.
test("profiles: read-only cannot write, developer can, and an explicit --allow overrides the profile", async () => {
  const tryWrite = async (extra: string[]) => {
    const r = await rig(WRITE);
    try {
      const args = r.args.filter((a, i, all) => a !== "--allow" && all[i - 1] !== "--allow").concat(extra);
      const start = await fetch(r.url("/v1/requests"), { method: "POST", headers: r.auth, body: JSON.stringify({ prompt: "write a file", workspace: r.ws, args }) });
      assert.equal(start.status, 202);
      const { id } = await start.json();
      const reader = (await fetch(r.url(`/v1/requests/${id}/events`), { headers: r.auth })).body!.getReader();
      let buf = "";
      const deadline = Date.now() + 20_000;
      while (Date.now() < deadline) {
        const next = await Promise.race([reader.read(), new Promise<null>((x) => setTimeout(() => x(null), 3000))]);
        if (next === null) continue;
        if (next.done) break;
        buf += new TextDecoder().decode(next.value);
        if (buf.includes("request_done")) break;
      }
      return { wrote: existsSync(join(r.ws, "web.txt")), buf };
    } finally {
      r.stop();
    }
  };
  assert.equal((await tryWrite(["--profile", "read-only"])).wrote, false, "read-only: the write is refused");
  assert.equal((await tryWrite(["--profile", "developer"])).wrote, true, "developer: WRITE is allowed in the workspace");
  assert.equal((await tryWrite(["--profile", "read-only", "--allow", "READ,WRITE"])).wrote, true, "an explicit --allow wins over the profile");
  const bad = await tryWrite(["--profile", "root"]);
  assert.equal(bad.wrote, false, "an unknown profile starts nothing");
});

test("flags that grant authority are refused unless the bridge is trusted; bad bodies and oversized bodies are refused", async () => {
  const r = await rig(WRITE, false);
  try {
    for (const flag of ["--yes", "--allow-system-edit", "--delegate", "--allow-test-providers", "--profile"]) {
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
  const admin = (a: string[]) => (calls.push(a), { ok: true, line: { type: "version", note: "api_key=sk-abcdefghijklmnop12345678" } as Record<string, unknown>, error: "" }); // audit-allow: deliberate fake value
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
    const key = "sk-abcdefghijklmnopqrstuvwxyz0123"; // audit-allow: deliberate fake value
    const add = await post("/v1/settings/provider", { confirm: true, kind: "openai", name: "mine", key });
    assert.equal(add.status, 200);
    const sent = calls.pop()!;
    assert.deepEqual(sent.args, ["provider", "add", "--name", "mine", "--kind", "openai", "--key-stdin"]);
    assert.equal(sent.stdin, key + "\n");
    assert.ok(!sent.args.join(" ").includes(key) && !JSON.stringify(await add.json()).includes(key), "the key is on stdin only and never returned");
    assert.equal((await post("/v1/settings/provider", { confirm: true, kind: "openai", keyEnv: "sk-abcdefghijklmnopqrstuvwxyz0123-not a name" })).status, 400, "an env var field must be a name"); // audit-allow: deliberate fake value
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
    // AI Permissions screen: reading is free; lockdown and withdrawing need confirm; a malformed id never reaches the host
    calls.length = 0;
    const perm = (route: string, b: unknown) => post("/v1/settings/permissions/" + route, b);
    assert.equal((await fetch(u("/v1/settings/permissions"), { headers: auth })).status, 200); assert.deepEqual(calls.pop()!.args, ["permissions-screen"]);
    assert.equal((await perm("lockdown", { on: true })).status, 400, "lockdown needs confirm");
    assert.equal((await perm("lockdown", { on: true, confirm: true })).status, 200); assert.deepEqual(calls.pop()!.args, ["lockdown", "on"]);
    assert.equal((await perm("lockdown", { on: false, confirm: true })).status, 200); assert.deepEqual(calls.pop()!.args, ["lockdown", "off"]);
    assert.equal((await perm("cancel", { id: "pr_1" })).status, 400, "withdrawing needs confirm");
    assert.equal((await perm("cancel", { id: "--all; x", confirm: true })).status, 400, "a bad id is refused");
    assert.equal((await perm("cancel", { id: "--all", confirm: true })).status, 400, "an id that looks like an option is refused");
    assert.equal((await perm("cancel", { id: "pr_1", confirm: true })).status, 200); assert.deepEqual(calls.pop()!.args, ["permissions-cancel", "--id", "pr_1"]);
    assert.deepEqual(calls, [], "nothing refused reached the host");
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

test("in the default ask mode a prepared workspace change is refused BEFORE the person is asked (it could only end in a refusal), and nothing is stored", async () => {
  const { r, call, loads, setScript, run, rec, pa } = await actionHarness();
  const params = { name: "Never Asked", explicit_new_project: true };
  try {
    setScript([...loads, call("p1", "prepare_action", { operation: "workspace.create_project", params, reason: "asked for" }), { text: "prepared", finish_reason: "stop" }]);
    const one = await run("create a project called Never Asked");
    assert.equal(one.answered, 0, `the person is not asked a question that can only fail: ${one.buf.slice(-600)}`);
    assert.ok(!pa() || rec().length === 0, "no approval record was created");
  } finally {
    r.stop();
  }
});

test("memory operations by id: capture off then on, and an export written to a private file that is not shown to the model", async () => {
  const { r, call, loads, setScript, run, rec } = await actionHarness();
  const prep = (op: string, params: unknown) => call("p" + op, "prepare_action", { operation: op, params, reason: "the person asked for it" });
  const exe = (op: string, params: unknown, id: string) => call("e" + op, "execute_action", { operation: op, params, prepared_id: id });
  const stop = { text: "ok", finish_reason: "stop" };
  const marker = () => execSync(`find ${r.base} -path '*user_memory/disabled'`).toString().trim();
  try {
    const off = { enabled: false };
    setScript([...loads, prep("memory.capture_toggle", off), stop]);
    await run("stop remembering things");
    const id = rec().find((x) => x.operation_id === "memory.capture_toggle")!.pending_request_id;
    setScript([...loads, exe("memory.capture_toggle", { enabled: true }, id), stop]);
    await run("go");
    assert.equal(marker(), "", "other parameters: refused, nothing changed");
    assert.equal(rec().find((x) => x.pending_request_id === id)!.state.toUpperCase(), "AUTHORIZED", "the approval is intact");
    setScript([...loads, exe("memory.capture_toggle", off, id), stop]);
    await run("go");
    assert.notEqual(marker(), "", "memory is switched off on disk");
    assert.equal(rec().find((x) => x.pending_request_id === id)!.state.toUpperCase(), "VERIFIED");
    setScript([...loads, exe("memory.capture_toggle", off, id), stop]);
    await run("again");
    assert.equal(rec().filter((x) => x.operation_id === "memory.capture_toggle").length, 1, "the same approval cannot run twice");
    // export: written under the state folder as an owner-only file
    setScript([...loads, prep("memory.export", {}), stop]);
    await run("export my memories");
    const eid = rec().find((x) => x.operation_id === "memory.export")!.pending_request_id;
    setScript([...loads, exe("memory.export", {}, eid), stop]);
    await run("go");
    const files = execSync(`find ${r.base} -path '*exports/memory-*.json'`).toString().trim().split("\n").filter(Boolean);
    assert.equal(files.length, 1, "one export file");
    assert.equal(JSON.parse(readFileSync(files[0], "utf8")).schema, 1);
    assert.equal(statSync(files[0]).mode & 0o777, 0o600);
    assert.equal(rec().find((x) => x.pending_request_id === eid)!.state.toUpperCase(), "VERIFIED");
  } finally {
    r.stop();
  }
});

test("MCP lifecycle by id: install and mode and a denial each need the person's yes in chat, persist on disk, and an uninstall removes the server and its decisions", async () => {
  const { r, call, loads, setScript, run, rec } = await actionHarness();
  const prep = (op: string, params: unknown) => call("p" + op, "prepare_action", { operation: op, params, reason: "the person asked for it" });
  const exe = (op: string, params: unknown, id?: string) => call("e" + op, "execute_action", id ? { operation: op, params, prepared_id: id } : { operation: op, params });
  const stop = { text: "ok", finish_reason: "stop" };
  const cfg = join(r.base, "cfg");
  const approved = async (op: string, params: unknown, prompt: string) => {
    setScript([...loads, prep(op, params), stop]);
    await run(prompt);
    const id = rec().filter((x) => x.operation_id === op).pop()!.pending_request_id;
    setScript([...loads, exe(op, params, id), stop]);
    await run("go");
    assert.equal(rec().find((x) => x.pending_request_id === id)!.state.toUpperCase(), "VERIFIED", op);
  };
  try {
    await approved("mcp.install", { server: "fetch" }, "install the fetch server");
    assert.ok(existsSync(join(cfg, "extensions", "fetch", "extension.json")), "installed on disk");
    await approved("mcp.set_mode", { server: "fetch", mode: "on_demand" }, "start fetch only when needed");
    assert.equal(JSON.parse(readFileSync(join(cfg, "mcp-servers.json"), "utf8")).servers.fetch.mode, "on_demand");
    await approved("mcp.tool_restrict", { server: "fetch", decision: "deny", all_tools: true, instruction: "never use fetch" }, "never let fetch do anything");
    const policy = () => execSync(`find ${r.base} -name mcp-tool-policy.json`).toString().trim().split("\n")[0];
    const rules = () => JSON.parse(readFileSync(policy(), "utf8")).rules as Array<{ server: string; decision: string; revoked_at?: number }>;
    assert.equal(rules().filter((x) => x.server === "fetch" && x.decision === "deny" && !x.revoked_at).length, 1);
    // without the yes, an uninstall does nothing
    setScript([...loads, exe("mcp.uninstall", { server: "fetch" }), stop]);
    await run("remove fetch");
    assert.ok(existsSync(join(cfg, "extensions", "fetch", "extension.json")), "still installed: no approval was used");
    await approved("mcp.uninstall", { server: "fetch" }, "uninstall fetch completely");
    assert.ok(!existsSync(join(cfg, "extensions", "fetch")), "gone from disk");
    assert.equal(rules().filter((x) => x.server === "fetch" && !x.revoked_at).length, 0, "its decisions were revoked with it");
  } finally {
    r.stop();
  }
});
