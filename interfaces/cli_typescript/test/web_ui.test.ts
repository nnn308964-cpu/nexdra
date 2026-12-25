// The web workspace's pure modules (run state, palette helpers, redaction, language tables). No DOM: they are plain ES modules.
import { test } from "node:test";
import assert from "node:assert/strict";
const web = (f: string) => import(`../../../protocols/sdk/web/${f}`);

const ev = (event_type: string, payload: Record<string, unknown> = {}, correlation_id = "") => ({ type: "event", event_type, payload, correlation_id });

test("run state is built only from host messages: discovery vs tool, failure, and an operation with no end event is not called completed", async () => {
  const { newRun, ingest, stages, outcomeKind } = await web("run.js");
  const r = newRun("r1", 0); let n = 0; const go = (m: unknown, now = 0) => ingest(r, m, ++n, now);
  go(ev("session.started")); go(ev("agent.step.started", { step: 1 }));
  go(ev("tool.requested", { tool_id: "discover_capabilities" }, "c1")); go(ev("tool.execution.started", { tool_id: "discover_capabilities" }, "c1"), 5); go(ev("tool.execution.completed", { tool_id: "discover_capabilities", duration_ms: 12 }, "c1"), 20);
  go(ev("tool.requested", { tool_id: "write" }, "c2")); go(ev("tool.execution.started", { tool_id: "write" }, "c2")); go(ev("tool.execution.failed", { tool_id: "write", error_class: "denied" }, "c2"));
  go(ev("tool.requested", { tool_id: "shell" }, "c3")); go(ev("tool.execution.started", { tool_id: "shell" }, "c3"));
  assert.deepEqual(r.ops.map((o: any) => [o.toolId, o.state, o.discovery]), [["discover_capabilities", "COMPLETED", true], ["write", "FAILED", false], ["shell", "RUNNING", false]]);
  assert.equal(r.ops[0].durationMs, 12); assert.equal(r.ops[1].errorClass, "denied");
  assert.equal(stages(r).find((s: any) => s.id === "testing").state, "not_reported", "no test signal exists, so none is claimed");
  go({ type: "request_done" });
  assert.equal(r.ops[2].state, "NO_END_EVENT");
  assert.equal(outcomeKind(r), "unknown");
});

test("result states map honestly; replayed sequence numbers and unknown messages change nothing; ops are bounded; plans are kept", async () => {
  const { newRun, ingest, outcomeKind, MAX_OPS } = await web("run.js");
  const r = newRun("r", 0);
  assert.equal(ingest(r, { type: "delta", text: "hi" }, 1), true);
  assert.equal(ingest(r, { type: "delta", text: "hi" }, 1), false, "a replay is ignored");
  assert.equal(r.text, "hi");
  assert.equal(ingest(r, { type: "progress", chunks: 3 }, 2), false); assert.equal(ingest(r, { type: "from_the_future" }, 3), false); assert.equal(ingest(r, null as any), false);
  ingest(r, { type: "plan", revised: false, plan: { objective: "o", steps: [{ action: "a" }] } }, 4); assert.equal(r.plans.length, 1);
  for (let i = 0; i < MAX_OPS + 5; i++) ingest(r, ev("tool.requested", { tool_id: "t" }, "k" + i), 10 + i);
  assert.equal(r.ops.length, MAX_OPS); assert.equal(r.dropped, 5);
  for (const [state, kind] of [["COMPLETED_VERIFIED", "verified"], ["COMPLETED_UNVERIFIED", "unverified"], ["PARTIALLY_COMPLETED", "partial"], ["FAILED", "failed"], ["CANCELLED", "cancelled"], ["", "unknown"]]) {
    const x = newRun("x", 0); ingest(x, { type: "result", completion_state: state, unverified_steps: ["s"] }, 1); assert.equal(outcomeKind(x), kind);
  }
  const lost = newRun("l", 0); lost.connection = "expired"; assert.equal(outcomeKind(lost), "disconnected");
});

test("permissions attach to their call; approvals expire; the palette filters, groups and parses", async () => {
  const { newRun, ingest } = await web("run.js"); const p = await web("palette.js");
  const r = newRun("r", 0);
  ingest(r, ev("tool.requested", { tool_id: "write" }, "c"), 1); ingest(r, ev("permission.decided", { category: "WRITE", decision: "deny", approved_by_user: false }, "c"), 2);
  assert.equal(r.ops[0].permissions[0].decision, "deny");
  ingest(r, { type: "approval_request", id: 7, category: "SHELL", target: "ls" }, 3); ingest(r, { type: "approval_expired", id: 7 }, 4);
  assert.equal(r.approvals.get(7).state, "expired");
  const all = [{ name: "/mode", description: "x", category: "A" }, { name: "/model", description: "", category: "A" }, { name: "/doctor", description: "check the mode", category: "B" }];
  assert.deepEqual(p.filterCommands(all, "/mod").map((c: any) => c.name), ["/mode", "/model", "/doctor"]);
  assert.deepEqual(p.groupByCategory(all, ["B", "A", "C"]).map((g: any) => g.category), ["B", "A"]);
  assert.deepEqual(p.parseSlash("/Models compare a b"), { name: "/models", args: ["compare", "a", "b"], raw: "compare a b" });
  assert.equal(p.parseSlash("hello /x"), null); assert.equal(p.paletteActive("/mo"), true); assert.equal(p.paletteActive("/mo "), false);
  assert.deepEqual(p.argContext("/mcp add gi"), { command: "/mcp", words: ["add"], prefix: "gi", head: "/mcp add " });
  assert.equal(p.argContext("plain"), null);
});

test("web redaction agrees with the shared SDK redaction; both languages have exactly the same keys", async () => {
  const { redact } = await web("redact.js"); const { redactSecrets } = await import("../../../protocols/sdk/typescript/nexdra_commands.ts");
  const { STRINGS } = await web("i18n.js");
  for (const s of ["Bearer abcdefghijklmnop12345", "key sk-abcdefghijklmnopqrstu", "ghp_abcdefghijklmnopqrstuvwx", "password=hunter22222", "AKIAABCDEFGHIJKLMNOP", "nothing secret here"]) assert.equal(redact(s), redactSecrets(s), s); // audit-allow: deliberate fake value
  assert.ok(!redact("api_key: sk-abcdefghijklmnopqrstu").includes("sk-abc")); // audit-allow: deliberate fake value
  assert.deepEqual(Object.keys(STRINGS.en).sort(), Object.keys(STRINGS.ar).sort());
});

test("live execution: text and tool groups keep the order the host sent them; a reset drops only the current text; narration follows real events; approvals show as waiting", async () => {
  const { newRun, ingest, narrate } = await web("run.js");
  const r = newRun("r", 0); let n = 0; const go = (m: unknown, now = 0) => ingest(r, m, ++n, now);
  assert.equal(narrate(r, 0).key, "nar_accepted", "before any event nothing but receipt is claimed");
  go(ev("session.started")); go({ type: "delta", text: "Looking. " }, 100);
  go(ev("tool.requested", { tool_id: "read" }, "c1")); go(ev("tool.requested", { tool_id: "grep" }, "c2"));
  go(ev("tool.execution.started", { tool_id: "read" }, "c1"), 200); go(ev("tool.execution.started", { tool_id: "grep" }, "c2"), 210);
  assert.deepEqual(r.blocks.map((b: any) => b.type), ["text", "ops"]);
  assert.equal(narrate(r, 300).key, "nar_many", "two tools running at once are reported as concurrent");
  go(ev("tool.execution.completed", { tool_id: "read", duration_ms: 5 }, "c1"), 250);
  assert.equal(narrate(r, 300).key, "nar_running_searching");
  go(ev("tool.execution.completed", { tool_id: "grep", duration_ms: 9 }, "c2"), 260);
  assert.equal(narrate(r, 3000).key, "nar_after_tool"); go({ type: "delta", text: "Found it." }, 270);
  assert.equal(narrate(r, 300).key, "nar_writing"); assert.equal(narrate(r, 5000).key, "nar_after_tool", "streaming narration expires; it never outlives the events");
  assert.deepEqual(r.blocks.map((b: any) => b.type), ["text", "ops", "text"]);
  go({ type: "delta_reset" }); assert.deepEqual(r.blocks.map((b: any) => b.type), ["text", "ops"]); assert.equal(r.text, "Looking. ");
  go(ev("tool.requested", { tool_id: "write" }, "c3")); go({ type: "approval_request", id: "a1", category: "WRITE", target: "x", risk: "YELLOW" });
  assert.equal(r.ops[2].state, "REQUESTED"); assert.equal(r.ops[2].waiting, true); assert.equal(narrate(r, 400).key, "nar_waiting_you");
  go(ev("tool.execution.started", { tool_id: "write" }, "c3"), 500); assert.equal(r.ops[2].waiting, false);
  go(ev("permission.decided", { category: "WRITE", decision: "allow" }, "c3")); assert.equal(r.ops[2].category, "WRITE");
  assert.deepEqual(r.timeline.map((e: any) => e.kind).slice(0, 4), ["session", "tool_queued", "tool_queued", "tool_started"]);
  go({ type: "request_done" }); assert.equal(narrate(r, 600).key, "nar_done");
});

test("connect helpers: model ids split at the first slash, binary text is recognised, names and variables are validated like the bridge does", async () => {
  const { splitModel, looksBinary, valid, fmtBytes, PROVIDER_KINDS } = await web("connect.js");
  const { settingsCall } = await import("../../../protocols/sdk/typescript/nexdra_settings.ts");
  assert.deepEqual(splitModel("openrouter/vendor/m-1"), { provider: "openrouter", model: "vendor/m-1" });
  assert.deepEqual(splitModel("gpt-x"), { provider: "", model: "gpt-x" });
  assert.equal(looksBinary("a\u0000b"), true); assert.equal(looksBinary("plain text, عربي"), false);
  assert.equal(fmtBytes(512), "512 B"); assert.equal(fmtBytes(2048), "2.0 KB");
  for (const v of ["ok-1", "a.b_c", "--yes", "-x", "a b", ""]) assert.equal(valid.name(v), !!settingsCall("provider/remove", { confirm: true, name: v }) && !("error" in settingsCall("provider/remove", { confirm: true, name: v })), `name ${JSON.stringify(v)} is judged the same in the page and the bridge`);
  for (const v of ["vendor/m-1:free", "gpt-4", "x y", "--flag", ""]) assert.equal(valid.model(v), !("error" in settingsCall("model", { confirm: true, provider: "p", model: v })), `model ${JSON.stringify(v)}`);
  for (const v of ["GEMINI_API_KEY", "1BAD", "sk-abc def"]) assert.equal(valid.envvar(v), !("error" in settingsCall("provider", { confirm: true, kind: "openai", keyEnv: v })), `env ${v}`);
  assert.ok(PROVIDER_KINDS.every((k: string) => !("error" in settingsCall("provider", { confirm: true, kind: k, keyEnv: "K", baseUrl: "https://x.example", accountId: "abcdef1234567890" }))), "every kind the page offers is accepted by the bridge");
});

test("memory manager helpers: filtering by text and scope, newest first, and short ages", async () => {
  const { filterFacts, ago, SCOPES, REPORTS } = await web("memory.js");
  const facts = [{ id: "a", key: "preference", scope: "user", value: "tabs over spaces", updated_ms: 1 }, { id: "b", key: "note", scope: "project", value: "uses Rust", updated_ms: 5 }, { id: "c", key: "note", scope: "project", value: "uses TypeScript", updated_ms: 3 }];
  assert.deepEqual(filterFacts(facts, "", "").map((f: any) => f.id), ["b", "c", "a"]);
  assert.deepEqual(filterFacts(facts, "USES", "").map((f: any) => f.id), ["b", "c"]);
  assert.deepEqual(filterFacts(facts, "", "user").map((f: any) => f.id), ["a"]);
  assert.deepEqual(filterFacts(facts, "rust", "user"), []);
  assert.equal(ago(0, 10), ""); assert.equal(ago(1000, 31000), "30s"); assert.equal(ago(0 + 1, 3_600_000 * 5), "5h");
  assert.deepEqual(SCOPES, ["user", "project", "episodic"]); assert.ok(REPORTS.includes("health"));
});

test("window manager geometry keeps windows reachable and snaps at the screen edges (covers wm.js clampRect and snapFor, not the DOM)", async () => {
  const { clampRect, snapFor } = await web("wm.js");
  const b = { w: 1000, h: 700 };
  assert.deepEqual(clampRect({ x: 2000, y: 2000, w: 400, h: 300 }, b), { w: 400, h: 300, x: 952, y: 660 }, "a window can never be dragged fully off screen");
  assert.deepEqual(clampRect({ x: -900, y: -50, w: 400, h: 300 }, b), { w: 400, h: 300, x: -352, y: 0 });
  const tiny = clampRect({ x: 0, y: 0, w: 10, h: 10 }, b); assert.ok(tiny.w >= 320 && tiny.h >= 200, "never smaller than the minimum");
  const big = clampRect({ x: 0, y: 0, w: 5000, h: 5000 }, b); assert.equal(big.w, 1000); assert.equal(big.h, 700);
  assert.equal(snapFor(500, 0, b), "max");
  assert.deepEqual(snapFor(0, 300, b), { x: 0, y: 0, w: 500, h: 700 });
  assert.deepEqual(snapFor(999, 300, b), { x: 500, y: 0, w: 500, h: 700 });
  assert.equal(snapFor(500, 300, b), null);
});

test("artifacts: only larger code, pages and documents are listed; a leading file-name comment names the file (covers describeBlock)", async () => {
  const { describeBlock } = await web("artifacts.js");
  assert.equal(describeBlock("sh", "ls", 0), null, "a one-line snippet stays in the message");
  const six = "a\nb\nc\nd\ne\nf";
  assert.deepEqual(describeBlock("python", "# tools/count.py\n" + six, 1), { index: 1, lang: "python", kind: "code", lines: 7, name: "count.py", ext: "py", text: "# tools/count.py\n" + six });
  assert.equal(describeBlock("html", "<p>x</p>", 0).kind, "page", "a page is listed however short");
  assert.equal(describeBlock("md", "# T", 2).name, "artifact-3.md");
  assert.equal(describeBlock("", six, 0).name, "artifact-1.txt");
});

test("long text becomes an attachment above 1,000 characters (covers isLongText)", async () => {
  const { isLongText, LONG_TEXT_CHARS } = await web("connect.js");
  const { DEFAULT_THRESHOLD } = await import("../attachments.ts");
  assert.equal(LONG_TEXT_CHARS, DEFAULT_THRESHOLD, "web and terminal use the same limit");
  assert.equal(LONG_TEXT_CHARS, 1000);
  assert.equal(isLongText("x".repeat(LONG_TEXT_CHARS)), false);
  assert.equal(isLongText("x".repeat(LONG_TEXT_CHARS + 1)), true);
});

test("every text key used by the new web modules exists in both languages (covers about.js, wm.js, artifacts.js, app.js L() calls)", async () => {
  const { readFileSync } = await import("node:fs");
  const tables = (await web("i18n.js")).STRINGS as Record<string, Record<string, string>>;
  const en = tables.en, ar = tables.ar; assert.ok(en && ar, "language tables found");
  for (const f of ["about.js", "wm.js", "artifacts.js", "app.js", "connect.js", "memory.js", "permissions.js"]) {
    const src = readFileSync(new URL(`../../../protocols/sdk/web/${f}`, import.meta.url), "utf8");
    for (const m of src.matchAll(/\bL\("([A-Za-z0-9_]+)"\s*[,)]/g)) { assert.ok(m[1] in en, `${f}: ${m[1]} missing in en`); assert.ok(m[1] in ar, `${f}: ${m[1]} missing in ar`); }
  }
});

test("Workspace window: every label it uses exists in both languages, its read list equals the bridge's, and it never uses native prompts", async () => {
  const { readFileSync } = await import("node:fs");
  const { STRINGS } = await web("i18n.js"); const ws = await web("workspace.js");
  const { WOS_READ, WOS_WRITE } = await import("../../../protocols/sdk/typescript/nexdra_settings.ts");
  const src = readFileSync(new URL("../../../protocols/sdk/web/workspace.js", import.meta.url), "utf8");
  const keys = new Set<string>([...src.matchAll(/L\("([A-Za-z_]+)"/g)].map((m) => m[1]));
  for (const k of ws.TABS) keys.add("ws_" + k);
  for (const h of ["ok", "needs_attention", "at_risk"]) keys.add("wsH_" + h);
  for (const m of ["suggest", "ask", "auto_safe"]) { keys.add("wsMode_" + m); keys.add("wsModeHelp_" + m); }
  for (const h of ["risk", "attention", "info"]) keys.add("wsSev_" + h);
  for (const h of ["identical", "probable", "similar_name"]) keys.add("wsDup_" + h);
  for (const lang of ["en", "ar"]) for (const k of keys) if (!["wsDup_", "wsH_", "wsSev_", "ws_", "wsMode_", "wsModeHelp_"].includes(k)) assert.ok(k in (STRINGS as any)[lang], `${lang} lacks ${k}`);
  assert.deepEqual([...ws.READ].sort(), [...WOS_READ].sort(), "the page and the bridge agree on which actions only read");
  const calls = [...src.matchAll(/run\("([a-z_]+)"/g)].map((m) => m[1]);
  for (const c of calls) assert.ok(WOS_READ.includes(c) || WOS_WRITE.includes(c), `the bridge would refuse ${c}`);
  assert.ok(!/window\.(prompt|alert|confirm)|[^.]\b(alert|confirm)\(/.test(src.replace(/confirmDialog/g, "")), "no native dialogs");
});
