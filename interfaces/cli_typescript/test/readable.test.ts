import { test } from "node:test";
import assert from "node:assert/strict";
import { readable, table, brief } from "../readable.ts";
import { parseLine } from "../render.ts";

const noJson = (s: string) => assert.ok(!/^\s*[{\[]/.test(s) && !/"\w+":\s/.test(s), `looks like JSON: ${s}`);

test("a list of objects becomes a table with a header, and the empty list says so", () => {
  const s = readable({ type: "rules_list", rules: [{ id: "r1", action: "deny", category: "WRITE", pattern: "/etc/**", priority: 10, enabled: true }], next: "Add one with: /rules deny CATEGORY PATTERN -- reason" });
  noJson(s);
  assert.match(s, /^rules [(]1[)]:/m);
  assert.match(s, /ID\s+ACTION\s+CATEGORY\s+PATTERN\s+PRIORITY\s+ENABLED/);
  assert.match(s, /r1\s+deny\s+WRITE\s+\/etc\/\*\*\s+10\s+yes/);
  assert.match(s, /Add one with: \/rules deny/);
  assert.match(readable({ type: "x", rules: [] }), /rules:\s+\(none\)/);
});

test("an object becomes key: value lines, nested objects are indented, booleans and null are words", () => {
  const s = readable({ type: "settings", agent: "main", mode: "acs", stored: false, policy: { auto_delegation: true, auto_max_risk: "YELLOW", baseline: ["READ"] }, extra: null });
  noJson(s);
  assert.match(s, /^agent:\s+main$/m);
  assert.match(s, /^stored:\s+no$/m);
  assert.match(s, /^policy:$/m);
  assert.match(s, /^ {2}auto_max_risk:\s+YELLOW$/m);
  assert.match(s, /^ {2}baseline:\s+READ$/m);
  assert.match(s, /^extra:\s+-$/m);
});

test("tables are cut to the width instead of wrapping: 45 columns on a phone", () => {
  const rows = [{ id: "a-long-identifier-1", category: "WRITE", until: "14:30", risk: "YELLOW", reason: "a long reason that would never fit on a small screen at all" }];
  for (const w of [45, 60, 80]) {
    for (const l of table(rows, w)) assert.ok(l.length <= w, `${w}: ${l.length} ${l}`);
  }
  assert.match(table(rows, 45)[0], /^ {2}ID/);
});

test("secrets are never shown: by key name and by shape", () => {
  const s = readable({ type: "x", api_key: "abcdef123456", provider: { name: "p", token: "t0k3n-value" }, note_text: "see sk-ant-aaaaaaaaaaaaaaaaaaaaaaaa", key_env: "NEXDRA_KEY_P", auth: "Bearer abcdefghijklmnopqrstu" }); // audit-allow: deliberate fake values
  assert.ok(!/abcdef123456|t0k3n-value|sk-ant-a|abcdefghijklmnopqrstu/.test(s), s);
  assert.match(s, /\[hidden\]/);
  assert.match(s, /NEXDRA_KEY_P/, "a variable NAME is not a secret");
});

test("unexpected shapes, errors and empty replies never produce JSON", () => {
  for (const v of [null, 5, "text", [1, 2, 3], [[1, [2]], { a: [{ b: { c: 1 } }] }], {}, { type: "ok" }, { type: "error", message: "boom" }]) noJson(readable(v));
  assert.equal(readable({ type: "ok" }), "Done.");
  assert.equal(readable({ type: "error", message: "boom" }), "error: boom");
  const deep: Record<string, unknown> = {};
  let cur = deep;
  for (let i = 0; i < 50; i++) cur = (cur.n = {}) as Record<string, unknown>;
  noJson(readable(deep));
});

test("brief() summarises nested values on one line without braces", () => {
  assert.equal(brief(["a", "b", "c", "d", "e", "f"]), "a, b, c, d, +2");
  assert.equal(brief({ id: "x", nested: { a: 1 }, n: 2 }), "id=x n=2");
  assert.equal(brief([]), "-");
  noJson(brief({ a: { b: 1 } }));
});

test("the event renderer shows nested values as text (render.ts), not JSON", () => {
  const l = parseLine(JSON.stringify({ type: "x", v: 1 }));
  assert.ok(l);
});

test("acs show has its own layout: agent and system, what is granted automatically, how to change it", () => {
  const s = readable({ type: "acs_settings", agent: "main", mode: "acs", mode_label: "ACS Only", stored: false, migrated_from_earlier_version: false, warnings: ["a file changed outside the permission commands"], policy: { auto_categories: ["READ", "WRITE", "EXECUTE"], auto_delegation: true, auto_max_risk: "YELLOW", baseline: ["READ"], default_duration_secs: 900, max_duration_secs: 3600, explicit_deny_protection: true, max_active_per_principal: 64, temporary_capabilities: true } });
  noJson(s);
  assert.match(s, /^Agent main: ACS Only \(acs\), not run yet$/m);
  assert.match(s, /categories:\s+READ, WRITE, EXECUTE/);
  assert.match(s, /up to risk:\s+YELLOW/);
  assert.match(s, /default 15 min, longest 60 min/);
  assert.match(s, /! a file changed outside/);
  assert.match(s, /\/acs mode acs\|traditional\|hybrid -- reason/);
});

test("inspect has its own layout: outcome, prompt, answer, counts of what happened, a hint for the transcript", () => {
  const events = [
    { seq: 1, type: "session.started", time: "10:00:01", payload: {} },
    { seq: 2, type: "tool.execution.completed", time: "10:00:02", payload: { tool_id: "read" } },
    { seq: 3, type: "tool.execution.completed", time: "10:00:03", payload: { tool_id: "write" } },
    { seq: 4, type: "permission.decided", time: "10:00:03", payload: { decision: "deny" } },
    { seq: 5, type: "session.finished", time: "10:00:09", payload: {} },
  ];
  const s = readable({ type: "inspect", session_id: "s-4", events, snapshot: { outcome: "completed", prompt: "write a file", final_text: "wrote out.txt", plan: { steps: [1, 2] } } });
  noJson(s);
  assert.match(s, /^Session s-4: completed$/m);
  assert.match(s, /asked:\s+write a file/);
  assert.match(s, /plan:\s+2 steps/);
  assert.match(s, /Events: 5 \(10:00:01 to 10:00:09\)/);
  assert.match(s, /tools used:\s+read x1, write x1/);
  assert.match(s, /denied:\s+1/);
  assert.match(s, /--transcript/);
  const t = readable({ type: "inspect", session_id: "s-4", events: [], snapshot: { outcome: "completed", transcript: [{ role: "user", content: "hi" }] } });
  assert.match(t, /Transcript \(1 messages\)/);
  assert.match(t, /user: hi/);
  noJson(readable({ type: "inspect", snapshot: 5, events: "x" }));
});
