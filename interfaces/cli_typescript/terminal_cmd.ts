// The explicit shell route in the interactive CLI: `!command` and the /terminal commands.
//
// Presentation only. A line is a command ONLY when the person typed `!` first; nothing is ever guessed to be a command, and a
// pasted block of several lines is never run (it is refused, so a paste cannot run by accident). Every command goes to the host
// (host/src/terminal.rs), which runs it through the normal Shell tool and permission engine and asks for approval the same way
// the agent's own commands do. This file never starts a user command itself and keeps no policy.

import { chatAsker } from "./chat_approval.ts";
import { hostCall } from "./host.ts";
import { OutputCoordinator } from "./output.ts";
import type { HostLine } from "./render.ts";
import { renderApproval } from "./render.ts";
import type { ReplState } from "./repl.ts";
import { TerminalClient, type TerminalReply } from "./terminal_client.ts";

export type Approve = (line: HostLine) => Promise<boolean | "session">;

export const TERMINAL_HELP = `Run a command yourself (it uses the same permission checks as the agent's commands):
  !<command>            run it now and show its output (stops after 30 seconds; Ctrl-C cancels)
  !&<command>           run it in the background as a session
  !!<text>              send "!<text>" to the agent as an ordinary message
/terminal sessions       list sessions and their state
/terminal open <command>  start an interactive session (needs a pseudo-terminal) and switch to it
/terminal focus <id>     switch to an interactive session; Ctrl-] returns to the prompt, the session keeps running
/terminal logs <id>      show a session's output so far
/terminal wait <id> [pattern] [seconds]   wait for output matching a pattern, or for the session to end
/terminal stop <id>      stop a session and everything it started
/terminal status         what this machine can do here, with the evidence`;

function out(s: ReplState): OutputCoordinator {
  if (!s.coordinator) {
    s.coordinator = new OutputCoordinator({
      write: (t) => void s.out.write(t),
      get columns() {
        return (s.term.output as { columns?: number }).columns;
      },
      color: s.term.color,
      get promptHooks() {
        return s.term.promptHooks;
      },
    });
  }
  return s.coordinator;
}
export const coordinatorOf = out;

/** The terminal host, started on first use. `undefined` (with the reason shown) when it cannot be started. */
async function client(s: ReplState, approve: Approve): Promise<TerminalClient | undefined> {
  if (s.terminal?.alive) return s.terminal;
  const args = ["--workspace", s.workspace, ...(s.state ? ["--state", s.state] : []), ...(s.config ? ["--config", s.config] : [])];
  try {
    s.terminal = new TerminalClient(args, {
      approval: async (line) => {
        out(s).write("approval", renderApproval(line));
        return approve(line);
      },
      chat: s.chatApproval ?? chatAsker(s.term, (text) => out(s).write("approval", text)),
      note: (m) => out(s).write("system", m),
      state: (line) => out(s).write("status", `[terminal] ${String(line.session)}: ${String(line.state)}${line.status ? ` (${String(line.status)})` : ""}`),
    });
    await s.terminal.ready;
  } catch (e) {
    out(s).write("system", `The terminal could not be started: ${e instanceof Error ? e.message : String(e)}`);
    return undefined;
  }
  if (!s.terminal.alive) {
    out(s).write("system", `The terminal could not be started: ${s.terminal.exitNote || "unknown reason"}`);
    return undefined;
  }
  return s.terminal;
}

function fail(s: ReplState, r: TerminalReply, what: string): void {
  out(s).write("system", r.denied ? `Not run: ${r.error}` : `${what} failed: ${r.error}`);
}

/** Runs `fn` while Ctrl-C asks the host to cancel instead of ending the whole program. */
async function cancellable<T>(req: { reply: Promise<T>; cancel: () => void }, note: string, s: ReplState): Promise<T> {
  let asked = false;
  const onSigint = () => {
    if (asked) return;
    asked = true;
    out(s).write("system", note);
    req.cancel();
  };
  process.on("SIGINT", onSigint);
  try {
    return await req.reply;
  } finally {
    process.off("SIGINT", onSigint);
  }
}

/** `!command`. Returns false when the line is not for this route (the caller then treats it as an ordinary message). */
export async function bangCommand(s: ReplState, approve: Approve, line: string): Promise<boolean> {
  if (line.startsWith("!!")) return false; // "!!text" is an ordinary message that starts with "!"
  const body = line.slice(1);
  if (/[\r\n]/.test(body.trim())) {
    out(s).write("system", "A pasted block of several lines is never run as a command. Put one command on one line after ! (or ask the agent to do it).");
    return true;
  }
  const background = body.startsWith("&");
  const command = (background ? body.slice(1) : body).trim();
  if (!command) {
    out(s).write("system", TERMINAL_HELP);
    return true;
  }
  const c = await client(s, approve);
  if (!c) return true;
  if (background) {
    const r = await cancellable(c.request("run", { command, background: true }), "cancelling...", s);
    if (!r.ok) fail(s, r, "The command");
    else out(s).write("system", `Started ${String(r.output.id)} in the background. /terminal logs ${String(r.output.id)} shows its output; /terminal stop ${String(r.output.id)} ends it.`);
    return true;
  }
  const r = await cancellable(c.request("run", { command }), "cancelling... (the command is asked to stop)", s);
  if (!r.ok) {
    fail(s, r, "The command");
    return true;
  }
  const o = r.output;
  const so = String(o.stdout ?? "");
  const se = String(o.stderr ?? "");
  if (so) out(s).write("terminal.stdout", so);
  if (se) out(s).write("terminal.stderr", se);
  const notes = [o.stdout_truncated || o.stderr_truncated ? "output shortened" : "", o.timed_out ? "stopped at the time limit" : "", o.signaled ? "ended by a signal" : ""].filter(Boolean);
  out(s).write("status", `[exit ${String(o.exit_code)}${typeof o.duration_ms === "number" ? `, ${o.duration_ms} ms` : ""}${notes.length ? `; ${notes.join("; ")}` : ""}]`);
  return true;
}

async function allSessions(c: TerminalClient): Promise<SessionRow[]> {
  const rows: SessionRow[] = [];
  const [a, b] = [c.request("sessions"), c.pty ? c.request("pty_list") : null];
  for (const r of [await a.reply, b ? await b.reply : null]) {
    if (!r || !r.ok) continue;
    for (const x of (r.output.commands as HostLine[] | undefined) ?? []) rows.push({ id: String(x.id), command: String(x.command), state: String(x.state ?? x.status), mode: String(x.io_mode ?? "pipes"), status: String(x.status ?? ""), seconds: Number(x.seconds ?? 0) });
  }
  return rows;
}
type SessionRow = { id: string; command: string; state: string; mode: string; status: string; seconds: number };

export function formatSessions(rows: SessionRow[]): string {
  if (rows.length === 0) return "No terminal sessions.";
  return rows.map((r) => `${r.id.padEnd(6)} ${r.state.padEnd(11)} ${r.mode.padEnd(5)} ${String(r.seconds).padStart(4)}s  ${r.command.slice(0, 60)}${r.status && r.state !== "running" ? `  (${r.status})` : ""}`).join("\n");
}

/** Switches the keyboard to an interactive session until Ctrl-] (the session keeps running). Needs a real terminal. */
export async function focus(s: ReplState, c: TerminalClient, id: string): Promise<void> {
  const input = s.term.input;
  if (!input.isTTY) return void out(s).write("system", "Focus needs an interactive terminal.");
  const output = s.term.output as unknown as { columns?: number; rows?: number; on: (e: string, f: () => void) => void; off: (e: string, f: () => void) => void; write: (t: string) => void };
  out(s).write("system", `── ${id}: your keys go to this session. Ctrl-] returns to the prompt; the session keeps running. ──`);
  const wasRaw = (input as { isRaw?: boolean }).isRaw === true;
  input.setRawMode?.(true);
  input.resume();
  let chain: Promise<unknown> = Promise.resolve();
  let detached = false;
  const send = (text: string) => {
    chain = chain.then(() => c.request("pty_write", { id, text }).reply); // one at a time, in order
  };
  const resize = () => void c.request("pty_resize", { id, rows: output.rows ?? 24, cols: output.columns ?? 80 });
  const onData = (b: Buffer) => {
    const t = b.toString("utf8");
    const i = t.indexOf("\x1d");
    if (i >= 0) {
      if (i > 0) send(t.slice(0, i));
      detached = true;
      return;
    }
    send(t);
  };
  input.on("data", onData);
  output.on("resize", resize);
  resize();
  let cursor = 0;
  let ended = false;
  try {
    while (!detached && !ended) {
      const r = await c.request("pty_read", { id, cursor, max_bytes: 65536 }).reply;
      if (!r.ok) {
        out(s).write("system", `Session ${id}: ${r.error}`);
        break;
      }
      const text = String(r.output.output ?? "");
      if (text) out(s).raw(text);
      cursor = Number(r.output.cursor ?? cursor);
      if (r.output.running === false && !text) ended = true;
      else if (!text) await new Promise((res) => setTimeout(res, 60));
    }
  } finally {
    input.off("data", onData);
    output.off("resize", resize);
    input.setRawMode?.(wasRaw);
    if (!wasRaw) input.pause();
  }
  out(s).write("system", ended ? `\n── ${id} ended. ──` : `\n── back at the prompt; ${id} is still running (/terminal focus ${id}). ──`);
}

export async function terminalCommand(s: ReplState, approve: Approve, arg: string): Promise<void> {
  const [sub = "", ...rest] = arg.trim().split(/\s+/).filter(Boolean);
  const tail = arg.trim().slice(sub.length).trim();
  const say = (t: string) => out(s).write("system", t);
  if (!sub || sub === "help") return say(TERMINAL_HELP);
  if (sub === "status") {
    const r = hostCall(["capabilities", "--repo-root", repoRootOf()]);
    if (!r.ok || !r.line) return say(`Could not check this machine: ${r.error}`);
    const caps = (r.line.capabilities as HostLine[] | undefined) ?? [];
    const lines = caps.map((x) => `${String(x.id).padEnd(14)} ${String(x.status).padEnd(11)} ${String(x.level).padEnd(8)} ${String(x.evidence)}`);
    const enf = (r.line.enforcement as HostLine[] | undefined) ?? [];
    for (const e of enf) lines.push(`${String(e.id).padEnd(14)} ${String(e.state).padEnd(17)} enforced: ${e.enforced === true ? "yes" : "no"}`);
    return say(`${String(r.line.platform)}\n${lines.join("\n")}\nUNKNOWN means not checked or the check is old; AVAILABLE and PARTIAL come only from a check that ran here.`);
  }
  const c = await client(s, approve);
  if (!c) return;
  switch (sub) {
    case "sessions":
    case "list":
      return say(formatSessions(await allSessions(c)));
    case "open": {
      if (!tail) return say("Usage: /terminal open <command>");
      if (!c.pty) return say(`Interactive sessions are not available here: ${c.ptyDetail || "no pseudo-terminal"}. Use !&<command> for a background session.`);
      const cols = (s.term.output as { columns?: number }).columns ?? 80;
      const rows = (s.term.output as { rows?: number }).rows ?? 24;
      const r = await cancellable(c.request("pty_start", { command: tail, rows, cols }), "cancelling...", s);
      if (!r.ok) return fail(s, r, "The session");
      return focus(s, c, String(r.output.id));
    }
    case "focus": {
      const id = rest[0];
      if (!id) return say("Usage: /terminal focus <id>");
      if (!id.startsWith("pty")) return say(`${id} has no keyboard input (it is not an interactive session). /terminal logs ${id} shows its output.`);
      return focus(s, c, id);
    }
    case "logs": {
      const id = rest[0];
      if (!id) return say("Usage: /terminal logs <id>");
      const r = await c.request("output", { id, max_bytes: 65536 }).reply;
      if (!r.ok) return fail(s, r, "Reading the session");
      const text = String(r.output.output ?? "");
      out(s).write("terminal.stdout", text || "(no output yet)");
      out(s).write("status", `[${id}: ${String(r.output.state ?? r.output.status)}${Number(r.output.bytes_dropped) > 0 ? `; ${r.output.bytes_dropped} older bytes were dropped` : ""}]`);
      return;
    }
    case "wait": {
      const id = rest[0];
      if (!id) return say("Usage: /terminal wait <id> [pattern] [seconds]");
      const secs = Number(rest[rest.length - 1]);
      const hasSecs = rest.length > 1 && Number.isFinite(secs);
      const pattern = rest.slice(1, hasSecs ? -1 : undefined).join(" ");
      const r = await cancellable(c.request("wait", { id, ...(pattern ? { pattern } : {}), timeout_ms: Math.min(120, hasSecs ? secs : 30) * 1000 }), "stopped waiting (the session keeps running)", s);
      if (!r.ok) return fail(s, r, "Waiting");
      const text = String(r.output.output ?? "");
      if (text) out(s).write("terminal.stdout", text);
      const o = r.output;
      return out(s).write("status", `[${id}: ${String(o.state ?? o.status)}${o.matched ? `; matched: ${String(o.matched)}` : ""}${o.timed_out ? "; time is up, still running" : ""}]`);
    }
    case "stop": {
      const id = rest[0];
      if (!id) return say("Usage: /terminal stop <id>");
      const r = await c.request("stop", { id }).reply;
      if (!r.ok) return fail(s, r, "Stopping");
      return say(`${id}: ${String(r.output.state ?? r.output.status)}`);
    }
    default:
      return say(`Unknown /terminal command '${sub}'.\n${TERMINAL_HELP}`);
  }
}

import { repoRoot } from "./host.ts";
const repoRootOf = () => repoRoot;
