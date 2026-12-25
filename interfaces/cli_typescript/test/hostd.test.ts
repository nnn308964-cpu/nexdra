// The shared host (protocols/sdk/typescript/nexdra_hostd.ts): one host per state folder, many clients.
// "real host" tests use the compiled nexdra-host and real sockets; "scripted host" tests use a small script that speaks protocol v2 so a
// request can be made slow or a crash can be made to happen at a chosen moment. Nothing here mocks the lifecycle manager itself.
import { test, after } from "node:test";
import assert from "node:assert/strict";
import { chmodSync, existsSync, mkdtempSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { createServer, connect } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { ensureHostd, readEndpoint, statusHostd, stopHostd, endpointPath } from "../../../protocols/sdk/typescript/nexdra_hostd.ts";
import { NexdraClient } from "../../../protocols/sdk/typescript/nexdra_client.ts";

const REAL = resolve(import.meta.dirname, "../../../target/debug/nexdra-host");
const home = mkdtempSync(join(tmpdir(), "nxhostd-home-"));
process.env.HOME = home; // no user configuration is ever read by these tests
process.env.NEXDRA_CONFIG_DIR = join(home, "cfg");
process.env.NEXDRA_HOSTD_IDLE_SECS = "600";
const states: string[] = [];
const fresh = (n: string) => {
  const d = join(mkdtempSync(join(tmpdir(), `nxhostd-${n}-`)), "st");
  states.push(d);
  return d;
};
after(async () => {
  for (const s of states) await stopHostd(s).catch(() => {});
});

// A host that speaks just enough of protocol v2. `--slow` takes 1.5 s, `--slower` 5 s, `--crash` dies mid-request, anything else answers at once.
const SCRIPTED = join(mkdtempSync(join(tmpdir(), "nxhostd-script-")), "fakehost.js");
writeFileSync(
  SCRIPTED,
  `#!/usr/bin/env node
const rl = require("node:readline").createInterface({ input: process.stdin });
const out = (o) => process.stdout.write(JSON.stringify({ v: 2, ...o }) + "\\n");
rl.on("line", (l) => {
  const m = JSON.parse(l);
  if (m.type === "ping") return out({ type: "pong", pid: process.pid });
  if (m.type === "shutdown") process.exit(0);
  if (m.type !== "request") return;
  const id = m.id, a = m.args || [];
  out({ type: "accepted", request_id: id });
  if (a.includes("--crash")) { out({ type: "error", message: "scripted host: crashing on purpose" }); return setTimeout(() => process.exit(3), 50); }
  const finish = () => { out({ type: "delta", request_id: id, text: "done " + id }); out({ type: "result", request_id: id, completion_state: "COMPLETED_VERIFIED" }); out({ type: "request_done", request_id: id }); };
  if (a.includes("--slower")) setTimeout(finish, 5000); else if (a.includes("--slow")) setTimeout(finish, 1500); else finish();
});
`,
);
chmodSync(SCRIPTED, 0o755);

const haveReal = existsSync(REAL);
const opts = (state: string, hostPath: string, client = "t", extra: Record<string, unknown> = {}) => ({ stateDir: state, hostPath, client, ...extra });

async function runOn(c: NexdraClient, args: string[]): Promise<string[]> {
  const run = c.request(args);
  const types: string[] = [];
  for await (const m of run.messages) types.push(m.type);
  await run.result.catch(() => {}); // a request without a model ends in an error result; what matters here is that it ENDS
  return types;
}

test("real host: the terminal and the web interface attach to ONE host (one pid, both listed) and both can run requests", { skip: !haveReal }, async () => {
  // Covers: scenario 1 (web and terminal on one host) — the failure seen on a phone, where each started its own host.
  const state = fresh("one");
  const term = new NexdraClient({ stateDir: state, hostPath: REAL, shared: true, clientName: "terminal" });
  const web = new NexdraClient({ stateDir: state, hostPath: REAL, shared: true, clientName: "web" });
  await term.connect();
  await web.connect();
  const st = (await statusHostd(state)) as Record<string, unknown>;
  assert.deepEqual((st.clients as string[]).filter((n) => n !== "admin").sort(), ["terminal", "web"]);
  const ws = mkdtempSync(join(tmpdir(), "nxhostd-ws-"));
  const [a, b] = await Promise.all([runOn(term, ["--prompt", "hi", "--workspace", ws]), runOn(web, ["--prompt", "hi", "--workspace", ws])]);
  assert.ok(a.includes("request_done") && b.includes("request_done"), `${a} / ${b}`);
  term.close();
  web.close();
});

test("real host: several clients, concurrent requests from each, and the journal is intact afterwards (no 'sequence goes backwards')", { skip: !haveReal }, async () => {
  // Covers: scenarios 2, 3 and 7 — simultaneous clients, concurrent requests, then a restart that must read the journal back.
  const state = fresh("many");
  const ws = mkdtempSync(join(tmpdir(), "nxhostd-ws-"));
  const clients = [0, 1, 2, 3].map((i) => new NexdraClient({ stateDir: state, hostPath: REAL, shared: true, clientName: `c${i}` }));
  await Promise.all(clients.map((c) => c.connect()));
  const ends = await Promise.all(clients.flatMap((c) => [0, 1, 2].map(() => runOn(c, ["--prompt", "hi", "--workspace", ws]))));
  assert.equal(ends.length, 12);
  assert.ok(ends.every((t) => t.includes("request_done")), "every one of the 12 requests ended");
  clients.forEach((c) => c.close());
  assert.equal(await stopHostd(state), true);
  await new Promise((r) => setTimeout(r, 800));
  const journal = readFileSync(join(state, "requests.journal"), "utf8").trim().split("\n");
  assert.ok(journal.length >= 12, `the journal has the requests (${journal.length} lines)`);
  const again = new NexdraClient({ stateDir: state, hostPath: REAL, shared: true, clientName: "again" });
  await again.connect(); // the host reads the journal back: it must not refuse it
  assert.ok(!again.general.some((m) => /damaged|backwards/i.test(String(m.message ?? ""))), JSON.stringify(again.general));
  assert.ok((await runOn(again, ["--prompt", "hi", "--workspace", ws])).includes("request_done"));
  again.close();
});

test("real host: simultaneous first starts produce exactly one owner and one host", { skip: !haveReal }, async () => {
  // Covers: scenario 8 — six clients race to be first; the start lock and the readiness handshake must leave a single host.
  const state = fresh("race");
  const got = await Promise.all([0, 1, 2, 3, 4, 5].map((i) => ensureHostd(opts(state, REAL, `r${i}`))));
  assert.equal(new Set(got.map((g) => g.endpoint.instance)).size, 1, "one instance");
  assert.equal(new Set(got.map((g) => g.ready.host_pid)).size, 1, "one host process");
  got.forEach((g) => g.sock.destroy());
});

test("real host: the host is killed (SIGKILL) while clients are attached; clients are told why, and the next client starts a fresh host without a lock-out", { skip: !haveReal }, async () => {
  // Covers: scenarios 6 and 9 — a crash leaves a stale endpoint file and SERVE.LOCK; recovery must be automatic and visible.
  const state = fresh("crash");
  const c = new NexdraClient({ stateDir: state, hostPath: REAL, shared: true, clientName: "victim" });
  await c.connect();
  const before = readEndpoint(state)!;
  process.kill(before.host_pid, "SIGKILL");
  for (let i = 0; i < 50 && c.connected; i++) await new Promise((r) => setTimeout(r, 100));
  assert.equal(c.connected, false, "the client learns the host stopped");
  assert.match(c.stopReason, /the nexdra host stopped/);
  const c2 = new NexdraClient({ stateDir: state, hostPath: REAL, shared: true, clientName: "next" });
  await c2.connect();
  const after2 = readEndpoint(state)!;
  assert.notEqual(after2.instance, before.instance, "a new owner");
  assert.notEqual(after2.host_pid, before.host_pid, "a new host");
  const ws = mkdtempSync(join(tmpdir(), "nxhostd-ws-"));
  assert.ok((await runOn(c2, ["--prompt", "hi", "--workspace", ws])).includes("request_done"));
  c2.close();
});

test("a stale endpoint file (nothing listening) and a foreign listener on its port are both recovered from", async () => {
  // Covers: scenario 9 — stale ownership. A leftover file must never be trusted, and nothing is killed by process number.
  const state = fresh("stale");
  mkdirSync(state, { recursive: true });
  writeFileSync(endpointPath(state), JSON.stringify({ v: 1, instance: "dead", state: "x", port: 1, token: "t", pid: 999999, host_pid: 999998, started: 1 }));
  const a = await ensureHostd(opts(state, SCRIPTED));
  a.sock.destroy();
  await stopHostd(state);
  await new Promise((r) => setTimeout(r, 500));
  // a different program now holds the recorded port: it answers nothing a Nexdra owner would
  const foreign = createServer((s) => s.write("HTTP/1.1 400 nope\r\n\r\n"));
  await new Promise<void>((r) => foreign.listen(0, "127.0.0.1", () => r()));
  const port = (foreign.address() as { port: number }).port;
  writeFileSync(endpointPath(state), JSON.stringify({ v: 1, instance: "old", state: "x", port, token: "t", pid: 1, host_pid: 1, started: 1 }));
  const b = await ensureHostd(opts(state, SCRIPTED));
  assert.notEqual(b.endpoint.port, port);
  b.sock.destroy();
  foreign.close();
});

test("independent state folders get independent owners, hosts, ports and tokens; one cannot be reached through the other's file", async () => {
  // Covers: scenario 10 — instance isolation, and prevention of an accidental cross-instance connection.
  const s1 = fresh("iso1");
  const s2 = fresh("iso2");
  const [a, b] = await Promise.all([ensureHostd(opts(s1, SCRIPTED)), ensureHostd(opts(s2, SCRIPTED))]);
  assert.notEqual(a.endpoint.instance, b.endpoint.instance);
  assert.notEqual(a.endpoint.port, b.endpoint.port);
  assert.notEqual(a.endpoint.token, b.endpoint.token);
  a.sock.destroy();
  b.sock.destroy();
  // Point s1's file at s2's owner (right port and token, but it still names s1): the owner of s2 must refuse.
  const e2 = readEndpoint(s2)!;
  const e1 = readEndpoint(s1)!;
  writeFileSync(endpointPath(s1), JSON.stringify({ ...e2, state: e1.state, instance: e2.instance }));
  await assert.rejects(ensureHostd(opts(s1, SCRIPTED, "x", { timeoutMs: 3000 })), /different state folder|refused/);
  writeFileSync(endpointPath(s1), JSON.stringify(e1));
});

test("unauthorized connections are refused: wrong token, no hello, garbage — and nothing reaches the host", async () => {
  // Covers: scenario 11.
  const state = fresh("auth");
  const ok = await ensureHostd(opts(state, SCRIPTED));
  const ep = ok.endpoint;
  const talk = (first: string) =>
    new Promise<string>((res) => {
      const s = connect({ host: "127.0.0.1", port: ep.port });
      let got = "";
      s.setEncoding("utf8");
      s.on("connect", () => s.write(first));
      s.on("data", (d: string) => (got += d));
      s.on("close", () => res(got));
      s.on("error", () => res(got));
      setTimeout(() => s.destroy(), 1500);
    });
  assert.match(await talk(JSON.stringify({ type: "hostd_hello", token: "wrong", state: ep.state, instance: ep.instance }) + "\n"), /hostd_refused/);
  assert.match(await talk(JSON.stringify({ v: 2, type: "request", id: "ureq_evil", args: ["--prompt", "x"] }) + "\n"), /hostd_refused/);
  assert.match(await talk("not json at all\n"), /hostd_refused|not JSON/);
  assert.equal(await talk(""), "", "a connection that says nothing gets nothing");
  const st = (await statusHostd(state)) as Record<string, unknown>;
  assert.deepEqual(st.open_requests, [], "no request was started by an unauthorized client");
  ok.sock.destroy();
});

test("scripted host: a client that leaves does not stop its running request; another client attaches and receives the whole output", async () => {
  // Covers: scenarios 4, 5 and 12 — disconnect/reconnect, closing a client while the task continues, a long task outliving its client.
  const state = fresh("detach");
  const c = new NexdraClient({ stateDir: state, hostPath: SCRIPTED, shared: true, clientName: "phone" });
  await c.connect();
  const run = c.request(["--prompt", "x", "--slow"]);
  const id = run.id;
  await new Promise((r) => setTimeout(r, 300));
  c.close(); // the interface is closed while the task runs
  await new Promise((r) => setTimeout(r, 300));
  const st = (await statusHostd(state)) as Record<string, unknown>;
  assert.ok((st.open_requests as string[]).includes(id), "the request is still running with no client attached");
  const back = await ensureHostd(opts(state, SCRIPTED, "laptop"));
  const lines: string[] = [];
  back.sock.on("data", (d: string) => lines.push(...d.split("\n").filter(Boolean)));
  back.sock.write(JSON.stringify({ v: 2, type: "hostd_attach", request_id: id }) + "\n");
  for (let i = 0; i < 40 && !lines.some((l) => l.includes("request_done")); i++) await new Promise((r) => setTimeout(r, 100));
  const types = lines.map((l) => JSON.parse(l).type);
  assert.ok(types.includes("hostd_attached") && types.includes("accepted") && types.includes("result") && types.includes("request_done"), types.join(","));
  back.sock.destroy();
});

test("scripted host: a client cannot cancel or answer another client's request", async () => {
  // Covers: multi-client safety — routing is by owner; an approval or cancel for a request you do not own is refused.
  const state = fresh("owner");
  const a = await ensureHostd(opts(state, SCRIPTED, "a"));
  const b = await ensureHostd(opts(state, SCRIPTED, "b"));
  a.sock.write(JSON.stringify({ v: 2, type: "request", id: "ureq_a1", args: ["--slow"] }) + "\n");
  await new Promise((r) => setTimeout(r, 200));
  let got = "";
  b.sock.on("data", (d: string) => (got += d));
  b.sock.write(JSON.stringify({ v: 2, type: "cancel", target_id: "ureq_a1" }) + "\n");
  b.sock.write(JSON.stringify({ v: 2, type: "request", id: "ureq_a1", args: [] }) + "\n");
  await new Promise((r) => setTimeout(r, 400));
  assert.match(got, /unknown request for this client/);
  assert.match(got, /duplicate_id/);
  a.sock.destroy();
  b.sock.destroy();
});

test("scripted host: a host that dies on a request is reported to every client, and the endpoint is removed", async () => {
  // Covers: scenario 6 from the client's side — no silent failure; the reason travels with the stop.
  const state = fresh("die");
  const c = new NexdraClient({ stateDir: state, hostPath: SCRIPTED, shared: true, clientName: "x" });
  await c.connect();
  const run = c.request(["--crash"]);
  await assert.rejects(run.result, /stopped|ended/);
  assert.match(c.stopReason, /exit code 3/);
  assert.match(c.stopReason, /crashing on purpose/);
  await new Promise((r) => setTimeout(r, 300));
  assert.equal(readEndpoint(state), null, "the dead owner's file is gone");
});

test("the owner stops the host after the idle time, but never while a request is running", async () => {
  // Covers: safe shutdown — closing every interface does not end a running task; an unused host does not live forever.
  const state = fresh("idle");
  const c = new NexdraClient({ stateDir: state, hostPath: SCRIPTED, shared: true, clientName: "x", env: { NEXDRA_HOSTD_IDLE_SECS: "1" } });
  await c.connect();
  const run = c.request(["--slower"]); // 5 s, idle limit 1 s, the owner checks every 2 s
  void run.result.catch(() => {});
  await new Promise((r) => setTimeout(r, 200));
  c.close(); // no client attached from now on
  await new Promise((r) => setTimeout(r, 3800)); // several idle checks have passed while the request is still running
  const st = (await statusHostd(state)) as Record<string, unknown> | null;
  assert.ok(st && (st.open_requests as string[]).length === 1, "the owner is still up and the request is still running with no client");
  for (let i = 0; i < 60 && readEndpoint(state); i++) await new Promise((r) => setTimeout(r, 200));
  assert.equal(readEndpoint(state), null, "after the request ended and the idle time passed, the owner exited and removed its file");
});

test("a client that asks for other host options than the running shared host has is told so, not given the wrong configuration", async () => {
  // Covers: --config belongs to the one shared host; a mismatch must be an explicit error.
  const state = fresh("args");
  const a = await ensureHostd(opts(state, SCRIPTED, "a", { hostArgs: ["--config", "/one"] }));
  await assert.rejects(ensureHostd(opts(state, SCRIPTED, "b", { hostArgs: ["--config", "/two"] })), /different options/);
  a.sock.destroy();
});

test("an idle shared host started with another environment is replaced; a busy one is joined with a notice; no secret value is stored", async () => {
  // Covers: the host reads its environment once, at start. A person who exports an API key in a new shell must get a host that has it,
  // without anyone's running work being cut off. Found when a terminal test inherited the previous test's provider settings.
  const { envFingerprint } = await import("../../../protocols/sdk/typescript/nexdra_hostd.ts");
  assert.equal(envFingerprint({ PATH: "/a", NEXDRA_HOSTD_IDLE_SECS: "1" }), envFingerprint({ PATH: "/b" }), "PATH and the idle setting do not matter");
  assert.notEqual(envFingerprint({ GEMINI_API_KEY: "one" }), envFingerprint({ GEMINI_API_KEY: "two" }), "a key does");
  const state = fresh("env");
  const first = await ensureHostd({ ...opts(state, SCRIPTED, "a"), env: { MY_SERVICE_API_KEY: "secret-value-ONE" } }); // audit-allow: deliberate fake value
  const firstInstance = first.endpoint.instance;
  assert.ok(!readFileSync(endpointPath(state), "utf8").includes("secret-value-ONE"), "the endpoint file holds a hash, never the value");
  first.sock.destroy();
  await new Promise((r) => setTimeout(r, 200)); // nobody attached, nothing running: idle
  const second = await ensureHostd({ ...opts(state, SCRIPTED, "b"), env: { MY_SERVICE_API_KEY: "secret-value-TWO" } }); // audit-allow: deliberate fake value
  assert.notEqual(second.endpoint.instance, firstInstance, "the idle host was replaced");
  assert.equal(second.envDiffers, false, "and now matches this client");
  // second stays attached (busy): a third client with yet another environment joins it and is told
  const third = await ensureHostd({ ...opts(state, SCRIPTED, "c"), env: { MY_SERVICE_API_KEY: "secret-value-THREE" } }); // audit-allow: deliberate fake value
  assert.equal(third.endpoint.instance, second.endpoint.instance, "a host in use is not replaced");
  assert.equal(third.envDiffers, true);
  second.sock.destroy();
  third.sock.destroy();
});
