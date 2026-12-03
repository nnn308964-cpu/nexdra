// Widget tests against a terminal emulator (see emulator.ts). These show what is drawn on an emulated VT; they do
// not replace trying it in a real terminal (listed in docs/FEATURES.md).
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseKeys } from "../keys.ts";
import { filterCommands, menuActive, windowOf } from "../menu.ts";
import { Terminal, describeChunk, pick, readLine, readSecret, type LineResult } from "../tui.ts";
import { fakeTerminal } from "./emulator.ts";

const UP = "\x1b[A";
const DOWN = "\x1b[B";
const LEFT = "\x1b[D";
const CMDS = [
  { name: "/help", description: "Show commands" },
  { name: "/model", description: "Show or choose the model" },
  { name: "/models", description: "List a provider's models" },
  { name: "/provider", description: "Add a provider", takesArgs: true },
  { name: "/exit", description: "Quit" },
];

function setup(cols = 60) {
  const f = fakeTerminal(cols);
  const term = new Terminal(f.input, f.output, false);
  return { ...f, term };
}

test("parseKeys decodes arrows, editing keys and text, and drops unknown escape sequences", () => {
  assert.deepEqual(parseKeys(UP + DOWN).map((k) => k.name), ["up", "down"]);
  assert.deepEqual(parseKeys("\x1b[3~\x1b[H\x1bOF").map((k) => k.name), ["delete", "home", "end"]);
  assert.deepEqual(parseKeys("\x1b").map((k) => k.name), ["escape"]);
  assert.deepEqual(parseKeys("a\x7f\r\t\x03").map((k) => k.name), ["char", "backspace", "enter", "tab", "ctrl-c"]);
  assert.deepEqual(parseKeys("\x1b[1;5Z").map((k) => k.name), [], "unknown sequences must not leak text");
  assert.equal(parseKeys("héé🙂").length, 4);
  assert.deepEqual(parseKeys("\r\n").map((k) => k.name), ["enter"]);
});

test("filterCommands ranks exact, prefix, then substring; menuActive only for the command word", () => {
  assert.deepEqual(filterCommands(CMDS, "/model").map((c) => c.name), ["/model", "/models"]);
  assert.deepEqual(filterCommands(CMDS, "/mod").map((c) => c.name), ["/model", "/models"]);
  assert.deepEqual(filterCommands(CMDS, "/x").map((c) => c.name), ["/exit"]);
  assert.equal(filterCommands(CMDS, "/").length, CMDS.length);
  assert.equal(filterCommands(CMDS, "/zzz").length, 0);
  assert.equal(menuActive("/"), true);
  assert.equal(menuActive("/mo"), true);
  assert.equal(menuActive("/model "), false);
  assert.equal(menuActive("hello /x"), false);
  assert.deepEqual(windowOf(20, 0, 4), { start: 0, end: 4 });
  assert.deepEqual(windowOf(20, 19, 4), { start: 16, end: 20 });
  assert.deepEqual(windowOf(3, 2, 4), { start: 0, end: 3 });
});

test("typing / opens the menu, filters live, Down highlights, Enter inserts it, a second Enter submits it, and the screen is left clean", async () => {
  const t = setup();
  const p = readLine(t.term, { prompt: "nexdra> ", commands: CMDS });
  await t.type("/");
  let l = t.screen.lines();
  assert.equal(l[0], "nexdra> /");
  assert.ok(l[1].startsWith("> /help"), l.join("|"));
  assert.equal(l.filter((x) => /^[> ] \//.test(x)).length, 5, "all five test commands fit in the six visible rows");
  assert.ok(l.some((x) => x.includes("COMMANDS 1-5 / 5") && x.includes("Enter select")), l.join("|"));
  await t.type("m");
  await t.type("o");
  l = t.screen.lines();
  assert.equal(l[0], "nexdra> /mo");
  assert.deepEqual(l.filter((x) => /^[> ] \//.test(x)).map((x) => x.slice(2).split(/\s+/)[0]), ["/model", "/models"]);
  assert.ok(!l.join("\n").includes("/help"), "filtered-out commands must disappear from the screen");
  assert.deepEqual([t.screen.r, t.screen.c], [0, "nexdra> /mo".length], "cursor returns to the input position");
  await t.type(DOWN);
  l = t.screen.lines();
  assert.ok(l.find((x) => x.startsWith("> "))!.includes("/models"));
  await t.type("\r"); // first Enter: inserts, does not submit
  assert.deepEqual(t.screen.lines(), ["nexdra> /models"], "menu closed, command waits in the input line");
  await t.type("\r"); // second Enter: submits
  const r = (await p) as LineResult;
  assert.deepEqual(r, { kind: "line", text: "/models" });
  assert.deepEqual(t.screen.lines(), ["nexdra> /models"], "menu fully erased after Enter");
  assert.equal(t.input.rawModes.at(-1), false, "raw mode restored");
});

test("Up wraps to the last match; Backspace widens the filter; typing a space closes the menu", async () => {
  const t = setup();
  const p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type("/mod");
  await t.type(UP);
  assert.ok(t.screen.lines().find((x) => x.startsWith("> /"))!.includes("/models") || t.screen.lines().some((x) => x.startsWith("> /models")));
  await t.type("\x7f\x7f\x7f");
  assert.equal(t.screen.lines()[0], "> /");
  assert.equal(t.screen.lines().slice(1).filter((x) => /^[> ] \//.test(x)).length, 5);
  await t.type("model ");
  assert.deepEqual(t.screen.lines(), ["> /model"], "no menu while arguments are typed");
  await t.type("x\r");
  assert.deepEqual(await p, { kind: "line", text: "/model x" });
});

test("Tab completes; Esc closes the menu; commands with arguments are completed instead of run", async () => {
  const t = setup();
  const p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type("/he");
  await t.type("\t");
  assert.equal(t.screen.lines()[0], "> /help");
  await t.type("\x1b");
  assert.deepEqual(t.screen.lines(), ["> /help"], "Esc hides the menu");
  await t.type("\x7f\x7f\x7f\x7f");
  assert.ok(t.screen.lines().length > 1, "editing reopens it");
  await t.type("prov");
  await t.type("\r"); // /provider takes args: completes to "/provider ", does not run
  assert.equal(t.screen.lines()[0], "> /provider");
  await t.type("add\r");
  assert.deepEqual(await p, { kind: "line", text: "/provider add" });
});

test("with no match the menu says so and Enter submits what was typed", async () => {
  const t = setup();
  const p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type("/zzz");
  assert.ok(t.screen.lines().some((x) => x.includes("no matching command")));
  await t.type("\r");
  assert.deepEqual(await p, { kind: "line", text: "/zzz" });
  assert.deepEqual(t.screen.lines(), ["> /zzz"]);
});

test("plain lines, cursor editing, history, Ctrl-C and Ctrl-D", async () => {
  const t = setup();
  const history = ["first", "second"];
  let p = readLine(t.term, { prompt: "> ", commands: CMDS, history });
  await t.type("helo");
  await t.type(LEFT + "l");
  assert.equal(t.screen.lines()[0], "> hello");
  assert.deepEqual([t.screen.r, t.screen.c], [0, 2 + 4], "cursor sits after the inserted character");
  await t.type("\r");
  assert.deepEqual(await p, { kind: "line", text: "hello" });

  p = readLine(t.term, { prompt: "> ", commands: CMDS, history });
  await t.type(UP + UP);
  assert.equal(t.screen.lines().at(-1), "> first");
  await t.type(DOWN);
  assert.equal(t.screen.lines().at(-1), "> second");
  await t.type("\x03"); // clears the text
  assert.equal(t.screen.lines().at(-1), ">");
  await t.type("\x03"); // empty line: interrupt
  assert.deepEqual(await p, { kind: "interrupt" });

  p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type("\x04");
  assert.deepEqual(await p, { kind: "eof" });
});

test("long lines that wrap, with a menu, repaint without residue", async () => {
  const t = setup(24);
  const p = readLine(t.term, { prompt: "nexdra> ", commands: CMDS });
  await t.type("/" + "x".repeat(30)); // wraps onto a second row, no matches
  await t.type("\x7f".repeat(30));
  assert.equal(t.screen.lines()[0], "nexdra> /");
  assert.ok(t.screen.lines().length > 1);
  await t.type("\x7f");
  assert.deepEqual(t.screen.lines(), ["nexdra>"]);
  await t.type("a".repeat(16)); // exactly fills the row (8 + 16 = 24)
  await t.type("b");
  assert.deepEqual(t.screen.lines(), ["nexdra> " + "a".repeat(16), "b"]);
  await t.type("\x7f\x7f");
  assert.deepEqual(t.screen.lines(), ["nexdra> " + "a".repeat(15)]);
  await t.type("\r");
  await p;
  assert.deepEqual(t.screen.lines(), ["nexdra> " + "a".repeat(15)]);
});

test("pick filters as you type and returns the chosen value; Esc cancels", async () => {
  const t = setup();
  const items = [
    { label: "gemini-2.5-flash", description: "fast", value: 1 },
    { label: "gemini-2.5-pro", description: "strong", value: 2 },
    { label: "llama-3", description: "open", value: 3 },
  ];
  let p = pick(t.term, "Model:", items);
  assert.equal(t.screen.lines().filter((x) => /gemini|llama/.test(x)).length, 3);
  await t.type("gem");
  assert.ok(!t.screen.lines().join("\n").includes("llama"));
  await t.type(DOWN);
  await t.type("\r");
  assert.equal(await p, 2);
  assert.deepEqual(t.screen.lines(), ["Model: gemini-2.5-pro"]);
  p = pick(t.term, "Model:", items);
  await t.type("zzz");
  assert.ok(t.screen.lines().join("\n").includes("nothing matches"));
  await t.type("\r");
  await t.type("\x1b");
  assert.equal(await p, null);
});

test("readSecret never shows the secret and returns it; Esc cancels", async () => {
  const t = setup();
  let p = readSecret(t.term, "API key: ");
  await t.type("sk-SECRET-123");
  await t.type("\x7f");
  await t.type("\r");
  assert.equal(await p, "sk-SECRET-12");
  assert.ok(!t.raw.join("").includes("SECRET"), "the key must never be written to the terminal");
  assert.deepEqual(t.screen.lines(), ["API key:", "(hidden, 12 characters received)"]);
  p = readSecret(t.term, "API key: ");
  await t.type("abc\x1b");
  assert.equal(await p, null);
});

// ---- secret input (the /provider "Paste the key" prompt), including Android/Termux behaviour ----
const KEY = "sk-or-v1-" + "0123456789abcdef".repeat(4) + "XYZ"; // 76 characters, as long as a real OpenRouter key
const PROMPT = "Paste the key (it will not be shown): ";

test("secret: a key typed one character per read is kept whole, and a narrow terminal never stacks lines", async () => {
  const t = setup(40); // phone width: the old one-line prompt + counter wrapped here
  const p = readSecret(t.term, PROMPT);
  for (const c of KEY) await t.type(c);
  assert.ok(t.screen.lines().length <= 3, `repainting must not stack lines: ${JSON.stringify(t.screen.lines())}`);
  await t.type("\r");
  assert.equal(await p, KEY);
  assert.ok(!t.raw.join("").includes(KEY.slice(0, 12)) && !t.raw.join("").includes("0123456789"), "no part of the key is ever drawn");
});

test("secret: a paste arriving in one read, with and without bracketed-paste markers, is kept exactly", async () => {
  for (const wrap of [(x: string) => x, (x: string) => "\x1b[200~" + x + "\x1b[201~"]) {
    const t = setup(40);
    const p = readSecret(t.term, PROMPT);
    await t.type(wrap(KEY));
    await t.type("\r");
    assert.equal(await p, KEY);
  }
});

test("secret: a paste with a trailing newline or several lines becomes one line, not several submissions", async () => {
  let t = setup();
  let p = readSecret(t.term, PROMPT);
  await t.type(KEY + "\n"); // unbracketed, newline at the end: that newline is Enter
  assert.equal(await p, KEY);
  t = setup();
  p = readSecret(t.term, PROMPT);
  await t.type("abc\ndef\nghi"); // unbracketed multi-line: a paste, line breaks dropped
  await t.type("\r");
  assert.equal(await p, "abcdefghi");
  t = setup();
  p = readSecret(t.term, PROMPT);
  await t.type("\x1b[200~abc\r\ndef\x1b[201~\r");
  assert.equal(await p, "abcdef");
});

test("secret: bracketed-paste markers split between reads are neither Escape nor text (Termux pty reads)", async () => {
  const t = setup(40);
  const p = readSecret(t.term, PROMPT);
  // written back to back, as a pty delivers them (t.type waits for a lone Escape, which is a different situation)
  for (const part of ["\x1b", "[20", "0~", KEY.slice(0, 30), KEY.slice(30), "\x1b", "[201", "~", "\r"]) {
    (t.input as unknown as import("node:stream").PassThrough).write(part);
    await new Promise((r) => setImmediate(r));
  }
  assert.equal(await p, KEY, "a split marker must not cancel the prompt or leak '[200~' into the key");
});

test("secret: a lone Escape still cancels (after the short wait), arrows and unknown sequences are ignored", async () => {
  let t = setup();
  let p = readSecret(t.term, PROMPT);
  await t.type("ab\x1b[Dc\x1b[3~\x1b[1;5Zd\r");
  assert.equal(await p, "abcd");
  t = setup();
  p = readSecret(t.term, PROMPT);
  await t.type("abc");
  await t.type("\x1b");
  assert.equal(await p, null);
});

test("secret: Backspace, Ctrl-U and typing after deleting behave; Backspace on empty input is harmless", async () => {
  const t = setup();
  const p = readSecret(t.term, PROMPT);
  await t.type("\x7f\x7fabcd\x7f\x7fXY");
  assert.ok(t.screen.lines().some((l) => l.includes("[4 characters]")));
  await t.type("\x15");
  await t.type("new\b\x7fkey\r");
  assert.equal(await p, "nkey");
});

test("secret: long keys are not truncated (5000 characters in 997-character reads)", async () => {
  const t = setup(40);
  const long = "k".repeat(2500) + "é🙂" + "z".repeat(2497);
  const p = readSecret(t.term, PROMPT);
  const cs = Array.from(long);
  for (let i = 0; i < cs.length; i += 997) await t.type(cs.slice(i, i + 997).join(""));
  await t.type("\r");
  assert.equal(await p, long);
});

test("secret: empty input returns an empty string, Ctrl-C and Ctrl-D cancel", async () => {
  let t = setup();
  let p = readSecret(t.term, PROMPT);
  await t.type("\r");
  assert.equal(await p, "");
  for (const key of ["\x03", "\x04"]) {
    t = setup();
    p = readSecret(t.term, PROMPT);
    await t.type("secret" + key);
    assert.equal(await p, null);
    assert.ok(t.screen.lines().join("\n").includes("(cancelled)"));
    assert.ok(!t.raw.join("").includes("secret"));
  }
});

test("secret: terminal state is restored after success, cancellation and end of input", async () => {
  for (const how of ["\r", "\x03", "END"]) {
    const t = setup();
    const modes: boolean[] = [];
    (t.input as unknown as { setRawMode: (on: boolean) => void }).setRawMode = (on) => void modes.push(on);
    const p = readSecret(t.term, PROMPT);
    await t.type("abc");
    if (how === "END") (t.input as unknown as import("node:stream").PassThrough).end();
    else await t.type(how);
    await p;
    assert.deepEqual(modes, [true, false], `raw mode on, then restored (${JSON.stringify(how)})`);
    const raw = t.raw.join("");
    assert.ok(raw.lastIndexOf("\x1b[?2004l") > raw.lastIndexOf("\x1b[?2004h"), "bracketed paste is switched off again");
    assert.equal(t.input.listenerCount("data"), 0, "no input listener is left behind");
  }
});

test("secret: the secret is not in the input diagnostics, which record only counts and control bytes", async () => {
  const { mkdtempSync, readFileSync, rmSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dir = mkdtempSync(join(tmpdir(), "nx-diag-"));
  const written: string[] = [];
  const orig = process.stderr.write.bind(process.stderr);
  process.env.NEXDRA_INPUT_DEBUG = "1";
  process.env.NEXDRA_CONFIG_DIR = dir;
  (process.stderr as unknown as { write: (s: string) => boolean }).write = (s: string) => (written.push(String(s)), true);
  let log = "";
  try {
    const t = setup();
    const p = readSecret(t.term, PROMPT);
    await t.type("sk-TOPSECRET\x7f\r");
    assert.equal(await p, "sk-TOPSECRE");
    log = readFileSync(join(dir, "logs", "input-debug.log"), "utf8");
  } finally {
    delete process.env.NEXDRA_INPUT_DEBUG;
    delete process.env.NEXDRA_CONFIG_DIR;
    (process.stderr as unknown as { write: typeof orig }).write = orig;
    rmSync(dir, { recursive: true, force: true });
  }
  assert.equal(written.join(""), "", "nothing reaches the terminal");
  assert.ok(log.includes("0x7f") && log.includes("text*12"), log);
  assert.ok(!log.includes("TOPSECRET") && !log.includes("sk-"), "diagnostics never contain typed text");
  assert.ok(describeChunk("ab\x1b[200~").includes("0x1b"));
});

test("end of input resolves instead of hanging", async () => {
  const t = setup();
  const p = readLine(t.term, { prompt: "> ", commands: CMDS });
  (t.input as unknown as import("node:stream").PassThrough).end();
  assert.deepEqual(await p, { kind: "eof" });
});

const PS = "\x1b[200~";
const PE = "\x1b[201~";
const TASK = "Build a TaskFlow app.\nRequirements:\n- SQLite\n- Arabic titles: مهمة\n\nDocs: README and DESIGN.";

test("a bracketed multi-line paste is ONE unit: it is not submitted line by line and arrives intact", async () => {
  const t = setup();
  const p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type(PS + TASK + PE);
  assert.deepEqual(t.screen.lines(), [`> [pasted 6 lines, ${Array.from(TASK).length} characters]`], "shown as a label, nothing submitted yet");
  await t.type(" please\r");
  assert.deepEqual(await p, { kind: "line", text: TASK + " please" });
  assert.ok(String(t.raw.join("")).includes("\x1b[?2004h") && t.raw.join("").includes("\x1b[?2004l"), "bracketed paste is switched on and restored");
});

test("a paste split across several reads is still one paste", async () => {
  const t = setup();
  const p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type(PS + "line one\nline ");
  await t.type("two\nline three\n");
  await t.type(PE);
  await t.type("\r");
  assert.deepEqual(await p, { kind: "line", text: "line one\nline two\nline three" });
});

test("without bracketed paste, several lines in one read are still treated as a paste, but a lone Enter is Enter", async () => {
  const t = setup();
  let p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type("first\nsecond\nthird");
  assert.ok(t.screen.lines()[0].includes("[pasted 3 lines"));
  await t.type("\r");
  assert.deepEqual(await p, { kind: "line", text: "first\nsecond\nthird" });
  p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type("typed\r");
  assert.deepEqual(await p, { kind: "line", text: "typed" });
});

test("a paste is deleted as a whole, recalled from history as one unit, and does not open the command menu", async () => {
  const t = setup();
  let p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type(PS + "/help\nmore" + PE);
  assert.ok(t.screen.lines().length === 1, "no menu for pasted text");
  await t.type("\x7f");
  assert.deepEqual(t.screen.lines(), [">"]);
  await t.type(PS + "a\nb" + PE + "\r");
  const first = (await p) as { kind: "line"; text: string };
  p = readLine(t.term, { prompt: "> ", commands: CMDS, history: [first.text] });
  await t.type(UP);
  assert.ok(t.screen.lines().at(-1)!.includes("[pasted 2 lines"));
  await t.type("\r");
  assert.deepEqual(await p, { kind: "line", text: "a\nb" });
});

test("a pasted key containing line breaks is cleaned and still hidden", async () => {
  const t = setup();
  const p = readSecret(t.term, "API key: ");
  await t.type(PS + "sk-abc\n" + PE + "\r");
  assert.equal(await p, "sk-abc");
  assert.ok(!t.raw.join("").includes("sk-abc"));
});

test("wide characters take two columns: the cursor and wrapping stay correct", async () => {
  const t = setup(20);
  const p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type("你好ab");
  assert.equal(t.screen.lines()[0], "> 你好ab");
  assert.equal(t.screen.c, 2 + 4 + 2, "cursor column counts the two wide characters as 4 columns");
  await t.type("\r");
  await p;
});

test("debug mode writes diagnostics to a file, never to the terminal, so typing never adds prompt lines", async () => {
  const { mkdtempSync, readFileSync, rmSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dir = mkdtempSync(join(tmpdir(), "nx-diag-"));
  const prevDbg = process.env.NEXDRA_INPUT_DEBUG;
  const prevCfg = process.env.NEXDRA_CONFIG_DIR;
  const realErr = process.stderr.write.bind(process.stderr);
  let errBytes = 0;
  process.env.NEXDRA_INPUT_DEBUG = "1";
  process.env.NEXDRA_CONFIG_DIR = dir;
  (process.stderr as { write: unknown }).write = (c: unknown) => ((errBytes += String(c).length), true);
  try {
    const t = setup(40);
    const p = readLine(t.term, { prompt: "nexdra> ", commands: CMDS });
    for (const ch of "ab") await t.type(ch);
    await t.type("\x7f");
    assert.deepEqual(t.screen.lines(), ["nexdra> a"], "one prompt line only");
    await t.type("\r");
    await p;
    assert.equal(errBytes, 0, "nothing is written to stderr (the terminal)");
    const log = readFileSync(join(dir, "logs", "input-debug.log"), "utf8");
    assert.match(log, /"cat":"input"/);
    assert.ok(!log.includes('"ab"') && !/text":"/.test(log), "the log holds categories, never the typed text");
  } finally {
    (process.stderr as { write: unknown }).write = realErr;
    if (prevDbg === undefined) delete process.env.NEXDRA_INPUT_DEBUG; else process.env.NEXDRA_INPUT_DEBUG = prevDbg;
    if (prevCfg === undefined) delete process.env.NEXDRA_CONFIG_DIR; else process.env.NEXDRA_CONFIG_DIR = prevCfg;
    rmSync(dir, { recursive: true, force: true });
  }
});

test("Arabic, English and mixed input edit one line in place, including Backspace past a combining mark", async () => {
  const t = setup(30);
  const p = readLine(t.term, { prompt: "nexdra> ", commands: [] });
  for (const ch of "وزيمم B Bay") await t.type(ch);
  assert.deepEqual(t.screen.lines(), ["nexdra> وزيمم B Bay"]);
  for (let i = 0; i < 5; i++) await t.type("\x7f");
  assert.deepEqual(t.screen.lines(), ["nexdra> وزيمم"]);
  for (const ch of "سَ") await t.type(ch); // letter + combining fatha (width 0)
  assert.deepEqual([t.screen.r, t.screen.c], [0, "nexdra> ".length + 7], "cursor counts the mark as zero columns");
  for (let i = 0; i < 20; i++) await t.type("\x7f");
  assert.deepEqual(t.screen.lines(), ["nexdra>"]);
  await t.type("\r");
  assert.deepEqual(await p, { kind: "line", text: "" });
});

test("the menu shows a window of six that scrolls with Down/Up, keeps the highlight and shows the position", async () => {
  const many = Array.from({ length: 10 }, (_, i) => ({ name: `/c${i}`, description: `d${i}` }));
  const t = setup();
  const p = readLine(t.term, { prompt: "> ", commands: many });
  await t.type("/");
  const rows = () => t.screen.lines().filter((x) => /^[> ] \/c/.test(x));
  assert.equal(rows().length, 6);
  for (let i = 0; i < 4; i++) await t.type(DOWN);
  assert.deepEqual(rows().map((x) => x.slice(2).split(/\s+/)[0]), ["/c1", "/c2", "/c3", "/c4", "/c5", "/c6"]);
  assert.ok(rows().find((x) => x.startsWith("> "))!.includes("/c4"));
  assert.ok(t.screen.lines().some((x) => x.includes("COMMANDS 2-7 / 10")));
  assert.equal(new Set(rows().map((x) => x.slice(2).split(/\s+/)[0])).size, 6, "no duplicate rows");
  await t.type(UP);
  assert.ok(rows().find((x) => x.startsWith("> "))!.includes("/c3"));
  await t.type("\r"); // insert
  await t.type("\r"); // submit
  assert.deepEqual(await p, { kind: "line", text: "/c3" });
});

test("Esc closes the menu without submitting anything", async () => {
  const t = setup();
  const p = readLine(t.term, { prompt: "> ", commands: CMDS });
  await t.type("/m");
  await t.type("\x1b");
  assert.deepEqual(t.screen.lines(), ["> /m"]);
  await t.type("\r");
  assert.deepEqual(await p, { kind: "line", text: "/m" });
});
