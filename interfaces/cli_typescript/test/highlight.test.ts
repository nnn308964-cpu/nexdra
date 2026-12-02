import test from "node:test";
import assert from "node:assert/strict";
import { highlightLine, wrapSpans } from "../ui/highlight.ts";
import { blocks, renderMessage } from "../ui/messages.ts";
import { graphemes, graphemeWidth } from "../ui/text_layout.ts";

const hl = (lang: string, line: string, st = { block: false }) => highlightLine(lang, line, st);
const join = (sp: { text: string }[]) => sp.map((x) => x.text).join("");

test("keywords, strings, numbers and comments get their own style; the text is never altered", () => {
  const line = 'let x = 42; // answer "no"';
  const sp = hl("ts", line);
  assert.equal(join(sp), line);
  assert.deepEqual(sp.find((s) => s.text === "let")?.style, "accent");
  assert.equal(sp.find((s) => s.text === "42")?.style, "warn");
  assert.equal(sp[sp.length - 1].style, "dim");
  assert.ok(sp[sp.length - 1].text.includes('"no"'), "a string inside a comment stays a comment");
});
test("strings with escapes, identifiers containing keywords, and digits inside words", () => {
  const sp = hl("js", 'const s = "a\\"b"; letter2 = x1');
  assert.equal(sp.find((s) => s.text.startsWith('"'))?.text, '"a\\"b"');
  assert.equal(sp.find((s) => s.text.includes("letter2"))?.style, "");
  assert.ok(!sp.some((s) => s.style === "warn"), "x1 and letter2 are identifiers, not numbers");
});
test("block comments carry across lines; python/shell use #; sql keywords ignore case", () => {
  const st = { block: false };
  assert.equal(hl("c", "a /* start", st)[1].style, "dim");
  assert.equal(st.block, true);
  assert.deepEqual(hl("c", "still */ int y", st).map((s) => s.style), ["dim", "", "accent", ""]);
  assert.equal(st.block, false);
  assert.equal(hl("py", "x = 1  # note")[hl("py", "x = 1  # note").length - 1].style, "dim");
  assert.equal(hl("sh", 'echo "$#"').find((s) => s.text === "echo")?.style, "accent");
  assert.equal(hl("sql", "SELECT a FROM t -- c")[0].style, "accent");
});
test("an unknown or plain language stays plain, and code in a message keeps its text and width", () => {
  assert.deepEqual(hl("md", "if x"), [{ text: "if x", style: "" }]);
  const b = blocks("```rust\nfn main() { let a = 1; }\n```", 12);
  assert.ok(b.length >= 3 && b.slice(1).every((x) => x.spans), "long code wraps without losing styling");
  assert.equal(b.slice(1).map((x) => x.text).join(""), "fn main() { let a = 1; }");
  const rows = renderMessage({ id: "1", role: "assistant", content: "```rust\nlet a = 1;\n```", status: "completed" }, { contentWidth: 40, mode: "standard", assistantMax: 30, userMax: 30 } as never, true);
  const code = rows.find((r) => r.parts.some((p) => p.style === "accent" && p.text === "let"));
  assert.ok(code, "the keyword is its own coloured part");
  assert.equal(code!.parts.map((p) => p.text).join("").includes("let a = 1;"), true);
});
test("wrapSpans never splits a wide grapheme and keeps spans", () => {
  const rows = wrapSpans([{ text: "ab", style: "ok" }, { text: "字字字", style: "" }], 4, graphemes, graphemeWidth);
  assert.deepEqual(rows.map((r) => r.map((s) => s.text).join("")), ["ab字", "字字"]);
});
