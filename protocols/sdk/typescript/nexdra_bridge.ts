// HTTP + Server-Sent Events bridge for the Nexdra interface client. Node.js built-ins only, erasable TypeScript syntax.
// Contract: protocols/serve-protocol.v2.md (the bridge only carries its messages; it adds no logic of its own).
//
// What it adds over the stdio contract, and nothing else:
//   * HTTP + SSE for browsers and other languages:  POST /v1/requests, GET /v1/requests/:id/events, POST .../approval|answer|cancel
//   * authentication: a bearer token on every API call (random per start unless given); constant-time comparison
//   * loopback only: it binds 127.0.0.1 and refuses requests whose Host or Origin is not local, so a web page on another site cannot drive it
//   * replay: every message of a request gets a sequence number and is kept for a while; a client that lost its connection reconnects with
//     `Last-Event-ID` (or ?after=N) and receives exactly the messages it missed
//   * authority flags (--yes, --allow-system-edit, --delegate, ...) are refused unless the bridge is created with trustedClient: true
//
// It does NOT decide permissions: the host asks (approval_request) and the person's answer is relayed by POST .../approval.

import { createServer, type IncomingMessage, type ServerResponse, type Server } from "node:http";
import { randomBytes, timingSafeEqual } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { join, normalize, sep } from "node:path";
import type { Message, NexdraClient, Run } from "./nexdra_client.ts";

export type BridgeOptions = {
  client: NexdraClient;
  /** Bearer token. Default: 32 random bytes, returned by listen(). */
  token?: string;
  port?: number;
  /** Allows the flags that grant authority (--yes, --allow-system-edit, --delegate, ...). Only for an interface the person controls fully. */
  trustedClient?: boolean;
  /** Messages kept per request for replay (default 2000) and how long a finished request stays (default 10 minutes). */
  maxBuffered?: number;
  keepMs?: number;
  /** HTML served at GET / (no secrets in it). */
  page?: string;
  /** A folder of static files served at /static/NAME (only plain file names, only .js .css .html .svg .json; no secrets in them). */
  webDir?: string;
  /**
   * Conversation management for the web interface: runs one fixed `nexdra-host conversations ...` command and returns its reply. The bridge
   * only ever builds the argument lists below (listing, opening, renaming, deleting by a validated id); it never passes client text as an option.
   */
  admin?: (args: string[]) => { ok: boolean; line: Record<string, unknown> | null; error: string };
};

const MIME: Record<string, string> = { ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8", ".css": "text/css; charset=utf-8", ".svg": "image/svg+xml", ".json": "application/json" };
const ID = /^[A-Za-z0-9_-]{1,100}$/;

const FORBIDDEN_FLAGS = ["--yes", "--allow-system-edit", "--delegate", "--allow-test-providers", "--approve"];
const MAX_BODY = 1 << 20;
const CSP = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/** Messages are kept with their own sequence numbers, so dropping the oldest never renumbers the rest. */
type Entry = { run: Run; msgs: Array<[number, Message]>; next: number; done: boolean; listeners: Set<(m: Message) => void>; doneAt: number };

export class Bridge {
  private readonly o: BridgeOptions;
  private readonly token: string;
  private server: Server | null = null;
  private readonly runs = new Map<string, Entry>();
  private sweeper: ReturnType<typeof setInterval> | null = null;
  port = 0;

  constructor(o: BridgeOptions) {
    this.o = o;
    this.token = o.token ?? randomBytes(32).toString("hex");
  }

  async listen(): Promise<{ port: number; token: string }> {
    this.server = createServer((req, res) => void this.handle(req, res).catch(() => this.send(res, 500, { error: "internal error" })));
    await new Promise<void>((resolve, reject) => {
      this.server!.once("error", reject);
      this.server!.listen(this.o.port ?? 0, "127.0.0.1", () => resolve());
    });
    this.port = (this.server.address() as { port: number }).port;
    this.sweeper = setInterval(() => this.sweep(), 30_000);
    this.sweeper.unref?.();
    return { port: this.port, token: this.token };
  }

  close(): void {
    if (this.sweeper) clearInterval(this.sweeper);
    this.server?.close();
    this.server?.closeAllConnections?.();
  }

  private sweep(): void {
    const keep = this.o.keepMs ?? 10 * 60_000;
    for (const [id, e] of this.runs) if (e.done && Date.now() - e.doneAt > keep) this.runs.delete(id);
  }

  private send(res: ServerResponse, code: number, body: unknown): void {
    if (res.headersSent) return res.end();
    const text = JSON.stringify(body);
    res.writeHead(code, { "content-type": "application/json", "cache-control": "no-store", "content-length": Buffer.byteLength(text) });
    res.end(text);
  }

  private authorized(req: IncomingMessage): boolean {
    const h = req.headers.authorization ?? "";
    const given = Buffer.from(h.startsWith("Bearer ") ? h.slice(7) : "");
    const want = Buffer.from(this.token);
    return given.length === want.length && timingSafeEqual(given, want);
  }

  /** Only a page served from this very bridge, or a client that sends no Origin (a program), may call it. */
  private localOrigin(req: IncomingMessage): boolean {
    const host = (req.headers.host ?? "").replace(/:\d+$/, "");
    if (host !== "127.0.0.1" && host !== "localhost" && host !== "[::1]") return false;
    const origin = req.headers.origin;
    if (!origin) return true;
    try {
      const u = new URL(origin);
      return (u.hostname === "127.0.0.1" || u.hostname === "localhost") && String(u.port || "80") === String(this.port);
    } catch {
      return false;
    }
  }

  private async body(req: IncomingMessage): Promise<Record<string, unknown>> {
    const chunks: Buffer[] = [];
    let n = 0;
    for await (const c of req) {
      n += (c as Buffer).length;
      if (n > MAX_BODY) throw Object.assign(new Error("body too large"), { code: 413 });
      chunks.push(c as Buffer);
    }
    try {
      const v = JSON.parse(Buffer.concat(chunks).toString("utf8") || "{}");
      if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error();
      return v as Record<string, unknown>;
    } catch {
      throw Object.assign(new Error("the body must be a JSON object"), { code: 400 });
    }
  }

  private async handle(req: IncomingMessage, res: ServerResponse): Promise<void> {
    if (!this.localOrigin(req)) return this.send(res, 403, { error: "this bridge answers only to its own machine and its own page" });
    const url = new URL(req.url ?? "/", "http://local");
    if (req.method === "GET" && url.pathname === "/") {
      const index = this.o.webDir && existsSync(join(this.o.webDir, "index.html")) ? readFileSync(join(this.o.webDir, "index.html"), "utf8") : null;
      const page = index ?? this.o.page ?? "<!doctype html><title>Nexdra bridge</title><p>Nexdra bridge is running. Use the API under /v1 with a bearer token.";
      res.writeHead(200, { "content-type": "text/html; charset=utf-8", "cache-control": "no-store", "content-security-policy": CSP, "x-content-type-options": "nosniff", "referrer-policy": "no-referrer" });
      return void res.end(page);
    }
    if (req.method === "GET" && url.pathname.startsWith("/static/") && this.o.webDir) {
      const name = url.pathname.slice("/static/".length);
      const ext = name.slice(name.lastIndexOf("."));
      const file = normalize(join(this.o.webDir, name));
      if (!/^[A-Za-z0-9._-]+$/.test(name) || !MIME[ext] || !file.startsWith(normalize(this.o.webDir) + sep) || !existsSync(file)) return this.send(res, 404, { error: "not found" });
      res.writeHead(200, { "content-type": MIME[ext], "cache-control": "no-store", "content-security-policy": CSP, "x-content-type-options": "nosniff" });
      return void res.end(readFileSync(file));
    }
    if (!url.pathname.startsWith("/v1/")) return this.send(res, 404, { error: "not found" });
    if (!this.authorized(req)) return this.send(res, 401, { error: "a valid bearer token is required" });
    const parts = url.pathname.split("/").filter(Boolean); // v1, requests, :id, action
    try {
      if (req.method === "GET" && url.pathname === "/v1/health") return this.send(res, 200, { ok: true, contract: 2, connected: this.o.client.connected });
      if (req.method === "POST" && url.pathname === "/v1/requests") return this.start(await this.body(req), res);
      if (parts[1] === "conversations") return this.conversations(req, parts, res);
      if (parts[1] === "requests" && parts.length >= 4) {
        const e = this.runs.get(parts[2]);
        if (!e) return this.send(res, 404, { error: "unknown request id" });
        if (req.method === "GET" && parts[3] === "events") return this.events(e, req, url, res);
        if (req.method === "POST") {
          const b = await this.body(req);
          if (parts[3] === "cancel") return e.run.cancel(), this.send(res, 202, { ok: true });
          if (parts[3] === "approval") {
            if (!Number.isInteger(b.id) || typeof b.approve !== "boolean") return this.send(res, 400, { error: "approval needs an integer id and approve true or false" });
            e.run.approve(b.id as number, b.approve, b.scope === "session" ? "session" : undefined);
            return this.send(res, 202, { ok: true });
          }
          if (parts[3] === "answer") {
            if (!Number.isInteger(b.id) || !Array.isArray(b.answers) || !b.answers.every((a) => typeof a === "string")) return this.send(res, 400, { error: "answer needs an integer id and a list of strings" });
            e.run.answer(b.id as number, b.answers as string[]);
            return this.send(res, 202, { ok: true });
          }
        }
      }
      return this.send(res, 404, { error: "not found" });
    } catch (err) {
      const code = (err as { code?: number }).code;
      return this.send(res, typeof code === "number" ? code : 400, { error: (err as Error).message });
    }
  }

  /** /v1/conversations, /v1/conversations/ID, /v1/conversations/ID/rename, /v1/conversations/ID/delete: the web interface's conversation management. */
  private async conversations(req: IncomingMessage, parts: string[], res: ServerResponse): Promise<void> {
    const admin = this.o.admin;
    if (!admin) return this.send(res, 404, { error: "conversation management is not enabled on this bridge" });
    const reply = (r: { ok: boolean; line: Record<string, unknown> | null; error: string }) => (r.ok ? this.send(res, 200, r.line ?? {}) : this.send(res, 400, { error: r.error || "the host refused" }));
    if (parts.length === 2 && req.method === "GET") return reply(admin(["conversations"]));
    const id = parts[2];
    if (!id || !ID.test(id)) return this.send(res, 400, { error: "invalid conversation id" });
    if (parts.length === 3 && req.method === "GET") return reply(admin(["conversations", "--open", id]));
    if (parts.length === 4 && req.method === "POST" && parts[3] === "rename") {
      const b = await this.body(req);
      if (typeof b.title !== "string" || b.title.trim().length < 2 || b.title.length > 200) return this.send(res, 400, { error: "send {title} of 2 to 200 characters" });
      return reply(admin(["conversations", "--rename", id, "--title", b.title]));
    }
    if (parts.length === 4 && req.method === "POST" && parts[3] === "delete") {
      const b = await this.body(req);
      // deleting is irreversible: the client must say so explicitly (the web page asks the person first)
      if (b.confirm !== "DELETE") return this.send(res, 400, { error: 'send {"confirm":"DELETE"} to delete a conversation and everything kept for it' });
      return reply(admin(["conversations", "--delete", id, ...(b.keep_project === true ? ["--keep-project"] : [])]));
    }
    return this.send(res, 404, { error: "not found" });
  }

  private start(b: Record<string, unknown>, res: ServerResponse): void {
    let args: string[];
    if (Array.isArray(b.args) && b.args.every((a) => typeof a === "string") && b.prompt === undefined) args = b.args as string[];
    else {
      if (typeof b.prompt !== "string" || !b.prompt || typeof b.workspace !== "string" || !b.workspace) return this.send(res, 400, { error: "send {prompt, workspace} (and optionally resume, attachments, args) or {args}" });
      const extra = Array.isArray(b.args) && b.args.every((a) => typeof a === "string") ? (b.args as string[]) : [];
      args = ["--prompt", b.prompt, "--workspace", b.workspace, ...(typeof b.resume === "string" && b.resume ? ["--resume", b.resume] : []), ...(Array.isArray(b.attachments) && b.attachments.length ? ["--attachments", (b.attachments as string[]).join(",")] : []), ...extra];
    }
    if (args.length > 64) return this.send(res, 400, { error: "too many arguments" });
    if (!this.o.trustedClient) {
      const bad = args.find((a) => FORBIDDEN_FLAGS.includes(a));
      if (bad) return this.send(res, 403, { error: `${bad} grants authority and is refused over the bridge (only the person at the host decides that)` });
    }
    if (!this.o.client.connected) return this.send(res, 503, { error: "the nexdra host is not running" });
    const run = this.o.client.request(args);
    const entry: Entry = { run, msgs: [], next: 1, done: false, listeners: new Set(), doneAt: 0 };
    this.runs.set(run.id, entry);
    void (async () => {
      const cap = this.o.maxBuffered ?? 2000;
      for await (const m of run.messages) {
        if (entry.msgs.length >= cap) entry.msgs.shift();
        entry.msgs.push([entry.next++, m]);
        for (const l of entry.listeners) l(m);
      }
      entry.done = true;
      entry.doneAt = Date.now();
      for (const l of entry.listeners) l({ type: "__end" });
    })();
    this.send(res, 202, { id: run.id });
  }

  private events(e: Entry, req: IncomingMessage, url: URL, res: ServerResponse): void {
    const last = Number(req.headers["last-event-id"] ?? url.searchParams.get("after") ?? 0);
    let sent = Number.isInteger(last) && last > 0 ? last : 0;
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store", connection: "keep-alive", "x-accel-buffering": "no" });
    const flush = () => {
      for (const [seq, m] of e.msgs) {
        if (seq <= sent) continue;
        sent = seq;
        res.write(`id: ${seq}\nevent: ${m.type}\ndata: ${JSON.stringify(m)}\n\n`);
      }
    };
    flush();
    if (e.done) return void res.end();
    const on = (m: Message) => {
      if (m.type === "__end") {
        flush();
        e.listeners.delete(on);
        res.end();
      } else flush();
    };
    e.listeners.add(on);
    req.on("close", () => e.listeners.delete(on));
  }
}
