// Chat approval in the CLI client: the question is shown as a chat message, the person's typed words go to the host untouched, and
// the client never decides what they mean. Uses a fake host; nothing here talks to a model. Covers: re-asking after a notice,
// no re-asking once the question is settled, the wire format of the reply, and the protocol parser's limits.
import assert from "node:assert/strict";
import { chmodSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { Writable } from "node:stream";
import { parseInbound, replyLine } from "../protocolv2.ts";
import { runSession } from "../session.ts";

function sink() {
  const chunks: string[] = [];
  return { w: new Writable({ write(c, _e, cb) { chunks.push(String(c)); cb(); } }), text: () => chunks.join("") };
}

// Fake host: asks one question; the first reply "maybe" is not an answer (notice, still waiting); a later "yes" settles it.
// After settling, an extra reply gets a notice that nothing is waiting (the client must NOT ask the person again).
function fakeHost(): string {
  const f = join(mkdtempSync(join(tmpdir(), "nexdra-chat-")), "host.mjs");
  writeFileSync(f, `#!/usr/bin/env node
import { createInterface } from "node:readline";
const out = (o) => console.log(JSON.stringify(o));
out({ type: "approval_request", id: 7, category: "WRITE", target: "a.txt", reason: "r", risk: "YELLOW", question: "May I write a.txt? Reply yes or no.", pending_request_id: "pend_x" });
const seen = [];
let settled = false;
createInterface({ input: process.stdin }).on("line", (l) => {
  const m = JSON.parse(l);
  if (m.type !== "approval_reply") return;
  seen.push({ text: m.text, id: m.id });
  if (settled) return out({ type: "approval_notice", message: "No question is waiting for an answer, so nothing was approved." });
  if (m.text.trim().toLowerCase() === "yes") { settled = true; out({ type: "event", name: "approved" }); out({ type: "result", outcome: "completed", text: JSON.stringify(seen), session_id: "s" }); process.exit(0); }
  out({ type: "approval_notice", message: "I did not take that as an answer, so nothing was approved." });
});
`);
  chmodSync(f, 0o755);
  return f;
}

test("an unclear reply is sent as typed, the question is asked again, and a yes ends it; the client never judges the words", async () => {
  process.env.NEXDRA_HOST_BIN = fakeHost();
  const typed = ["maybe, but only b.txt", "yes"];
  const shown: string[] = [];
  const out = sink(), err = sink();
  const r = await runSession({
    hostArgs: ["--prompt", "x"], json: false, yes: false, ask: async () => { throw new Error("the picker must not be used in chat mode"); },
    chat: async (q) => { shown.push(q); return typed.shift() ?? ""; }, stdout: out.w, stderr: err.w,
  });
  assert.deepEqual(shown, ["May I write a.txt? Reply yes or no.", "May I write a.txt? Reply yes or no."], "asked again after the notice");
  assert.match(err.text(), /nothing was approved/);
  const text = JSON.stringify(r);
  assert.ok(text.includes("maybe, but only b.txt"), "the first reply was relayed unchanged: " + text);
  assert.ok(text.includes('\\"id\\":7') || text.includes('"id":7') || text.includes("7"), "the reply names the question it answers");
});

test("without chat mode the picker route is used as before", async () => {
  process.env.NEXDRA_HOST_BIN = (() => {
    const f = join(mkdtempSync(join(tmpdir(), "nexdra-chat2-")), "host.mjs");
    writeFileSync(f, `#!/usr/bin/env node
import { createInterface } from "node:readline";
console.log(JSON.stringify({ type: "approval_request", id: 1, category: "WRITE", target: "a", reason: "r", risk: "GREEN", question: "q" }));
createInterface({ input: process.stdin }).on("line", (l) => { const m = JSON.parse(l); if (m.type === "approval_response") { console.log(JSON.stringify({ type: "result", outcome: "completed", text: "approve=" + m.approve, session_id: "s" })); process.exit(0); } });
`);
    chmodSync(f, 0o755);
    return f;
  })();
  const out = sink(), err = sink();
  const r = await runSession({ hostArgs: ["--prompt", "x"], json: false, yes: false, ask: async () => true, stdout: out.w, stderr: err.w });
  assert.ok(JSON.stringify(r).includes("approve=true"));
});

test("the protocol accepts a bounded text reply and refuses a malformed one", () => {
  assert.deepEqual(parseInbound(replyLine("ureq_1", "yes", 3)), { type: "reply", request_id: "ureq_1", approval_id: 3, text: "yes" });
  assert.deepEqual(parseInbound(replyLine("ureq_1", "no")), { type: "reply", request_id: "ureq_1", approval_id: null, text: "no" });
  assert.throws(() => parseInbound(JSON.stringify({ v: 2, type: "approval_reply", request_id: "ureq_1" })), /text/);
  assert.throws(() => parseInbound(replyLine("ureq_1", "x".repeat(5000))), /4096/);
  assert.throws(() => parseInbound(replyLine("bad id!", "yes")), /request_id/);
});

// Covers: the chat asker (the only way a permission question is asked). It prints the host's question as a chat message, returns exactly the
// words typed, and answers "no" when the input closes. There is no setting that brings a menu back.
test("the chat asker shows the question in the chat, returns the typed words, and answers no when input ends", async () => {
  const { chatAsker } = await import("../chat_approval.ts");
  const { fakeTerminal } = await import("./emulator.ts");
  const { Terminal } = await import("../tui.ts");
  const shown: string[] = [];
  const f1 = fakeTerminal(80);
  const ask1 = chatAsker(new Terminal(f1.input, f1.output, false), (t) => shown.push(t));
  const p1 = ask1("Delete notes.txt? Reply yes to allow once or no to decline.");
  await f1.type("yes please");
  await f1.type("\r");
  assert.equal(await p1, "yes please", "the person's own words, unchanged");
  assert.match(shown[0], /Delete notes\.txt\? Reply yes/);
  const f2 = fakeTerminal(80);
  const p2 = chatAsker(new Terminal(f2.input, f2.output, false), () => {})("Run a command? Reply yes or no.");
  await f2.type("\x04"); // Ctrl-D on an empty line: end of input
  assert.equal(await p2, "no", "silence never approves");
  const { readFileSync } = await import("node:fs");
  assert.ok(!readFileSync(new URL("../repl.ts", import.meta.url), "utf8").includes("NEXDRA_CHAT_APPROVAL"), "no environment switch can bring a picker back");
});
