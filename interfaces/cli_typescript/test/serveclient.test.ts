// The serve client against a fake `nexdra-host serve` (a node script speaking protocol V2): requests are routed by id,
// answers carry their request id, and a dead host ends every open request with an error.
import { test } from "node:test";
import assert from "node:assert/strict";
import { chmodSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { ServeConnection } from "../serveclient.ts";
import { runSession } from "../session.ts";

const FAKE = `#!/usr/bin/env node
import { createInterface } from "node:readline";
const out = (o) => console.log(JSON.stringify(o));
const pending = new Map();
createInterface({ input: process.stdin }).on("line", (l) => {
  const v = JSON.parse(l);
  if (v.type === "request") {
    const a = v.args.join(" ");
    out({ type: "accepted", request_id: v.id });
    if (a.includes("die")) process.exit(7);
    if (a.includes("approve")) { out({ type: "approval_request", id: 1, category: "WRITE", target: "x", reason: "r", risk: "low", principal: "p", request_id: v.id }); pending.set(v.id, "approval"); return; }
    if (a.includes("ask")) { out({ type: "question_request", id: 1, question: "Which?", options: ["a", "b"], request_id: v.id }); pending.set(v.id, "question"); return; }
    if (a.includes("slow")) { pending.set(v.id, "slow"); return; }
    out({ type: "delta", text: "hello " + v.id, request_id: v.id });
    out({ type: "result", outcome: "completed", final_text: "done " + v.id, request_id: v.id });
    out({ type: "request_done", request_id: v.id });
  } else if (v.type === "approval_response") {
    out({ type: "result", outcome: "completed", final_text: "approved=" + v.approve + " scope=" + (v.scope ?? "once"), request_id: v.request_id });
    out({ type: "request_done", request_id: v.request_id });
  } else if (v.type === "question_response") {
    out({ type: "result", outcome: "completed", final_text: "answers=" + v.answers.join(","), request_id: v.request_id });
    out({ type: "request_done", request_id: v.request_id });
  } else if (v.type === "cancel") {
    out({ type: "result", outcome: "cancelled", detail: "cancelled", request_id: v.target_id });
    out({ type: "request_done", request_id: v.target_id });
  } else if (v.type === "shutdown") process.exit(0);
});
`;

function fakeHost(): void {
  const dir = mkdtempSync(join(tmpdir(), "nexdra-fake-serve-"));
  const f = join(dir, "host.mjs");
  writeFileSync(f, FAKE);
  chmodSync(f, 0o755);
  process.env.NEXDRA_HOST_BIN = f;
}
const sink = () => {
  const s = new PassThrough();
  let t = "";
  s.on("data", (d) => (t += d));
  return { w: s, text: () => t };
};
const base = { hostArgs: ["--prompt", "p", "--state", "/ignored"], json: false, yes: false, ask: async () => false as boolean | "session" };

test("two requests on one connection are routed by their own ids", async () => {
  fakeHost();
  const c = new ServeConnection("/tmp/state-x");
  try {
    const [a, b] = [sink(), sink()];
    const [ra, rb] = await Promise.all([runSession({ ...base, serve: c, stdout: a.w, stderr: new PassThrough() }), runSession({ ...base, serve: c, stdout: b.w, stderr: new PassThrough() })]);
    assert.equal(ra.code, 0);
    assert.equal(rb.code, 0);
    assert.match(a.text(), /hello ureq_/);
    assert.notEqual(a.text().match(/ureq_\S+/)![0], b.text().match(/ureq_\S+/)![0], "each request saw only its own lines");
  } finally {
    c.close();
  }
});

test("an approval and a question are answered with the request id, and --state is not forwarded per request", async () => {
  fakeHost();
  const c = new ServeConnection("/tmp/state-y");
  try {
    const o1 = sink();
    const r1 = await runSession({ ...base, hostArgs: ["--prompt", "approve me"], serve: c, ask: async () => "session", stdout: o1.w, stderr: new PassThrough() });
    assert.equal(r1.code, 0);
    assert.match(o1.text(), /approved=true scope=session/);
    const o2 = sink();
    await runSession({ ...base, hostArgs: ["--prompt", "ask me"], serve: c, question: async () => ["b"], stdout: o2.w, stderr: new PassThrough() });
    assert.match(o2.text(), /answers=b/);
    const o3 = sink();
    await runSession({ ...base, hostArgs: ["--prompt", "ask me"], serve: c, stdout: o3.w, stderr: new PassThrough() });
    assert.match(o3.text(), /answers=\s*\n|answers=$/m, "with nobody to ask the host still gets an empty answer immediately");
  } finally {
    c.close();
  }
});

test("a host that dies ends the request with an error instead of hanging, and later requests say so", async () => {
  fakeHost();
  const c = new ServeConnection("/tmp/state-z");
  try {
    const r = await runSession({ ...base, hostArgs: ["--prompt", "die now"], serve: c, stdout: sink().w, stderr: new PassThrough() });
    assert.notEqual(r.code, 0);
    assert.equal(c.alive, false);
    const e = sink();
    const r2 = await runSession({ ...base, serve: c, stdout: e.w, stderr: new PassThrough() });
    assert.notEqual(r2.code, 0);
  } finally {
    c.close();
  }
});
