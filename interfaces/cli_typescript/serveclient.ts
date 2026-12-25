// A client for `nexdra-host serve` (protocol V2): one long-lived host process, many requests. Each request gets a
// Link with the same shape the one-shot `run` child has, so the session code is the same for both.

import { randomBytes } from "node:crypto";
import { HostChild } from "../../protocols/sdk/typescript/nexdra_hostd.ts";
import { spawn, type ChildProcess } from "node:child_process";
import { createInterface } from "node:readline";
import { hostBinary, hostProblem } from "./host.ts";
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
  /** The end of what the host wrote to stderr (kept, not printed), for explaining a stop. */
  stderrTail?(): string;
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

/** One sentence on why a host process ended: its exit code or signal, an error line it sent, and the end of its stderr. */
export function describeStop(code: number | null, signal: string | null, stderrTail: string, general: string[] = []): string {
  let said = "";
  for (const raw of [...general].reverse()) {
    try {
      const v = JSON.parse(raw);
      if (v && v.type === "error" && typeof v.message === "string") { said = v.message; break; }
    } catch { /* not JSON */ }
  }
  const tail = stderrTail.trim().split("\n").slice(-3).join(" | ");
  return `exited (${signal ? `signal ${signal}` : `code ${code}`})${said ? `; it reported: ${said}` : ""}${tail ? `; it said: ${tail}` : ""}`;
}

export class ServeConnection {
  private child: ChildProcess;
  private open = new Map<string, Chan>();
  private dead = false;
  private seq = 0;
  /** Makes this client's request ids differ from every other client's, even in the same process and the same millisecond (clients share one host). */
  private readonly tag = randomBytes(3).toString("hex");
  readonly stateDir: string;
  /** Lines not tied to a request (recovery notices, protocol errors): kept for diagnostics. */
  readonly general: string[] = [];
  private tail = "";
  /** Why the host stopped, once it has (exit code and the last thing it said); empty while it runs. */
  reason = "";

  /**
   * `shared: true` attaches to the one host of this state folder (started on first use) instead of starting a private one, so the terminal
   * and the web interface use one host, one journal and one set of running requests (see protocols/sdk/typescript/nexdra_hostd.ts).
   * `NEXDRA_HOSTD=0` forces a private host (a diagnostic mode: the old behaviour, with the journal rule of host/src/journal_open.rs).
   */
  constructor(stateDir: string, extraArgs: string[] = [], opts: { shared?: boolean; client?: string } = {}) {
    this.stateDir = stateDir;
    this.child =
      opts.shared && process.env.NEXDRA_HOSTD !== "0"
        ? (new HostChild({ stateDir, hostPath: hostBinary(), hostArgs: extraArgs, client: opts.client ?? "terminal" }) as unknown as ChildProcess)
        : spawn(hostBinary(), ["serve", "--state", stateDir, ...extraArgs], { stdio: ["pipe", "pipe", "pipe"], env: process.env });
    this.child.stdin?.on("error", () => {});
    // Not printed (the terminal belongs to the interface); kept so a stop can be explained.
    this.child.stderr?.on("data", (d: Buffer) => (this.tail = (this.tail + String(d)).slice(-2000)));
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
    this.child.on("close", (code, signal) => {
      this.dead = true;
      this.reason = describeStop(code, signal, this.tail, this.general);
      for (const ch of this.open.values()) ch.push(null);
      this.open.clear();
    });
  }

  /** The last error the host reported outside any request (for instance why it could not start or had to stop). */
  hostSaid(): string {
    for (const raw of [...this.general].reverse()) {
      try {
        const v = JSON.parse(raw);
        if (v && v.type === "error" && typeof v.message === "string") return v.message;
      } catch { /* not JSON */ }
    }
    return "";
  }

  get alive(): boolean {
    return !this.dead;
  }

  /** A fresh request id, unique across this connection (the host also refuses ids it has seen before). */
  newId(): string {
    return `ureq_${process.pid.toString(36)}_${this.tag}_${Date.now().toString(36)}_${(++this.seq).toString(36)}`;
  }

  submit(args: string[], id = this.newId()): Link {
    const ch = channel();
    if (this.dead) {
      ch.push(JSON.stringify({ type: "error", message: (this.reason ? `the nexdra host is not running: ${this.reason}` : "the nexdra host is not running") + (hostProblem() ? `. ${hostProblem()}` : "") }));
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
      // The host reports its own failure as an error line on stdout (no request id), not on stderr: both are what it "said".
      stderrTail: () => [this.tail.trim(), this.hostSaid()].filter(Boolean).join("\n"),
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
  const child = spawn(hostBinary(), ["run", ...args], { stdio: ["pipe", "pipe", "pipe"], env: process.env });
  child.stdin.on("error", () => {});
  let tail = "";
  child.stderr.on("data", (d: Buffer) => (tail = (tail + String(d)).slice(-2000)));
  const w = (o: unknown) => child.stdin.write(JSON.stringify(o) + "\n");
  return {
    lines: createInterface({ input: child.stdout }),
    cancel: () => w({ type: "cancel" }),
    approval: (id, approve, session) => w({ type: "approval_response", id, approve, ...(session ? { scope: "session" } : {}) }),
    question: (id, answers) => w({ type: "question_response", id, answers }),
    reply: (text, id) => w({ type: "approval_reply", text, ...(id === undefined ? {} : { id }) }),
    kill: () => child.kill("SIGKILL"),
    exitCode: () => new Promise((res) => (child.exitCode !== null ? res(child.exitCode) : child.on("close", (c) => res(c ?? 1)))),
    stderrTail: () => tail,
  };
}
