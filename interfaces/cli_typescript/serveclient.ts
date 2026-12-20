// A client for `nexdra-host serve` (protocol V2): one long-lived host process, many requests. Each request gets a
// Link with the same shape the one-shot `run` child has, so the session code is the same for both.

import { spawn, type ChildProcess } from "node:child_process";
import { createInterface } from "node:readline";
import { hostBinary } from "./host.ts";
import { approvalLine, cancelLine, questionLine, replyLine, requestLine } from "./protocolv2.ts";

/** What runSession talks to: the host's lines for one request, and the ways to answer it. */
export interface Link {
  lines: AsyncIterable<string>;
  cancel(): void;
  approval(id: number, approve: boolean, session: boolean): void;
  question(id: number, answers: string[]): void;
  /** Sends the person's typed words to the host, which decides whether they approve the waiting question. */
  reply(text: string, id?: number): void;
  /** Forceful stop (second Ctrl-C). */
  kill(): void;
  /** Exit status once `lines` has ended: 0 unless the host itself died. */
  exitCode(): Promise<number>;
}

type Chan = { push: (s: string | null) => void; iter: AsyncIterable<string> };

function channel(): Chan {
  const q: (string | null)[] = [];
  let wake: (() => void) | null = null;
  return {
    push(s) {
      q.push(s);
      wake?.();
    },
    iter: {
      async *[Symbol.asyncIterator]() {
        for (;;) {
          while (q.length === 0) await new Promise<void>((r) => (wake = r));
          const s = q.shift() as string | null;
          if (s === null) return;
          yield s;
        }
      },
    },
  };
}

export class ServeConnection {
  private child: ChildProcess;
  private open = new Map<string, Chan>();
  private dead = false;
  private seq = 0;
  readonly stateDir: string;
  /** Lines not tied to a request (recovery notices, protocol errors): kept for diagnostics. */
  readonly general: string[] = [];

  constructor(stateDir: string, extraArgs: string[] = []) {
    this.stateDir = stateDir;
    this.child = spawn(hostBinary(), ["serve", "--state", stateDir, ...extraArgs], { stdio: ["pipe", "pipe", "inherit"], env: process.env });
    this.child.stdin?.on("error", () => {});
    const rl = createInterface({ input: this.child.stdout! });
    rl.on("line", (raw) => {
      let v: Record<string, unknown>;
      try {
        v = JSON.parse(raw);
      } catch {
        return;
      }
      const rid = typeof v.request_id === "string" ? v.request_id : null;
      const ch = rid ? this.open.get(rid) : undefined;
      if (!ch) {
        this.general.push(raw);
        if (this.general.length > 200) this.general.shift();
        return;
      }
      ch.push(raw);
      if (v.type === "request_done") {
        ch.push(null);
        this.open.delete(rid!);
      }
    });
    this.child.on("close", () => {
      this.dead = true;
      for (const ch of this.open.values()) ch.push(null);
      this.open.clear();
    });
  }

  get alive(): boolean {
    return !this.dead;
  }

  /** A fresh request id, unique across this connection (the host also refuses ids it has seen before). */
  newId(): string {
    return `ureq_${process.pid.toString(36)}_${Date.now().toString(36)}_${(++this.seq).toString(36)}`;
  }

  submit(args: string[], id = this.newId()): Link {
    const ch = channel();
    if (this.dead) {
      ch.push(JSON.stringify({ type: "error", message: "the nexdra host is not running" }));
      ch.push(null);
    } else {
      this.open.set(id, ch);
      this.write(requestLine(id, args));
    }
    return {
      lines: ch.iter,
      cancel: () => this.write(cancelLine(id)),
      approval: (n, ok, session) => this.write(approvalLine(id, n, ok, session)),
      question: (n, a) => this.write(questionLine(id, n, a)),
      reply: (text, n) => this.write(replyLine(id, text, n)),
      kill: () => this.child.kill("SIGKILL"),
      exitCode: async () => (this.dead && this.open.has(id) ? 1 : this.dead && this.child.exitCode ? this.child.exitCode : 0),
    };
  }

  private write(line: string): void {
    if (!this.dead) this.child.stdin?.write(line + "\n");
  }

  /** Ends the connection: asks the host to stop, then makes sure it does. */
  close(): void {
    if (this.dead) return;
    this.write(JSON.stringify({ v: 2, type: "shutdown" }));
    this.child.stdin?.end();
    const t = setTimeout(() => this.child.kill("SIGKILL"), 3000);
    t.unref();
  }
}

/** The one-shot `run` child, presented as a Link. */
export function runLink(args: string[]): Link {
  const child = spawn(hostBinary(), ["run", ...args], { stdio: ["pipe", "pipe", "inherit"], env: process.env });
  child.stdin.on("error", () => {});
  const w = (o: unknown) => child.stdin.write(JSON.stringify(o) + "\n");
  return {
    lines: createInterface({ input: child.stdout }),
    cancel: () => w({ type: "cancel" }),
    approval: (id, approve, session) => w({ type: "approval_response", id, approve, ...(session ? { scope: "session" } : {}) }),
    question: (id, answers) => w({ type: "question_response", id, answers }),
    reply: (text, id) => w({ type: "approval_reply", text, ...(id === undefined ? {} : { id }) }),
    kill: () => child.kill("SIGKILL"),
    exitCode: () => new Promise((res) => (child.exitCode !== null ? res(child.exitCode) : child.on("close", (c) => res(c ?? 1)))),
  };
}
