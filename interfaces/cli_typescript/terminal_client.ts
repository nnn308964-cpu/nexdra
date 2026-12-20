// A client for `nexdra-host terminal`: the explicit shell route (the `!command` line and /terminal sessions).
//
// This file starts no user command itself. It only launches the host and exchanges JSON lines with it; every command runs in the
// host through the same tools and the same permission engine as the agent's own (see host/src/terminal.rs). Nothing here
// stores or prints a credential.

import { spawn, type ChildProcess } from "node:child_process";
import { createInterface } from "node:readline";
import { hostBinary } from "./host.ts";
import type { HostLine } from "./render.ts";

export type TerminalReply = { ok: boolean; output: HostLine; error: string; denied: boolean };
export type SessionState = { id: string; command: string; state: string; io_mode: string; status: string; seconds: number };

export type TerminalHandlers = {
  /** A line that asks the person to approve something; the answer is sent back by the client. */
  approval: (line: HostLine) => Promise<boolean | "session">;
  /** Chat approval: shows the host's question as a chat message and resolves to the person's own words. When set, a question that carries
   *  its text is asked this way (the host judges the words) and `approval` is only the fallback for a line without question text. */
  chat?: (question: string) => Promise<string>;
  /** A session changed state (also called for sessions the person is not looking at). */
  state: (line: HostLine) => void;
  /** Shown when the host did not accept a typed reply (chat approval only). */
  note?: (message: string) => void;
};

export class TerminalClient {
  private child: ChildProcess;
  private pending = new Map<string, (r: TerminalReply) => void>();
  private seq = 0;
  private readyResolve!: () => void;
  readonly ready: Promise<void>;
  /** From `terminal_ready`: whether interactive sessions exist on this machine, and why not when they do not. */
  pty = false;
  ptyDetail = "";
  alive = true;
  /** What the person typed to explain the death of the host (empty while it runs). */
  exitNote = "";

  private handlers: TerminalHandlers;

  constructor(args: string[], handlers: TerminalHandlers) {
    this.handlers = handlers;
    this.ready = new Promise<void>((r) => (this.readyResolve = r));
    this.child = spawn(hostBinary(), ["terminal", ...args], { stdio: ["pipe", "pipe", "ignore"], env: process.env });
    this.child.stdin?.on("error", () => {});
    createInterface({ input: this.child.stdout! }).on("line", (raw) => this.onLine(raw));
    this.child.on("exit", (code) => {
      this.alive = false;
      this.exitNote = this.exitNote ? `${this.exitNote} (status ${code})` : `the terminal process ended (status ${code})`;
      this.readyResolve();
      for (const [, f] of this.pending) f({ ok: false, output: {} as HostLine, error: this.exitNote, denied: false });
      this.pending.clear();
    });
    this.child.on("error", (e) => {
      this.alive = false;
      this.exitNote = String(e.message);
      this.readyResolve();
    });
  }

  private onLine(raw: string): void {
    let v: HostLine;
    try {
      v = JSON.parse(raw) as HostLine;
    } catch {
      return;
    }
    switch (v.type) {
      case "terminal_ready":
        this.pty = v.pty === true;
        this.ptyDetail = String(v.pty_detail ?? "");
        this.readyResolve();
        break;
      case "approval_request": {
        const id = Number(v.id);
        if (this.handlers.chat && typeof v.question === "string") {
          this.chatAsk = { id, question: v.question };
          this.askInChat();
          break;
        }
        this.handlers
          .approval(v)
          .catch(() => false)
          .then((a) => this.sendRaw({ op: "approval", id, approve: a !== false, session: a === "session" }));
        break;
      }
      case "approval_notice":
        // The host did not take the words as an answer. Say so and, while the question is still open, ask again.
        if (this.chatAsk) {
          this.handlers.note?.(String(v.message ?? ""));
          this.askInChat();
        }
        break;
      case "terminal_state":
        this.handlers.state(v);
        break;
      case "terminal_result":
      case "terminal_error": {
        this.chatAsk = null;
        const f = this.pending.get(String(v.ref));
        if (!f) break;
        this.pending.delete(String(v.ref));
        f(v.type === "terminal_result" ? { ok: true, output: (v.output ?? {}) as HostLine, error: "", denied: false } : { ok: false, output: {} as HostLine, error: String(v.error ?? "failed"), denied: v.denied === true });
        break;
      }
      case "error":
        this.exitNote = String(v.message ?? "error"); // e.g. another terminal already uses this state folder
        break;
      default:
        break; // events and notices of the host's own session are not part of this protocol
    }
  }

  private chatAsk: { id: number; question: string } | null = null;
  private askInChat(): void {
    const q = this.chatAsk;
    const chat = this.handlers.chat;
    if (!q || !chat) return;
    chat(q.question)
      .catch(() => "no")
      .then((text) => {
        // a reply for a question that was settled meanwhile is not sent
        if (this.chatAsk && this.chatAsk.id === q.id) this.sendRaw({ op: "approval_reply", id: q.id, text });
      });
  }

  private sendRaw(msg: Record<string, unknown>): void {
    if (this.alive) this.child.stdin?.write(JSON.stringify(msg) + "\n");
  }

  /** One operation and its reply. `cancel` ends the wait on the host side (the command is asked to stop). */
  request(op: string, fields: Record<string, unknown> = {}): { reply: Promise<TerminalReply>; cancel: () => void; ref: string } {
    const ref = `t${++this.seq}`;
    const reply = new Promise<TerminalReply>((resolve) => {
      if (!this.alive) return resolve({ ok: false, output: {} as HostLine, error: this.exitNote || "the terminal process is not running", denied: false });
      this.pending.set(ref, resolve);
      this.sendRaw({ op, ref, ...fields });
    });
    return { reply, cancel: () => this.sendRaw({ op: "cancel", ref }), ref };
  }

  /** Stops the host; it ends the sessions that are still running first. */
  close(): void {
    if (!this.alive) return;
    this.sendRaw({ op: "shutdown" });
    this.child.stdin?.end();
    const t = setTimeout(() => this.child.kill(), 8000);
    t.unref();
  }
}
