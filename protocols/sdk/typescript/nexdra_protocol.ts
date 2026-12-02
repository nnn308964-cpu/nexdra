// Nexdra module protocol v1 SDK (Node.js built-ins only, erasable TypeScript syntax).
// Contract: protocols/module-protocol.v1.md

import * as readline from "node:readline";

export const PROTOCOL_VERSION = 1;
export const MAX_MESSAGE_BYTES = 1 << 20;

export type Message = { [key: string]: unknown };
export type Handler = (params: { [key: string]: unknown }) => unknown | Promise<unknown>;

export class ProtocolError extends Error {}

function isObject(v: unknown): v is { [key: string]: unknown } {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function nonEmptyString(v: unknown): boolean {
  return typeof v === "string" && v !== "";
}

export function decode(rawLine: string): Message {
  const line = rawLine.endsWith("\r") ? rawLine.slice(0, -1) : rawLine;
  if (Buffer.byteLength(line, "utf8") > MAX_MESSAGE_BYTES) throw new ProtocolError("message too large");
  let msg: unknown;
  try {
    msg = JSON.parse(line);
  } catch (e) {
    throw new ProtocolError("invalid JSON: " + String(e));
  }
  if (!isObject(msg)) throw new ProtocolError("message must be a JSON object");
  const version = msg["protocol_version"];
  if (typeof version !== "number" || !Number.isInteger(version) || version !== PROTOCOL_VERSION) {
    throw new ProtocolError("unsupported or missing protocol_version");
  }
  switch (msg["kind"]) {
    case "request":
      if (!nonEmptyString(msg["id"]) || !nonEmptyString(msg["method"])) {
        throw new ProtocolError("request needs non-empty string id and method");
      }
      if ("params" in msg && !isObject(msg["params"])) throw new ProtocolError("params must be an object");
      break;
    case "response":
      if (!nonEmptyString(msg["id"]) || !("result" in msg)) throw new ProtocolError("response needs id and result");
      break;
    case "error": {
      const err = msg["error"];
      if (!nonEmptyString(msg["id"]) || !isObject(err)) throw new ProtocolError("error needs id and error object");
      if (!nonEmptyString(err["code"]) || typeof err["message"] !== "string") {
        throw new ProtocolError("error needs string code and message");
      }
      break;
    }
    case "notification":
      if ("id" in msg) throw new ProtocolError("notification must not have an id");
      if (!nonEmptyString(msg["method"])) throw new ProtocolError("notification needs a method");
      if ("params" in msg && !isObject(msg["params"])) throw new ProtocolError("params must be an object");
      break;
    default:
      throw new ProtocolError("unknown kind");
  }
  return msg;
}

export function encode(msg: Message): string {
  return JSON.stringify({ ...msg, protocol_version: PROTOCOL_VERSION });
}

export class Module {
  moduleId: string;
  handlers: Map<string, Handler> = new Map();

  constructor(moduleId: string) {
    this.moduleId = moduleId;
  }

  method(name: string, fn: Handler): void {
    this.handlers.set(name, fn);
  }

  notify(method: string, params: { [key: string]: unknown } = {}): void {
    process.stdout.write(encode({ kind: "notification", method, params }) + "\n");
  }

  private send(msg: Message): void {
    process.stdout.write(encode(msg) + "\n");
  }

  private sendError(id: string, code: string, message: string): void {
    this.send({ kind: "error", id, error: { code, message } });
  }

  async serve(): Promise<void> {
    const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
    for await (const raw of rl) {
      if (raw.trim() === "") continue;
      let msg: Message;
      try {
        msg = decode(raw);
      } catch (e) {
        process.stderr.write("dropped invalid host message: " + String(e) + "\n");
        continue;
      }
      if (msg["kind"] !== "request") continue;
      const id = msg["id"] as string;
      const method = msg["method"] as string;
      const params = (msg["params"] ?? {}) as { [key: string]: unknown };
      if (method === "hello") {
        if (params["protocol_version"] !== PROTOCOL_VERSION) {
          this.sendError(id, "unsupported_protocol_version", "host protocol version not supported");
          continue;
        }
        const names = Array.from(new Set([...this.handlers.keys(), "hello", "shutdown"])).sort();
        this.send({ kind: "response", id, result: { protocol_version: PROTOCOL_VERSION, module_id: this.moduleId, methods: names } });
      } else if (method === "shutdown") {
        this.send({ kind: "response", id, result: { ok: true } });
        process.stdout.write("", () => process.exit(0));
        return;
      } else {
        const handler = this.handlers.get(method);
        if (!handler) {
          this.sendError(id, "method_not_found", "no such method: " + method);
          continue;
        }
        try {
          const result = await handler(params);
          this.send({ kind: "response", id, result: result === undefined ? null : result });
        } catch (e) {
          this.sendError(id, "handler_error", String(e));
        }
      }
    }
  }
}
