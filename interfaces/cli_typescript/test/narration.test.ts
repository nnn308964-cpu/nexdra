import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ActivityMonitor } from "../activity.ts";
import { formatChange, narrate, redact } from "../narration.ts";
import { DEFAULT_PREFS, loadPrefs, savePrefs } from "../prefs.ts";
import { chatHostArgs, monitorOf, narrationCommand, prefsOf, viewCommand, type ReplState } from "../repl.ts";

const ev = (event_type: string, payload: Record<string, unknown>) => ({ type: "event", event_type, payload });
function changes(m: ActivityMonitor) {
  m.live = true;
  m.begin("r1");
  m.ingest("r1", ev("session.started", {}));
  m.ingest("r1", ev("agent.step.started", { step: 1 }));
  m.ingest("r1", ev("tool.execution.started", { tool_id: "filesystem.read" }));
  m.ingest("r1", ev("tool.execution.failed", { tool_id: "filesystem.read" }));
  return m.takeChanges();
}

test("narration is built from real events, skips bookkeeping, and tells running from failed", () => {
  const out = changes(new ActivityMonitor()).map((c) => narrate(c)).filter(Boolean);
  assert.deepEqual(out, ["Working on step 1.", "Running filesystem.read...", "filesystem.read failed."]);
  assert.equal(narrate(changes(new ActivityMonitor())[0]), null);
});

test("Arabic narration and secret redaction", () => {
  const c = changes(new ActivityMonitor()).find((x) => x.op.key.startsWith("exec:"))!;
  assert.equal(narrate(c, "ar"), "أشغّل filesystem.read...");
  assert.equal(redact("key=sk-abcdefgh12345 ok"), "key=[redacted] ok");
});

test("views: compact shows only sentences, detailed keeps every state line, narration off keeps plain lines", () => {
  const cs = changes(new ActivityMonitor());
  const lines = (view: "compact" | "normal" | "detailed", n: boolean) => cs.map((c) => formatChange(c, view, n)).filter((x) => x !== null);
  assert.equal(lines("compact", true).length, 3);
  assert.ok(lines("compact", true).every((l) => !l!.includes("[r1]")));
  assert.ok(lines("detailed", true).every((l) => l!.includes("[r1]")));
  assert.ok(lines("detailed", false).length > lines("compact", false).length);
  assert.ok(lines("compact", false).every((l) => l!.includes("[r1]")));
});

test("preferences: defaults, round trip, damaged file and unknown values fall back", () => {
  const dir = mkdtempSync(join(tmpdir(), "nx-prefs-"));
  const f = join(dir, "sub", "ui.json");
  assert.deepEqual(loadPrefs(f), DEFAULT_PREFS);
  assert.equal(DEFAULT_PREFS.narration, true);
  assert.equal(DEFAULT_PREFS.view, "compact");
  assert.equal(savePrefs(f, { narration: false, view: "detailed", tokens: true }), true);
  assert.deepEqual(loadPrefs(f), { narration: false, view: "detailed", tokens: true });
  writeFileSync(f, JSON.stringify({ narration: "yes", view: "huge" }));
  assert.deepEqual(loadPrefs(f), DEFAULT_PREFS);
  writeFileSync(f, "{not json");
  assert.deepEqual(loadPrefs(f), DEFAULT_PREFS);
  assert.equal(savePrefs(undefined, DEFAULT_PREFS), false);
});

test("/narration and /view change the monitor, persist, and a new run starts with the saved choice", () => {
  const f = join(mkdtempSync(join(tmpdir(), "nx-cmd-")), "ui.json");
  const said: string[] = [];
  const mk = (): ReplState => ({ term: {} as never, out: { write: (x: string) => said.push(x) } as never, err: process.stderr, workspace: ".", allow: [], history: [], prefsFile: f });
  const s = mk();
  assert.equal(monitorOf(s).narration, true, "on by default");
  assert.equal(monitorOf(s).view, "compact", "compact by default");
  narrationCommand(s, "off");
  viewCommand(s, "detailed");
  assert.equal(s.monitor!.narration, false);
  assert.equal(s.monitor!.enabled, true, "recording is separate from narration");
  assert.deepEqual(JSON.parse(readFileSync(f, "utf8")), { narration: false, view: "detailed", tokens: true });
  const s2 = mk(); // a restart
  assert.equal(monitorOf(s2).narration, false);
  assert.equal(monitorOf(s2).view, "detailed");
  viewCommand(s2, "bogus");
  assert.equal(s2.monitor!.view, "detailed", "an invalid value changes nothing");
});

import { budgetCommand, tokenLine, tokensCommand, toolsCommand, recordRun } from "../repl.ts";

function rig(): { s: ReplState; said: string[] } {
  const said: string[] = [];
  const f = join(mkdtempSync(join(tmpdir(), "nx-tok-")), "ui.json");
  return { said, s: { term: {} as never, out: { write: (x: string) => said.push(x) } as never, err: process.stderr, workspace: ".", allow: [], history: [], prefsFile: f } };
}

test("token line shows provider-reported input/output, attributes models and never invents missing usage", () => {
  assert.equal(tokenLine({ input_tokens: 2400, output_tokens: 700, usage_by_model: [{ model: "m1", input: 2400, output: 700, responses: 2, unreported: 0 }] }), "TOKENS 3.1K  |  IN 2.4K \u00b7 OUT 700  |  m1");
  assert.ok(tokenLine({ input_tokens: 10, output_tokens: 5, usage_by_model: [{ model: "a", input: 6, output: 3, responses: 1, unreported: 0 }, { model: "b", input: 4, output: 2, responses: 1, unreported: 0 }] }).includes("\n  b: IN 4 \u00b7 OUT 2"));
  assert.match(tokenLine({ usage_by_model: [{ model: "m", input: 0, output: 0, responses: 2, unreported: 2 }] }), /unavailable \(the provider reported no usage\)/);
  assert.match(tokenLine({ usage_by_model: [] }), /unavailable/);
  assert.match(tokenLine({ input_tokens: 5, output_tokens: 5, usage_by_model: [{ model: "m", input: 5, output: 5, responses: 2, unreported: 1 }] }), /1 response\(s\) reported no usage/);
});

test("/tokens, /budget and /tools memory change only what they name, and persist", () => {
  const { s, said } = rig();
  recordRun(s, { input_tokens: 10, output_tokens: 5, tool_memory: "SESSION TOOL MEMORY\nCapacity: 10", usage_by_model: [{ model: "m", input: 10, output: 5, responses: 1, unreported: 0 }] });
  assert.ok(said.join("").includes("TOKENS"), "shown by default");
  tokensCommand(s, "off");
  said.length = 0;
  recordRun(s, { input_tokens: 1, output_tokens: 1, usage_by_model: [] });
  assert.equal(said.length, 0, "off shows nothing");
  budgetCommand(s, "configure 50000");
  assert.equal(prefsOf(s).budget, 50000);
  budgetCommand(s, "configure 5");
  assert.equal(prefsOf(s).budget, 50000, "too small a value changes nothing");
  assert.ok(chatHostArgs(s, "hi").join(" ").includes("--max-tokens 50000"));
  budgetCommand(s, "configure off");
  assert.ok(!chatHostArgs(s, "hi").includes("--max-tokens"));
  said.length = 0;
  toolsCommand(s, "memory");
  assert.ok(said.join("").includes("Capacity: 10"));
  toolsCommand(s, "memory clear");
  said.length = 0;
  toolsCommand(s, "memory");
  assert.ok(said.join("").includes("No tool has been dispatched"));
  assert.equal(loadPrefs(s.prefsFile).tokens, false);
});
