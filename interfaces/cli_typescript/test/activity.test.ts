import { test } from "node:test";
import assert from "node:assert/strict";
import { ActivityMonitor } from "../activity.ts";
import type { HostLine } from "../render.ts";

const ev = (event_type: string, payload: Record<string, unknown> = {}): HostLine => ({ type: "event", event_type, payload });
const mk = () => {
  let t = 1000;
  const m = new ActivityMonitor(() => (t += 100));
  return m;
};
const states = (m: ActivityMonitor, id: string) => Object.fromEntries(m.requests().find((r) => r.id === id)!.order.map((k) => [k, m.requests().find((r) => r.id === id)!.ops.get(k)!.state]));

test("only operations that really happened appear, with real state transitions", () => {
  const m = mk();
  const id = m.newRequestId();
  m.begin(id);
  assert.deepEqual(states(m, id), { received: "COMPLETED", dispatch: "QUEUED" });
  m.ingest(id, ev("session.started", { session_id: "s1" }));
  m.ingest(id, ev("agent.step.started", { step: 1 }));
  m.ingest(id, ev("tool.execution.started", { tool_id: "fs.read" }));
  m.ingest(id, ev("tool.execution.completed", { tool_id: "fs.read" }));
  const s = states(m, id);
  assert.equal(s["dispatch"], "COMPLETED");
  assert.equal(s["step:1"], "RUNNING");
  assert.equal(s["exec:fs.read#1"], "COMPLETED");
  // nothing about models, retrieval or verification was reported, so none is shown
  assert.ok(!Object.keys(s).some((k) => /model|verif|context|intent/.test(k)));
  m.finish(id, "completed");
  assert.equal(states(m, id)["step:1"], "COMPLETED");
  assert.equal(m.requests()[0].state, "COMPLETED");
});

test("a state change updates the existing record; repeated or reopened states add no duplicates", () => {
  const m = mk();
  const id = m.newRequestId();
  m.begin(id);
  m.ingest(id, ev("tool.execution.started", { tool_id: "t" }));
  m.ingest(id, ev("tool.execution.started", { tool_id: "t" })); // a second call is a second operation
  m.ingest(id, ev("tool.execution.failed", { tool_id: "t" }));
  m.ingest(id, ev("tool.execution.completed", { tool_id: "t" }));
  const r = m.requests()[0];
  assert.deepEqual([...r.ops.keys()].filter((k) => k.startsWith("exec:")), ["exec:t#1", "exec:t#2"]);
  assert.deepEqual([r.ops.get("exec:t#2")!.state, r.ops.get("exec:t#1")!.state], ["FAILED", "COMPLETED"]);
  const before = r.ops.size;
  m.ingest(id, ev("tool.execution.completed", { tool_id: "t" })); // nothing open: nothing changes
  assert.equal(r.ops.size, before);
});

test("approvals wait, then complete or are cancelled; a failed operation stays failed", () => {
  const m = mk();
  const id = m.newRequestId();
  m.begin(id);
  m.approvalAsked(id, { type: "approval_request", id: "a1", category: "EXECUTE" });
  assert.equal(states(m, id)["approval#a1"], "WAITING_APPROVAL");
  m.approvalAnswered(id, { type: "approval_request", id: "a1" }, false);
  assert.equal(states(m, id)["approval#a1"], "CANCELLED");
  m.ingest(id, ev("agent.model.failed"));
  m.finish(id, "failed");
  assert.equal(states(m, id)["model#1"], "FAILED");
  assert.equal(m.requests()[0].state, "FAILED");
});

test("concurrent requests keep independent ids, operations and lifecycles", () => {
  const m = mk();
  const a = m.newRequestId();
  const b = m.newRequestId();
  m.begin(a);
  m.begin(b);
  m.ingest(a, ev("session.started"));
  m.ingest(b, ev("session.started"));
  m.ingest(a, ev("task.created", { task_id: "task_1" }));
  m.ingest(b, ev("tool.execution.started", { tool_id: "x" }));
  m.ingest(a, ev("task.started", { task_id: "task_1", agent: "coder" }));
  m.finish(b, "cancelled");
  assert.notEqual(a, b);
  assert.equal(states(m, a)["task:task_1"], "RUNNING");
  assert.equal(states(m, b)["exec:x#1"], "CANCELLED");
  assert.equal(m.requests().find((r) => r.id === a)!.state, "RUNNING");
  assert.equal(m.requests().find((r) => r.id === b)!.state, "CANCELLED");
  m.ingest(a, ev("task.finished", { task_id: "task_1", state: "completed" }));
  assert.equal(states(m, a)["task:task_1"], "COMPLETED");
});

test("disabled monitor records nothing; clear empties it; unknown lines are ignored", () => {
  const m = mk();
  m.enabled = false;
  const id = m.newRequestId();
  m.begin(id);
  m.ingest(id, ev("session.started"));
  assert.equal(m.requests().length, 0);
  assert.match(m.render()[0], /off/);
  m.enabled = true;
  m.begin(id);
  m.ingest(id, ev("something.unknown"));
  m.ingest(id, { type: "delta", text: "hello" });
  assert.deepEqual(Object.keys(states(m, id)), ["received", "dispatch"]);
  m.clear();
  assert.equal(m.requests().length, 0);
});

test("live mode reports each change once and the record holds no request content; memory is bounded", () => {
  const m = mk();
  m.live = true;
  const id = m.newRequestId();
  m.begin(id);
  m.ingest(id, ev("session.started", { prompt: "SECRET TEXT" }));
  const lines = m.takeChanges().map(ActivityMonitor.liveLine);
  assert.deepEqual(lines, ["  [ureq_0001] COMPLETED request received", "  [ureq_0001] QUEUED request dispatched", "  [ureq_0001] COMPLETED request dispatched"]);
  assert.deepEqual(m.takeChanges(), []);
  assert.ok(!m.render().join("\n").includes("SECRET"));
  for (let i = 0; i < 40; i++) m.begin(m.newRequestId());
  assert.ok(m.requests().length <= 20);
});
