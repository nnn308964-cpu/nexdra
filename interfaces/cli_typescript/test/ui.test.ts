// Rendering-foundation tests: layout at the specified size matrix, message alignment, Unicode/Arabic handling,
// scrolling, bounded memory, row diffing and terminal lifecycle. These run on an in-memory cell grid and a fake
// stream; they do NOT replace trying the interface in a real terminal (Termux/ARM32 are listed in docs/FEATURES.md).
import { test } from "node:test";
import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import { computeLayout, inside, modeFor, overlaps, type Layout } from "../ui/geometry.ts";
import { fit, graphemes, textWidth, wrap } from "../ui/text_layout.ts";
import { CellBuffer } from "../ui/cell_buffer.ts";
import { renderFrame, composerLine, type ViewState } from "../ui/frame.ts";
import { RowCache, type ChatMessage } from "../ui/messages.ts";
import { Screen, fullScreenSupported, colorEnabled } from "../ui/screen.ts";
import { missingFinal } from "../render.ts";

const MATRIX: [number, number, string][] = [
  [30, 12, "minimal"],
  [40, 20, "compact"],
  [50, 24, "compact"],
  [80, 24, "standard"],
  [120, 40, "wide"],
  [160, 50, "wide"],
];

function state(over: Partial<ViewState> = {}): ViewState {
  return { messages: [], input: "", cursor: 0, scroll: 0, generating: false, header: { version: "0.13.0" }, events: [], unicode: true, ...over };
}

const user = (id: string, content: string): ChatMessage => ({ id, role: "user", content, status: "completed" });
const bot = (id: string, content: string, status: ChatMessage["status"] = "completed"): ChatMessage => ({ id, role: "assistant", content, status });

test("modes follow the specified size matrix", () => {
  for (const [c, r, m] of MATRIX) assert.equal(modeFor(c, r), m, `${c}x${r}`);
  assert.equal(modeFor(200, 10), "minimal", "height wins over width");
});

test("layout regions never overlap and never leave the terminal, at every matrix size and many odd ones", () => {
  const sizes: [number, number][] = [...MATRIX.map(([c, r]) => [c, r] as [number, number]), [1, 1], [10, 2], [20, 3], [25, 13], [49, 14], [59, 30], [60, 30], [89, 20], [90, 24], [109, 40], [110, 40], [300, 100]];
  for (const [c, r] of sizes) {
    const L: Layout = computeLayout(c, r);
    const regs = [L.header, L.viewport, L.status, L.composer, ...(L.sidebar ? [L.sidebar] : [])];
    for (const g of regs) assert.ok(inside(g, L.cols, L.rows), `${c}x${r} region outside: ${JSON.stringify(g)}`);
    for (let i = 0; i < regs.length; i++) for (let j = i + 1; j < regs.length; j++) assert.ok(!overlaps(regs[i], regs[j]), `${c}x${r} overlap ${i}/${j}`);
    assert.ok(L.contentWidth <= L.cols);
    if (r >= 2) assert.ok(L.composer.h >= 1, `${c}x${r} composer present`);
  }
});

test("panels: sidebar only when wide enough; minimal hides header, status and sidebar", () => {
  assert.equal(computeLayout(120, 40).sidebar !== null, true);
  assert.equal(computeLayout(100, 40).sidebar, null);
  assert.equal(computeLayout(80, 24).sidebar, null);
  const m = computeLayout(30, 12);
  assert.equal(m.header.h + m.status.h, 0);
  assert.equal(m.sidebar, null);
  assert.equal(computeLayout(120, 40, { sidebar: false }).sidebar, null);
});

test("wide mode keeps a comfortable reading width and centers it", () => {
  const L = computeLayout(160, 50);
  assert.ok(L.contentWidth <= 100);
  assert.ok(L.viewport.x > 0);
});

test("wrapping respects cell width: ASCII, Arabic, mixed, emoji, combining, wide CJK; never splits a grapheme", () => {
  const samples = [
    "The quick brown fox jumps over the lazy dog and keeps running",
    "مرحبا بك في نكسدرا، هذا نص عربي طويل يجب أن يلتف بشكل صحيح داخل الطرفية",
    "اكتب function foo() في الملف main.py ثم شغّل الاختبارات",
    "👨‍👩‍👧 family and 🚀 rocket and 😀 faces",
    "é é é combining éééééé",
    "漢字かな交じり文のテスト漢字かな交じり文",
    "x".repeat(200),
  ];
  for (const w of [2, 5, 10, 17, 33]) {
    for (const s of samples) {
      const lines = wrap(s, w);
      for (const l of lines) assert.ok(textWidth(l) <= w, `width ${w}: "${l}" is ${textWidth(l)}`);
      // content preserved (ignoring whitespace folding at wrap points)
      const strip = (x: string) => x.replace(/\s+/g, "");
      assert.equal(strip(lines.join("")), strip(s), `content changed at width ${w}`);
    }
  }
  // clusters stay whole
  assert.deepEqual(graphemes("é"), ["é"]);
  assert.equal(textWidth("👨‍👩‍👧"), 2);
  assert.equal(textWidth("漢"), 2);
  assert.equal(textWidth("ب"), 1);
});

test("Arabic text is never reordered or reversed by the renderer", () => {
  const msg = "مرحبا بالعالم";
  const f = renderFrame(state({ messages: [bot("a", msg)] }), 60, 24);
  const joined = f.buffer.lines().join("\n");
  assert.ok(joined.includes(msg), "the Arabic string appears in its logical order");
  assert.ok(!joined.includes(Array.from(msg).reverse().join("")));
});

test("user messages are right-aligned and assistant messages left-aligned at every matrix size", () => {
  for (const [c, r] of MATRIX) {
    const f = renderFrame(state({ messages: [user("u", "hello there"), bot("a", "hi, how can I help you today?")] }), c, r);
    const lines = f.buffer.lines();
    const L = f.layout;
    const rows = lines.slice(L.viewport.y, L.viewport.y + L.viewport.h);
    const uRow = rows.find((x) => x.includes("hello there"));
    const aRow = rows.find((x) => x.includes("how can I help"));
    assert.ok(uRow && aRow, `${c}x${r}: both messages visible`);
    const uEnd = uRow!.replace(/\s+$/, "").length;
    const uStart = uRow!.length - uRow!.trimStart().length;
    const aStart = aRow!.length - aRow!.trimStart().length;
    assert.ok(uStart > aStart, `${c}x${r}: user starts to the right of the assistant`);
    assert.ok(uEnd >= L.viewport.x + L.contentWidth - 1, `${c}x${r}: user ends at the right edge (${uEnd} vs ${L.viewport.x + L.contentWidth})`);
    assert.ok(aStart <= L.viewport.x + 1, `${c}x${r}: assistant hugs the left edge`);
  }
});

test("no frame draws outside the viewport: every row has exactly `cols` cells; composer is the last region", () => {
  const long = "word ".repeat(300);
  for (const [c, r] of MATRIX) {
    const f = renderFrame(state({ messages: [user("u", long), bot("a", "```ts\n" + "const x = 1; ".repeat(40) + "\n```\n# Title\n- item"), { id: "s", role: "system", content: "something went wrong", status: "completed", level: "error" }], input: "typing here" }), c, r);
    const lines = f.buffer.lines();
    assert.equal(lines.length, r);
    for (const l of lines) assert.ok(textWidth(l) <= c, `${c}x${r}: row wider than terminal`);
    const comp = lines.slice(f.layout.composer.y, f.layout.composer.y + f.layout.composer.h).join("\n");
    assert.ok(comp.includes("typing here"), `${c}x${r}: composer shows the input`);
    assert.equal(f.layout.composer.y + f.layout.composer.h, r, `${c}x${r}: composer at the bottom`);
  }
});

test("empty and whitespace messages render without crashing", () => {
  const f = renderFrame(state({ messages: [user("u", ""), bot("a", "   \n\n  "), bot("b", "", "streaming")] }), 40, 20);
  assert.equal(f.buffer.lines().length, 20);
});

test("header shows only what is known: no connection or model unless supplied", () => {
  const bare = renderFrame(state(), 80, 24).buffer.lines().join("\n");
  assert.ok(bare.includes("NEXDRA") && bare.includes("v0.13.0"));
  assert.ok(!bare.includes("Connected") && !bare.includes("Model:") && !bare.includes("Offline"));
  const full = renderFrame(state({ header: { version: "0.13.0", connected: true, model: "qwen" } }), 80, 24).buffer.lines().join("\n");
  assert.ok(full.includes("Connected") && full.includes("Model: qwen"));
});

test("scrolling: follows the newest by default, PageUp shows older rows, and scroll is clamped", () => {
  const msgs: ChatMessage[] = [];
  for (let i = 0; i < 60; i++) msgs.push(i % 2 ? bot("m" + i, `answer number ${i}`) : user("m" + i, `question number ${i}`));
  const at = (scroll: number) => renderFrame(state({ messages: msgs, scroll }), 80, 24);
  const bottom = at(0);
  assert.ok(bottom.buffer.lines().join("\n").includes("answer number 59"));
  assert.ok(!bottom.buffer.lines().join("\n").includes("question number 0"));
  assert.ok(bottom.maxScroll > 0);
  const top = at(100000);
  assert.equal(top.shownScroll, top.maxScroll, "clamped");
  assert.ok(top.buffer.lines().join("\n").includes("question number 0"));
  assert.ok(!top.buffer.lines().join("\n").includes("answer number 59"));
  assert.ok(top.buffer.lines().join("\n").includes("rows up"), "the status line says the view is scrolled");
});

test("long conversations: the row cache is bounded and a streamed delta re-lays-out only the last message", () => {
  const cache = new RowCache();
  const msgs: ChatMessage[] = [];
  for (let i = 0; i < 3000; i++) msgs.push(bot("m" + i, "some text " + i));
  const s = state({ messages: msgs });
  renderFrame(s, 80, 24, cache);
  assert.ok(cache.size <= RowCache.LIMIT);
  // second frame is served from the cache: count layout calls by spying on content access
  let calls = 0;
  const spy: ChatMessage[] = msgs.slice(-50).map((m) => ({
    ...m,
    get content() {
      calls++;
      return "some text " + m.id;
    },
  }));
  const c2 = new RowCache();
  renderFrame(state({ messages: spy }), 80, 24, c2);
  const first = calls;
  renderFrame(state({ messages: spy }), 80, 24, c2);
  assert.ok(calls - first < first, "cached rows are not re-wrapped");
});

test("streaming appends to the same message and marks it as working until completed", () => {
  const m: ChatMessage = bot("a", "Hel", "streaming");
  let f = renderFrame(state({ messages: [m], generating: true }), 80, 24);
  assert.ok(f.buffer.lines().join("\n").includes("working"));
  m.content += "lo world";
  m.status = "completed";
  f = renderFrame(state({ messages: [m] }), 80, 24);
  const txt = f.buffer.lines().join("\n");
  assert.ok(txt.includes("Hello world"));
  assert.ok(!txt.includes("· working"));
  assert.equal(txt.split("Hello world").length - 1, 1, "the answer appears once");
});

test("composer: placeholder, running notice, long input keeps the cursor visible, newlines shown on one row", () => {
  assert.ok(renderFrame(state(), 80, 24).buffer.lines().join("\n").includes("Ask Nexdra anything"));
  const run = renderFrame(state({ generating: true }), 80, 24);
  assert.ok(run.buffer.lines().join("\n").includes("Ctrl-C cancels"));
  assert.equal(run.cursor, null, "no input cursor while a request runs");
  const long = "a".repeat(200);
  const c = composerLine(long, 200, 30, true);
  assert.ok(textWidth(c.text) <= 30 && c.col < 30);
  const nl = composerLine("one\ntwo", 7, 30, true);
  assert.ok(nl.text.includes("⏎") && !nl.text.includes("\n"));
  const arabic = composerLine("مرحبا", 5, 30, true);
  assert.equal(arabic.col, 5);
});

test("colorless output contains no SGR sequences; colored output does", () => {
  const f = renderFrame(state({ messages: [user("u", "x"), bot("a", "y")] }), 60, 24);
  const plain = f.buffer.diff(null, false);
  assert.ok(!/\x1b\[[0-9;]*m/.test(plain));
  assert.ok(/\x1b\[[0-9;]*m/.test(f.buffer.diff(null, true)));
  assert.equal(colorEnabled({ NO_COLOR: "1", TERM: "xterm" }), false);
  assert.equal(colorEnabled({ TERM: "dumb" }), false);
  assert.equal(colorEnabled({ TERM: "xterm" }), true);
});

test("ASCII fallback uses no box-drawing characters", () => {
  const f = renderFrame(state({ unicode: false, messages: [user("u", "hi"), bot("a", "yo")] }), 80, 24);
  assert.ok(!/[╭╮╰╯│─●○✓✗◉⏎]/.test(f.buffer.lines().join("\n").replace("↑", "")));
});

test("diff output repaints only changed rows", () => {
  const a = renderFrame(state({ messages: [bot("a", "first")] }), 60, 20).buffer;
  const b = renderFrame(state({ messages: [bot("a", "first"), user("u", "second")] }), 60, 20).buffer;
  const full = b.diff(null, false);
  const part = b.diff(a, false);
  assert.ok(part.length < full.length);
  assert.equal(b.diff(b, false), "");
});

test("cell buffer clips: wide characters never straddle the edge; writes outside are ignored", () => {
  const b = new CellBuffer(5, 2);
  assert.equal(b.put(4, 0, "漢"), 0);
  assert.equal(b.put(3, 0, "漢"), 2);
  assert.equal(b.put(-3, 5, "zzz"), 0);
  b.put(0, 1, "abcdefgh");
  assert.equal(b.rowText(1), "abcde");
  assert.equal(fit("abcdef", 4), "abc…");
});

test("fullScreenSupported: refuses non-TTY, TERM=dumb and JSON mode", () => {
  const tty = Object.assign(new PassThrough(), { isTTY: true, columns: 80, rows: 24 });
  const pipe = Object.assign(new PassThrough(), { isTTY: false });
  assert.equal(fullScreenSupported(tty, { TERM: "xterm" }).ok, true);
  assert.equal(fullScreenSupported(pipe, { TERM: "xterm" }).ok, false);
  assert.equal(fullScreenSupported(tty, { TERM: "dumb" }).ok, false);
  assert.equal(fullScreenSupported(tty, { TERM: "xterm" }, true).ok, false);
});

function fakeOut() {
  const o = Object.assign(new PassThrough(), { isTTY: true, columns: 80, rows: 24 });
  let text = "";
  o.on("data", (d) => (text += d.toString()));
  return { o, get text() { return text; } };
}

test("Screen enters the alternate screen and always restores the terminal, including after an exception", async () => {
  const f = fakeOut();
  const s = new Screen(f.o, { TERM: "xterm" });
  await assert.rejects(s.run(() => {}, async () => {
    assert.ok(s.isActive);
    throw new Error("boom");
  }), /boom/);
  await new Promise((r) => setImmediate(r));
  assert.ok(f.text.includes("\x1b[?1049h") && f.text.includes("\x1b[?1049l"), "alternate screen entered and left");
  assert.ok(f.text.endsWith("\x1b[0m\x1b[?2004l\x1b[?25h\x1b[?1007h\x1b[?1049l"), "cursor shown, paste mode off, colors reset on the way out");
  assert.equal(s.isActive, false);
  s.leave(); // idempotent
});

test("Screen redraws fully after a resize and keeps no stale listener after leave", async () => {
  const f = fakeOut();
  const s = new Screen(f.o, { TERM: "xterm" });
  let redraws = 0;
  s.enter(() => redraws++);
  f.o.emit("resize");
  assert.equal(redraws, 1);
  s.leave();
  f.o.emit("resize");
  assert.equal(redraws, 1, "listener removed on leave");
  assert.equal(f.o.listenerCount("resize"), 0);
});


test("completion guard: final text the stream did not carry is shown, text already shown is not repeated", () => {
  assert.equal(missingFinal("", "answer"), "answer");
  assert.equal(missingFinal("answer", "answer"), "");
  assert.equal(missingFinal("thinking...\nanswer", "answer"), "");
  assert.equal(missingFinal("part", "part and the harness notice").trim(), "and the harness notice");
  assert.equal(missingFinal("something else", "[Harness notice: x]").trim(), "[Harness notice: x]");
  assert.equal(missingFinal("shown", "   "), "");
});

import { renderEvent, viewMode } from "../render.ts";
test("view modes: developer adds engine detail, standard stays plain; the guard notice is always shown", () => {
  const ev = (t: string, payload: Record<string, unknown>) => ({ type: "event", event_type: t, payload }) as never;
  const resp = ev("agent.model.responded", { step: 2, finish_reason: "stop", tool_names: [], usage_reported: true });
  assert.equal(renderEvent(resp, "standard"), null);
  assert.match(String(renderEvent(resp, "developer")), /\[dev\] model reply: step 2, finish=stop/);
  assert.match(String(renderEvent(ev("agent.final.synthesized", { outcome: "max_steps" }), "standard")), /no final answer/);
  assert.equal(viewMode({ NEXDRA_VIEW: "Developer" }), "developer");
  assert.equal(viewMode({}), "standard");
});

test("session.started in ACS mode says the permission list is a baseline, not a limit", () => {
  const ev = (p: Record<string, unknown>) => ({ type: "event", event_type: "session.started", payload: p }) as never;
  assert.match(String(renderEvent(ev({ session_id: "s", categories: ["read"], permission_mode: "acs" }))), /permissions: read; starting baseline/);
  assert.match(String(renderEvent(ev({ session_id: "s", categories: ["read"], permission_mode: "traditional" }))), /mode traditional/);
});

import { capabilitiesCommand } from "../repl.ts";
test("/capabilities shows the host's plan and says nothing is granted", () => {
  const out: string[] = [];
  const s = { out: { write: (x: string) => out.push(x) }, err: { write: (x: string) => out.push(x) } } as never;
  const d = { hostCall: (a: string[]) => (a[0] === "acs" && a[1] === "plan" ? { ok: true, line: { mode: "acs", task: "fix x.py", note: "Nothing is granted by this.", items: [{ risk: "YELLOW", capability: "filesystem.write", disposition: "automatic", operation: "create or change files", scope: "x.py", why: "policy" }] }, error: "" } : { ok: false, error: "no" }) } as never;
  capabilitiesCommand(s, d, "fix x.py");
  const t = out.join("");
  assert.match(t, /YELLOW\s+filesystem\.write\s+granted automatically when needed/);
  assert.match(t, /Nothing is granted/);
  out.length = 0;
  capabilitiesCommand(s, d, "  ");
  assert.match(out.join(""), /Usage: \/capabilities/);
});

import { parseKeys } from "../keys.ts";
import { arrowsScroll, isTermux, mouseWanted } from "../ui/screen.ts";
test("mouse: wheel reports scroll, clicks and moves are ignored, and reporting is requested only with NEXDRA_MOUSE=1 and always switched off", async () => {
  assert.deepEqual(parseKeys("\x1b[<64;10;5M").map((k) => k.name), ["wheelup"]);
  assert.deepEqual(parseKeys("\x1b[<65;10;5M").map((k) => k.name), ["wheeldown"]);
  assert.deepEqual(parseKeys("\x1b[<0;10;5M\x1b[<0;10;5m\x1b[<35;1;1M").map((k) => k.name), [], "clicks, releases and moves do nothing");
  const off = fakeOut();
  const s0 = new Screen(off.o, { TERM: "xterm" });
  await s0.run(() => {}, async () => {});
  assert.ok(!off.text.includes("?1000h"), "no mouse capture by default (it would break selecting text)");
  const on = fakeOut();
  const s1 = new Screen(on.o, { TERM: "xterm", NEXDRA_MOUSE: "1" });
  await assert.rejects(s1.run(() => {}, async () => { throw new Error("x"); }));
  await new Promise((r) => setImmediate(r));
  assert.ok(on.text.includes("\x1b[?1000h\x1b[?1006h") && on.text.endsWith("\x1b[?1006l\x1b[?1000l\x1b[0m\x1b[?2004l\x1b[?25h\x1b[?1007h\x1b[?1049l"));
});

import { blocks, diffStyle, renderMessage } from "../ui/messages.ts";
test("diff and code coloring is line-level: + green, - red, @@ accent, comments dim; content is never altered", () => {
  assert.deepEqual(["+a", "-b", "@@ -1 +1 @@", " c", "+++ x", "--- y"].map(diffStyle), ["ok", "err", "accent", "", "", ""]);
  const b = blocks("```diff\n-old\n+new\n```\n```py\n# note\nx = 1\n```", 40);
  assert.deepEqual(b.filter((x) => ["-old", "+new"].includes(x.text)).map((x) => x.style), ["err", "ok"]);
  assert.deepEqual(b.find((x) => x.text === "# note")?.spans, [{ text: "# note", style: "dim" }]);
  const rows = renderMessage({ id: "1", role: "system", content: "@@ -1 +1 @@\n-old\n+new", status: "completed", format: "diff" }, { contentWidth: 40, mode: "standard", userMax: 30 } as never, true);
  assert.deepEqual(rows.map((r) => r.parts[1].style), ["accent", "err", "ok"]);
  assert.deepEqual(rows.map((r) => r.parts[1].text), ["@@ -1 +1 @@", "-old", "+new"]);
});

test("the status row does not show the idle scroll/commands hint", () => {
  for (const [c, r] of [[80, 24], [45, 24], [120, 40]] as const) {
    const t = renderFrame(state({ messages: [user("u", "hello"), bot("a", "hi")] }), c, r).buffer.lines().join("\n");
    assert.ok(!t.includes("PgUp/PgDn") && !t.includes("scroll · /commands"), `no idle hint at ${c}x${r}`);
  }
});

test("Termux: mouse reporting stays OFF by default (it stops a tap from bringing up the keyboard), arrows scroll instead, and both are switchable", async () => {
  assert.ok(isTermux({ TERMUX_VERSION: "0.118.0" }) && isTermux({ PREFIX: "/data/data/com.termux/files/usr" }));
  assert.ok(!isTermux({}) && !isTermux({ PREFIX: "/usr/local" }));
  assert.equal(mouseWanted({ TERMUX_VERSION: "0.118.0" }), false, "no mouse reporting by default, even on Termux");
  assert.equal(mouseWanted({ TERMUX_VERSION: "0.118.0", NEXDRA_MOUSE: "1" }), true);
  assert.equal(mouseWanted({}), false);
  assert.equal(arrowsScroll({ TERMUX_VERSION: "0.118.0" }), true, "on Termux a swipe is a stream of arrow keys: they scroll");
  assert.equal(arrowsScroll({ TERMUX_VERSION: "0.118.0", NEXDRA_ARROWS: "history" }), false);
  assert.equal(arrowsScroll({}), false, "elsewhere arrows walk the history");
  assert.equal(arrowsScroll({ NEXDRA_ARROWS: "scroll" }), true);
  const t = fakeOut();
  const s = new Screen(t.o, { TERM: "xterm", TERMUX_VERSION: "0.118.0" });
  await s.run(() => {}, async () => {});
  assert.ok(!t.text.includes("?1000h"), "the screen does not take the mouse on Termux");
  // with the mouse taken, taps and swipes arrive as these reports: wheel scrolls, taps are ignored and never typed
  assert.deepEqual(parseKeys("\x1b[<64;5;9M\x1b[<64;5;9M\x1b[<65;5;9M").map((k) => k.name), ["wheelup", "wheelup", "wheeldown"]);
  assert.deepEqual(parseKeys("\x1b[<0;5;9M\x1b[<0;5;9m").map((k) => k.name), []);
});
