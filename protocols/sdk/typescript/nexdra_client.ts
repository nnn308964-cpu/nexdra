// Nexdra interface client (serve protocol v2). Node.js built-ins only, erasable TypeScript syntax.
// Contract: protocols/serve-protocol.v2.md
//
//   const nx = new NexdraClient({ stateDir });
//   await nx.connect();
//   const run = nx.send("Inspect my project and explain its architecture.", { workspace: "." });
//   for await (const m of run.messages) if (m.type === "delta") process.stdout.write(String(m.text));
//   const result = await run.result;   // { completion_state: "COMPLETED_VERIFIED", ... }
//   nx.close();
//
// The client contains no model, tool, memory or permission logic: those live in the host. It relays the person's answers to approval and
// question requests (`run.approve`, `run.answer`) and never decides one itself.

import { randomBytes } from "node:crypto";
import { spawn, type ChildProcess } from "node:child_process";
import { createInterface } from "node:readline";
import { HostChild } from "./nexdra_hostd.ts";

export const CONTRACT_VERSION = 2;

export type Message = { type: string; request_id?: string; [k: string]: unknown };

export type ClientOptions = {
  /** The host's state folder (conversations, journals, workspaces). */
  stateDir: string;
  /** Path of nexdra-host. Default: NEXDRA_HOST_BIN, then "nexdra-host" on PATH. */
  hostPath?: string;
  /** Extra arguments for `nexdra-host serve`. */
  hostArgs?: string[];
  env?: Record<string, string | undefined>;
  /** Attach to the one host of this state folder (started on first use) instead of starting a private one. Several interfaces can then
   *  share one host, one journal and the running requests. `NEXDRA_HOSTD=0` forces a private host. */
  shared?: boolean;
  /** Names this client in the shared host's status. */
  clientName?: string;
};

export type SendOptions = {
  workspace: string;
  /** Continue this saved session's conversation. */
  resume?: string;
  /** Attachments (names saved by the interface) sent with the message. */
  attachments?: string[];
  /** Anything else for `nexdra-host run`, as raw arguments (for example ["--permission-mode", "acs"]). */
  args?: string[];
};

export class NexdraError extends Error {}

type Chan<T> = { push: (v: T | null) => void; iter: AsyncIterable<T> };

function channel<T>(): Chan<T> {
  const q: (T | null)[] = [];
  let wake: (() => void) | null = null;
  return {
    push(v) {
      q.push(v);
      wake?.();
    },
    iter: {
      async *[Symbol.asyncIterator]() {
        for (;;) {
          while (q.length === 0) await new Promise<void>((r) => (wake = r));
          const v = q.shift() as T | null;
          if (v === null) return;
          yield v;
        }
      },
    },
  };
}

/** One request in flight: its messages, its end, and the ways to answer or stop it. */
export class Run {
  readonly id: string;
  readonly messages: AsyncIterable<Message>;
  /** The final `result` message; rejects with the host's real message when the request fails. */
  readonly result: Promise<Message>;
  private readonly client: NexdraClient;

  constructor(client: NexdraClient, id: string, messages: AsyncIterable<Message>, result: Promise<Message>) {
    this.client = client;
    this.id = id;
    this.messages = messages;
    this.result = result;
  }

  cancel(): void {
    this.client.write({ v: 2, type: "cancel", target_id: this.id });
  }

  /** Relays the PERSON's answer to an `approval_request` (`scope: "session"` only when the host offered it). */
  approve(approvalId: number, approve: boolean, scope?: "session"): void {
    this.client.write({ v: 2, type: "approval_response", request_id: this.id, id: approvalId, approve, ...(scope ? { scope } : {}) });
  }

  /** Relays the PERSON's typed words to a permission question asked in chat. The host alone decides whether they mean yes or no; nothing here does. */
  reply(text: string, approvalId?: number): void {
    this.client.write({ v: 2, type: "approval_reply", request_id: this.id, text, ...(approvalId === undefined ? {} : { id: approvalId }) });
  }

  /** Relays the person's answer to a `question_request` (an empty list: nobody answered). */
  answer(questionId: number, answers: string[]): void {
    this.client.write({ v: 2, type: "question_response", request_id: this.id, id: questionId, answers });
  }
}

export class NexdraClient {
  private child: ChildProcess | null = null;
  private open = new Map<string, { msgs: Chan<Message>; resolve: (m: Message) => void; reject: (e: Error) => void; result: Message | null }>();
  private seq = 0;
  /** Makes this client's request ids differ from every other client's, even in the same process and the same millisecond (clients share one host). */
  private readonly tag = randomBytes(3).toString("hex");
  private dead = true;
  private stderrTail = "";
  /** Why the host is not running (exit code, what it said last); empty while it runs or before the first start. */
  stopReason = "";
  /** Lines that belong to no request (recovery notices, protocol errors). */
  readonly general: Message[] = [];

  private readonly o: ClientOptions;

  constructor(o: ClientOptions) {
    this.o = o;
  }

  get connected(): boolean {
    return !this.dead;
  }

  async connect(): Promise<void> {
    if (!this.dead) return;
    const bin = this.o.hostPath ?? process.env.NEXDRA_HOST_BIN ?? "nexdra-host";
    const child = (
      this.o.shared && process.env.NEXDRA_HOSTD !== "0"
        ? new HostChild({ stateDir: this.o.stateDir, hostPath: bin, hostArgs: this.o.hostArgs, env: this.o.env, client: this.o.clientName ?? "sdk" })
        : spawn(bin, ["serve", "--state", this.o.stateDir, ...(this.o.hostArgs ?? [])], { stdio: ["pipe", "pipe", "pipe"], env: { ...process.env, ...(this.o.env ?? {}) } })
    ) as ChildProcess;
    this.child = child;
    this.dead = false;
    this.stopReason = "";
    this.stderrTail = "";
    // The host's own words are kept (the last few lines) so a stop is explained, and still passed on to this process's stderr.
    child.stderr?.on("data", (d: Buffer) => {
      this.stderrTail = (this.stderrTail + String(d)).slice(-2000);
      process.stderr.write(d);
    });
    child.stdin?.on("error", () => {});
    await new Promise<void>((resolve, reject) => {
      child.once("spawn", () => resolve());
      child.once("error", (e) => {
        this.dead = true;
        reject(new NexdraError(`cannot start ${bin}: ${e.message}`));
      });
    });
    createInterface({ input: child.stdout! }).on("line", (raw) => this.onLine(raw));
    child.on("close", (code, signal) => {
      this.dead = true;
      const said = [...this.general].reverse().find((m) => m.type === "error");
      const tail = this.stderrTail.trim().split("\n").slice(-3).join(" | ");
      this.stopReason = `the nexdra host stopped (${signal ? `signal ${signal}` : `exit code ${code}`})${said ? `; it reported: ${String(said.message)}` : ""}${tail ? `; it said: ${tail}` : ""}`;
      for (const r of this.open.values()) {
        r.msgs.push({ type: "error", message: this.stopReason });
        r.msgs.push(null);
        r.reject(new NexdraError("the nexdra host stopped before the request finished"));
      }
      this.open.clear();
    });
  }

  private onLine(raw: string): void {
    let m: Message;
    try {
      const v = JSON.parse(raw);
      if (!v || typeof v !== "object" || typeof v.type !== "string") return;
      m = v as Message;
    } catch {
      return;
    }
    const r = m.request_id ? this.open.get(m.request_id) : undefined;
    if (!r) {
      this.general.push(m);
      if (this.general.length > 200) this.general.shift();
      return;
    }
    r.msgs.push(m);
    if (m.type === "result") r.result = m;
    if (m.type === "rejected") {
      r.reject(new NexdraError(`the host rejected the request: ${String(m.reason ?? "unknown")}`));
    }
    if (m.type === "error") r.reject(new NexdraError(String(m.message ?? "the request failed")));
    if (m.type === "request_done") {
      if (r.result) r.resolve(r.result);
      else r.reject(new NexdraError("the request ended without a result"));
      r.msgs.push(null);
      this.open.delete(m.request_id!);
    }
  }

  /** Starts a request with raw `nexdra-host run` arguments. */
  request(args: string[]): Run {
    if (this.dead) throw new NexdraError("not connected: call connect() first");
    const id = `ureq_${process.pid.toString(36)}_${this.tag}_${Date.now().toString(36)}_${(++this.seq).toString(36)}`;
    const msgs = channel<Message>();
    let resolve!: (m: Message) => void;
    let reject!: (e: Error) => void;
    const result = new Promise<Message>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    result.catch(() => {}); // a caller that only iterates messages is not made to handle the rejection
    this.open.set(id, { msgs, resolve, reject, result: null });
    this.write({ v: 2, type: "request", id, args });
    return new Run(this, id, msgs.iter, result);
  }

  /** Sends a message to the agent in `workspace` (see SendOptions). */
  send(prompt: string, o: SendOptions): Run {
    return this.request(["--prompt", prompt, "--workspace", o.workspace, ...(o.resume ? ["--resume", o.resume] : []), ...(o.attachments?.length ? ["--attachments", o.attachments.join(",")] : []), ...(o.args ?? [])]);
  }

  write(obj: Record<string, unknown>): void {
    if (!this.dead) this.child?.stdin?.write(JSON.stringify(obj) + "\n");
  }

  close(): void {
    if (this.dead || !this.child) return;
    this.write({ v: 2, type: "shutdown" });
    this.child.stdin?.end();
    const t = setTimeout(() => this.child?.kill("SIGKILL"), 3000);
    t.unref();
  }
}
