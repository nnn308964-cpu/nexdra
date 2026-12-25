// The host lifecycle manager: exactly one `nexdra-host serve` per state folder, shared by every interface.
// Node.js built-ins only, erasable TypeScript syntax. Used by the terminal (interfaces/cli_typescript/serveclient.ts) and the SDK
// (nexdra_client.ts), so there is one implementation of "start the host, or attach to the one that is running".
//
//   client (terminal, web bridge, SDK) ──loopback TCP + token──▶ owner process ──stdio, protocol v2──▶ nexdra-host serve
//
// * The OWNER is a small detached process (`node nexdra_hostd.ts daemon ...`). It starts the one host, waits for the host's explicit
//   `pong` (readiness), then publishes `<state>/hostd.json` (port, token, instance id; mode 0600). It carries no model, tool, memory or
//   permission logic: it routes lines by request id and keeps the host alive when a client goes away.
// * A client reads `hostd.json`, connects and proves it knows the token (`hostd_hello`). A wrong token, a stale file, or an owner of
//   another state folder is refused. Nothing is probed blindly: the handshake is the only thing a client ever sends first.
// * Starting is serialised with an atomic `hostd.starting` folder, so simultaneous first starts produce one owner, not two.
// * The host's own `SERVE.LOCK` and the journal's recovery stay as the last line of defence (see host/src/journal_open.rs).
//
// Closing a client never stops the host or a running request. The owner stops the host when no client is attached and no request is
// unfinished for NEXDRA_HOSTD_IDLE_SECS (default 120), or when asked with `stopHostd`.

import { spawn } from "node:child_process";
import { createServer, connect, type Socket } from "node:net";
import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import { EventEmitter } from "node:events";
import { PassThrough } from "node:stream";
import { closeSync, mkdirSync, openSync, readFileSync, realpathSync, renameSync, rmSync, rmdirSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export type Endpoint = { v: 1; instance: string; state: string; port: number; token: string; pid: number; host_pid: number; started: number };
export type HostdOptions = {
  stateDir: string;
  /** Path of nexdra-host. */
  hostPath: string;
  /** Extra arguments for `nexdra-host serve` (used only by the client that starts the owner). */
  hostArgs?: string[];
  env?: Record<string, string | undefined>;
  /** Names this client in the owner's status (terminal, web, sdk). */
  client?: string;
  /** How long to wait for a start (default 20000 ms). */
  timeoutMs?: number;
};

const FILE = "hostd.json";
const STARTING = "hostd.starting";
const LOG = "hostd.log";
const BUFFER_LINES = 5000;
const KEEP_FINISHED_MS = 10 * 60_000;

export const endpointPath = (stateDir: string): string => join(stateDir, FILE);

function canonical(stateDir: string): string {
  mkdirSync(stateDir, { recursive: true });
  return realpathSync(stateDir);
}

export function readEndpoint(stateDir: string): Endpoint | null {
  try {
    const v = JSON.parse(readFileSync(endpointPath(stateDir), "utf8"));
    if (v && v.v === 1 && typeof v.port === "number" && typeof v.token === "string" && typeof v.instance === "string" && typeof v.state === "string") return v as Endpoint;
  } catch {
    /* none or damaged: treated as absent */
  }
  return null;
}

function writeEndpoint(stateDir: string, ep: Endpoint): void {
  const tmp = join(stateDir, `${FILE}.${process.pid}.tmp`);
  writeFileSync(tmp, JSON.stringify(ep), { mode: 0o600 });
  renameSync(tmp, endpointPath(stateDir));
}

/**
 * A fingerprint (SHA-256, never the values) of the environment that decides how the host behaves: NEXDRA_*, the home and config
 * locations, proxy variables and anything that looks like a key, token, secret or password. The host reads its environment once, when it
 * starts, so a client whose fingerprint differs from the running host's must not silently get the old environment.
 */
export function envFingerprint(env: Record<string, string | undefined>): string {
  const keep = (k: string) => /^(NEXDRA_|XDG_)/.test(k) || /^(HOME|USERPROFILE|APPDATA|LOCALAPPDATA)$/.test(k) || /(API_?KEY|TOKEN|SECRET|PASSWORD|PASSPHRASE|_PROXY$|^PROXY)/i.test(k);
  const lines = Object.keys(env)
    .filter((k) => keep(k) && env[k] !== undefined && k !== "NEXDRA_HOSTD_IDLE_SECS" && k !== "NEXDRA_HOSTD")
    .sort()
    .map((k) => `${k}=${env[k]}`);
  return createHash("sha256").update(lines.join("\n")).digest("hex").slice(0, 32);
}

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

class HostdError extends Error {
  /** "gone" = nothing answers there (a stale file); "refused" = something answered and said no. */
  readonly kind: "gone" | "refused";
  constructor(kind: "gone" | "refused", message: string) {
    super(message);
    this.kind = kind;
  }
}

type Shaken = { sock: Socket; rest: string; ready: Record<string, unknown> };

/** Connects and proves the token. Resolves with the live socket and whatever followed the owner's answer. */
function handshake(ep: Endpoint, client: string, timeoutMs: number): Promise<Shaken> {
  return new Promise((resolveP, reject) => {
    const sock = connect({ host: "127.0.0.1", port: ep.port });
    let buf = "";
    let done = false;
    const fail = (e: HostdError) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      sock.destroy();
      reject(e);
    };
    const timer = setTimeout(() => fail(new HostdError("gone", "nothing answered the handshake")), timeoutMs);
    sock.setEncoding("utf8");
    sock.once("connect", () => sock.write(JSON.stringify({ type: "hostd_hello", token: ep.token, state: ep.state, instance: ep.instance, client }) + "\n"));
    sock.on("error", (e: NodeJS.ErrnoException) => fail(new HostdError("gone", e.code ?? e.message)));
    sock.on("close", () => fail(new HostdError("gone", "the connection closed during the handshake")));
    sock.on("data", (d: string) => {
      if (done) return;
      buf += d;
      const nl = buf.indexOf("\n");
      if (nl < 0) return;
      const first = buf.slice(0, nl);
      const rest = buf.slice(nl + 1);
      let v: Record<string, unknown>;
      try {
        v = JSON.parse(first);
      } catch {
        return fail(new HostdError("gone", "the answer was not a Nexdra owner's"));
      }
      if (v.type === "hostd_ready" && v.instance === ep.instance && v.state === ep.state) {
        done = true;
        clearTimeout(timer);
        sock.removeAllListeners("data");
        sock.removeAllListeners("close");
        sock.removeAllListeners("error");
        sock.setEncoding("utf8");
        resolveP({ sock, rest, ready: v });
      } else if (v.type === "hostd_refused") {
        fail(new HostdError("refused", String(v.reason ?? "refused")));
      } else {
        fail(new HostdError("gone", "the answer was not a Nexdra owner's"));
      }
    });
  });
}

/** Attaches to the owner of `stateDir`, starting it (and the host) first when none is running. */
export async function ensureHostd(o: HostdOptions): Promise<Shaken & { endpoint: Endpoint; envDiffers?: boolean }> {
  let got = await ensureHostdUnchecked(o);
  const mine = envFingerprint({ ...process.env, ...(o.env ?? {}) } as Record<string, string | undefined>);
  let envDiffers = false;
  if (got.ready.env_fp !== mine) {
    if (got.ready.busy === false) {
      // Nobody is attached and nothing is running: replace the host, so this client's environment (provider, key, config) is the one used.
      got.sock.destroy();
      await stopHostd(o.stateDir);
      for (let i = 0; i < 100 && readEndpoint(canonical(o.stateDir)); i++) await sleep(50);
      got = await ensureHostdUnchecked(o);
    }
    envDiffers = got.ready.env_fp !== mine;
  }
  // The host's startup options (for example --config) belong to the one shared host. A client that wants different ones must not
  // quietly get the running host's: that would run its requests with another configuration.
  const have = JSON.stringify(Array.isArray(got.ready.host_args) ? got.ready.host_args : []);
  const want = JSON.stringify(o.hostArgs ?? []);
  if (have !== want) {
    got.sock.destroy();
    throw new Error(`the shared host for this state folder is running with different options (${have}) than this client asked for (${want}); stop it with "nexdra hostd stop" or use the same options`);
  }
  return { ...got, envDiffers };
}

async function ensureHostdUnchecked(o: HostdOptions): Promise<Shaken & { endpoint: Endpoint }> {
  const state = canonical(o.stateDir);
  const client = o.client ?? "sdk";
  const deadline = Date.now() + (o.timeoutMs ?? 20_000);
  const startDir = join(state, STARTING);
  let lastWhy = "";
  while (Date.now() < deadline) {
    const ep = readEndpoint(state);
    if (ep) {
      try {
        return { ...(await handshake(ep, client, 2000)), endpoint: ep };
      } catch (e) {
        if (e instanceof HostdError && e.kind === "refused") throw new Error(`the host owner for ${state} refused this client: ${e.message}`);
        lastWhy = String((e as Error).message);
        // Stale: the owner is gone (crash, kill, reboot). Removed only if the file is still the one that failed.
        if (readEndpoint(state)?.instance === ep.instance) rmSync(endpointPath(state), { force: true });
      }
    }
    let mine = false;
    try {
      mkdirSync(startDir);
      mine = true;
    } catch {
      try {
        if (Date.now() - statSync(startDir).mtimeMs > 30_000) rmdirSync(startDir); // a starter that died
      } catch {
        /* gone already */
      }
    }
    if (!mine) {
      await sleep(60);
      continue;
    }
    try {
      if (readEndpoint(state)) continue; // someone published while we took the lock: attach on the next turn
      const fd = openSync(join(state, LOG), "a");
      const child = spawn(process.execPath, [...process.execArgv, fileURLToPath(import.meta.url), "daemon", "--state", state, "--host", o.hostPath, ...(o.hostArgs ?? []).flatMap((a) => ["--host-arg", a]), "--env-fp", envFingerprint({ ...process.env, ...(o.env ?? {}) } as Record<string, string | undefined>)], {
        detached: true,
        stdio: ["ignore", fd, fd],
        env: { ...process.env, ...(o.env ?? {}) } as NodeJS.ProcessEnv,
        windowsHide: true,
      });
      closeSync(fd);
      let exited: number | null | undefined;
      child.on("exit", (c) => (exited = c ?? -1));
      child.unref();
      while (Date.now() < deadline) {
        const e2 = readEndpoint(state);
        if (e2) {
          try {
            return { ...(await handshake(e2, client, 2000)), endpoint: e2 };
          } catch (e) {
            lastWhy = String((e as Error).message);
          }
        }
        if (exited !== undefined) break;
        await sleep(50);
      }
      const tail = (() => {
        try {
          return readFileSync(join(state, LOG), "utf8").trim().split("\n").slice(-4).join(" | ");
        } catch {
          return "";
        }
      })();
      throw new Error(`the nexdra host did not become ready${exited !== undefined ? ` (the owner process exited with code ${exited})` : ""}${tail ? `: ${tail}` : ""}`);
    } finally {
      try {
        rmdirSync(startDir);
      } catch {
        /* already gone */
      }
    }
  }
  throw new Error(`could not reach the nexdra host for ${state} in time${lastWhy ? ` (${lastWhy})` : ""}`);
}

/** One request/answer exchange with the owner (status, stop), over a fresh authenticated connection. */
async function ask(stateDir: string, msg: Record<string, unknown>, wantType: string): Promise<Record<string, unknown> | null> {
  const state = canonical(stateDir);
  const ep = readEndpoint(state);
  if (!ep) return null;
  let h: Shaken;
  try {
    h = await handshake(ep, "admin", 2000);
  } catch {
    return null;
  }
  return new Promise((res) => {
    let buf = h.rest;
    const finish = (v: Record<string, unknown> | null) => {
      h.sock.destroy();
      res(v);
    };
    const scan = () => {
      for (const line of buf.split("\n")) {
        try {
          const v = JSON.parse(line);
          if (v && v.type === wantType) return finish(v);
        } catch {
          /* partial or other */
        }
      }
    };
    h.sock.on("data", (d: string) => {
      buf += d;
      scan();
    });
    h.sock.on("close", () => finish(null));
    setTimeout(() => finish(null), 8000).unref();
    h.sock.write(JSON.stringify(msg) + "\n");
  });
}

export const statusHostd = (stateDir: string) => ask(stateDir, { type: "hostd_status" }, "hostd_status");
/** Stops the host for `stateDir` gracefully (running requests are asked to end). Returns false when none was running. */
export async function stopHostd(stateDir: string): Promise<boolean> {
  return (await ask(stateDir, { type: "hostd_stop" }, "hostd_stopping")) !== null;
}

/** A child-process look-alike for a shared host, so ServeConnection and NexdraClient keep their own code. */
export class HostChild extends EventEmitter {
  readonly stdout = new PassThrough();
  readonly stderr = new PassThrough();
  exitCode: number | null = null;
  pid: number | undefined;
  private sock: Socket | null = null;
  private pending: string[] = [];
  private closing = false;
  private ended = false;
  readonly stdin = {
    write: (s: string): boolean => {
      if (this.sock && !this.sock.destroyed) return this.sock.write(s);
      if (!this.ended) this.pending.push(s);
      return true;
    },
    end: (): void => {
      this.closing = true;
      this.sock?.end();
    },
    on: (_e: string, _f: (...a: unknown[]) => void) => this.stdin,
  };

  constructor(o: HostdOptions) {
    super();
    ensureHostd(o).then(
      ({ sock, rest, ready, envDiffers }) => {
        this.sock = sock;
        if (envDiffers) this.stdout.write(JSON.stringify({ v: 2, type: "notice", message: "this shared host was started with a different environment (provider, key or configuration variables); it is in use, so it was not restarted. Run `nexdra hostd stop` when nothing is running to use this environment." }) + "\n");
        this.pid = typeof ready.host_pid === "number" ? ready.host_pid : undefined;
        // What the host said before this client came (a damaged journal that was set aside, a recovery): never silent.
        for (const n of Array.isArray(ready.notices) ? (ready.notices as unknown[]) : []) this.stdout.write(String(n) + "\n");
        if (rest) this.stdout.write(rest);
        sock.on("data", (d: string) => this.stdout.write(d));
        sock.on("error", () => {});
        sock.on("close", () => {
          this.ended = true;
          this.exitCode = this.closing ? 0 : 1;
          this.emit("close", this.exitCode, null);
        });
        for (const p of this.pending.splice(0)) sock.write(p);
        this.emit("spawn");
      },
      (e: Error) => {
        this.ended = true;
        this.exitCode = 1;
        this.stdout.write(JSON.stringify({ v: 2, type: "error", message: `cannot reach the nexdra host: ${e.message}` }) + "\n");
        if (this.listenerCount("error") > 0) this.emit("error", e);
        else this.emit("close", 1, null);
      },
    );
  }

  /** Detaches this client. The host and its running requests keep going. */
  kill(_signal?: string): boolean {
    this.closing = true;
    this.sock?.destroy();
    if (!this.sock) this.ended = true;
    return true;
  }
}

// ---------------------------------------------------------------------------------------------------------------------------------
// The owner process.

type Client = { id: number; sock: Socket; name: string; authed: boolean; subs: Set<string>; owned: Set<string>; buf: string };
type Buffered = { lines: string[]; truncated: boolean; done: number | null };

function same(a: string, b: string): boolean {
  const x = Buffer.from(a);
  const y = Buffer.from(b);
  return x.length === y.length && timingSafeEqual(x, y);
}

export async function runDaemon(o: { stateDir: string; hostPath: string; hostArgs: string[]; idleMs: number; envFp: string }): Promise<number> {
  const state = canonical(o.stateDir);
  const log = (m: string) => process.stdout.write(`${new Date().toISOString()} ${m}\n`);
  // Another owner is already serving this folder: this one has nothing to do.
  const existing = readEndpoint(state);
  if (existing) {
    try {
      (await handshake(existing, "probe", 1500)).sock.destroy();
      log("another owner is already serving this state folder; exiting");
      return 0;
    } catch {
      rmSync(endpointPath(state), { force: true });
    }
  }
  const host = spawn(o.hostPath, ["serve", "--state", state, ...o.hostArgs], { stdio: ["pipe", "pipe", "pipe"], env: process.env });
  let hostExit: { code: number | null; signal: string | null } | null = null;
  let stderrTail = "";
  const startup: string[] = [];
  const general: string[] = [];
  let ready = false;
  let readyResolve!: () => void;
  const readyP = new Promise<void>((r) => (readyResolve = r));
  host.stderr.on("data", (d: Buffer) => (stderrTail = (stderrTail + String(d)).slice(-2000)));
  host.stdin.on("error", () => {});
  host.on("error", (e) => log(`cannot start ${o.hostPath}: ${e.message}`));
  let ended!: (code: number) => void;
  const endedP = new Promise<number>((r) => (ended = r));

  const clients = new Set<Client>();
  const owners = new Map<string, Client>();
  const buffers = new Map<string, Buffered>();
  let lastActivity = Date.now();
  let nextId = 1;
  const instance = randomBytes(8).toString("hex");
  const token = randomBytes(32).toString("hex");
  let stopping = false;

  const sendTo = (c: Client, line: string) => {
    if (!c.sock.destroyed) c.sock.write(line.endsWith("\n") ? line : line + "\n");
  };
  const reply = (c: Client, v: Record<string, unknown>) => sendTo(c, JSON.stringify({ v: 2, ...v }));

  function fromHost(raw: string): void {
    lastActivity = Date.now();
    let v: Record<string, unknown> | null = null;
    try {
      v = JSON.parse(raw);
    } catch {
      return;
    }
    if (!v || typeof v.type !== "string") return;
    if (!ready) {
      if (v.type === "pong" || (v.type === "error" && String(v.message).includes("unknown type 'ping'"))) {
        ready = true; // an older host has no ping; its refusal of it proves it is running and reading
        readyResolve();
        return;
      }
      startup.push(raw);
      return;
    }
    const rid = typeof v.request_id === "string" ? v.request_id : null;
    if (!rid) {
      general.push(raw);
      if (general.length > 50) general.shift();
      for (const c of clients) if (c.authed) sendTo(c, raw);
      return;
    }
    let b = buffers.get(rid);
    if (!b) buffers.set(rid, (b = { lines: [], truncated: false, done: null }));
    b.lines.push(raw);
    if (b.lines.length > BUFFER_LINES) {
      b.lines.shift();
      b.truncated = true;
    }
    if (v.type === "request_done") b.done = Date.now();
    const owner = owners.get(rid);
    if (owner?.authed) sendTo(owner, raw);
    for (const c of clients) if (c.authed && c !== owner && c.subs.has(rid)) sendTo(c, raw);
  }

  let hbuf = "";
  host.stdout.setEncoding("utf8");
  host.stdout.on("data", (d: string) => {
    hbuf += d;
    for (let nl = hbuf.indexOf("\n"); nl >= 0; nl = hbuf.indexOf("\n")) {
      const line = hbuf.slice(0, nl);
      hbuf = hbuf.slice(nl + 1);
      if (line.trim()) fromHost(line);
    }
  });
  host.on("close", (code, signal) => {
    hostExit = { code, signal };
    if (!ready) readyResolve();
    if (stopping) return;
    // Unexpected. Say why to everyone, drop the endpoint so the next client starts a fresh owner, and end.
    const said = [...startup, ...general].reverse().map((l) => { try { return JSON.parse(l); } catch { return null; } }).find((v) => v && v.type === "error");
    const why = `the nexdra host stopped (${signal ? `signal ${signal}` : `exit code ${code}`})${said ? `; it reported: ${String(said.message)}` : ""}${stderrTail.trim() ? `; it said: ${stderrTail.trim().split("\n").slice(-3).join(" | ")}` : ""}`;
    log(why);
    for (const c of clients) {
      reply(c, { type: "error", message: why });
      c.sock.end();
    }
    if (readEndpoint(state)?.instance === instance) rmSync(endpointPath(state), { force: true });
    ended(1);
  });

  host.stdin.write(JSON.stringify({ v: 2, type: "ping" }) + "\n");
  const readyTimer = setTimeout(() => readyResolve(), 15_000);
  await readyP;
  clearTimeout(readyTimer);
  if (!ready) {
    const said = startup.map((l) => { try { return JSON.parse(l); } catch { return null; } }).filter((v) => v && v.type === "error").map((v) => String(v.message)).join("; ");
    log(`the host did not become ready${hostExit ? ` (exited ${(hostExit as { code: number | null }).code})` : ""}${said ? `: ${said}` : ""}${stderrTail.trim() ? `: ${stderrTail.trim().split("\n").slice(-3).join(" | ")}` : ""}`);
    try {
      host.kill("SIGKILL");
    } catch {
      /* gone */
    }
    return 1;
  }

  async function stopAll(why: string): Promise<void> {
    if (stopping) return;
    stopping = true;
    log(`stopping: ${why}`);
    for (const c of clients) {
      reply(c, { type: "hostd_stopped", reason: why });
      c.sock.end();
    }
    try {
      host.stdin.write(JSON.stringify({ v: 2, type: "shutdown" }) + "\n");
      host.stdin.end();
    } catch {
      /* closed */
    }
    const t = setTimeout(() => host.kill("SIGKILL"), 5000);
    await new Promise<void>((r) => (host.exitCode !== null || hostExit ? r() : host.once("close", () => r())));
    clearTimeout(t);
    if (readEndpoint(state)?.instance === instance) rmSync(endpointPath(state), { force: true });
    ended(0);
  }

  function fromClient(c: Client, line: string): void {
    lastActivity = Date.now();
    let v: Record<string, unknown>;
    try {
      v = JSON.parse(line);
    } catch {
      return reply(c, { type: "error", message: "not JSON" });
    }
    if (!c.authed) {
      const okTok = v.type === "hostd_hello" && typeof v.token === "string" && same(v.token, token);
      if (!okTok) {
        reply(c, { type: "hostd_refused", reason: "not authorized" });
        setTimeout(() => c.sock.destroy(), 150); // a short delay: guessing is not made cheap
        return;
      }
      if (v.state !== state || v.instance !== instance) {
        reply(c, { type: "hostd_refused", reason: "this owner serves a different state folder or instance" });
        c.sock.end();
        return;
      }
      // "busy": another client is attached (admin probes do not count) or a request is unfinished, so the host must not be replaced under them.
      const busy = [...clients].some((x) => x.authed && x !== c && x.name !== "admin" && x.name !== "probe") || [...buffers.values()].some((b) => b.done === null);
      c.authed = true;
      c.name = String(v.client ?? "client").slice(0, 40);
      return reply(c, { type: "hostd_ready", instance, state, host_pid: host.pid ?? 0, host_args: o.hostArgs, env_fp: o.envFp, busy, notices: startup });
    }
    const t = String(v.type);
    const rid = typeof v.request_id === "string" ? v.request_id : typeof v.target_id === "string" ? v.target_id : typeof v.id === "string" ? v.id : "";
    switch (t) {
      case "request": {
        if (!rid) return reply(c, { type: "error", message: "request needs an id" });
        const cur = owners.get(rid);
        if (cur && cur !== c) {
          reply(c, { type: "rejected", request_id: rid, reason: "duplicate_id", detail: "another client already uses this request id" });
          return reply(c, { type: "request_done", request_id: rid }); // a rejected request still ends, as the host's own rejections do
        }
        owners.set(rid, c);
        c.owned.add(rid);
        host.stdin.write(line + "\n");
        return;
      }
      case "cancel":
      case "approval_response":
      case "approval_reply":
      case "question_response": {
        if (!c.owned.has(rid) && !c.subs.has(rid)) return reply(c, { type: "error", message: "unknown request for this client" });
        host.stdin.write(line + "\n");
        return;
      }
      case "shutdown":
        return; // a client leaving is not the end of the host
      case "ping":
        return reply(c, { type: "pong", hostd: true, host_pid: host.pid ?? 0 });
      case "hostd_attach": {
        const id = String(v.request_id ?? "");
        const b = buffers.get(id);
        if (!b) return reply(c, { type: "error", message: "that request is not known to the host owner (it may have finished long ago)" });
        c.subs.add(id);
        reply(c, { type: "hostd_attached", request_id: id, lines: b.lines.length, truncated: b.truncated, finished: b.done !== null });
        for (const l of b.lines) sendTo(c, l);
        return;
      }
      case "hostd_status": {
        const open = [...buffers.entries()].filter(([, b]) => b.done === null).map(([id]) => id);
        return reply(c, { type: "hostd_status", instance, state, host_pid: host.pid ?? 0, owner_pid: process.pid, clients: [...clients].filter((x) => x.authed).map((x) => x.name), open_requests: open, started: startedAt });
      }
      case "hostd_stop":
        reply(c, { type: "hostd_stopping" });
        void stopAll("asked to stop");
        return;
      default:
        return reply(c, { type: "error", message: `unknown type '${t}'` });
    }
  }

  const startedAt = Math.floor(Date.now() / 1000);
  const server = createServer((sock) => {
    sock.setEncoding("utf8");
    const c: Client = { id: nextId++, sock, name: "client", authed: false, subs: new Set(), owned: new Set(), buf: "" };
    clients.add(c);
    // A connection that never says hello is dropped.
    const hello = setTimeout(() => !c.authed && sock.destroy(), 5000);
    sock.on("data", (d: string) => {
      c.buf += d;
      if (c.buf.length > 4_000_000) return sock.destroy();
      for (let nl = c.buf.indexOf("\n"); nl >= 0; nl = c.buf.indexOf("\n")) {
        const line = c.buf.slice(0, nl);
        c.buf = c.buf.slice(nl + 1);
        if (line.trim()) fromClient(c, line);
      }
    });
    sock.on("error", () => {});
    sock.on("close", () => {
      clearTimeout(hello);
      clients.delete(c);
      lastActivity = Date.now();
      // Its requests are NOT cancelled: they keep running, their output is kept, and another client may attach.
    });
  });
  await new Promise<void>((r, j) => {
    server.once("error", j);
    server.listen(0, "127.0.0.1", () => r());
  });
  const port = (server.address() as { port: number }).port;
  writeEndpoint(state, { v: 1, instance, state, port, token, pid: process.pid, host_pid: host.pid ?? 0, started: startedAt });
  log(`serving ${state} on 127.0.0.1:${port} (host pid ${host.pid})`);

  const sweep = setInterval(() => {
    const now = Date.now();
    for (const [id, b] of buffers) {
      if (b.done !== null && now - b.done > KEEP_FINISHED_MS) {
        buffers.delete(id);
        owners.delete(id);
      }
    }
    const unfinished = [...buffers.values()].some((b) => b.done === null);
    if (o.idleMs > 0 && clients.size === 0 && !unfinished && now - lastActivity > o.idleMs) void stopAll("idle: no client attached and no request running");
  }, 2000);
  sweep.unref();
  const onSignal = () => void stopAll("signal");
  process.once("SIGTERM", onSignal);
  process.once("SIGINT", onSignal);

  const code = await endedP;
  clearInterval(sweep);
  server.close();
  for (const c of clients) c.sock.destroy();
  return code;
}

// Entry point when started as `node nexdra_hostd.ts daemon --state DIR --host BIN [--host-arg A]...`
if (process.argv[2] === "daemon" && process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const a = process.argv.slice(3);
  const get = (k: string) => (a.includes(k) ? a[a.indexOf(k) + 1] : undefined);
  const hostArgs: string[] = [];
  for (let i = 0; i < a.length; i++) if (a[i] === "--host-arg") hostArgs.push(a[i + 1]!);
  const state = get("--state");
  const hostPath = get("--host");
  if (!state || !hostPath) {
    process.stderr.write("usage: nexdra_hostd.ts daemon --state DIR --host BIN [--host-arg ARG]...\n");
    process.exit(2);
  }
  const idleSecs = Number(process.env.NEXDRA_HOSTD_IDLE_SECS ?? 120);
  runDaemon({ stateDir: state, hostPath, hostArgs, envFp: get("--env-fp") ?? "", idleMs: Number.isFinite(idleSecs) ? idleSecs * 1000 : 120_000 }).then(
    (code) => process.exit(code),
    (e) => {
      process.stderr.write(`owner failed: ${e instanceof Error ? e.message : String(e)}\n`);
      process.exit(1);
    },
  );
}
