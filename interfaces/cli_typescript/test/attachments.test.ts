import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { attachThreshold, expandAttachments, labelBefore, longPaste, saveAttachment } from "../attachments.ts";
import { readLine } from "../tui.ts";
import { Terminal } from "../tui.ts";
import { fakeTerminal } from "./emulator.ts";

const state = () => mkdtempSync(join(tmpdir(), "nx-att-"));
const env = (v?: string) => (v === undefined ? {} : { NEXDRA_ATTACH_THRESHOLD: v });

test("the threshold is 8,000 characters, configurable, and 'off' disables attachments", () => {
  assert.equal(attachThreshold({}), 8000);
  assert.equal(attachThreshold(env("500")), 500);
  assert.equal(attachThreshold(env("off")), 0);
  assert.equal(attachThreshold(env("12")), 8000, "a nonsense value falls back to the default");
});

test("a short paste is not an attachment, a long one is saved exactly (UTF-8, Arabic, CRLF, no truncation)", () => {
  const s = state();
  assert.equal(longPaste(s, "x".repeat(8000)), null, "exactly the threshold stays text");
  const text = "مرحبا بالعالم\r\n".repeat(900) + "الخاتمة 🙂\n";
  const long = longPaste(s, text);
  assert.ok(long && /^\[attached pasted-content-001\.txt, [\d,]+ chars, [\d.]+ KB\]$/.test(long.value), String(long?.value));
  assert.equal(readFileSync(join(s, "attachments", "pasted-content-001.txt"), "utf8"), text, "byte-for-byte the pasted text");
  const meta = JSON.parse(readFileSync(join(s, "attachments", "pasted-content-001.txt.meta.json"), "utf8"));
  assert.equal(meta.character_count, Array.from(text).length);
  assert.equal(meta.content_type, "text/plain; charset=utf-8");
  assert.equal(meta.source, "clipboard_paste");
  assert.equal(longPaste(undefined, text), null, "without a state folder the text is kept as text, never lost");
});

test("names never collide, the same text is not saved twice, and an existing file is never overwritten", () => {
  const s = state();
  const a = saveAttachment(s, "a".repeat(10));
  const b = saveAttachment(s, "b".repeat(10));
  const again = saveAttachment(s, "a".repeat(10));
  assert.deepEqual([a.name, b.name, again.name], ["pasted-content-001.txt", "pasted-content-002.txt", "pasted-content-001.txt"]);
  writeFileSync(join(s, "attachments", "pasted-content-003.txt"), "the person's own file");
  const c = saveAttachment(s, "c".repeat(10));
  assert.equal(c.name, "pasted-content-004.txt");
  assert.equal(readFileSync(join(s, "attachments", "pasted-content-003.txt"), "utf8"), "the person's own file");
  assert.equal(readdirSync(join(s, "attachments")).filter((f) => !f.endsWith(".meta.json")).length, 4);
});

test("sending replaces each label by a sentence naming the attachment and lists the files; a deleted label sends nothing", () => {
  const s = state();
  const one = longPaste(s, "p".repeat(9000))!;
  const two = longPaste(s, "q".repeat(9000))!;
  const sent = expandAttachments(`Please analyze ${one.value} and ${two.value}.`);
  assert.deepEqual(sent.names, ["pasted-content-001.txt", "pasted-content-002.txt"]);
  assert.match(sent.prompt, /Attachment pasted-content-001\.txt: 9,000 characters, not read yet\. Read it with the read_attachment tool\./);
  assert.ok(!sent.prompt.includes("[attached"), "no label is left in the message");
  assert.ok(!sent.prompt.includes("ppppp"), "the content itself is never put in the message");
  // the label was deleted by the person before sending: nothing is attached
  const three = longPaste(s, "r".repeat(9000))!;
  assert.equal(three.value.length > 10, true);
  assert.deepEqual(expandAttachments("just text").names, []);
  // a label is used once
  assert.deepEqual(expandAttachments(three.value).names, ["pasted-content-003.txt"]);
  assert.deepEqual(expandAttachments(three.value).names, []);
});

test("Backspace removes a whole label (a half-deleted label would reach the message)", () => {
  const s = state();
  const l = longPaste(s, "z".repeat(9000))!;
  const buf = [..."hi ", ...Array.from(l.value)];
  assert.equal(labelBefore(buf, buf.length), Array.from(l.value).length);
  assert.equal(labelBefore(buf, 3), 0, "not at the end of a label");
});

test("in the input line a long paste shows a compact label, is not submitted, and Enter sends the label (not the text)", async () => {
  const s = state();
  const f = fakeTerminal(60);
  const term = new Terminal(f.input, f.output, false);
  const big = "line of text\n".repeat(900);
  const p = readLine(term, { prompt: "nexdra> ", commands: [], longPaste: (t) => longPaste(s, t, {}) });
  await f.type(`\x1b[200~${big}\x1b[201~`);
  const screen = f.screen.lines().join("\n");
  assert.match(screen, /\[attached pasted-content-001\.txt, 11,699 chars/);
  assert.ok(!screen.includes("line of text"), "the text is not in the input line");
  await f.type("\r");
  const r = await p;
  assert.equal(r.kind, "line");
  const line = (r as { text: string }).text;
  assert.match(line, /^\[attached pasted-content-001\.txt/);
  assert.equal(readFileSync(join(s, "attachments", "pasted-content-001.txt"), "utf8"), big.replace(/\n$/, ""), "the saved file is the paste");
});
