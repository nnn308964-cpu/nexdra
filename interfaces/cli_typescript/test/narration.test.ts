import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ActivityMonitor } from "../activity.ts";
import { formatChange, narrate, redact } from "../narration.ts";
import { DEFAULT_PREFS, loadPrefs, savePrefs } from "../prefs.ts";
import { monitorOf, narrationCommand, viewCommand, type ReplState } from "../repl.ts";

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
  assert.equal(savePrefs(f, { narration: false, view: "detailed" }), true);
  assert.deepEqual(loadPrefs(f), { narration: false, view: "detailed" });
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
  assert.deepEqual(JSON.parse(readFileSync(f, "utf8")), { narration: false, view: "detailed" });
  const s2 = mk(); // a restart
  assert.equal(monitorOf(s2).narration, false);
  assert.equal(monitorOf(s2).view, "detailed");
  viewCommand(s2, "bogus");
  assert.equal(s2.monitor!.view, "detailed", "an invalid value changes nothing");
});
