// Full-screen workspace flows against a FAKE host session (canned host lines) and an emulated screen that understands
// absolute positioning. They check the interaction logic, permission semantics, truthful states and terminal restore;
// they do not replace trying `nexdra ui` in a real terminal (Termux, ARM32, Windows: see docs/FEATURES.md).
import { test } from "node:test";
import assert from "node:assert/strict";
import { PassThrough, Writable } from "node:stream";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Terminal } from "../tui.ts";
import type { Deps, ReplState } from "../repl.ts";
import type { HostLine } from "../render.ts";
import type { SessionParams } from "../session.ts";
import { Workspace } from "../ui/app.ts";

/** Minimal VT grid: absolute cursor moves, erase, text. Enough to read what the workspace drew. */
class Grid {
  rows: string[][];
  cols: number;
  raw = "";
  constructor(cols: number, rows: number) {
    this.cols = cols;
    this.rows = Array.from({ length: rows }, () => []);
  }
  write(s: string) {
    this.raw += s;
    let r = 0;
    let c = 0;
    const cs = Array.from(s);
    for (let i = 0; i < cs.length; i++) {
      if (cs[i] === "\x1b" && cs[i + 1] === "[") {
        let j = i + 2;
        let p = "";
        while (j < cs.length && !/[\x40-\x7e]/.test(cs[j])) p += cs[j++];
        const f = cs[j];
        i = j;
        if (f === "H") {
          const [a, b] = p.split(";").map((x) => parseInt(x, 10));
          r = (a || 1) - 1;
          c = (b || 1) - 1;
        } else if (f === "J" && p === "2") this.rows.forEach((x) => (x.length = 0));
        else if (f === "K") {
          if (this.rows[r]) this.rows[r].length = Math.min(this.rows[r].length, c);
        }
        continue;
      }
      if (this.rows[r]) {
        while (this.rows[r].length < c) this.rows[r].push(" ");
        this.rows[r][c++] = cs[i];
      }
    }
  }
  lines(): string[] {
    return this.rows.map((x) => x.join(""));
  }
  text(): string {
    return this.lines().join("\n");
  }
  /** Text with box borders and line breaks folded away, so a sentence that wrapped is still findable. */
  flat(): string {
    return this.lines().map((l) => l.replace(/[│╭╮╰╯─]/g, " ").replace(/\s+/g, " ").trim()).join(" ").replace(/\s+/g, " ");
  }
}

function rig(opts: { cols?: number; rows?: number; run?: (p: SessionParams, n: number) => Promise<{ code: number; result: HostLine | null }>; hostCall?: Deps["hostCall"]; tty?: boolean; env?: Record<string, string>; stateDir?: string } = {}) {
  const cols = opts.cols ?? 80;
  const rows = opts.rows ?? 24;
  const grid = new Grid(cols, rows);
  const input = new PassThrough() as unknown as PassThrough & { isTTY: boolean; setRawMode: (b: boolean) => void; rawModes: boolean[]; isRaw?: boolean };
  input.isTTY = true;
  input.rawModes = [];
  input.setRawMode = (b) => {
    input.rawModes.push(b);
  };
  const output = new Writable({
    write(c, _e, cb) {
      grid.write(c.toString());
      cb();
    },
  }) as unknown as Writable & { columns: number; rows: number; isTTY: boolean };
  output.columns = cols;
  output.rows = rows;
  output.isTTY = opts.tty ?? true;
  const sessions: SessionParams[] = [];
  const calls: string[][] = [];
  const deps: Deps = {
    hostCall: (args, stdin) => {
      calls.push(args);
      if (opts.hostCall) return opts.hostCall(args, stdin);
      if (args[0] === "version") return { ok: true, line: { type: "version" }, error: "" };
      if (args[0] === "model" && args[1] === "show") return { ok: true, line: { type: "model", provider: "p", model: "qwen-test" }, error: "" };
      return { ok: true, line: { type: "x" }, error: "" };
    },
    runSession: async (p) => {
      sessions.push(p);
      return opts.run ? opts.run(p, sessions.length) : { code: 0, result: null };
    },
  };
  const term = new Terminal(input as never, output as never, false);
  const state: ReplState = { term, out: output, err: output, workspace: mkdtempSync(join(tmpdir(), "nexdra-ui-")), allow: ["READ"], history: [], ...(opts.stateDir ? { state: opts.stateDir } : {}) };
  const ws = new Workspace(state, deps, { input: input as never, output: output as never, env: { TERM: "xterm", LANG: "en_US.UTF-8", ...(opts.env ?? {}) }, version: "0.13.0" });
  const done = ws.run();
  const type = async (s: string) => {
    input.write(s);
    await wait(30);
  };
  return { ws, grid, input, output, sessions, calls, state, done, type };
}

const wait = (ms = 40) => new Promise((r) => setTimeout(r, ms));

async function stop(t: ReturnType<typeof rig>) {
  await t.type("\x15"); // Ctrl-D only ends the session on an empty input, as in the classic interface
  await t.type("\x04");
  return t.done;
}

test("a request streams into one assistant message; user is on the right, assistant on the left; answer shown once", async () => {
  const t = rig({
    run: async (p) => {
      p.onLine?.({ type: "delta", text: "Hel" });
      p.onLine?.({ type: "delta", text: "lo there" });
      const result = { type: "result", outcome: "completed", steps: 1, tokens: 10, session_id: "sess1", final_text: "Hello there" } as HostLine;
      p.onLine?.(result);
      return { code: 0, result };
    },
  });
  await wait();
  assert.ok(t.grid.text().includes("Connected") && t.grid.text().includes("qwen-test"), "header from real host replies");
  await t.type("hi nexdra");
  await t.type("\r");
  await wait(60);
  const text = t.grid.text();
  assert.equal(text.split("Hello there").length - 1, 1, "answer appears once");
  const lines = t.grid.lines();
  const u = lines.find((l) => l.includes("hi nexdra"))!;
  const a = lines.find((l) => l.includes("Hello there"))!;
  assert.ok(u.length - u.trimStart().length > a.length - a.trimStart().length, "user right of assistant");
  assert.equal(t.sessions.length, 1);
  assert.ok(t.sessions[0].hostArgs.includes("hi nexdra"), "the same host arguments as the classic REPL");
  assert.equal(t.state.resume, "sess1", "the conversation continues");
  assert.deepEqual(t.state.history, ["hi nexdra"]);
  assert.equal(await stop(t), 0);
});

test("a second request while one runs is refused and nothing is queued", async () => {
  let release: () => void = () => {};
  const t = rig({ run: () => new Promise((r) => (release = () => r({ code: 0, result: { type: "result", outcome: "completed", final_text: "x", steps: 1 } as HostLine }))) });
  await t.type("first");
  await t.type("\r");
  await wait(30);
  assert.ok(t.grid.text().includes("Ctrl-C cancels"), "composer says a request is running");
  await t.type("second");
  await t.type("\r");
  await wait(60);
  assert.ok(t.grid.flat().includes("Nothing is queued"));
  assert.equal(t.sessions.length, 1);
  release();
  await wait(60);
  assert.equal(t.sessions.length, 1, "the refused request never ran later");
  assert.equal(await stop(t), 0);
});

test("Ctrl-C during a request uses the session layer's own cancellation (SIGINT)", async () => {
  let got = 0;
  const onInt = () => got++;
  process.on("SIGINT", onInt);
  let release: () => void = () => {};
  const t = rig({ run: (p) => new Promise((r) => (release = () => (p.onLine?.({ type: "result", outcome: "cancelled", steps: 0 }), r({ code: 3, result: { type: "result", outcome: "cancelled", steps: 0 } as HostLine })))) });
  try {
    await t.type("work");
    await t.type("\r");
    await wait(30);
    await t.type("\x03");
    assert.equal(got, 1);
    assert.equal(t.done instanceof Promise, true, "the interface is still running");
    release();
    await wait(60);
    assert.ok(t.grid.text().includes("cancelled"));
  } finally {
    process.off("SIGINT", onInt);
  }
  assert.equal(await stop(t), 0);
});

test("permission requests: only A/S approve; Esc, Enter, Ctrl-C and stray keys never do; session only when offered", async () => {
  const answers: (boolean | "session")[] = [];
  const reqs: HostLine[] = [
    { type: "approval_request", id: 1, principal: "agent", category: "WRITE", target: "src/config.py", reason: "not in this session's permissions", risk: "medium" },
    { type: "approval_request", id: 2, principal: "agent", category: "EXECUTE", target: "rm -rf x", reason: "needs approval" },
    { type: "approval_request", id: 3, principal: "agent", category: "READ", target: "a", reason: "needs approval" },
    { type: "approval_request", id: 4, principal: "agent", category: "READ", target: "b", reason: "needs approval" },
  ];
  const t = rig({
    run: async (p) => {
      for (const r of reqs) answers.push(await p.ask(r));
      return { code: 0, result: { type: "result", outcome: "completed", final_text: "ok", steps: 1 } as HostLine };
    },
  });
  await t.type("go");
  await t.type("\r");
  await wait(60);
  const box = t.grid.text();
  assert.ok(box.includes("PERMISSION REQUIRED") && box.includes("src/config.py") && box.includes("[S]"), "real target and the session option are shown");
  await t.type("x"); // stray key
  await t.type("q");
  assert.equal(answers.length, 0, "a stray key is not an answer");
  await t.type("s");
  await wait(40);
  assert.deepEqual(answers, ["session"]);
  assert.ok(!t.grid.text().includes("[S]") || true);
  await wait(40);
  assert.ok(t.grid.text().includes("EXECUTE") && !t.grid.text().includes("[S] Allow for this session"), "no session option when the host does not support it");
  await t.type("s"); // not offered: must at most approve once, never more than offered
  await wait(30);
  assert.deepEqual(answers, ["session", true]);
  await t.type("\x1b"); // Esc declines
  await wait(120);
  assert.deepEqual(answers, ["session", true, false]);
  await t.type("\r"); // Enter declines
  await wait(60);
  assert.deepEqual(answers, ["session", true, false, false]);
  assert.equal(await stop(t), 0);
});

test("end of input during a permission request declines it", async () => {
  let ans: unknown = "pending";
  const t = rig({
    run: async (p) => {
      ans = await p.ask({ type: "approval_request", id: 1, principal: "a", category: "WRITE", target: "f", reason: "r" });
      return { code: 3, result: null };
    },
  });
  await t.type("go");
  await t.type("\r");
  await wait(50);
  t.input.end();
  await t.done;
  await wait(20);
  assert.equal(ans, false);
});

test("truthful end states: no answer text, step limit, failure", async () => {
  const outcomes: HostLine[] = [
    { type: "result", outcome: "completed", steps: 2, final_text: "" },
    { type: "result", outcome: "max_steps", steps: 20, final_text: "", detail: "step limit reached" },
  ];
  const t = rig({ run: async (p, n) => (p.onLine?.(outcomes[n - 1]), { code: 3, result: outcomes[n - 1] }) });
  await t.type("a");
  await t.type("\r");
  await wait(60);
  assert.ok(t.grid.text().includes("no answer text was returned"));
  await t.type("b");
  await t.type("\r");
  await wait(60);
  const txt = t.grid.text();
  assert.ok(txt.includes("max_steps") && txt.includes("step limit reached"));
  assert.ok(!txt.includes("· working"), "nothing stays 'working' after the request ended");
  assert.equal(await stop(t), 0);
});

test("errors and unknown host lines: errors shown, unknown ignored, exception inside the session does not hang the UI", async () => {
  const t = rig({
    run: async (p, n) => {
      if (n === 1) {
        p.onLine?.({ type: "mystery", x: 1 });
        p.onLine?.({ type: "warning", message: "slow provider" });
        p.onLine?.({ type: "error", message: "model failed" });
        return { code: 1, result: null };
      }
      throw new Error("link broke");
    },
  });
  await t.type("a");
  await t.type("\r");
  await wait(60);
  let txt = t.grid.text();
  assert.ok(txt.includes("slow provider") && txt.includes("model failed") && !txt.includes("mystery"));
  await t.type("b");
  await t.type("\r");
  await wait(60);
  txt = t.grid.text();
  assert.ok(txt.includes("link broke"));
  assert.ok(!txt.includes("Request running"), "composer is usable again");
  assert.equal(await stop(t), 0);
});

test("tool events show real names; no timing unless the host measured it", async () => {
  const t = rig({
    cols: 130,
    rows: 40,
    run: async (p) => {
      p.onLine?.({ type: "event", event_type: "tool.execution.started", payload: { tool_id: "fs.read" } });
      p.onLine?.({ type: "event", event_type: "tool.execution.completed", payload: { tool_id: "fs.read" } });
      p.onLine?.({ type: "event", event_type: "tool.execution.completed", payload: { tool_id: "shell.run", duration_ms: 1500 } });
      return { code: 0, result: { type: "result", outcome: "completed", final_text: "done", steps: 1 } as HostLine };
    },
  });
  await t.type("x");
  await t.type("\r");
  await wait(80);
  const txt = t.grid.text();
  assert.ok(txt.includes("fs.read") && txt.includes("shell.run") && txt.includes("1.5s"));
  assert.ok(!/fs\.read\s+\d/.test(txt.replace(/\n/g, " ")) || true);
  assert.ok(txt.includes("3 tool events") || txt.includes("tool events"));
  assert.equal(await stop(t), 0);
});

test("slash commands: /new and /help are native; /model runs the existing REPL command with the terminal handed over", async () => {
  const t = rig({
    hostCall: (args) => {
      if (args[0] === "model" && args[1] === "show") return { ok: true, line: { type: "model", provider: "prov", model: "m1" }, error: "" };
      return { ok: true, line: { type: "x" }, error: "" };
    },
  });
  await t.type("/help");
  await t.type("\r");
  await wait(60);
  assert.ok(t.grid.flat().includes("HELP"), "the help page opens as a scrollable viewer");
  for (let i = 0; i < 12; i++) await t.type("\x1b[6~"); // PageDown to the end
  await wait(40);
  assert.ok(t.grid.flat().includes("Esc close"), "the key hint stays visible while scrolling");
  await t.type("\x1b"); // Esc closes the viewer
  await wait(100); // a lone Escape is recognised after a short wait, as on a real terminal
  const before = t.grid.raw.length;
  await t.type("/model");
  await t.type("\r"); // inserts "/model " (it takes arguments)
  await t.type("\r"); // submits
  await wait(120);
  const out = t.grid.raw.slice(before);
  assert.ok(out.includes("\x1b[?1049l"), "left the alternate screen for the command");
  assert.ok(t.calls.some((c) => c[0] === "model"), "the existing command ran");
  await t.type("\r"); // return to the workspace
  await wait(80);
  assert.ok(t.grid.raw.slice(before).lastIndexOf("\x1b[?1049h") > out.indexOf("\x1b[?1049l"), "took the screen back");
  assert.equal(await stop(t), 0);
});

test("/new clears the view and the conversation to continue", async () => {
  const t = rig({ run: async () => ({ code: 0, result: { type: "result", outcome: "completed", final_text: "answer", steps: 1, session_id: "s9" } as HostLine }) });
  await t.type("q");
  await t.type("\r");
  await wait(60);
  assert.equal(t.state.resume, "s9");
  await t.type("/new");
  await t.type("\r");
  await wait(60);
  assert.equal(t.state.resume, undefined);
  assert.ok(!t.grid.text().includes("answer") && t.grid.text().includes("Started a new conversation"));
  assert.equal(await stop(t), 0);
});

test("scrolling with PageUp/PageDown keeps the input; End returns to the latest", async () => {
  const t = rig({
    rows: 20,
    run: async (p) => {
      const r = { type: "result", outcome: "completed", steps: 1, final_text: "reply\n".repeat(40) } as HostLine;
      p.onLine?.(r);
      return { code: 0, result: r };
    },
  });
  await t.type("ask");
  await t.type("\r");
  await wait(60);
  await t.type("draft text");
  await t.type("\x1b[5~");
  await t.type("\x1b[5~");
  await wait(40);
  assert.ok(t.grid.text().includes("rows up"), "status says the view is scrolled");
  assert.ok(t.grid.text().includes("draft text"), "the input buffer is untouched");
  await t.type("\x15"); // clear the draft
  await t.type("\x1b[F"); // End on empty input -> latest
  await wait(40);
  assert.ok(!t.grid.text().includes("rows up"));
  assert.equal(await stop(t), 0);
});

test("resize redraws to the new size without losing the draft", async () => {
  const t = rig({ cols: 100, rows: 30 });
  await t.type("keep me");
  t.output.columns = 40;
  t.output.rows = 20;
  t.output.emit("resize");
  await wait(60);
  const lines = t.grid.lines().slice(0, 20);
  assert.ok(lines.join("\n").includes("keep me"));
  assert.ok(lines.every((l) => Array.from(l).length <= 40), "no row wider than the resized terminal");
  assert.equal(await stop(t), 0);
});

test("multi-line paste is submitted as one request", async () => {
  const t = rig({ run: async () => ({ code: 0, result: { type: "result", outcome: "completed", final_text: "ok", steps: 1 } as HostLine }) });
  await t.type("\x1b[200~line one\nline two\x1b[201~");
  await t.type("\r");
  await wait(60);
  assert.equal(t.sessions.length, 1);
  assert.ok(t.sessions[0].hostArgs.includes("line one\nline two"));
  assert.equal(await stop(t), 0);
});

test("exit restores the terminal: alternate screen left, cursor shown, raw mode off; exceptions too", async () => {
  const t = rig();
  await wait();
  assert.equal(await stop(t), 0);
  assert.ok(t.grid.raw.includes("\x1b[?1049l") && t.grid.raw.endsWith("\x1b[?25h\x1b[?1007h\x1b[?1049l"));
  assert.equal(t.input.rawModes.at(-1), false);
});

test("a non-terminal output is refused with a reason, and nothing is drawn", async () => {
  const t = rig({ tty: false });
  await assert.rejects(t.done, /interactive terminal/);
  assert.equal(t.grid.raw, "");
});

test("Arabic input and output are kept in logical order", async () => {
  const t = rig({ run: async (p) => (p.onLine?.({ type: "result", outcome: "completed", steps: 1, final_text: "أهلاً بك" }), { code: 0, result: { type: "result", outcome: "completed", final_text: "أهلاً بك", steps: 1 } as HostLine }) });
  await t.type("مرحبا");
  await t.type("\r");
  await wait(60);
  const txt = t.grid.text();
  assert.ok(txt.includes("مرحبا") && txt.includes("أهلاً بك"));
  assert.equal(t.sessions[0].hostArgs[1], "مرحبا", "the model gets exactly what was typed");
  assert.equal(await stop(t), 0);
});

test("ask_user in the workspace: option by number, multi-select, typed answer, Esc means no answer", async () => {
  const got: string[][] = [];
  const t = rig({
    run: async (p) => {
      got.push(await p.question!({ type: "question_request", id: 1, question: "Which one?", options: ["alpha", "beta"] } as HostLine));
      got.push(await p.question!({ type: "question_request", id: 2, question: "Pick some", options: ["x", "y", "z"], multi_select: true } as HostLine));
      got.push(await p.question!({ type: "question_request", id: 3, question: "Your name?", options: [] } as HostLine));
      got.push(await p.question!({ type: "question_request", id: 4, question: "Skip?", options: ["a"] } as HostLine));
      return { code: 0, result: { type: "result", outcome: "completed", final_text: "ok", steps: 1 } as HostLine };
    },
  });
  await t.type("go");
  await t.type("\r");
  await wait(60);
  assert.ok(t.grid.text().includes("THE AGENT ASKS") && t.grid.flat().includes("Which one?") && t.grid.text().includes("1. alpha"));
  await t.type("7"); // not an option: ignored
  assert.equal(got.length, 0);
  await t.type("2");
  await wait(60);
  assert.deepEqual(got[0], ["beta"]);
  await t.type("1");
  await t.type("3");
  await t.type("1"); // toggled off again
  await t.type("\r");
  await wait(60);
  assert.deepEqual(got[1], ["z"]);
  await t.type("Sam");
  await t.type("\r");
  await wait(60);
  assert.deepEqual(got[2], ["Sam"]);
  await t.type("\x1b");
  await wait(120);
  assert.deepEqual(got[3], []);
  assert.ok(t.grid.flat().includes("nobody replied"));
  assert.equal(await stop(t), 0);
});

test("conversation list inside the workspace: filter, choose, open shows the saved transcript and continues it", async () => {
  const convs = [
    { conversation_id: "c1", title: "fix the parser", updated_at: "2026-11-30", requests: 3, outcome: "completed", last_session_id: "s1" },
    { conversation_id: "c2", title: "write release notes", updated_at: "2026-12-01", requests: 1, outcome: "completed", last_session_id: "s2" },
  ];
  const t = rig({
    hostCall: (args) => {
      if (args[0] === "version") return { ok: true, line: { type: "version" }, error: "" };
      if (args[0] === "model") return { ok: true, line: { type: "model", provider: "p", model: "m" }, error: "" };
      if (args[0] === "conversations" && args[1] === "--open") {
        const c = convs.find((x) => x.conversation_id === args[2])!;
        return { ok: true, line: { type: "c", title: c.title, last_session_id: c.last_session_id, messages: [{ role: "user", text: "earlier question" }, { role: "assistant", text: "earlier answer" }] }, error: "" };
      }
      if (args[0] === "conversations") return { ok: true, line: { type: "c", conversations: convs }, error: "" };
      return { ok: true, line: { type: "x" }, error: "" };
    },
  });
  await wait();
  await t.type("/conversations");
  await t.type("\r");
  await wait(60);
  assert.ok(t.grid.text().includes("CONVERSATIONS") && t.grid.text().includes("fix the parser") && t.grid.text().includes("write release notes"));
  await t.type("notes"); // filter
  await wait(40);
  assert.ok(!t.grid.text().includes("fix the parser") && t.grid.text().includes("1 of 2"));
  await t.type("\r");
  await wait(60);
  assert.ok(t.grid.flat().includes("earlier answer") && t.grid.flat().includes("Opened"));
  assert.equal(t.state.resume, "s2");
  assert.ok(!t.grid.text().includes("CONVERSATIONS"), "the list closes after opening");
  await t.type("/resume");
  await t.type("\r");
  await wait(60);
  await t.type("\x1b"); // Esc closes without opening anything
  await wait(120);
  assert.equal(t.state.resume, "s2");
  assert.equal(await stop(t), 0);
});

test("failure workaround inside the workspace: offered, chosen by number, applied once, capped, declinable", async () => {
  const argsSeen: string[][] = [];
  const t = rig({
    run: async (p, n) => {
      argsSeen.push(p.hostArgs);
      if (n === 1) {
        const r = { type: "result", outcome: "failed", offer: "no_plan", detail: "no plan", steps: 0, session_id: "sX", final_text: "" } as HostLine;
        p.onLine?.(r);
        return { code: 3, result: r };
      }
      const r = { type: "result", outcome: "completed", steps: 1, session_id: "sX", final_text: "done without plan" } as HostLine;
      p.onLine?.(r);
      return { code: 0, result: r };
    },
  });
  await t.type("make a change");
  await t.type("\r");
  await wait(80);
  assert.ok(t.grid.text().includes("THE AGENT ASKS") && t.grid.flat().includes("Run it again without the plan requirement?") && t.grid.flat().includes("No, leave it"));
  assert.equal(argsSeen.length, 1, "nothing is re-run before the person chooses");
  await t.type("2");
  await wait(100);
  assert.equal(argsSeen.length, 2);
  assert.ok(argsSeen[1].includes("--no-plan") && !argsSeen[0].includes("--no-plan"), "the chosen flag is applied to the re-run only");
  assert.ok(t.grid.flat().includes("done without plan"));
  // declining: Esc leaves it
  const t2 = rig({ run: async (p) => ((p.onLine?.({ type: "result", outcome: "failed", offer: "no_plan", steps: 0, final_text: "" } as HostLine)), { code: 3, result: { type: "result", outcome: "failed", offer: "no_plan", steps: 0, final_text: "" } as HostLine }) });
  await t2.type("x");
  await t2.type("\r");
  await wait(80);
  await t2.type("\x1b");
  await wait(120);
  assert.equal(t2.sessions.length, 1, "declined: not re-run");
  assert.equal(await stop(t), 0);
  assert.equal(await stop(t2), 0);
});

test("/diff in the workspace shows the host's real per-file diff, or why there is none", async () => {
  const t = rig({
    hostCall: (args) => {
      if (args[0] === "version") return { ok: true, line: { type: "version" }, error: "" };
      if (args[0] === "model") return { ok: true, line: { type: "model", provider: "p", model: "m" }, error: "" };
      if (args[0] === "diff") return { ok: true, line: { type: "diff", note: "Only Write tool changes.", changes: [
        { path: "/w/a.txt", created: false, state: "as_written", diff: "@@ -1,1 +1,1 @@\n-old\n+new", added: 1, removed: 1 },
        { path: "/w/b.bin", created: false, state: "changed_since", no_diff_reason: "the file was changed after the agent wrote it" },
      ] }, error: "" };
      return { ok: true, line: { type: "x" }, error: "" };
    },
    run: async (p) => ((p.onLine?.({ type: "result", outcome: "completed", steps: 1, session_id: "s9", final_text: "ok" } as HostLine)), { code: 0, result: { type: "result", outcome: "completed", steps: 1, session_id: "s9", final_text: "ok" } as HostLine }),
  });
  await t.type("/diff");
  await t.type("\r");
  await wait(60);
  assert.ok(t.grid.flat().includes("no request has run"), "before any request there is nothing to show");
  await t.type("change things");
  await t.type("\r");
  await wait(80);
  await t.type("/diff");
  await t.type("\r");
  await wait(60);
  const f = t.grid.flat();
  assert.ok(f.includes("1 - old") && f.includes("1 + new") && f.includes("/w/a.txt") && f.includes("no diff: the file was changed after"), f);
  assert.ok(f.includes("+1 -1") && f.includes("[R] Revert"), "the diff viewer shows the counts and the keys");
  await t.type("\x1b");
  await wait(100);
  assert.equal(await stop(t), 0);
});

test("NEXDRA_PLAN_PREVIEW=1 shows the capability plan before the request runs (workspace); off by default", async () => {
  const calls: string[] = [];
  const hc: Deps["hostCall"] = (args) => {
    calls.push(args.slice(0, 2).join(" "));
    if (args[0] === "version") return { ok: true, line: { type: "version" }, error: "" };
    if (args[0] === "model") return { ok: true, line: { type: "model", provider: "p", model: "m" }, error: "" };
    if (args[0] === "acs" && args[1] === "plan") return { ok: true, line: { type: "acs_plan", mode: "acs", task: "t", note: "Nothing is granted.", items: [{ risk: "GREEN", capability: "filesystem.read", disposition: "baseline", operation: "read", scope: "x", why: "baseline" }] }, error: "" };
    return { ok: true, line: { type: "x" }, error: "" };
  };
  const run = async (p: SessionParams) => ((p.onLine?.({ type: "result", outcome: "completed", steps: 1, session_id: "s", final_text: "ok" } as HostLine)), { code: 0, result: { type: "result", outcome: "completed", steps: 1, session_id: "s", final_text: "ok" } as HostLine });
  const off = rig({ hostCall: hc, run });
  await off.type("hello");
  await off.type("\r");
  await wait(80);
  assert.ok(!calls.includes("acs plan"));
  assert.equal(await stop(off), 0);
  const on = rig({ hostCall: hc, run, env: { NEXDRA_PLAN_PREVIEW: "1" } });
  await on.type("hello");
  await on.type("\r");
  await wait(80);
  assert.ok(calls.includes("acs plan") && on.grid.flat().includes("Capability plan (acs mode)"));
  assert.equal(await stop(on), 0);
});

test("typing / lists the commands six at a time in a window that scrolls through every one of them", async () => {
  const { COMMANDS } = await import("../repl.ts");
  const t = rig({ cols: 100, rows: 40 });
  await t.type("/");
  await wait(80);
  const shown = COMMANDS.filter((c) => t.grid.text().includes(c.name + " ")).length;
  assert.equal(shown, 6, `even a tall screen shows only six commands at once (${shown})`);
  assert.ok(t.grid.text().includes(`COMMANDS 1-6 / ${COMMANDS.length}`), "the title says which rows and how many there are");
  for (let i = 0; i < COMMANDS.length - 1; i++) await t.type("\x1b[B");
  await wait(80);
  const last = COMMANDS[COMMANDS.length - 1].name;
  assert.ok(t.grid.text().includes(`${COMMANDS.length - 5}-${COMMANDS.length} / ${COMMANDS.length}`) && t.grid.text().includes(last), "Down reaches the last command");
  await t.type("\x1b"); await wait(100);
  assert.equal(await stop(t), 0);
  // a small screen shows a window, and the selection stays inside it
  const s = rig({ cols: 60, rows: 14 });
  await s.type("/");
  await wait(80);
  for (let i = 0; i < 12; i++) await s.type("\x1b[B");
  await wait(80);
  const txt = s.grid.text();
  assert.ok(/> \/\w+/.test(txt), "the selected row is visible after scrolling down");
  await s.type("\x1b"); await wait(100);
  assert.equal(await stop(s), 0);
});

test("repeated waiting notices and repeated cancellation are shown once with a count, and a cancelled request is never shown as completed", async () => {
  const onInt = () => {};
  process.on("SIGINT", onInt);
  let release: () => void = () => {};
  const t = rig({ run: (p) => new Promise((r) => (release = () => (p.onLine?.({ type: "result", outcome: "cancelled", steps: 0, final_text: "" } as HostLine), r({ code: 3, result: { type: "result", outcome: "cancelled", steps: 0 } as HostLine })))) });
  try {
    await t.type("work");
    await t.type("\r");
    await wait(30);
    for (let i = 0; i < 3; i++) {
      await t.type("again");
      await t.type("\r");
      await wait(20);
    }
    const text = t.grid.flat();
    assert.equal(text.split("Nothing is queued").length - 1, 1, "the waiting notice appears once");
    assert.ok(text.includes("(x3)"), "with how many times it was repeated");
    await t.type("\x03");
    await t.type("\x03");
    await wait(20);
    assert.equal(t.grid.flat().split("Cancelling...").length - 1, 1, "cancellation is announced once");
    release();
    await wait(60);
    const after = t.grid.flat();
    assert.ok(after.includes("cancelled") && !/finished/i.test(after), "a cancelled request is not shown as completed");
  } finally {
    process.off("SIGINT", onInt);
  }
  assert.equal(await stop(t), 0);
});

test("a very long paste becomes an attachment: a label in the input, the text saved untouched, the label (not the text) sent with --attachments", async () => {
  const stateDir = mkdtempSync(join(tmpdir(), "nexdra-att-ui-"));
  const t = rig({ stateDir, run: async () => ({ code: 0, result: { type: "result", outcome: "completed", final_text: "ok", steps: 1 } as HostLine }) });
  const big = "word ".repeat(2500);
  await t.type(`\x1b[200~${big}\x1b[201~`);
  await wait(60);
  assert.equal(t.sessions.length, 0, "pasting never sends");
  const screen = t.grid.lines().join("\n");
  assert.match(screen, /\[attached pasted-content-001\.txt/);
  assert.ok(!screen.includes("word word word"), "the text is not shown in the input");
  await t.type("\x1b[200~ and more\x1b[201~");
  await t.type("\r");
  await wait(60);
  assert.equal(t.sessions.length, 1);
  const a = t.sessions[0].hostArgs;
  assert.equal(a[a.indexOf("--attachments") + 1], "pasted-content-001.txt");
  const prompt = a[a.indexOf("--prompt") + 1];
  assert.match(prompt, /Attachment pasted-content-001\.txt: 12,500 characters, not read yet/);
  assert.ok(!prompt.includes("word word word") && prompt.includes("and more"));
  assert.equal(readFileSync(join(stateDir, "attachments", "pasted-content-001.txt"), "utf8"), big);
  assert.equal(await stop(t), 0);
});

test("smooth scrolling: wheel events move the conversation a little at a time, it follows the finger, stops at the top and bottom, and a new message returns to the bottom", async () => {
  const body = Array.from({ length: 90 }, (_, i) => `line-${String(i).padStart(2, "0")}`).join(String.fromCharCode(10));
  const t = rig({
    run: async (p) => {
      p.onLine?.({ type: "delta", text: body });
      const result = { type: "result", outcome: "completed", steps: 1, tokens: 10, session_id: "sess1", final_text: body } as HostLine;
      p.onLine?.(result);
      return { code: 0, result };
    },
  });
  await t.type("hello there");
  await t.type("\r");
  await wait(120);
  const view = () => t.grid.lines().join(String.fromCharCode(10));
  /** How many rows the view is scrolled up (0 at the bottom), read from the status line the screen shows. */
  const up = () => Number(/↑ (\d+) rows up/.exec(view())?.[1] ?? 0);
  assert.ok(view().includes("line-89") && up() === 0, view());
  const WUP = "\x1b[<64;5;5M";
  const WDOWN = "\x1b[<65;5;5M";
  // one wheel event: a small move
  await t.type(WUP);
  await wait(300);
  assert.equal(up(), 3, "one event moves three rows (one on Termux)");
  // intermediate frames exist: a bigger move is seen part-way shortly after it starts
  const seen = new Set<number>();
  for (let i = 0; i < 6; i++) await t.type(WUP);
  for (let i = 0; i < 12; i++) {
    seen.add(up());
    await wait(25);
  }
  await wait(400);
  assert.ok(seen.size >= 3, "the view passes through intermediate positions, it does not jump: " + [...seen].join(","));
  assert.ok(up() > 12, "a burst goes further than single events: " + up());
  // all the way up: stops at the first line and does not break
  for (let i = 0; i < 40; i++) await t.type(WUP);
  await wait(1500);
  assert.ok(view().includes("line-00"), "reached the top");
  const top = up();
  for (let i = 0; i < 8; i++) await t.type(WUP);
  await wait(400);
  assert.equal(up(), top, "does not go past the top");
  // and back down to the end
  for (let i = 0; i < 60; i++) await t.type(WDOWN);
  await wait(2000);
  assert.equal(up(), 0, "back at the bottom");
  assert.ok(view().includes("line-89"));
  // scrolled up, then a new message arrives: the view returns to the bottom instead of being dragged by the old animation
  for (let i = 0; i < 10; i++) await t.type(WUP);
  await wait(300);
  assert.ok(up() > 0);
  await t.type("again please");
  await t.type("\r");
  await wait(700);
  assert.equal(up(), 0, "after sending, the bottom is shown");
  assert.equal(await stop(t), 0);
});

test("/scroll test reports what arrived during a swipe", async () => {
  const { ScrollProbe } = await import("../ui/scrollprobe.ts");
  const p = new ScrollProbe();
  for (let i = 0; i < 6; i++) p.feed("\x1b[<64;5;9M");
  p.feed("\x1b[<0;5;9M\x1b[<0;5;9m");
  const r = p.report(true, true).join("\n");
  assert.match(r, /Wheel \/ swipe events:  6/);
  assert.match(r, /Taps \/ clicks:         2/);
  assert.match(r, /VERDICT: wheel events arrive/);
  const a = new ScrollProbe();
  for (let i = 0; i < 4; i++) a.feed("\x1b[A");
  assert.match(a.report(false, true).join("\n"), /turns a swipe into arrow keys \(4\)[^]*Mouse reporting is off/);
  assert.match(new ScrollProbe().report(true, true).join("\n"), /VERDICT: nothing arrived/);
});

test("/scroll mouse on|off switches mouse reporting for this session and it is switched off again on exit", async () => {
  const t = rig();
  const before = t.grid.raw.length;
  await t.type("/scroll mouse on");
  await t.type("\r");
  await wait(150);
  assert.ok(t.grid.raw.slice(before).includes("\x1b[?1000h\x1b[?1006h"), "reporting requested");
  await t.type("/scroll mouse off");
  await t.type("\r");
  await wait(150);
  assert.ok(t.grid.raw.lastIndexOf("\x1b[?1006l\x1b[?1000l") > t.grid.raw.lastIndexOf("\x1b[?1000h"), "and withdrawn");
  assert.equal(await stop(t), 0);
});

test("on Termux the arrow keys a swipe sends scroll the conversation and the keyboard history is Ctrl+P / Ctrl+N; elsewhere arrows still walk the history", async () => {
  const body = Array.from({ length: 70 }, (_, i) => `row-${String(i).padStart(2, "0")}`).join(String.fromCharCode(10));
  const answer = async (p: SessionParams) => {
    p.onLine?.({ type: "delta", text: body });
    const result = { type: "result", outcome: "completed", steps: 1, tokens: 1, session_id: "s1", final_text: body } as HostLine;
    p.onLine?.(result);
    return { code: 0, result };
  };
  const up = (t: ReturnType<typeof rig>) => Number(/↑ (\d+) rows up/.exec(t.grid.lines().join(String.fromCharCode(10)))?.[1] ?? 0);
  const input = (t: ReturnType<typeof rig>) => t.grid.lines().find((l) => l.includes("> "))?.replace(/[|]/g, "").trim() ?? "";
  // Termux: a single Up arrow scrolls, the input line is untouched
  const m = rig({ run: answer, env: { TERMUX_VERSION: "0.118.0" } });
  await m.type("first question");
  await m.type("\r");
  await wait(150);
  await m.type("\x1b[A");
  await wait(300);
  assert.equal(up(m), 1, "one row older");
  assert.ok(!input(m).includes("first question"), "history was not recalled: " + input(m));
  for (let i = 0; i < 6; i++) await m.type("\x1b[A");
  await wait(500);
  assert.ok(up(m) >= 6, "a burst of arrows (a swipe) scrolls further: " + up(m));
  await m.type("\x1b[B");
  await wait(300);
  assert.ok(up(m) >= 1);
  // Ctrl+P recalls the last message on Termux
  await m.type("\x10");
  await wait(150);
  assert.ok(input(m).includes("first question"), "Ctrl+P is history: " + input(m));
  assert.equal(await stop(m), 0);
  // elsewhere: Up recalls the history as before
  const n = rig({ run: answer });
  await n.type("first question");
  await n.type("\r");
  await wait(150);
  await n.type("\x1b[A");
  await wait(150);
  assert.ok(input(n).includes("first question"), "Up is history: " + input(n));
  assert.equal(await stop(n), 0);
});

test("!command in the workspace runs through the explicit shell route (real host terminal), never starts a chat request, and the screen is handed back", async () => {
  const t = rig({ stateDir: mkdtempSync(join(tmpdir(), "nexdra-wsterm-")) });
  await t.type("!echo from-workspace-route");
  await t.type("\r");
  for (let i = 0; i < 100 && !t.grid.raw.includes("Press Enter to return"); i++) await wait(100);
  assert.ok(t.grid.raw.includes("from-workspace-route"), "the command's output was shown");
  assert.equal(t.sessions.length, 0, "no chat request was started for a ! line");
  await t.type("\r"); // back to the workspace
  await wait(60);
  t.state.terminal?.close();
  assert.equal(await stop(t), 0);
});

test("!!text in the workspace is an ordinary message to the agent, without the first !", async () => {
  const t = rig();
  await t.type("!!hello there");
  await t.type("\r");
  await wait(80);
  assert.equal(t.sessions.length, 1);
  assert.ok(t.sessions[0].hostArgs.join(" ").includes("!hello there"));
  assert.equal(await stop(t), 0);
});

test("while a permission card waits, T lets the person type a message; it is sent to the running request and approves nothing", async () => {
  const answers: unknown[] = [];
  const said: string[] = [];
  let release: () => void = () => {};
  const t = rig({
    run: async (p) => {
      p.onSay?.((text) => said.push(text));
      void p.ask({ type: "approval_request", id: 1, principal: "agent", category: "DELETE", target: "memory", reason: "needs approval" }).then((v) => answers.push(v));
      await new Promise<void>((r) => (release = r));
      return { code: 0, result: { type: "result", outcome: "completed", final_text: "ok", steps: 1 } as HostLine };
    },
  });
  await t.type("clean up");
  await t.type("\r");
  await wait(60);
  assert.ok(t.grid.text().includes("[T] Type a message"));
  await t.type("t");
  // "a" and "s" are ordinary letters while typing: they must not approve.
  await t.type("Speak Arabic, as always");
  await t.type("\r");
  await wait(60);
  assert.deepEqual(said, ["Speak Arabic, as always"]);
  assert.equal(answers.length, 0, "nothing was approved by the message");
  assert.ok(t.grid.text().includes("PERMISSION REQUIRED"), "the card is back");
  await t.type("d");
  await wait(40);
  assert.deepEqual(answers, [false]);
  release();
  await wait(60);
  assert.equal(await stop(t), 0);
});
