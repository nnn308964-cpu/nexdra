import { test } from "node:test";
import assert from "node:assert/strict";
import { parseKeys, scrollBursts, SCROLL_BURST } from "../keys.ts";

const UP = "\x1b[A";
const DOWN = "\x1b[B";
const names = (s: string) => parseKeys(s).map((k) => k.name);

test("a touch swipe (a burst of Up or Down arrows in one read) becomes wheel events, never history keys", () => {
  assert.deepEqual(names(UP.repeat(5)), Array(5).fill("wheelup"));
  assert.deepEqual(names(DOWN.repeat(4)), Array(4).fill("wheeldown"));
  assert.deepEqual(names(UP.repeat(SCROLL_BURST)), Array(SCROLL_BURST).fill("wheelup"));
});

test("a physical Up or Down key press still navigates the history (one or two per read)", () => {
  assert.deepEqual(names(UP), ["up"]);
  assert.deepEqual(names(DOWN), ["down"]);
  assert.deepEqual(names(UP + UP), ["up", "up"]);
  assert.deepEqual(names(UP + DOWN + UP), ["up", "down", "up"]);
});

test("keyboard history and touch scrolling in the same session do not disturb each other", () => {
  const seq = [...names(UP), ...names(UP.repeat(6)), ...names("hello"), ...names(DOWN)];
  assert.deepEqual(seq.slice(0, 1), ["up"]);
  assert.deepEqual(seq.slice(1, 7), Array(6).fill("wheelup"));
  assert.deepEqual(seq.slice(-1), ["down"]);
  assert.equal(seq.filter((n) => n === "char").length, 5, "typed text is untouched");
});

test("a burst between other keys is recognised on its own; text and Enter are never swallowed", () => {
  assert.deepEqual(scrollBursts([{ name: "char", text: "a" }, ...Array(3).fill({ name: "up" }), { name: "enter" }]).map((k) => k.name), ["char", "wheelup", "wheelup", "wheelup", "enter"]);
});

test("pasting never submits: text with a newline in one read is a paste, a lone Enter is a key press", () => {
  assert.deepEqual(parseKeys("hello world\n").map((k) => k.name), ["paste"]);
  assert.equal(parseKeys("hello world\n")[0].text, "hello world", "the trailing newline is not part of the text");
  assert.deepEqual(parseKeys("one\ntwo\nthree").map((k) => k.name), ["paste"]);
  assert.equal(parseKeys("one\ntwo\nthree")[0].text, "one\ntwo\nthree", "inner newlines are kept");
  assert.deepEqual(parseKeys("مرحبا بالعالم\n").map((k) => k.name), ["paste"], "Arabic text");
  assert.deepEqual(parseKeys("\r").map((k) => k.name), ["enter"]);
  assert.deepEqual(parseKeys("\r\n").map((k) => k.name), ["enter"]);
  assert.deepEqual(parseKeys("a").map((k) => k.name), ["char"]);
  assert.deepEqual(parseKeys("\x1b[200~line1\nline2\n\x1b[201~").map((k) => k.name), ["paste"]);
});
