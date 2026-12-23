// Tests for the TypeScript CLI. The end-to-end tests drive the real nexdra-host binary and Python module with a
// SCRIPTED model (deterministic script, not a real LLM).
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, existsSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseLine, renderApproval, renderEvent, renderPlan, renderResult } from "../render.ts";

const here = dirname(fileURLToPath(import.meta.url));
const cli = resolve(here, "..", "nexdra.ts");

test("renderEvent shows progress, hides noise, never invents content", () => {
  assert.equal(renderEvent({ type: "event", event_type: "tool.execution.completed", payload: { tool_id: "read" } }), "  tool read ok");
  assert.equal(renderEvent({ type: "event", event_type: "task.finished", payload: { task_id: "task-1", state: "completed" } }), "  task task-1 completed");
  assert.equal(renderEvent({ type: "event", event_type: "permission.decided", payload: { decision: "allow" } }), null);
  assert.match(renderEvent({ type: "event", event_type: "permission.decided", payload: { decision: "deny", category: "WRITE", principal: "agent", reason: "outside roots" } })!, /denied WRITE for agent: outside roots/);
  assert.equal(renderEvent({ type: "event", event_type: "some.unknown.event", payload: {} }), null);
  assert.equal(renderEvent({ type: "result" }), null);
});

test("renderApproval and renderResult include what the user must see", () => {
  const a = renderApproval({ type: "approval_request", principal: "agent", category: "EXECUTE", target: "rm -rf x", reason: "needs approval" });
  assert.ok(a.includes("EXECUTE") && a.includes("rm -rf x") && a.includes("agent"));
  const r = renderResult({ type: "result", session_id: "s1", outcome: "max_steps", steps: 20, tokens: 5, final_text: "hello", detail: "why" });
  assert.ok(r.includes("max_steps") && r.includes("hello") && r.includes("why"));
});

test("parseLine ignores garbage", () => {
  assert.equal(parseLine("not json"), null);
  assert.equal(parseLine("[1]"), null);
  assert.equal(parseLine('{"x":1}'), null);
  assert.deepEqual(parseLine('{"type":"a"}'), { type: "a" });
});

function setup(script: string) {
  const base = mkdtempSync(join(tmpdir(), "nexdra-cli-"));
  const ws = join(base, "ws");
  mkdirSync(ws);
  writeFileSync(join(ws, "make.py"), "open('made.txt','w').write('x')\n");
  writeFileSync(join(base, "script.json"), script);
  writeFileSync(join(base, "providers.json"), JSON.stringify([{ name: "scripted", type: "scripted", script_file: join(base, "script.json") }]));
  return { base, ws, state: join(base, "state"), providers: join(base, "providers.json") };
}

// Most tests here exercise modes and presentation with a scripted model that acts without planning, so they run with
// --no-plan. A test that wants the plan gate passes "--with-plan" (removed before the call).
function run(f: ReturnType<typeof setup>, prompt: string, extra: string[]) {
  // Discovery (the default) is tested elsewhere; these tests script tool calls directly, so they offer all tools.
  const plan = [...(extra.includes("--with-plan") ? [] : ["--no-plan"]), ...(extra.includes("--with-discovery") ? [] : ["--all-tools"])];
  // These tests are about the Traditional system (modes, categories, approvals): they pin it for the run unless a test
  // names another permission mode. The ACS tests are below and in the kernel, host and tool suites. The configuration
  // directory is private to the test so nothing is read from or written to the person's own.
  const pin = extra.includes("--permission-mode") || extra.includes("--default-permission") ? [] : ["--permission-mode", "traditional"];
  return spawnSync("node", [cli, "run", prompt, "--workspace", f.ws, "--state", f.state, "--providers", f.providers, "--register", "scripted/m", "--allow-test-providers", ...pin, ...plan, ...extra.filter((x) => x !== "--with-plan" && x !== "--with-discovery" && x !== "--default-permission")], {
    env: { ...process.env, NEXDRA_CONFIG_DIR: join(f.base, "cfg") },
    encoding: "utf8",
    input: "", // no terminal
    timeout: 90_000,
  });
}

const WRITE_SCRIPT = JSON.stringify([
  { tool_calls: [{ id: "t1", name: "write", arguments: { path: "out.txt", operation: "create", content: "from cli" } }], finish_reason: "tool_calls" },
  { text: "wrote out.txt", finish_reason: "stop" },
]);

test("run: end to end through the CLI, with readable progress and exit code 0", () => {
  const f = setup(WRITE_SCRIPT);
  const r = run(f, "write a file", ["--allow", "READ,WRITE", "--session", "c1"]);
  assert.equal(r.status, 0, r.stderr + r.stdout);
  assert.equal(readFileSync(join(f.ws, "out.txt"), "utf8"), "from cli");
  assert.match(r.stderr, /tool write ok/);
  assert.match(r.stdout, /completed/);
  assert.match(r.stdout, /wrote out\.txt/);
  const s = spawnSync("node", [cli, "sessions", "--state", f.state, "--json"], { encoding: "utf8" });
  assert.equal(JSON.parse(s.stdout).sessions[0].outcome, "completed");
  const i = spawnSync("node", [cli, "inspect", "c1", "--state", f.state, "--json"], { encoding: "utf8" });
  assert.equal(JSON.parse(i.stdout).snapshot.final_text, "wrote out.txt");
  const rec = spawnSync("node", [cli, "recover", "--state", f.state, "--json"], { encoding: "utf8" });
  assert.equal(JSON.parse(rec.stdout).interrupted_sessions.length, 0);
});

test("run: read mode is read-only, so a write is refused and shown as denied", () => {
  const f = setup(WRITE_SCRIPT);
  const r = run(f, "write a file", ["--mode", "read"]);
  assert.ok(!existsSync(join(f.ws, "out.txt")));
  assert.match(r.stderr, /denied WRITE/);
});

const SHELL_SCRIPT = JSON.stringify([
  { tool_calls: [{ id: "t1", name: "shell", arguments: { command: "python3 make.py" } }], finish_reason: "tool_calls" },
  { text: "ok", finish_reason: "stop" },
]);

test("run: dynamic mode (the default) writes and runs build/test tools without asking, and says so", () => {
  const f = setup(WRITE_SCRIPT);
  const r = run(f, "write a file", []);
  assert.ok(existsSync(join(f.ws, "out.txt")), r.stderr);
  assert.match(r.stderr, /rule default-write-workspace approved WRITE/);
  const g = setup(SHELL_SCRIPT);
  const r2 = run(g, "run python", []);
  assert.ok(existsSync(join(g.ws, "made.txt")), r2.stderr);
  assert.match(r2.stderr, /rule default-execute-workspace approved EXECUTE/);
});

test("run: in ask mode without a terminal approvals are declined; --yes approves", () => {
  const f = setup(SHELL_SCRIPT);
  const r = run(f, "run python", ["--mode", "ask", "--allow", "READ,EXECUTE"]);
  assert.match(r.stderr, /Approval needed/);
  assert.match(r.stderr, /declined/);
  assert.ok(!existsSync(join(f.ws, "made.txt")));
  const g = setup(SHELL_SCRIPT);
  const r2 = run(g, "run python", ["--mode", "ask", "--allow", "READ,EXECUTE", "--yes"]);
  assert.equal(r2.status, 0, r2.stderr);
  assert.ok(existsSync(join(g.ws, "made.txt")));
});

test("run --json passes the host stream through unchanged", () => {
  const f = setup(WRITE_SCRIPT);
  const r = run(f, "write a file", ["--allow", "READ,WRITE", "--json"]);
  const lines = r.stdout.trim().split("\n").map((l) => JSON.parse(l));
  assert.ok(lines.some((l) => l.type === "event"));
  assert.equal(lines.at(-1).type, "result");
});

test("usage errors give exit code 2 or 1 and a message", () => {
  assert.equal(spawnSync("node", [cli], { encoding: "utf8" }).status, 2);
  assert.equal(spawnSync("node", [cli, "bogus"], { encoding: "utf8" }).status, 2);
  const r = spawnSync("node", [cli, "run"], { encoding: "utf8" });
  assert.equal(r.status, 1);
  assert.match(r.stderr, /needs a prompt/);
  const bad = setup("[]");
  const r2 = run(bad, "x", ["--allow", "BOGUS"]);
  assert.notEqual(r2.status, 0);
  assert.match(r2.stderr, /unknown permission category/);
});

test("event rendering is driven by type=event + event_type only, and never invents text", () => {
  // a known event: an automatic approval is shown with the rule, the risk, the target and the rule's reason
  assert.equal(
    renderEvent({ type: "event", event_type: "permission.auto_granted", payload: { category: "WRITE", target: "/ws/out.txt", rule_id: "default-write-workspace", risk: "YELLOW", reason: "Editing files is the normal work." } }),
    "  rule default-write-workspace approved WRITE [YELLOW]: /ws/out.txt\n    why: Editing files is the normal work.",
  );
  // long targets are cut
  assert.ok((renderEvent({ type: "event", event_type: "permission.auto_granted", payload: { category: "EXECUTE", target: "x".repeat(500), rule_id: "r", risk: "YELLOW", reason: "why" } }) ?? "").length < 260);
  // an unknown event is not shown
  assert.equal(renderEvent({ type: "event", event_type: "something.new", payload: { secret: "v" } }), null);
  // an event with no event_type, or with the name in `type` (the old, wrong shape), is not shown
  assert.equal(renderEvent({ type: "event", payload: {} }), null);
  assert.equal(renderEvent({ type: "permission.auto_granted", payload: { category: "WRITE", target: "x" } }), null);
  // a message that is not an event
  assert.equal(renderEvent({ type: "result", outcome: "completed" }), null);
  // approval requests are not events and are not rendered by renderEvent
  assert.equal(renderEvent({ type: "approval_request", category: "WRITE", target: "x" }), null);
  // tool execution
  assert.equal(renderEvent({ type: "event", event_type: "tool.execution.completed", payload: { tool_id: "shell" } }), "  tool shell ok");
  // invalid JSON and non-objects are dropped by the parser
  for (const bad of ["", "not json", "[1,2]", "42", "null", '{"no_type":1}', '{"type":5}']) assert.equal(parseLine(bad), null, bad);
});

test("a plan is shown with every step's reason, and the approval prompt shows risk and why you are asked", () => {
  const text = renderPlan({ type: "plan", revised: false, plan: { objective: "Create hello.txt", steps: [{ id: "s1", action: "write hello.txt", why: "the task asks for it", tool: "write", expected_result: "file exists" }], completion_criteria: "reads back" } });
  for (const part of ["Plan:", "objective: Create hello.txt", "1. write hello.txt [write]", "why: the task asks for it", "expect: file exists", "done when: reads back"]) assert.ok(text.includes(part), part);
  const revised = renderPlan({ type: "plan", revised: true, plan: { objective: "o", steps: [], completion_criteria: "c", revision_reason: "the file already exists" } });
  assert.ok(revised.startsWith("Plan (revised):") && revised.includes("changed because: the file already exists"));
  const ask = renderApproval({ type: "approval_request", principal: "agent", category: "WRITE", target: "/ws/x", reason: "rule confirm-out: published file", risk: "YELLOW" });
  assert.ok(ask.includes("[risk YELLOW]") && ask.includes("why you are asked: rule confirm-out: published file"));
  assert.equal(renderEvent({ type: "event", event_type: "agent.plan.required", payload: { tool: "write" } }), "  refused write: no plan yet (the agent must plan before it changes anything)");
});

const PLAN_ARGS = { objective: "Create out.txt with a short text", steps: [{ id: "s1", action: "write out.txt", why: "the user asked for this file", tool: "write", expected_result: "out.txt exists" }], completion_criteria: "out.txt reads back as written" };
const PLANNED_SCRIPT = JSON.stringify([
  { tool_calls: [{ id: "p1", name: "plan", arguments: PLAN_ARGS }], finish_reason: "tool_calls" },
  { tool_calls: [{ id: "t1", name: "write", arguments: { path: "out.txt", operation: "create", content: "from cli" } }], finish_reason: "tool_calls" },
  { text: "wrote out.txt", finish_reason: "stop" },
]);

test("run: the plan is shown before the work, every step with its reason, then the write is approved by a named rule", () => {
  const f = setup(PLANNED_SCRIPT);
  const r = run(f, "make out.txt", ["--with-plan", "--no-stream"]);
  assert.equal(r.status, 0, r.stderr);
  assert.equal(readFileSync(join(f.ws, "out.txt"), "utf8"), "from cli");
  const planAt = r.stderr.indexOf("Plan:");
  const ruleAt = r.stderr.indexOf("rule default-write-workspace approved WRITE");
  assert.ok(planAt >= 0 && ruleAt > planAt, r.stderr);
  assert.match(r.stderr, /why: the user asked for this file/);
  assert.match(r.stderr, /why: Editing files is the normal work/);
});

test("run: without a plan the write is refused, nothing is written, and the person is told why", () => {
  const f = setup(WRITE_SCRIPT);
  const r = run(f, "make out.txt", ["--with-plan", "--no-stream"]);
  assert.ok(!existsSync(join(f.ws, "out.txt")), "an unplanned write must not happen");
  assert.match(r.stderr, /refused write: no plan yet/);
});

test("rules: add needs a reason, persists, lists and audits, through the CLI", () => {
  const cfgDir = mkdtempSync(join(tmpdir(), "nexdra-cfg-"));
  const rules = (...a: string[]) => spawnSync("node", [cli, "rules", ...a, "--config", cfgDir, "--json"], { encoding: "utf8" });
  const bad = rules("add", "--action", "deny", "--category", "write", "--pattern", "*/x");
  assert.notEqual(bad.status, 0);
  assert.match(bad.stderr, /reason/);
  const good = rules("add", "--id", "no-x", "--action", "deny", "--category", "write", "--pattern", "*/x", "--reason", "File x is generated and edits would be lost.");
  assert.equal(good.status, 0, good.stderr);
  const list = rules("list");
  assert.match(list.stdout, /no-x/);
  assert.match(list.stdout, /generated and edits would be lost/);
  assert.match(rules("audit").stdout, /"rule_id": "no-x"/);
});

const ACS_SCRIPT = JSON.stringify([
  { tool_calls: [{ id: "t1", name: "write", arguments: { path: "out.txt", operation: "create", content: "first" } }], finish_reason: "tool_calls" },
  { tool_calls: [{ id: "t2", name: "request_capability", arguments: { capability: "filesystem.write", scope: { path: "." }, reason: "create the output file the task asks for" } }], finish_reason: "tool_calls" },
  { tool_calls: [{ id: "t3", name: "write", arguments: { path: "out.txt", operation: "create", content: "from acs" } }], finish_reason: "tool_calls" },
  { text: "wrote out.txt", finish_reason: "stop" },
]);

test("run: a new agent defaults to ACS: the write the model never asked for is granted automatically by the policy, and no person is asked", () => {
  const f = setup(ACS_SCRIPT);
  const r = run(f, "write a file", ["--permission-mode", "acs"]);
  assert.doesNotMatch(r.stderr, /denied WRITE/, r.stderr);
  assert.equal(readFileSync(join(f.ws, "out.txt"), "utf8"), "first", r.stderr);
  assert.doesNotMatch(r.stderr, /Approval needed/);
  const g = setup(ACS_SCRIPT);
  const r2 = run(g, "write a file", ["--mode", "ask", "--default-permission"]); // no --permission-mode given: the default for a fresh configuration is ACS
  assert.match(r2.stderr, /ACS Only/);
  assert.equal(readFileSync(join(g.ws, "out.txt"), "utf8"), "first", r2.stderr);
});

test("run: with automatic acquisition off the model must ask: refused, request_capability, temporary grant", () => {
  const prev = process.env.NEXDRA_ACS_AUTO_ACQUIRE;
  process.env.NEXDRA_ACS_AUTO_ACQUIRE = "0";
  try {
    const f = setup(ACS_SCRIPT);
    const r = run(f, "write a file", ["--permission-mode", "acs"]);
    assert.match(r.stderr, /denied WRITE/);
    assert.match(r.stderr, /tool request_capability ok/);
    assert.equal(readFileSync(join(f.ws, "out.txt"), "utf8"), "from acs", r.stderr);
  } finally {
    if (prev === undefined) delete process.env.NEXDRA_ACS_AUTO_ACQUIRE;
    else process.env.NEXDRA_ACS_AUTO_ACQUIRE = prev;
  }
});

test("acs: the person reads and changes the mode with a reason; without one nothing changes", () => {
  const f = setup(WRITE_SCRIPT);
  const env = { ...process.env, NEXDRA_CONFIG_DIR: join(f.base, "cfg") };
  const x = (...a: string[]) => spawnSync("node", [cli, "acs", ...a, "--json"], { encoding: "utf8", env });
  assert.equal(JSON.parse(x("show").stdout).mode, "acs");
  const noReason = x("mode", "--to", "hybrid");
  assert.notEqual(noReason.status, 0);
  assert.equal(JSON.parse(x("show").stdout).mode, "acs");
  assert.equal(x("mode", "--to", "hybrid", "--reason", "need both checks for this project").status, 0);
  assert.equal(JSON.parse(x("show").stdout).mode, "hybrid");
  assert.equal(x("mode", "--to", "bogus", "--reason", "x y z w v").status === 0, false);
  assert.ok(x("audit").stdout.includes("need both checks for this project"));
});

test("on a terminal the workspace opens by default (alternate screen); classic, --classic, NEXDRA_UI=0 and NEXDRA_CLASSIC=1 do not", () => {
  const cli = resolve(here, "..", "nexdra.ts");
  const home = mkdtempSync(join(tmpdir(), "nx-default-ui-"));
  const run = (args: string[], env: Record<string, string>) => {
    const r = spawnSync("python3", [join(here, "pty_drive.py"), JSON.stringify([["sleep", 2.5], ["send", "\x03"], ["sleep", 0.5], ["send", "\x03"], ["sleep", 0.5]]), "--", process.execPath, cli, ...args], {
      encoding: "utf8", cwd: home, env: { ...process.env, HOME: home, TERM: "xterm-256color", NEXDRA_NO_HISTORY: "1", ...env }, timeout: 40_000,
    });
    return r.stdout ?? "";
  };
  const ALT = "\x1b[?1049h";
  assert.ok(run([], {}).includes(ALT), "default: workspace");
  assert.ok(run(["ui"], {}).includes(ALT));
  assert.ok(!run(["classic"], {}).includes(ALT), "nexdra classic");
  assert.ok(!run(["--classic"], {}).includes(ALT), "--classic");
  assert.ok(!run([], { NEXDRA_UI: "0" }).includes(ALT), "NEXDRA_UI=0");
  assert.ok(!run([], { NEXDRA_CLASSIC: "1" }).includes(ALT), "NEXDRA_CLASSIC=1");
  assert.ok(!run([], { TERM: "dumb" }).includes(ALT), "a terminal it cannot use falls back by itself");
});

test("`nexdra acs plan --task` reaches the host (the flag is passed through)", () => {
  const home = mkdtempSync(join(tmpdir(), "nx-acs-plan-"));
  const r = spawnSync(process.execPath, [resolve(here, "..", "nexdra.ts"), "acs", "plan", "--task", "edit x.py and run tests", "--config", join(home, "cfg"), "--json"], { encoding: "utf8", env: { ...process.env, HOME: home, NEXDRA_UI: "0" }, timeout: 30_000 });
  assert.equal(r.status, 0, r.stdout + r.stderr);
  assert.match(r.stdout, /"granted": false/);
  assert.match(r.stdout, /filesystem\.write/);
});

test("`nexdra limits` shows, sets, validates and resets the request limits", () => {
  const home = mkdtempSync(join(tmpdir(), "nx-limits-"));
  const run = (...a: string[]) => spawnSync(process.execPath, [resolve(here, "..", "nexdra.ts"), "limits", ...a, "--json"], { encoding: "utf8", env: { ...process.env, HOME: home, NEXDRA_CONFIG_DIR: join(home, "cfg"), NEXDRA_UI: "0" }, timeout: 30_000 });
  const show = run();
  assert.equal(show.status, 0, show.stdout + show.stderr);
  assert.match(show.stdout, /"active": false/);
  assert.match(show.stdout, /"max_wait_s": 60/);
  assert.match(run("set", "global.requests_per_minute", "12").stdout, /"requests_per_minute": 12/);
  assert.match(run("set", "provider.openrouter.max_concurrent", "2").stdout, /"openrouter"/);
  const shown = run("show").stdout;
  assert.match(shown, /"active": true/);
  assert.match(shown, /"requests_per_minute": 12/);
  const bad = run("set", "global.requests_per_minute", "0");
  assert.notEqual(bad.status, 0, "a zero limit is refused");
  assert.match(bad.stdout + bad.stderr, /from 1 to 100000/);
  assert.notEqual(run("set", "only-one-argument").status, 0);
  assert.match(run("reset").stdout, /"active": false/);
  assert.match(run("show").stdout, /"active": false/);
});

test("`nexdra network` shows, sets and resets the network settings", () => {
  const home = mkdtempSync(join(tmpdir(), "nx-network-"));
  const run = (...a: string[]) => spawnSync(process.execPath, [resolve(here, "..", "nexdra.ts"), "network", ...a, "--json"], { encoding: "utf8", env: { ...process.env, HOME: home, NEXDRA_CONFIG_DIR: join(home, "cfg"), NEXDRA_UI: "0" }, timeout: 30_000 });
  const show = run();
  assert.equal(show.status, 0, show.stdout + show.stderr);
  assert.match(show.stdout, /"idle_timeout_s": 60/);
  assert.match(run("set", "idle_timeout_s", "30").stdout, /"idle_timeout_s": 30/);
  assert.match(run("show").stdout, /"idle_timeout_s": 30/);
  assert.match(run("reset").stdout, /"idle_timeout_s": 60/);
});

test("no management command shows raw JSON to a person; --json (typed by them) is the only way to get it", () => {
  const home = mkdtempSync(join(tmpdir(), "nx-nojson-"));
  const state = join(home, "state");
  const cfgd = join(home, "cfg");
  const env = { ...process.env, HOME: home, NEXDRA_CONFIG_DIR: cfgd, NEXDRA_UI: "0", NEXDRA_NO_HISTORY: "1" };
  const go = (args: string[]) => spawnSync(process.execPath, [cli, ...args, "--state", state, "--config", cfgd], { encoding: "utf8", env, timeout: 60_000 });
  const commands: string[][] = [["limits"], ["network"], ["rules", "list"], ["acs", "show"], ["acs", "style"], ["features", "list"], ["hooks", "list"], ["sessions"], ["trust", "list"], ["access", "list"], ["pending", "list"], ["storage"], ["sandbox"], ["preset", "show"], ["help-files"], ["doctor"]];
  for (const c of commands) {
    const r = go(c);
    const out = (r.stdout ?? "").trim();
    assert.ok(out.length > 0 || r.status !== 0, `${c.join(" ")} printed nothing`);
    assert.ok(!/^[{[]/.test(out) && !/^\s*"[A-Za-z_]+":\s/m.test(out), `${c.join(" ")} shows JSON to the person:\n${out.slice(0, 300)}`);
    const j = go([...c, "--json"]);
    if (j.status === 0) assert.ok(/^[{[]/.test((j.stdout ?? "").trim()), `${c.join(" ")} --json must give the raw reply`);
  }
});

test("workspace manager: a run gives its folder a stable identity, records what the agent created, keeps the person's files theirs, and the conversation reopens its workspace", () => {
  const f = setup(WRITE_SCRIPT);
  writeFileSync(join(f.ws, "mine.txt"), "the person's file");
  const r = run(f, "write a file", ["--allow", "READ,WRITE", "--session", "c1"]);
  assert.equal(r.status, 0, r.stderr + r.stdout);
  const wsArgs = (sub: string) => spawnSync("node", [cli, "workspace", sub, "--workspace", f.ws, "--state", f.state, "--json"], { encoding: "utf8" });
  const st = JSON.parse(wsArgs("status").stdout);
  assert.match(st.workspace_id, /^ws-[0-9a-f]{12}$/);
  assert.equal(st.created_by_agent, 1, "out.txt was created by the agent");
  assert.equal(st.yours_edited_by_agent, 0, "mine.txt was not touched");
  const files = JSON.parse(wsArgs("files").stdout).files as { path: string; owner: string }[];
  assert.deepEqual(files.map((x) => [x.path, x.owner]), [["out.txt", "agent"]]);
  // the same folder reached through another spelling is the same workspace
  const again = JSON.parse(spawnSync("node", [cli, "workspace", "status", "--workspace", join(f.ws, "."), "--state", f.state, "--json"], { encoding: "utf8" }).stdout);
  assert.equal(again.workspace_id, st.workspace_id);
  // the run recorded its conversation, so reopening it finds the workspace
  const list = JSON.parse(spawnSync("node", [cli, "workspace", "list", "--state", f.state, "--json"], { encoding: "utf8" }).stdout).workspaces as { workspace_id: string; conversation_ids: string[]; status: string }[];
  assert.equal(list.length, 1);
  assert.equal(list[0].status, "active");
  assert.ok(list[0].conversation_ids.length >= 1);
  const found = JSON.parse(spawnSync("node", [cli, "workspace", "for", "--conversation", list[0].conversation_ids[0], "--state", f.state, "--json"], { encoding: "utf8" }).stdout);
  assert.equal(found.workspace_id, st.workspace_id);
  // the installation/state folder is never a workspace
  const bad = spawnSync("node", [cli, "workspace", "status", "--workspace", f.state, "--state", f.state], { encoding: "utf8" });
  assert.notEqual(bad.status, 0);
  assert.match(bad.stdout + bad.stderr, /part of Nexdra itself/);
});

test("system files: Nexdra's own files can be read but not changed by the agent unless the person says so; the person's files are not affected", () => {
  const repo = resolve(here, "..", "..", "..");
  const probe = join(repo, "nexdra-guard-probe.tmp");
  const version = readFileSync(join(repo, "VERSION"), "utf8");
  const script = (path: string) =>
    JSON.stringify([
      { tool_calls: [{ id: "t1", name: "write", arguments: { path, operation: "create", content: "x" } }], finish_reason: "tool_calls" },
      { tool_calls: [{ id: "t2", name: "write", arguments: { path: "VERSION", operation: "overwrite", content: "9.9.9\n" } }], finish_reason: "tool_calls" },
      { text: "done", finish_reason: "stop" },
    ]);
  const go = (extra: string[]) => {
    const f = setup(script("nexdra-guard-probe.tmp"));
    return spawnSync("node", [cli, "run", "edit", "--workspace", repo, "--state", f.state, "--providers", f.providers, "--register", "scripted/m", "--allow-test-providers", "--permission-mode", "traditional", "--allow", "READ,WRITE", "--no-plan", "--all-tools", ...extra], {
      env: { ...process.env, NEXDRA_CONFIG_DIR: join(f.base, "cfg"), NEXDRA_HOME: repo },
      encoding: "utf8",
      input: "",
      timeout: 90_000,
    });
  };
  try {
    const refused = go([]);
    assert.ok(!existsSync(probe), "a new file in the system area is refused too");
    assert.equal(readFileSync(join(repo, "VERSION"), "utf8"), version, "VERSION is untouched");
    assert.match(refused.stdout + refused.stderr, /Nexdra system file/);
    assert.match(refused.stdout + refused.stderr, /--allow-system-edit/, "the refusal tells how the person can allow it");
    // with the person's authorization the first write goes through (the second, to VERSION, is not repeated here to keep the repository intact)
    const f = setup(JSON.stringify([{ tool_calls: [{ id: "t1", name: "write", arguments: { path: "nexdra-guard-probe.tmp", operation: "create", content: "x" } }], finish_reason: "tool_calls" }, { text: "done", finish_reason: "stop" }]));
    const allowed = spawnSync("node", [cli, "run", "edit", "--workspace", repo, "--state", f.state, "--providers", f.providers, "--register", "scripted/m", "--allow-test-providers", "--permission-mode", "traditional", "--allow", "READ,WRITE", "--no-plan", "--all-tools", "--allow-system-edit"], {
      env: { ...process.env, NEXDRA_CONFIG_DIR: join(f.base, "cfg"), NEXDRA_HOME: repo },
      encoding: "utf8",
      input: "",
      timeout: 90_000,
    });
    assert.equal(allowed.status, 0, allowed.stderr + allowed.stdout);
    assert.ok(existsSync(probe), "with --allow-system-edit the write is allowed");
  } finally {
    rmSync(probe, { force: true });
    writeFileSync(join(repo, "VERSION"), version);
  }
});

test("behavioral rules: add, scope, conflict, show what the model is told, undo; persisted in the configuration folder, not in a conversation", () => {
  const home = mkdtempSync(join(tmpdir(), "nx-beh-"));
  const proj = join(home, "proj");
  mkdirSync(proj);
  const cfgDir = join(home, "cfg");
  const go = (...a: string[]) => spawnSync("node", [cli, "behavior", ...a, "--workspace", proj, "--config", cfgDir, "--state", join(home, "state"), "--json"], { encoding: "utf8", env: { ...process.env, HOME: home } });
  const j = (r: ReturnType<typeof go>) => JSON.parse(r.stdout);
  assert.deepEqual(j(go("list")).behavior_rules, []);
  const a = j(go("add", "Answer in Arabic", "--topic", "language"));
  assert.equal(a.changed, "added b1");
  go("add", "Developer reports in English with an Arabic summary", "--scope", "task", "--task-type", "developer report", "--topic", "language");
  go("add", "Check the files and dependencies first", "--scope", "project");
  const list = j(go("list"));
  assert.equal(list.behavior_rules.length, 3);
  assert.ok(list.behavior_rules.every((r: { applies_here: boolean }) => r.applies_here), "a project rule made in this folder applies here");
  assert.equal(list.conflicts[0].topic, "language");
  assert.equal(list.conflicts[0].wins, "b2", "the more specific task rule wins the language conflict");
  const shown = j(go("show")).text as string;
  assert.ok(shown.indexOf("[this project]") < shown.indexOf("[when: developer report]") && shown.indexOf("[when: developer report]") < shown.indexOf("[always]"), "listed most specific first: " + shown);
  assert.match(shown, /never give you a permission/);
  // the file lives in the configuration folder (survives a new conversation and an update)
  assert.ok(existsSync(join(cfgDir, "behavior.json")));
  // a secret is refused; a duplicate is refused
  assert.notEqual(go("add", "key is sk-abcdefghijklmnopqrstuvwx").status, 0); // audit-allow: deliberate fake key
  assert.notEqual(go("add", "answer in arabic", "--topic", "language").status, 0);
  go("disable", "b1");
  assert.ok(!(j(go("show")).text as string).includes("[always]"), "a disabled rule is not shown to the model");
  go("undo");
  assert.ok((j(go("show")).text as string).includes("[always]"), "undo brings it back");
  // a project rule does not apply in another project
  const other = join(home, "other");
  mkdirSync(other);
  const elsewhere = JSON.parse(spawnSync("node", [cli, "behavior", "list", "--workspace", other, "--config", cfgDir, "--state", join(home, "state"), "--json"], { encoding: "utf8", env: { ...process.env, HOME: home } }).stdout);
  assert.equal(elsewhere.behavior_rules.filter((r: { scope: string; applies_here: boolean }) => r.scope === "project" && r.applies_here).length, 0);
});

test("session delegation: a category the person delegated is approved and logged inside the workspace; one that was not still asks (and is declined without a terminal); network can never be delegated", { skip: process.platform === "win32" ? "needs a POSIX shell (python3); runs on Linux CI" : false }, () => {
  const ask = ["--mode", "ask", "--allow", "READ,EXECUTE"];
  // control: in ask mode with nobody to ask, running a command is declined
  const c = setup(SHELL_SCRIPT);
  run(c, "run python", ask);
  assert.ok(!existsSync(join(c.ws, "made.txt")), "without delegation the command waits for a person and is declined");
  // delegated EXECUTE: it runs, and the decision is in the audit log with its category and target
  const f = setup(SHELL_SCRIPT);
  const r = run(f, "run python", [...ask, "--delegate", "EXECUTE"]);
  assert.equal(r.status, 0, r.stderr + r.stdout);
  assert.ok(existsSync(join(f.ws, "made.txt")), "the delegated command ran");
  const audit = readFileSync(join(f.state, "delegation-audit.jsonl"), "utf8").trim().split(String.fromCharCode(10)).map((l) => JSON.parse(l));
  assert.ok(audit.length >= 1 && audit.every((a) => a.category === "EXECUTE" && /session delegation/.test(a.decision)), JSON.stringify(audit));
  // delegating something unrelated, or something that can never be delegated, does not approve it
  for (const other of ["WRITE", "NETWORK", "ADMINISTRATION", "BOGUS"]) {
    const g = setup(SHELL_SCRIPT);
    run(g, "run python", [...ask, "--delegate", other]);
    assert.ok(!existsSync(join(g.ws, "made.txt")), `--delegate ${other} must not approve a command`);
  }
});

test("everyday tools are offered from the first step: a model that never calls discover_capabilities can still use read, write and shell; NEXDRA_CORE_TOOLS=0 restores discovery-only", () => {
  const go = (core: string) => {
    const f = setup(WRITE_SCRIPT);
    const r = spawnSync("node", [cli, "run", "write a file", "--workspace", f.ws, "--state", f.state, "--providers", f.providers, "--register", "scripted/m", "--allow-test-providers", "--permission-mode", "traditional", "--allow", "READ,WRITE", "--no-plan"], {
      env: { ...process.env, NEXDRA_CONFIG_DIR: join(f.base, "cfg"), NEXDRA_CORE_TOOLS: core },
      encoding: "utf8",
      input: "",
      timeout: 90_000,
    });
    return { r, wrote: existsSync(join(f.ws, "out.txt")) };
  };
  const on = go("1");
  assert.equal(on.r.status, 0, on.r.stderr + on.r.stdout);
  assert.ok(on.wrote, "write was usable without any discovery step");
  const off = go("0");
  assert.ok(!off.wrote, "discovery-only: the same call is refused until the tool is loaded");
});

test("compression: on by default, saved off and on again in the configuration folder, with totals that start at zero", () => {
  const home = mkdtempSync(join(tmpdir(), "nx-comp-"));
  const go = (...a: string[]) => JSON.parse(spawnSync("node", [cli, "compression", ...a, "--config", join(home, "cfg"), "--state", join(home, "state"), "--json"], { encoding: "utf8", env: { ...process.env, HOME: home } }).stdout);
  assert.equal(go().enabled, true);
  assert.equal(go().long_results_handled, 0);
  assert.equal(go("off").enabled, false);
  assert.equal(go("show").saved_setting, false, "it stays off");
  assert.equal(go("on").enabled, true);
  assert.match(go("stats").note, /bytes, not tokens/);
});

test("conversations: a new conversation gets its own project folder, an AI title once, rename wins, reopening finds the project, and delete removes everything including the project it made", () => {
  const script = JSON.stringify([
    { tool_calls: [{ id: "t1", name: "write", arguments: { path: "out.txt", operation: "create", content: "tax" } }], finish_reason: "tool_calls" },
    { text: "wrote it", finish_reason: "stop" },
    { text: "Tax tool in Python", finish_reason: "stop" }, // the answer to the title request
  ]);
  const f = setup(script);
  const projects = join(f.base, "nexdra-projects");
  const env = { ...process.env, NEXDRA_CONFIG_DIR: join(f.base, "cfg"), NEXDRA_PROJECTS_DIR: projects };
  const base = ["--state", f.state, "--providers", f.providers, "--register", "scripted/m", "--allow-test-providers", "--permission-mode", "traditional", "--allow", "READ,WRITE", "--no-plan", "--all-tools"];
  const go = (args: string[]) => spawnSync("node", [cli, ...args], { env, encoding: "utf8", input: "", timeout: 90_000 });
  const resultOf = (out: string) => out.split("\n").map((l) => { try { return JSON.parse(l); } catch { return null; } }).filter((x) => x && x.type === "result").pop();

  // 1. a new conversation with --workspace auto: its own project folder, a model-made title
  const r1 = resultOf(go(["run", "write a tax calculator", "--workspace", "auto", "--json", ...base]).stdout);
  assert.ok(r1, "a result arrived");
  const project = String(r1.project_path);
  const norm = (p: string) => p.toLowerCase().split(String.fromCharCode(92)).join("/");
  assert.ok(norm(project).startsWith(norm(projects)), `the project is inside the projects folder: ${project}`);
  assert.equal(readFileSync(join(project, "out.txt"), "utf8"), "tax", "the agent worked inside it");
  // the scripted model answers whatever is asked next (the exact words depend on its script), so what is checked is that a title was made, once, by the model
  assert.ok(typeof r1.conversation_title === "string" && r1.conversation_title.length >= 2, "a title was made");
  assert.ok(["auto", "fallback"].includes(r1.title_source));

  // 2. the list shows the title and the project; the person renames; it wins
  const list = () => JSON.parse(go(["conversations", ...base.slice(0, 2), "--json"]).stdout).conversations as { conversation_id: string; title: string; title_source: string; project_path: string }[];
  const one = list()[0];
  assert.equal(one.title, r1.conversation_title);
  assert.equal(one.project_path.toLowerCase(), project.toLowerCase());
  assert.equal(go(["conversations", "rename", one.conversation_id, "My", "tax", "tool", "--state", f.state]).status, 0);
  assert.equal(list()[0].title, "My tax tool");
  assert.equal(list()[0].title_source, "user");

  // 3. a later request in the same conversation reuses the project and never replaces the person's title
  const r2 = resultOf(go(["run", "add tests", "--workspace", "auto", "--resume", String(r1.session_id), "--json", ...base]).stdout);
  assert.equal(String(r2.project_path).toLowerCase(), project.toLowerCase(), "the conversation found its project again");
  assert.equal(list()[0].title, "My tax tool");

  // 4. the home folder is never a workspace: the conversation's own project is used instead
  const home = join(f.base, "home");
  mkdirSync(home);
  const r3 = resultOf(spawnSync("node", [cli, "run", "hello folder", "--workspace", home, "--json", ...base], { env: { ...env, HOME: home, USERPROFILE: home }, encoding: "utf8", input: "", timeout: 90_000 }).stdout);
  assert.notEqual(String(r3.project_path).toLowerCase(), home.toLowerCase(), "not the home folder");
  assert.ok(String(r3.project_path).toLowerCase().includes("nexdra-projects"));

  // 5. delete needs --yes; with it the conversation, its saved text and the project folder Nexdra made are gone
  assert.notEqual(go(["conversations", "delete", one.conversation_id, "--state", f.state]).status, 0, "no --yes, no deletion");
  assert.ok(existsSync(project));
  const del = JSON.parse(go(["conversations", "delete", one.conversation_id, "--yes", "--state", f.state, "--json"]).stdout);
  assert.equal(del.type, "conversation_deleted");
  assert.ok(!existsSync(project), "the project Nexdra made is deleted");
  assert.ok(!list().some((c) => c.conversation_id === one.conversation_id), "the conversation is gone from the list");
  assert.ok(list().length >= 1, "the other conversation is untouched");
});

test("run --profile: read-only refuses the write, developer allows it, and an unknown profile is refused by the host", () => {
  const f = setup(WRITE_SCRIPT);
  const ro = run(f, "write a file", ["--profile", "read-only", "--session", "p1"]);
  assert.ok(!existsSync(join(f.ws, "out.txt")), "the read-only profile cannot write: " + ro.stderr + ro.stdout);
  const g = setup(WRITE_SCRIPT);
  const dev = run(g, "write a file", ["--profile", "developer", "--session", "p2"]);
  assert.equal(dev.status, 0, dev.stderr + dev.stdout);
  assert.equal(readFileSync(join(g.ws, "out.txt"), "utf8"), "from cli");
  const h = setup(WRITE_SCRIPT);
  const bad = run(h, "write a file", ["--profile", "nonsense", "--session", "p3"]);
  assert.notEqual(bad.status, 0);
  assert.match(bad.stderr + bad.stdout, /profile/i);
});
