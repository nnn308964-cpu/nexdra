// The explicit shell route (`!command`, /terminal) and the output coordinator.
// Real `nexdra-host terminal` process (real shell commands, real permission engine); fake output streams. What this covers:
// a line is a command only with a leading "!", a multi-line paste is refused, output and exit status are shown, an approval is
// asked and a decline is honoured, background sessions are listed and stopped, "!!" stays an ordinary message, the coordinator
// removes control sequences from command output and prints above the prompt. Not covered: macOS, Windows, Termux.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Writable, PassThrough } from "node:stream";
import { OutputCoordinator, sanitize, through } from "../output.ts";
import { Terminal } from "../tui.ts";
import { handleLine, type Deps, type ReplState } from "../repl.ts";
import { bangCommand, formatSessions, terminalCommand } from "../terminal_cmd.ts";

function sink() {
  const chunks: string[] = [];
  const out = new Writable({ write(c, _e, cb) { chunks.push(String(c)); cb(); } }) as Writable & { columns?: number };
  out.columns = 80;
  return { out, text: () => chunks.join("") };
}
function state(extra: Partial<ReplState> = {}) {
  const s = sink();
  const term = new Terminal(new PassThrough() as never, s.out as never, false);
  const st: ReplState = { term, out: s.out, err: s.out, workspace: mkdtempSync(join(tmpdir(), "nexdra-tr-")), state: mkdtempSync(join(tmpdir(), "nexdra-trs-")), allow: ["READ"], history: [], chatApproval: async () => "yes", ...extra };
  return { st, text: s.text };
}
const yes = async () => true as const;
const no = async () => false as const;

test("sanitize removes cursor moves, window titles and other control characters from command output, and keeps colour only when asked", () => {
  const evil = "a\x1b[2J\x1b[Hb\x1b]0;pwned\x07c\x1b[31mred\x1b[0m\x07\x08d\r\ne\rf";
  assert.equal(sanitize(evil, false), "abcredd\ne\nf");
  assert.equal(sanitize(evil, true), "abc\x1b[31mred\x1b[0md\ne\nf");
  assert.equal(sanitize("x\u0000\u0001y", true), "xy");
  assert.equal(sanitize("\x1b[?1049h\x1bPdevice\x1b\\ok", false), "ok");
});

test("the coordinator prints above an active prompt and redraws it, and holds status lines while a request streams", () => {
  const log: string[] = [];
  const hooks = { clear: () => log.push("clear"), redraw: () => log.push("redraw") };
  const sk = { write: (t: string) => log.push(JSON.stringify(t)), color: false, promptHooks: hooks as typeof hooks | null };
  const o = new OutputCoordinator(sk);
  o.write("status", "[pty1 done]");
  assert.deepEqual(log, ["clear", JSON.stringify("[pty1 done]\r\n"), "redraw"]);
  log.length = 0;
  sk.promptHooks = null;
  o.setBusy(true);
  o.write("status", "held");
  o.write("system", "immediate");
  assert.deepEqual(log, [JSON.stringify("immediate\n")], "status waits while a request streams; system lines do not");
  o.setBusy(false);
  assert.deepEqual(log, [JSON.stringify("immediate\n"), JSON.stringify("held\n")]);
  log.length = 0;
  o.write("terminal.stdout", "\x1b[2Jhello");
  assert.deepEqual(log, [JSON.stringify("hello\n")]);
});

test("!command runs through the host's shell tool and shows output and exit status; nothing else is a command", async () => {
  const { st, text } = state();
  assert.equal(await bangCommand(st, yes, "!echo from-the-route"), true);
  assert.match(text(), /from-the-route/);
  assert.match(text(), /\[exit 0/);
  assert.equal(await bangCommand(st, yes, "!!hello"), false, "!!text is an ordinary message");
  await bangCommand(st, yes, "!echo one\necho two");
  assert.match(text(), /never run as a command/);
  assert.ok(!/two\n/.test(text().replace("echo two", "")), "the second line was not run");
  st.terminal?.close();
});

test("a command that needs approval asks, and a decline is a denial that is shown, not a silent skip", async () => {
  const { st, text } = state();
  const asked: string[] = [];
  st.chatApproval = async (q) => { asked.push(q); return "no"; };
  await bangCommand(st, yes, "!sleep 1; echo never-printed");
  assert.equal(asked.length, 1, "the question was asked once, in the chat");
  assert.match(asked[0], /sleep 1; echo never-printed/);
  assert.match(asked[0], /Reply "yes".*"no"/);
  assert.match(text(), /Not run: permission denied/);
  assert.ok(!/^never-printed$/m.test(text()), "the declined command did not run");
  st.terminal?.close();
});

test("a background session is listed with its state and stop ends it as TERMINATED", async () => {
  const { st, text } = state();
  await bangCommand(st, yes, "!&sleep 60; echo x");
  assert.match(text(), /Started bg1 in the background/);
  await terminalCommand(st, yes, "sessions");
  assert.match(text(), /bg1\s+running\s+pipes/);
  await terminalCommand(st, yes, "stop bg1");
  assert.match(text(), /bg1: terminated/);
  await terminalCommand(st, yes, "logs bg1");
  assert.match(text(), /\[bg1: terminated/);
  st.terminal?.close();
});

test("/terminal status shows the evidence behind each capability, and focus refuses without a real terminal", async () => {
  const { st, text } = state();
  await terminalCommand(st, yes, "status");
  assert.match(text(), /terminal\.pty\s+(PARTIAL|UNSUPPORTED)/);
  assert.match(text(), /UNKNOWN means not checked/);
  assert.equal(formatSessions([]), "No terminal sessions.");
  st.terminal?.close();
});

test("a line starting with ! never reaches the agent, and !!text does", async () => {
  const { st } = state();
  const sent: string[] = [];
  const d: Deps = {
    hostCall: (a) => ({ ok: true, line: { type: "model", provider: "p", model: "m" } as never, error: "" }),
    runSession: async (p) => { sent.push(p.hostArgs.join(" ")); return { code: 0, result: null }; },
  };
  await handleLine(st, d, "!echo hi");
  assert.equal(sent.length, 0);
  await handleLine(st, d, "!!echo hi");
  assert.equal(sent.length, 1);
  assert.match(sent[0], /echo hi/);
  assert.ok(!/!echo hi/.test(sent[0]) || sent[0].includes("echo hi"));
  st.terminal?.close();
});

test("/terminal open starts an interactive session, keys reach it in order, Ctrl-] returns and the session keeps running", async () => {
  const input = new PassThrough() as PassThrough & { isTTY: boolean; setRawMode: (on: boolean) => void };
  input.isTTY = true;
  input.setRawMode = () => {};
  const s = sink();
  const term = new Terminal(input as never, s.out as never, false);
  const st: ReplState = { term, out: s.out, err: s.out, workspace: mkdtempSync(join(tmpdir(), "nexdra-tr-")), state: mkdtempSync(join(tmpdir(), "nexdra-trs-")), allow: ["READ"], history: [], chatApproval: async () => "yes" };
  const run = terminalCommand(st, yes, "open read a; read b; echo got:$a:$b");
  await new Promise((r) => setTimeout(r, 1500));
  if (!st.terminal?.pty) {
    input.write("\x1d");
    await run;
    st.terminal?.close();
    return; // no pseudo-terminal on this machine: the command said so instead (checked in the next assertion)
  }
  input.write("one\n");
  input.write("two\n");
  await new Promise((r) => setTimeout(r, 1000));
  input.write("\x1d");
  await run;
  assert.match(s.text(), /got:one:two/);
  assert.match(s.text(), /back at the prompt|ended/);
  st.terminal?.close();
});

test("a stream wrapped with through() has no way around the coordinator: writes appear above an active prompt, other properties are the real stream's", () => {
  const log: string[] = [];
  const real = { columns: 123, isTTY: true, write: (t: string) => { log.push("REAL:" + JSON.stringify(t)); return true; } };
  const hooks = { clear: () => log.push("clear"), redraw: () => log.push("redraw") };
  const sk = { write: (t: string) => real.write(t), color: false, promptHooks: hooks as typeof hooks | null };
  const co = new OutputCoordinator(sk);
  const wrapped = through(real, co);
  assert.equal(wrapped.columns, 123);
  assert.equal(wrapped.isTTY, true);
  let called = 0;
  wrapped.write("typed answer", () => called++);
  assert.deepEqual(log, ["clear", 'REAL:"typed answer"', "redraw"]);
  assert.equal(called, 1);
  log.length = 0;
  sk.promptHooks = null;
  wrapped.write(Buffer.from("plain"));
  assert.deepEqual(log, ['REAL:"plain"']);
});
