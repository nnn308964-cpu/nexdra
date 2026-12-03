// The tab row, the footer bar, the execution-details panel, the scrollable viewer and the pure view builders.
import { test } from "node:test";
import assert from "node:assert/strict";
import { renderFrame, type ViewState } from "../ui/frame.ts";
import { diffBody, diffViewerLines, planSteps, progressPercent, relTime, detailsLines } from "../ui/views.ts";

function state(over: Partial<ViewState> = {}): ViewState {
  return { messages: [], input: "", cursor: 0, scroll: 0, generating: false, header: { version: "0.15.0", connected: true, model: "m1" }, events: [], unicode: false, ...over };
}
function text(f: ReturnType<typeof renderFrame>): string[] {
  return f.buffer.lines();
}

test("the header has a tab row and the footer names version, connection, model and the keys at every size", () => {
  for (const [c, r] of [[40, 20], [80, 24], [120, 40]] as const) {
    const t = text(renderFrame(state({ footer: { permissions: "ask first", session: "abc123" } }), c, r)).join("\n");
    if (c >= 80) assert.ok(t.includes("[1] Home"), `tab row at ${c}x${r}`); // compact (40x20) has a one-row header: digits 1-4 still switch
    assert.ok(/Esc Exit/.test(t), `the keys are always shown at ${c}x${r}`);
    if (c >= 80) assert.ok(/Connected/.test(t) && /Nexdra v0\.15\.0/.test(t), `footer at ${c}x${r}`);
    if (c >= 80) assert.ok(t.includes("Model: m1"), `model at ${c}x${r}`);
    if (c >= 120) assert.ok(t.includes("Permissions: ask first") && t.includes("Session: abc123"), `all facts at ${c}x${r}`);
  }
});

test("the wide layout shows the execution details beside the conversation", () => {
  const plan = planSteps({ steps: [{ action: "read files" }, { action: "edit" }, { action: "test" }] } as never, 2);
  const t = text(renderFrame(state({ plan, events: [{ kind: "tool_completed", label: "fs.read", ms: 12 }] }), 120, 40)).join("\n");
  assert.ok(t.includes("Execution Progress  33%"), t);
  assert.ok(t.includes("fs.read"));
});

test("a scrollable viewer shows a window of its lines, a position and the hint, and reports how far it can scroll", () => {
  const lines = Array.from({ length: 60 }, (_, i) => `row ${i}`);
  const base = { title: "T", lines, style: "accent" as const, scrollable: true, hint: "Esc close" };
  const top = renderFrame(state({ overlay: { ...base, scroll: 0 } }), 80, 24);
  const t0 = text(top).join("\n");
  assert.ok(t0.includes("row 0") && !t0.includes("row 59") && t0.includes("Esc close"));
  assert.ok(top.overlayMax > 0);
  const end = renderFrame(state({ overlay: { ...base, scroll: 1e9 } }), 80, 24);
  assert.ok(text(end).join("\n").includes("row 59"));
});

test("diff lines are numbered and counted", () => {
  const body = diffBody("@@ -1,2 +1,2 @@\n keep\n-old\n+new");
  assert.ok(body.some((l) => l.style === "err" && l.text.includes("old")));
  assert.ok(body.some((l) => l.style === "ok" && l.text.includes("new")));
  const v = diffViewerLines({ type: "diff", changes: [{ path: "a.txt", added: 1, removed: 1, diff: "@@ -1 +1 @@\n-a\n+b" }] } as never);
  assert.ok(v.some((l) => typeof l !== "string" && l.text.includes("+1 -1")));
});

test("progress is the share of verified steps and an empty plan has none", () => {
  assert.equal(progressPercent([]), null);
  assert.equal(progressPercent(planSteps({ steps: [{ action: "a" }, { action: "b" }] } as never, 1)), 50);
  assert.ok(detailsLines({ steps: [], events: [], unicode: false }).some((l) => l.text === "No plan yet"));
  assert.equal(typeof relTime(Date.now() - 5 * 60_000), "string");
});
