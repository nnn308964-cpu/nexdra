// Live status line, notices, and the "continue the failed session" arguments (Request A, 0.6.6).
// Uses a fake host script; nothing here talks to a model.
import assert from "node:assert/strict";
import { chmodSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { Writable } from "node:stream";
import { CONTINUE_PROMPT, nextArgs, offerFor } from "../offers.ts";
import { runSession, statusAfterSeconds, waitingText } from "../session.ts";

function sink() {
  const chunks: string[] = [];
  const w = new Writable({ write(c, _e, cb) { chunks.push(String(c)); cb(); } });
  return { w, text: () => chunks.join("") };
}

function fakeHost(lines: { line: object; wait: number }[]): string {
  const dir = mkdtempSync(join(tmpdir(), "nexdra-fake-"));
  const f = join(dir, "host.mjs");
  writeFileSync(f, `#!/usr/bin/env node
const lines = ${JSON.stringify(lines)};
(async () => { for (const l of lines) { await new Promise((r) => setTimeout(r, l.wait)); console.log(JSON.stringify(l.line)); } })();
`);
  chmodSync(f, 0o755);
  return f;
}

const base = { hostArgs: ["--prompt", "x"], json: false, yes: false, ask: async () => false as const };

test("a silent wait shows a live status line, clears it when data arrives, and never writes over streamed text", async () => {
  process.env.NEXDRA_HOST_BIN = fakeHost([
    { line: { type: "delta", text: "partial" }, wait: 10 },
    { line: { type: "delta", text: " more\n" }, wait: 2600 },
    { line: { type: "result", outcome: "completed", text: "done", session_id: "s1" }, wait: 10 },
  ]);
  const out = sink(), err = sink();
  await runSession({ ...base, stdout: out.w, stderr: err.w, statusAfter: 1 });
  assert.ok(err.text().includes(waitingText(1)), err.text());
  assert.match(err.text(), /last data [12]s ago/);
  assert.ok(err.text().includes("\x1b[2K"), "the line is cleared");
  assert.ok(out.text().startsWith("partial\n more"), "the wait started on a fresh line: " + JSON.stringify(out.text()));
});

test("no status line without statusAfter or with --json", async () => {
  process.env.NEXDRA_HOST_BIN = fakeHost([{ line: { type: "result", outcome: "completed", text: "ok" }, wait: 1500 }]);
  for (const extra of [{}, { json: true, statusAfter: 1 }]) {
    const out = sink(), err = sink();
    await runSession({ ...base, ...extra, stdout: out.w, stderr: err.w });
    assert.ok(!err.text().includes("Waiting for the model"), JSON.stringify(extra));
  }
});

test("a heartbeat (progress) keeps the status line away and a notice is shown on its own line", async () => {
  process.env.NEXDRA_HOST_BIN = fakeHost([
    { line: { type: "progress", chunks: 1 }, wait: 700 },
    { line: { type: "progress", chunks: 2 }, wait: 700 },
    { line: { type: "notice", text: "The connection dropped; continuing from the text already received." }, wait: 10 },
    { line: { type: "result", outcome: "completed", text: "ok" }, wait: 10 },
  ]);
  const out = sink(), err = sink();
  await runSession({ ...base, stdout: out.w, stderr: err.w, statusAfter: 1 });
  assert.ok(!err.text().includes("Waiting for the model"));
  assert.ok(err.text().includes("continuing from the text already received."));
});

test("statusAfterSeconds reads network show and stays off when it cannot", () => {
  assert.equal(statusAfterSeconds({ ok: true, line: { type: "network", settings: { status_after_s: 3 } } }), 3);
  assert.equal(statusAfterSeconds({ ok: false, line: null }), undefined);
  assert.equal(statusAfterSeconds({ ok: true, line: { type: "network", settings: {} } }), undefined);
});

test("continuing a failed session resumes ITS id with the continue prompt, so tool results are kept; no_plan keeps the original request", () => {
  const orig = ["--prompt", "fix the bug", "--resume", "old", "--workspace", "/w"];
  const failed = { type: "result", outcome: "failed", offer: "network", detail: "reset", session_id: "failedid" };
  const offer = offerFor(failed, [])!;
  assert.equal(offer.choices[0].resume, true);
  const a = nextArgs(orig, offer.choices[0], failed);
  assert.deepEqual(a, ["--prompt", CONTINUE_PROMPT, "--resume", "failedid", "--workspace", "/w"]);
  const ns = nextArgs(a, offer.choices[1], { ...failed, session_id: "second" });
  assert.ok(ns.includes("--no-stream") && ns[ns.indexOf("--resume") + 1] === "second");
  const np = { type: "result", outcome: "failed", offer: "no_plan", session_id: "failedid" };
  const b = nextArgs(orig, offerFor(np, [])!.choices[0], np);
  assert.deepEqual(b, [...orig, "--no-plan"]);
  // no resume flag in the original: one is added
  assert.deepEqual(nextArgs(["--prompt", "p"], offer.choices[0], failed), ["--prompt", CONTINUE_PROMPT, "--resume", "failedid"]);
});

test("a question from the model is shown, answered through the callback, and the answer goes back to the host", async () => {
  const dir = mkdtempSync(join(tmpdir(), "nexdra-fake-"));
  const f = join(dir, "host.mjs");
  writeFileSync(f, `#!/usr/bin/env node
import { createInterface } from "node:readline";
console.log(JSON.stringify({ type: "question_request", id: 7, question: "Which?", options: ["a", "b"] }));
createInterface({ input: process.stdin }).on("line", (l) => {
  const v = JSON.parse(l);
  if (v.type === "question_response") { console.log(JSON.stringify({ type: "result", outcome: "completed", final_text: "got:" + v.id + ":" + v.answers.join(",") })); process.exit(0); }
});
`);
  chmodSync(f, 0o755);
  process.env.NEXDRA_HOST_BIN = f;
  const out = sink(), err = sink();
  const r = await runSession({ ...base, question: async (l) => [String((l.options as string[])[1])], stdout: out.w, stderr: err.w });
  assert.equal(r.code, 0);
  assert.match(out.text(), /got:7:b/);
  // With nobody to ask, the host still gets an (empty) answer immediately.
  const o2 = sink(), e2 = sink();
  await runSession({ ...base, stdout: o2.w, stderr: e2.w });
  assert.match(o2.text(), /got:7:\n?/);
});

test("a notification from the model is printed as a line, with control characters removed", async () => {
  const dir = mkdtempSync(join(tmpdir(), "nexdra-fake-"));
  const f = join(dir, "host.mjs");
  writeFileSync(f, `#!/usr/bin/env node
console.log(JSON.stringify({ type: "notification", title: "Done\\u001b[31m", body: "all green" }));
console.log(JSON.stringify({ type: "result", outcome: "completed", final_text: "ok" }));
`);
  chmodSync(f, 0o755);
  process.env.NEXDRA_HOST_BIN = f;
  const out = sink(), err = sink();
  await runSession({ ...base, stdout: out.w, stderr: err.w });
  assert.match(out.text(), /notification: Done\[31m \u2014 all green/);
  assert.doesNotMatch(out.text(), /\u001b/);
});

test("completion guard: a host that dies without a result line still ends with a truthful message (not silence)", async () => {
  const dir = mkdtempSync(join(tmpdir(), "nexdra-fake-"));
  const f = join(dir, "host.mjs");
  writeFileSync(f, `#!/usr/bin/env node
console.log(JSON.stringify({ type: "event", event_type: "agent.step.started", payload: { step: 1 } }));
console.error("boom: out of memory");
process.exit(7);
`);
  chmodSync(f, 0o755);
  process.env.NEXDRA_HOST_BIN = f;
  const out = sink(), err = sink();
  const seen: string[] = [];
  const r = await runSession({ ...base, stdout: out.w, stderr: err.w, onLine: (l) => seen.push(String(l.type)) });
  assert.notEqual(r.code, 0);
  assert.match(err.text(), /the runtime ended without sending a result \[RUN-001\]/);
  assert.match(err.text(), /exited with code 7/);
  assert.match(err.text(), /unfinished:/);
  assert.ok(seen.includes("error"), "the workspace presenter is told too");
});

test("formatError shows only what is known and always says what was completed", async () => {
  const { formatError } = await import("../render.ts");
  const t = formatError({ what: "x failed", next: "retry" });
  assert.match(t, /completed:  unknown/);
  assert.ok(!t.includes("why:"));
  assert.match(formatError({ what: "x", why: "y", done: "2 files", unfinished: "the rest", code: "E-1" }), /error: x \[E-1\]\n  why:        y\n  completed:  2 files\n  unfinished: the rest/);
});

test("host errors use the one layout and add a hint only when the message supports it", async () => {
  const { renderHostError } = await import("../render.ts");
  const a = renderHostError("provider answered 401 Unauthorized");
  assert.match(a, /^error: provider answered 401 Unauthorized \[ERR-AUTH\]\n/);
  assert.match(a, /next:\s+check the provider key/);
  assert.match(a, /completed:\s+unknown/);
  const b = renderHostError("something odd happened");
  assert.match(b, /\[ERR-RUN\]/);
  assert.match(b, /nexdra --diagnose/);
  assert.match(renderHostError("a\nb c"), /why:\s+b c/);
});
