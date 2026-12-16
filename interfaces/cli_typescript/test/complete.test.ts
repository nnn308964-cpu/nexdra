// Argument completion after a command name: the pure logic (menu.ts), the source registry (complete.ts) and the classic
// prompt on an emulated terminal. The sources are faked here; tests/host.rs-style checks of `nexdra-host complete` are Rust tests.
import { test } from "node:test";
import assert from "node:assert/strict";
import { argContext, filterArgs, menuEntries, type ArgItem } from "../menu.ts";
import { argItems, clearCompletionCache, completionCommands, registerCompletion, type SourceEnv } from "../complete.ts";
import { Terminal, readLine } from "../tui.ts";
import { fakeTerminal } from "./emulator.ts";

const CMDS = [
  { name: "/mcp", description: "MCP servers", takesArgs: true },
  { name: "/adapters", description: "Adapters", takesArgs: true },
  { name: "/help", description: "Help" },
];

const env = (calls: string[][] = []): SourceEnv => ({
  host: (a) => {
    calls.push(a);
    const kind = a[a.indexOf("--kind") + 1];
    const items =
      kind === "adapters"
        ? [{ name: "github", kind: "adapter", description: "DRAFT repos", blocked: "draft: declared adapters have no runtime yet" }, { name: "Gemail", kind: "adapter", description: "DRAFT mail" }]
        : [];
    return { ok: true, line: { type: "completions", items }, error: "" };
  },
  manager: (a) =>
    a[0] === "catalog"
      ? { ok: true, data: { servers: [{ id: "github", summary: "GitHub" }, { id: "fetch", summary: "Fetch" }] } }
      : {
          ok: true,
          data: {
            extensions: [
              { id: "github", type: "mcp", name: "GitHub MCP", tools: ["get_file", "get_issue", "create_issue"] },
              { id: "gemini-docs", type: "mcp", name: "Gemini docs", missing_env: ["GEMINI_KEY"] },
            ],
            skills: [{ name: "git-helper", description: "git" }],
          },
        },
});

test("argContext finds the command, the words before, the prefix being typed and the head to keep", () => {
  assert.deepEqual(argContext("/mcp ge"), { command: "/mcp", words: [], prefix: "ge", head: "/mcp " });
  assert.deepEqual(argContext("/mcp "), { command: "/mcp", words: [], prefix: "", head: "/mcp " });
  assert.deepEqual(argContext("/adapters show gi"), { command: "/adapters", words: ["show"], prefix: "gi", head: "/adapters show " });
  assert.equal(argContext("/mcp"), null, "the command word itself is the command menu");
  assert.equal(argContext("hello /mcp ge"), null);
  assert.equal(argContext("/mcp a\nb"), null);
});

test("filterArgs: prefix, case-insensitive, alphabetical", () => {
  const items: ArgItem[] = ["get_issue", "Gemini", "fetch", "get_file", "GITHUB"].map((name) => ({ name, kind: "k", description: "" }));
  assert.deepEqual(filterArgs(items, "ge").map((i) => i.name), ["Gemini", "get_file", "get_issue"]);
  assert.deepEqual(filterArgs(items, "G").map((i) => i.name), ["Gemini", "get_file", "get_issue", "GITHUB"]);
  assert.deepEqual(filterArgs(items, "").length, 5, "everything right after the space");
});

test("/mcp after the space lists servers and their tools; blocked items stay listed and say why", () => {
  clearCompletionCache();
  const e = env();
  const all = menuEntries(CMDS, "/mcp ", (c, w) => argItems(e, c, w))!;
  assert.ok(all.some((x) => x.name === "catalog" && x.insert === "/mcp catalog "), "subcommands get a trailing space");
  const ge = menuEntries(CMDS, "/mcp ge", (c, w) => argItems(e, c, w))!;
  assert.deepEqual(ge.map((x) => x.name), ["gemini-docs", "get_file", "get_issue"]);
  assert.ok(ge[0].description.startsWith("MCP server") && ge[0].description.includes("[blocked: needs GEMINI_KEY]"), ge[0].description);
  assert.ok(ge[1].description.startsWith("tool (github)"));
  assert.equal(ge[1].insert, "/mcp get_file");
  const add = menuEntries(CMDS, "/mcp add f", (c, w) => argItems(e, c, w))!;
  assert.deepEqual(add.map((x) => x.name), ["fetch"], "add offers the catalog");
  assert.equal(menuEntries(CMDS, "/mcp suggest find", (c, w) => argItems(e, c, w)), null, "free text gets no menu");
});

test("/adapters offers subcommands, then names after show/edit, from the host's registry, cached between keys", () => {
  clearCompletionCache();
  const calls: string[][] = [];
  const e = env(calls);
  const first = menuEntries(CMDS, "/adapters ", (c, w) => argItems(e, c, w))!;
  assert.ok(["add", "edit", "list", "remove", "show"].every((n) => first.some((x) => x.name === n)));
  const show = menuEntries(CMDS, "/adapters show g", (c, w) => argItems(e, c, w))!;
  assert.deepEqual(show.map((x) => x.name), ["Gemail", "github"]);
  assert.ok(show[1].description.includes("[blocked: draft"));
  menuEntries(CMDS, "/adapters show gi", (c, w) => argItems(e, c, w));
  assert.equal(calls.filter((c) => c.includes("adapters")).length, 1, "one host call while typing");
  assert.deepEqual(calls[0].slice(0, 3), ["complete", "--kind", "adapters"]);
});

test("a command registers its source once and gets completion; unregistered commands get none", () => {
  registerCompletion("/example", { names: () => [{ name: "alpha", kind: "thing", description: "a" }] });
  assert.ok(completionCommands().includes("/example"));
  assert.deepEqual(menuEntries([...CMDS, { name: "/example", description: "", takesArgs: true }], "/example a", (c, w) => argItems(env(), c, w))!.map((x) => x.name), ["alpha"]);
  assert.equal(menuEntries(CMDS, "/help x", (c, w) => argItems(env(), c, w)), null);
  for (const c of ["/mcp", "/adapters", "/skills", "/hooks", "/workflows", "/tools"]) assert.ok(completionCommands().includes(c), c);
});

test("on the classic prompt: typing /mcp ge shows the items, Tab completes, Enter submits", async () => {
  clearCompletionCache();
  const f = fakeTerminal(70);
  const term = new Terminal(f.input, f.output, false);
  const e = env();
  const p = readLine(term, { prompt: "> ", commands: CMDS, args: (c, w) => argItems(e, c, w) });
  for (const ch of "/mcp ge") await f.type(ch);
  const l = f.screen.lines();
  assert.equal(l[0], "> /mcp ge");
  assert.ok(l.some((x) => x.includes("gemini-docs") && x.includes("MCP server")), l.join("|"));
  assert.ok(l.some((x) => x.includes("get_issue")), l.join("|"));
  assert.ok(l.some((x) => x.includes("ITEMS 1-3 / 3")), l.join("|"));
  await f.type("\x1b[B"); // Down: get_file
  await f.type("\t");
  assert.equal(f.screen.lines()[0], "> /mcp get_file");
  await f.type("\r");
  assert.deepEqual(await p, { kind: "line", text: "/mcp get_file" });
});

test("a word that already is an item is submitted as typed; final values get no trailing space", () => {
  clearCompletionCache();
  const e = env();
  const exact = menuEntries([{ name: "/mode", description: "", takesArgs: true }], "/mode ask", (c, w) => argItems(e, c, w))!;
  assert.equal(exact[0].insert, "/mode ask", "Enter submits /mode ask instead of inserting");
  const partial = menuEntries([{ name: "/mode", description: "", takesArgs: true }], "/mode as", (c, w) => argItems(e, c, w))!;
  assert.equal(partial[0].insert, "/mode ask");
  assert.equal(menuEntries(CMDS, "/mcp catalog", (c, w) => argItems(e, c, w))![0].insert, "/mcp catalog");
});

test("every slash command registers a completion source or declares, with a reason, that it has none (a new command cannot be forgotten)", async () => {
  const { COMMANDS } = await import("../repl.ts");
  const { completionDeclared } = await import("../complete.ts");
  const missing = COMMANDS.map((c: { name: string }) => c.name).filter((n: string) => !completionDeclared(n));
  assert.deepEqual(missing, [], `these commands have no completion source and no noCompletion declaration: ${missing.join(", ")}`);
});

test("the shared command catalog (used by the web palette) and the terminal's COMMANDS list agree, and web read-only calls are fixed", async () => {
  const { COMMANDS } = await import("../repl.ts");
  const { COMMAND_CATALOG, CATEGORIES, webReadCall, findCommand } = await import("../../../protocols/sdk/typescript/nexdra_commands.ts");
  const cli = COMMANDS.map((c: { name: string }) => c.name).sort(), cat = COMMAND_CATALOG.map((c) => c.name).sort();
  assert.deepEqual(cat.filter((n) => !cli.includes(n)), [], "in the catalog but not in the terminal");
  assert.deepEqual(cli.filter((n: string) => !cat.includes(n)), [], "in the terminal but not in the catalog (add it to protocols/sdk/typescript/nexdra_commands.ts)");
  assert.equal(new Set(cat).size, cat.length);
  for (const c of COMMAND_CATALOG) {
    assert.ok(CATEGORIES.includes(c.category), c.name);
    if (c.web.state === "host-read") for (const [k, call] of Object.entries(c.webRead!)) assert.ok(/^(|show|list)$/.test(k) && !call.some((w) => /^(set|add|remove|clear|reset|approve|reject|apply|grant|revoke|prune|on|off)$/.test(w)), `${c.name} ${k} is not a read-only call`);
    else assert.equal(c.webRead, undefined, c.name);
  }
  assert.deepEqual(webReadCall("/doctor", []), ["doctor"]);
  assert.deepEqual(webReadCall("network", ["show"]), ["network", "show"]);
  for (const [id, a] of [["network", ["set", "x", "1"]], ["network", ["show", "--apply"]], ["rollback", []], ["web", []], ["nope", []], ["doctor", ["x"]]] as [string, string[]][]) assert.equal(webReadCall(id, a), null, id + " " + a);
  assert.equal(findCommand("/Doctor")?.id, "doctor");
});

test("the new fixed-value lists complete by prefix and /secrets offers names only", async () => {
  const { argItems } = await import("../complete.ts");
  const env = { host: () => ({ ok: true, line: null, error: "" }), manager: () => ({ ok: true, data: {} }) };
  const names = (cmd: string, words: string[] = []) => (argItems(env, cmd, words) ?? []).map((i: { name: string }) => i.name);
  assert.ok(names("/acs").includes("mode") && names("/acs").includes("new-agent-mode") && names("/acs").includes("revoke-all") && !names("/acs").includes("grant"));
  assert.ok(names("/mcp").includes("list"));
  assert.ok(["restore", "attach", "protect", "history"].every((x) => names("/update").includes(x)));
  assert.deepEqual(names("/secrets"), ["list", "revoke"], "no `set`: a secret value never goes through the interface");
  assert.ok(names("/features").includes("registry-add") && names("/network").includes("set") && names("/limits").includes("reset"));
});

test("live lists: rules, packages, conversations and sessions are offered from the host's own replies; options appear after a subcommand", async () => {
  const { argItems } = await import("../complete.ts");
  (await import("../complete.ts")).clearCompletionCache();
  const replies: Record<string, Record<string, unknown>> = {
    rules: { rules: [{ id: "r-1", action: "DENY", category: "WRITE", pattern: "/etc/*" }] },
    features: { features: [{ id: "greeting", version: "1.0.0", enabled: false }] },
    conversations: { conversations: [{ conversation_id: "c-9", title: "fix build", requests: 3 }] },
    sessions: { sessions: [{ session_id: "s-4", state: "finished", outcome: "completed" }] },
  };
  const env = { host: (a: string[]) => ({ ok: true, line: replies[a[0]] ?? null, error: "" }), manager: () => ({ ok: true, data: {} }) };
  const names = (cmd: string, words: string[]) => (argItems(env, cmd, words) ?? []).map((i: { name: string }) => i.name);
  assert.ok(names("/rules", ["delete"]).includes("r-1"));
  assert.ok(names("/features", ["enable"]).includes("greeting"));
  assert.deepEqual(names("/resume", []), ["c-9"]);
  assert.deepEqual(names("/inspect", []), ["s-4"]);
  assert.ok(names("/rules", ["delete"]).includes("--reason") && !names("/rules", []).includes("--reason"));
  assert.ok(names("/acs", ["mode"]).includes("hybrid") && names("/allow", []).includes("WRITE"));
  const bad = { host: () => { throw new Error("host down"); }, manager: () => ({ ok: true, data: {} }) };
  assert.doesNotThrow(() => argItems(bad, "/rules", ["delete"]));
});

test("values follow their option and their position: risk levels, categories after deny, permission systems after mode", async () => {
  const { argItems } = await import("../complete.ts");
  const env = { host: () => ({ ok: true, line: null, error: "" }), manager: () => ({ ok: true, data: {} }) };
  const names = (cmd: string, words: string[]) => (argItems(env, cmd, words) ?? []).map((i: { name: string }) => i.name);
  assert.deepEqual(["GREEN", "YELLOW", "RED"].filter((x) => names("/acs", ["policy", "--auto-max-risk"]).includes(x)), ["GREEN", "YELLOW", "RED"]);
  assert.ok(names("/rules", ["deny"]).includes("NETWORK") && !names("/rules", ["deny", "WRITE"]).includes("NETWORK"));
  assert.ok(names("/rules", ["add", "--action"]).includes("prompt"));
});

test("every subcommand a completion offers is documented in COMMANDS.md (the lists cannot drift from the documentation)", async () => {
  const { readFileSync } = await import("node:fs");
  const { completionCommands, argItems } = await import("../complete.ts");
  const doc = readFileSync(new URL("../../../docs/COMMANDS.md", import.meta.url), "utf8");
  const env = { host: () => ({ ok: true, line: null, error: "" }), manager: () => ({ ok: true, data: {} }) };
  const missing: string[] = [];
  for (const c of completionCommands()) {
    for (const i of argItems(env, c, []) ?? []) if (i.kind === "subcommand" && !new RegExp(`(^|[^A-Za-z-])${i.name.replace(/[-]/g, "\-")}([^A-Za-z-]|$)`).test(doc)) missing.push(`${c} ${i.name}`);
  }
  assert.deepEqual(missing, [], `completion offers subcommands that COMMANDS.md never mentions: ${missing.join(", ")}`);
});
