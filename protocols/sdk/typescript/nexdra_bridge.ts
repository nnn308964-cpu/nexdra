// HTTP + Server-Sent Events bridge for the Nexdra interface client. Node.js built-ins only, erasable TypeScript syntax.
// Contract: protocols/serve-protocol.v2.md (the bridge only carries its messages; it adds no logic of its own).
//
// What it adds over the stdio contract, and nothing else:
//   * HTTP + SSE for browsers and other languages:  POST /v1/requests, GET /v1/requests/:id/events, POST .../approval|answer|cancel
//   * authentication: a bearer token on every API call (random per start unless given); constant-time comparison
//   * loopback only: it binds 127.0.0.1 and refuses requests whose Host or Origin is not local, so a web page on another site cannot drive it
//   * replay: every message of a request gets a sequence number and is kept for a while; a client that lost its connection reconnects with
//     `Last-Event-ID` (or ?after=N) and receives exactly the messages it missed
//   * authority flags (--yes, --allow-system-edit, --delegate, --profile, ...) are refused unless the bridge is created with trustedClient: true
//
// It does NOT decide permissions: the host asks (approval_request) and the person's answer is relayed by POST .../approval.

import { settingsCall, SETTINGS_ROUTES, MEMORY_FILE } from "./nexdra_settings.ts";
import { createServer, type IncomingMessage, type ServerResponse, type Server } from "node:http";
import type { Duplex } from "node:stream";
import { createHash } from "node:crypto";
import { randomBytes, timingSafeEqual } from "node:crypto";
import { existsSync, readFileSync, mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, normalize, sep } from "node:path";
import type { Message, NexdraClient, Run } from "./nexdra_client.ts";
import { findCommand, publicCatalog, redactSecrets, webReadCall } from "./nexdra_commands.ts";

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
  /** A folder of static files served at /static/NAME (only plain file names, only .js .css .html .svg .json .png .jpg .woff2; no secrets in them). */
  webDir?: string;
  /**
   * Conversation management for the web interface: runs one fixed `nexdra-host conversations ...` command and returns its reply. The bridge
   * only ever builds the argument lists below (listing, opening, renaming, deleting by a validated id); it never passes client text as an option.
   */
  admin?: (args: string[], stdin?: string) => { ok: boolean; line: Record<string, unknown> | null; error: string };
  /**
   * Argument suggestions for a slash command (subcommands, tool names, ...), from the same registries the terminal's menu uses. Read-only:
   * it only lists. When it is not given, GET /v1/commands/completion answers 404.
   */
  /**
   * Saves text uploaded from the web interface as an attachment in the state folder (the same files the terminal makes for long pastes) and returns
   * its name. When it is not given, POST /v1/attachments answers 404.
   */
  saveAttachment?: (text: string, source: string) => { name: string; chars: number; bytes: number };
  completion?: (command: string, words: string[]) => Array<{ name: string; kind: string; description: string; blocked?: string }> | null;
};

const MIME: Record<string, string> = { ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8", ".css": "text/css; charset=utf-8", ".svg": "image/svg+xml", ".json": "application/json", ".png": "image/png", ".jpg": "image/jpeg", ".woff2": "font/woff2" };
const ID = /^[A-Za-z0-9_-]{1,100}$/;
const PREVIEW_MAX = 256 * 1024;
const EXPORT_MAX = 64 * 1024 * 1024;

const CRC = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();
function crc32(b: Buffer): number {
  let c = 0xffffffff;
  for (const x of b) c = CRC[(c ^ x) & 255] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/** A ZIP archive without compression ("stored"), enough for opening anywhere; file names are UTF-8. */
export function zipStored(files: { name: string; data: Buffer }[]): Buffer {
  const parts: Buffer[] = [], central: Buffer[] = [];
  let offset = 0;
  for (const f of files) {
    const name = Buffer.from(f.name, "utf8"), crc = crc32(f.data);
    const h = Buffer.alloc(30);
    h.writeUInt32LE(0x04034b50, 0); h.writeUInt16LE(20, 4); h.writeUInt16LE(0x0800, 6); h.writeUInt16LE(0, 8); h.writeUInt16LE(0, 10); h.writeUInt16LE(0x21, 12);
    h.writeUInt32LE(crc, 14); h.writeUInt32LE(f.data.length, 18); h.writeUInt32LE(f.data.length, 22); h.writeUInt16LE(name.length, 26); h.writeUInt16LE(0, 28);
    const c = Buffer.alloc(46);
    c.writeUInt32LE(0x02014b50, 0); c.writeUInt16LE(20, 4); c.writeUInt16LE(20, 6); c.writeUInt16LE(0x0800, 8); c.writeUInt16LE(0, 10); c.writeUInt16LE(0, 12); c.writeUInt16LE(0x21, 14);
    c.writeUInt32LE(crc, 16); c.writeUInt32LE(f.data.length, 20); c.writeUInt32LE(f.data.length, 24); c.writeUInt16LE(name.length, 28); c.writeUInt32LE(offset, 42);
    parts.push(h, name, f.data); central.push(c, name);
    offset += 30 + name.length + f.data.length;
  }
  const cd = Buffer.concat(central), end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(files.length, 8); end.writeUInt16LE(files.length, 10); end.writeUInt32LE(cd.length, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, cd, end]);
}

/** A copy of a JSON value with secret-like text in every string removed. */
function redactDeep(v: unknown): unknown {
  if (typeof v === "string") return redactSecrets(v);
  if (Array.isArray(v)) return v.map(redactDeep);
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v as Record<string, unknown>).map(([k, x]) => [k, redactDeep(x)]));
  return v;
}

const FORBIDDEN_FLAGS = ["--yes", "--allow-system-edit", "--delegate", "--allow-test-providers", "--approve", "--profile"];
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
    this.server.on("upgrade", (req, socket) => this.upgrade(req, socket as Duplex));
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

  private async body(req: IncomingMessage, max: number = MAX_BODY): Promise<Record<string, unknown>> {
    const chunks: Buffer[] = [];
    let n = 0;
    for await (const c of req) {
      n += (c as Buffer).length;
      if (n > max) throw Object.assign(new Error("body too large"), { code: 413 });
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
      if (parts[1] === "commands") return this.commands(req, parts, url, res);
      if (parts[1] === "settings") return this.settings(req, parts, res);
      if (parts[1] === "attachments" && parts.length === 2 && req.method === "POST") return this.attach(await this.body(req, Infinity), res); // an attachment has no size limit
      if (parts[1] === "requests" && parts.length >= 4) {
        const e = this.runs.get(parts[2]);
        if (!e) return this.send(res, 404, { error: "unknown request id" });
        if (req.method === "GET" && parts[3] === "events") return this.events(e, req, url, res);
        if (req.method === "POST") {
          const b = await this.body(req);
          if (parts[3] === "cancel") return e.run.cancel(), this.send(res, 202, { ok: true });
          if (parts[3] === "approval") {
            // Chat approval: the person's own words, judged by the host. (The id of the question is optional: with one question open it is implied.)
            if (typeof b.text === "string") {
              if (Buffer.byteLength(b.text) > 4096) return this.send(res, 400, { error: "the reply is too long" });
              if (b.id !== undefined && !Number.isInteger(b.id)) return this.send(res, 400, { error: "id must be an integer" });
              e.run.reply(b.text, b.id as number | undefined);
              return this.send(res, 202, { ok: true });
            }
            if (!Number.isInteger(b.id) || typeof b.approve !== "boolean") return this.send(res, 400, { error: "approval needs the person's words as text, or an integer id and approve true or false" });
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

  /**
   * The slash-command catalog for the web interface.
   *   GET  /v1/commands                         the catalog (metadata and per-interface support; nothing executable is implied by a command being listed)
   *   GET  /v1/commands/completion?command=/x&words=a%20b    argument suggestions from the real registries (read-only)
   *   POST /v1/commands/execute {id, args?}     runs ONE fixed, read-only host call, and only when the catalog's `webRead` table lists exactly this
   *                                             id and argument list. Anything else (unknown, state-changing, terminal-only, extra arguments) is refused.
   * No client text ever becomes a host option: the bridge looks the call up, it does not build it.
   */
  private async commands(req: IncomingMessage, parts: string[], url: URL, res: ServerResponse): Promise<void> {
    if (parts.length === 2 && req.method === "GET") return this.send(res, 200, publicCatalog());
    if (parts.length === 3 && parts[2] === "completion" && req.method === "GET") {
      const cmd = url.searchParams.get("command") ?? "";
      const words = (url.searchParams.get("words") ?? "").split(" ").filter(Boolean);
      if (!findCommand(cmd)) return this.send(res, 404, { error: "unknown command" });
      if (words.length > 8 || words.some((w) => w.length > 80)) return this.send(res, 400, { error: "too many or too long words" });
      if (!this.o.completion) return this.send(res, 404, { error: "completion is not enabled on this bridge" });
      const items = this.o.completion(cmd.toLowerCase(), words) ?? [];
      return this.send(res, 200, { command: cmd.toLowerCase(), items: items.slice(0, 200).map((i) => ({ ...i, description: redactSecrets(String(i.description ?? "")).slice(0, 400) })) });
    }
    if (parts.length === 3 && parts[2] === "execute" && req.method === "POST") {
      const b = await this.body(req);
      if (typeof b.id !== "string") return this.send(res, 400, { error: "send {id, args?}" });
      const args = b.args === undefined ? [] : b.args;
      if (!Array.isArray(args) || !args.every((a) => typeof a === "string")) return this.send(res, 400, { error: "args must be a list of strings" });
      const def = findCommand(b.id);
      if (!def) return this.send(res, 404, { error: "unknown command" });
      const call = webReadCall(b.id, args as string[]);
      if (!call) return this.send(res, 403, { error: `${def.name}${args.length ? " " + (args as string[]).join(" ") : ""} cannot be run from the web interface (${def.web.state}). ${def.web.note ?? ""}`.trim() });
      if (!this.o.admin) return this.send(res, 404, { error: "host commands are not enabled on this bridge" });
      const r = this.o.admin(call);
      if (!r.ok || !r.line) return this.send(res, 502, { error: redactSecrets(r.error || "the host did not answer") });
      return this.send(res, 200, { id: def.id, args, ran: "host-read", output: redactDeep(r.line) });
    }
    return this.send(res, 404, { error: "not found" });
  }

  /**
   * /v1/settings/{providers,secrets} (GET, names only) and POST /v1/settings/{model,provider,provider/remove,secret,secret/revoke}.
   * Each is one fixed host call built by nexdra_settings.ts from validated fields; every change needs {"confirm": true}. Secret values go to the host's
   * standard input and are never returned or logged; replies are passed through the secret redactor.
   */
  private async settings(req: IncomingMessage, parts: string[], res: ServerResponse): Promise<void> {
    const route = parts.slice(2).join("/");
    if (!SETTINGS_ROUTES.includes(route)) return this.send(res, 404, { error: "unknown setting" });
    if (!this.o.admin) return this.send(res, 404, { error: "host commands are not enabled on this bridge" });
    const getOnly = ["providers", "secrets", "memory/status", "permissions"].includes(route);
    if (getOnly !== (req.method === "GET")) return this.send(res, 405, { error: getOnly ? "use GET" : "use POST" });
    const call = settingsCall(route, getOnly ? {} : await this.body(req, route === "memory/import" ? Infinity : route === "wos" ? 2_000_000 : MAX_BODY));
    if ("error" in call) return this.send(res, 400, { error: call.error });
    let args = call.args, dir = "";
    if (call.file !== undefined) { // a memory import: the host reads a file, so give it a private temporary one for the duration of the call
      dir = mkdtempSync(join(tmpdir(), "nexdra-import-"));
      const f = join(dir, "memory.json"); writeFileSync(f, call.file, { mode: 0o600 });
      args = args.map((a) => (a === MEMORY_FILE ? f : a));
    }
    let r: ReturnType<NonNullable<BridgeOptions["admin"]>>;
    try { r = this.o.admin(args, call.stdin); } finally { if (dir) rmSync(dir, { recursive: true, force: true }); }
    if (!r.ok || !r.line) return this.send(res, 502, { error: redactSecrets(r.error || "the host did not answer") });
    return this.send(res, 200, { route, output: redactDeep(r.line) });
  }

  /** POST /v1/attachments {filename?, text}: saves uploaded TEXT exactly as sent (never converted or truncated) and returns the name to send with a request. */
  private attach(b: Record<string, unknown>, res: ServerResponse): void {
    if (!this.o.saveAttachment) return this.send(res, 404, { error: "attachments are not enabled on this bridge" });
    if (typeof b.text !== "string" || !b.text) return this.send(res, 400, { error: "send {text} (a text file's contents)" });
    if (b.text.includes("\u0000")) return this.send(res, 400, { error: "binary files cannot be attached; only text" });
    const fname = typeof b.filename === "string" ? b.filename.replace(/[^A-Za-z0-9._ -]/g, "_").slice(0, 80) : "";
    try {
      const a = this.o.saveAttachment(b.text, fname ? `web_upload:${fname}` : "web_upload");
      return this.send(res, 201, { name: a.name, chars: a.chars, bytes: a.bytes, reference: `[Attachment ${a.name}: ${a.chars.toLocaleString("en-US")} characters, not read yet. Read it with the read_attachment tool.]` });
    } catch (e) { return this.send(res, 500, { error: redactSecrets((e as Error).message) }); }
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
    if (parts.length === 4 && req.method === "GET" && ["files", "file", "export"].includes(parts[3])) return this.projectFiles(id, parts[3], new URL(req.url ?? "/", "http://x").searchParams.get("path") ?? "", res);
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

  /** The project folder of a conversation: list, preview of one text file, export as a ZIP. Only paths the host itself listed are readable. */
  private projectFiles(id: string, what: string, path: string, res: ServerResponse): void {
    const r = this.o.admin!(["conversations", "--files", id]);
    if (!r.ok || !r.line) return this.send(res, 400, { error: r.error || "the host refused" });
    if (what === "files") return this.send(res, 200, r.line);
    const root = String(r.line.project_path ?? "");
    const listed = (Array.isArray(r.line.files) ? r.line.files : []) as { path: string; size: number; kind: string }[];
    const abs = (rel: string) => join(root, ...rel.split("/"));
    if (!root) return this.send(res, 404, { error: "this conversation has no project folder yet" });
    if (what === "file") {
      const f = listed.find((x) => x.path === path);
      if (!f || !existsSync(abs(f.path))) return this.send(res, 404, { error: "no such file in this conversation's project" });
      const data = readFileSync(abs(f.path));
      const binary = data.subarray(0, 8000).includes(0);
      if (binary) return this.send(res, 200, { path: f.path, size: f.size, binary: true, text: "" });
      const cut = data.length > PREVIEW_MAX;
      return this.send(res, 200, { path: f.path, size: f.size, binary: false, truncated: cut, kind: f.kind, text: data.subarray(0, PREVIEW_MAX).toString("utf8") });
    }
    let total = 0;
    const files: { name: string; data: Buffer }[] = [];
    for (const f of listed) {
      if (!existsSync(abs(f.path))) continue;
      total += f.size;
      if (total > EXPORT_MAX) return this.send(res, 413, { error: "the project is larger than 64 MB: copy the folder instead" });
      files.push({ name: f.path, data: readFileSync(abs(f.path)) });
    }
    const zip = zipStored(files);
    res.writeHead(200, { "content-type": "application/zip", "content-disposition": `attachment; filename="nexdra-project-${id.slice(0, 12)}.zip"`, "content-length": zip.length, "cache-control": "no-store", "x-content-type-options": "nosniff" });
    res.end(zip);
  }

  /**
   * WebSocket at /v1/ws (RFC 6455, text frames). The token goes in the subprotocol header `Sec-WebSocket-Protocol: nexdra.v2, bearer.TOKEN`
   * (a browser cannot set an Authorization header on a WebSocket). Client -> server, JSON: {type:"request", ...body of POST /v1/requests},
   * {type:"approval", request, id, approve, scope?}, {type:"answer", request, id, answers}, {type:"cancel", request}, {type:"subscribe", request, after?}.
   * Server -> client: {type:"accepted", request}, {type:"msg", request, seq, message}, {type:"end", request}, {type:"error", error}.
   */
  private upgrade(req: IncomingMessage, socket: Duplex): void {
    const refuse = (code: number, why: string) => (socket.write(`HTTP/1.1 ${code} ${why}\r\nconnection: close\r\n\r\n`), socket.destroy());
    const url = new URL(req.url ?? "/", "http://x");
    const key = req.headers["sec-websocket-key"];
    if (url.pathname !== "/v1/ws" || typeof key !== "string" || String(req.headers.upgrade).toLowerCase() !== "websocket") return refuse(404, "Not Found");
    if (!this.localOrigin(req)) return refuse(403, "Forbidden");
    const protos = String(req.headers["sec-websocket-protocol"] ?? "").split(",").map((s) => s.trim());
    const given = Buffer.from((protos.find((p) => p.startsWith("bearer.")) ?? "").slice(7)), want = Buffer.from(this.token);
    if (given.length !== want.length || !timingSafeEqual(given, want)) return refuse(401, "Unauthorized");
    const accept = createHash("sha1").update(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest("base64");
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: ${accept}\r\nsec-websocket-protocol: nexdra.v2\r\n\r\n`);
    const out = (o: unknown) => {
      if (socket.destroyed) return;
      const b = Buffer.from(JSON.stringify(o), "utf8");
      const head = b.length < 126 ? Buffer.from([0x81, b.length]) : b.length < 65536 ? Buffer.from([0x81, 126, b.length >> 8, b.length & 255]) : (() => { const h = Buffer.alloc(10); h[0] = 0x81; h[1] = 127; h.writeBigUInt64BE(BigInt(b.length), 2); return h; })();
      socket.write(Buffer.concat([head, b]));
    };
    const follow = (id: string, after: number) => {
      const e = this.runs.get(id);
      if (!e) return out({ type: "error", error: "unknown request id" });
      let sent = after;
      const flush = () => { for (const [seq, m] of e.msgs) if (seq > sent) (sent = seq, out({ type: "msg", request: id, seq, message: m })); };
      flush();
      if (e.done) return out({ type: "end", request: id });
      const on = (m: Message) => (m.type === "__end" ? (flush(), e.listeners.delete(on), out({ type: "end", request: id })) : flush());
      e.listeners.add(on);
      socket.on("close", () => e.listeners.delete(on));
    };
    const onMessage = (text: string) => {
      let b: Record<string, unknown>;
      try { b = JSON.parse(text); } catch { return out({ type: "error", error: "not JSON" }); }
      const e = typeof b.request === "string" ? this.runs.get(b.request) : undefined;
      if (b.type === "request") {
        const r = this.begin(b);
        if ("error" in r) return out({ type: "error", error: r.error });
        out({ type: "accepted", request: r.id });
        return follow(r.id, 0);
      }
      if (!e) return out({ type: "error", error: "unknown request id" });
      if (b.type === "subscribe") return follow(b.request as string, Number.isInteger(b.after) ? (b.after as number) : 0);
      if (b.type === "cancel") return e.run.cancel();
      if (b.type === "approval" && typeof b.text === "string" && Buffer.byteLength(b.text) <= 4096 && (b.id === undefined || Number.isInteger(b.id))) return e.run.reply(b.text, b.id as number | undefined);
      if (b.type === "approval" && Number.isInteger(b.id) && typeof b.approve === "boolean") return e.run.approve(b.id as number, b.approve, b.scope === "session" ? "session" : undefined);
      if (b.type === "answer" && Number.isInteger(b.id) && Array.isArray(b.answers) && b.answers.every((a) => typeof a === "string")) return e.run.answer(b.id as number, b.answers as string[]);
      out({ type: "error", error: "unknown or malformed message" });
    };
    let buf = Buffer.alloc(0);
    socket.on("data", (d: Buffer) => {
      buf = Buffer.concat([buf, d]);
      for (;;) {
        if (buf.length < 2) return;
        const op = buf[0] & 15, fin = (buf[0] & 128) !== 0, masked = (buf[1] & 128) !== 0;
        let len = buf[1] & 127, off = 2;
        if (len === 126) { if (buf.length < 4) return; len = buf.readUInt16BE(2); off = 4; }
        else if (len === 127) { if (buf.length < 10) return; const big = buf.readBigUInt64BE(2); if (big > BigInt(MAX_BODY)) return socket.destroy(); len = Number(big); off = 10; }
        if (!masked || !fin || len > MAX_BODY) return socket.destroy(); // clients must mask; fragmented messages are not supported
        if (buf.length < off + 4 + len) return;
        const mask = buf.subarray(off, off + 4), data = Buffer.from(buf.subarray(off + 4, off + 4 + len));
        for (let i = 0; i < data.length; i++) data[i] ^= mask[i & 3];
        buf = buf.subarray(off + 4 + len);
        if (op === 8) return (socket.write(Buffer.from([0x88, 0])), socket.end());
        if (op === 9) socket.write(Buffer.concat([Buffer.from([0x8a, data.length]), data.subarray(0, 125)]));
        else if (op === 1) onMessage(data.toString("utf8"));
      }
    });
    socket.on("error", () => socket.destroy());
  }

  private begin(b: Record<string, unknown>): { id: string } | { code: number; error: string } {
    let args: string[];
    if (Array.isArray(b.args) && b.args.every((a) => typeof a === "string") && b.prompt === undefined) args = b.args as string[];
    else {
      if (typeof b.prompt !== "string" || !b.prompt || typeof b.workspace !== "string" || !b.workspace) return { code: 400, error: "send {prompt, workspace} (and optionally resume, attachments, args) or {args}" };
      const extra = Array.isArray(b.args) && b.args.every((a) => typeof a === "string") ? (b.args as string[]) : [];
      args = ["--prompt", b.prompt, "--workspace", b.workspace, ...(typeof b.resume === "string" && b.resume ? ["--resume", b.resume] : []), ...(Array.isArray(b.attachments) && b.attachments.length ? ["--attachments", (b.attachments as string[]).join(",")] : []), ...extra];
    }
    if (Array.isArray(b.attachments) && !b.attachments.every((a) => typeof a === "string" && ID.test(a) && !a.includes(","))) return { code: 400, error: "attachments must be names returned by POST /v1/attachments" };
    if (args.length > 64) return { code: 400, error: "too many arguments" };
    if (!this.o.trustedClient) {
      const bad = args.find((a) => FORBIDDEN_FLAGS.includes(a));
      if (bad) return { code: 403, error: `${bad} grants authority and is refused over the bridge (only the person at the host decides that)` };
    }
    if (!this.o.client.connected) {
      // Say why it stopped, and try to start it again so the next message can work; never pretend this one was accepted.
      const why = this.o.client.stopReason;
      void this.o.client.connect().catch(() => {});
      return { code: 503, error: `the nexdra host is not running${why ? `: ${why}` : ""}${why ? ". Restarting it; send the message again in a moment" : ""}` };
    }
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
    return { id: run.id };
  }

  private start(b: Record<string, unknown>, res: ServerResponse): void {
    const r = this.begin(b);
    if ("error" in r) return this.send(res, r.code, { error: r.error });
    this.send(res, 202, { id: r.id });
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
