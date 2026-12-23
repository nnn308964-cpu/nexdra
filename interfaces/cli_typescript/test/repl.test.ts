// REPL flows with a FAKE host (recorded calls, canned replies) on an emulated terminal. They check the
// interaction logic and what is passed to the host; the real host is exercised in e2e.test.ts.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { offerFor } from "../offers.ts";
import { Terminal } from "../tui.ts";
import { handleLine, repl, updateBlockedMessage, type Deps, type ReplState } from "../repl.ts";
import { updateAppliedFromHistory } from "../updater.ts";
import type { HostLine } from "../render.ts";
import { fakeTerminal } from "./emulator.ts";

const KEY = "AIza-SECRET-KEY-123";
const DOWN = "\x1b[B";

function setup(replies: (args: string[], stdin?: string) => { ok: boolean; line: HostLine | null; error: string }, extra: Partial<ReplState> = {}, result: (n: number) => HostLine | null = () => null) {
  const f = fakeTerminal(80);
  const term = new Terminal(f.input, f.output, false);
  const calls: { args: string[]; stdin?: string }[] = [];
  const sessions: string[][] = [];
  const deps: Deps = {
    hostCall: (args, stdin) => {
      calls.push({ args, stdin });
      return replies(args, stdin);
    },
    runSession: async (p) => {
      sessions.push(p.hostArgs);
      p.stdout.write("fake answer\n");
      return { code: 0, result: result(sessions.length - 1) };
    },
  };
  const state: ReplState = { term, out: f.output, err: f.output, workspace: mkdtempSync(join(tmpdir(), "nexdra-ws-")), allow: ["READ"], history: [], ...extra };
  const done = repl(state, deps);
  return { ...f, state, calls, sessions, done };
}

const ok = (line: HostLine) => ({ ok: true, line, error: "" });

test("Git update history uses its shared timestamp for the TypeScript auto-relaunch handoff", () => {
  const gitTransaction = { engine: "git", at: 200, from: "1.0.0", to: "1.1.0", changed: 2, changed_paths: ["VERSION", "app/core.txt"] };
  assert.equal(updateAppliedFromHistory([gitTransaction], 199), true);
  assert.equal(updateAppliedFromHistory([gitTransaction], 201), false);
  assert.equal(updateAppliedFromHistory([{ ...gitTransaction, stage: "updater" }], 199), false);
  assert.equal(updateAppliedFromHistory([], 0), false);
});

test("blocked update guidance distinguishes Git checkouts from snapshot installs", () => {
  const git = updateBlockedMessage({ engine: "git", local_changes: 2 });
  assert.ok(git.includes("local Git change(s) block the update"));
  assert.ok(git.includes("will not stash or overwrite them"));
  assert.ok(git.includes("--discard-changes is not supported"));
  const snapshot = updateBlockedMessage({ installation_type: "PORTABLE_INSTALL", local_changes: 1 });
  assert.ok(snapshot.includes("--discard-changes replaces them (backed up first)"));
});

test("the / menu inserts /exit with the first Enter, the second Enter runs it and the REPL ends cleanly", async () => {
  const t = setup(() => ok({ type: "x" }));
  await t.type("/");
  assert.ok(t.screen.lines().some((l) => l.includes("/provider")), "menu lists the commands");
  await t.type("exi");
  await t.type("\r"); // first Enter only inserts
  assert.ok(t.screen.lines().includes("nexdra> /exit"), "the command waits in the input line, not yet run");
  await t.type("\r");
  assert.equal(await t.done, 0);
});

test("adding a provider: wizard, hidden key via stdin, model discovery, selection", async () => {
  const t = setup((args) => {
    if (args[0] === "provider" && args[1] === "add") return ok({ type: "provider_added", name: "gemini", key: "stored" });
    if (args[0] === "models") return ok({ type: "models", problem: null, models: [{ model_id: "gemini-pro", display_name: "Gemini Pro", context_tokens: 100000, tools: true }, { model_id: "gemini-flash", tools: true }] });
    if (args[0] === "model" && args[1] === "select") return ok({ type: "model_selected" });
    return ok({ type: "x" });
  });
  await t.type("/provider");
  await t.type("\r"); // menu: runs /provider
  await t.type("gem"); // pick kind, filtered
  await t.type("\r");
  await t.type("\r"); // name: default
  await t.type("\r"); // base URL: standard
  await t.type("\r"); // key: paste it now
  await t.type(KEY);
  await t.type("\r");
  assert.ok(!t.raw.join("").includes("SECRET"), "key never echoed");
  await t.type("\r"); // discover now: Yes
  await t.type("flash");
  await t.type("\r"); // choose gemini-flash
  const add = t.calls.find((c) => c.args[1] === "add")!;
  assert.deepEqual(add.args.slice(0, 7), ["provider", "add", "--name", "gemini", "--kind", "gemini", "--key-stdin"]);
  assert.equal(add.stdin, KEY + "\n");
  assert.ok(!add.args.join(" ").includes(KEY), "key must not be a command-line argument");
  assert.deepEqual(t.calls.find((c) => c.args[0] === "models")!.args.slice(0, 3), ["models", "--provider", "gemini"]);
  assert.deepEqual(t.calls.at(-1)!.args.slice(0, 6), ["model", "select", "--provider", "gemini", "--model", "gemini-flash"]);
  assert.ok(t.screen.lines().join("\n").includes("Selected gemini/gemini-flash."));
  await t.type("/exit\r");
  await t.done;
});

test("a custom provider asks for a URL; an env-var key is passed by name only", async () => {
  const t = setup(() => ok({ type: "provider_added", key: "env:MY_KEY (not set)" }));
  await t.type("/provider\r");
  await t.type("custom\r");
  await t.type("local\r");
  await t.type("http://localhost:11434/v1\r");
  await t.type(DOWN + "\r"); // use an environment variable
  await t.type("MY_KEY\r");
  const add = t.calls.find((c) => c.args[1] === "add")!;
  assert.deepEqual(add.args, ["provider", "add", "--name", "local", "--kind", "custom", "--base-url", "http://localhost:11434/v1", "--key-env", "MY_KEY"]);
  assert.equal(add.stdin, undefined);
  await t.type(DOWN + "\r"); // Later
  await t.type("/exit\r");
  await t.done;
});

test("Cloudflare asks for the account id and passes it by name; Groq and Ollama Cloud need no URL", async () => {
  const t = setup(() => ok({ type: "provider_added", key: "env:X (not set)" }));
  await t.type("/provider\r");
  await t.type("cloudflare\r");
  await t.type("cf\r");
  await t.type("0123456789abcdef0123456789abcdef\r");
  await t.type(DOWN + "\r");
  await t.type("CLOUDFLARE_API_TOKEN\r");
  const add = t.calls.find((c) => c.args[1] === "add")!;
  assert.deepEqual(add.args, ["provider", "add", "--name", "cf", "--kind", "cloudflare", "--account-id", "0123456789abcdef0123456789abcdef", "--key-env", "CLOUDFLARE_API_TOKEN"]);
  await t.type(DOWN + "\r");
  await t.type("/provider\r");
  await t.type("groq\r");
  await t.type("\r");
  await t.type("\r"); // standard endpoint
  assert.ok(t.screen.lines().join("\n").includes("API key:"), "Groq goes straight to the key question");
  await t.type("\x1b");
  await t.type("/exit\r");
  await t.done;
});

test("host errors are shown, not hidden, and the REPL keeps going", async () => {
  const t = setup((args) => (args[0] === "models" ? { ok: false, line: null, error: "authentication failed (HTTP 400)" } : ok({ type: "providers", providers: [{ name: "g", kind: "gemini", key: "stored", selected: false, base_url: "x" }] })));
  await t.type("/models\r");
  assert.ok(t.screen.lines().join("\n").includes("error: authentication failed (HTTP 400)"));
  assert.ok(t.screen.lines().join("\n").includes("Enter a model ID manually"), "a failure offers retry and manual entry");
  await t.type(DOWN + DOWN + "\r"); // Cancel: the current model is kept
  assert.ok(t.screen.lines().join("\n").includes("No change."));
  await t.type("/exit\r");
  assert.equal(await t.done, 0);
});

test("chatting needs a model; with one, the request runs with the workspace and permissions", async () => {
  let selected = false;
  const t = setup((args) => (args[0] === "model" ? ok({ type: "model", provider: selected ? "g" : null, model: selected ? "m" : null }) : ok({ type: "x" })));
  await t.type("write a file\r");
  assert.equal(t.sessions.length, 0);
  assert.ok(t.screen.lines().join("\n").includes("No model is selected yet"));
  selected = true;
  await t.type("/allow read,write\r");
  await t.type("write a file\r");
  assert.equal(t.sessions.length, 1);
  const a = t.sessions[0];
  assert.equal(a[a.indexOf("--prompt") + 1], "write a file");
  assert.equal(a[a.indexOf("--allow") + 1], "READ,WRITE");
  assert.equal(a[a.indexOf("--workspace") + 1], t.state.workspace);
  assert.ok(t.screen.lines().join("\n").includes("fake answer"));
  await t.type("/exit\r");
  await t.done;
});

test("unknown commands and a bad /workspace are reported", async () => {
  const t = setup(() => ok({ type: "x" }));
  await t.type("/nope\r");
  assert.ok(t.screen.lines().join("\n").includes("Unknown command /nope"));
  await t.type("/workspace /definitely/not/here\r");
  assert.ok(t.screen.lines().join("\n").includes("is not a directory"));
  await t.type("/exit\r");
  await t.done;
});

test("Ctrl-C twice and Ctrl-D leave the REPL", async () => {
  let t = setup(() => ok({ type: "x" }));
  await t.type("\x03");
  await t.type("\x03");
  assert.equal(await t.done, 0);
  t = setup(() => ok({ type: "x" }));
  await t.type("\x04");
  assert.equal(await t.done, 0);
});

test("a permission question is asked in the chat and answered by typing; there is no menu, and a question without text is declined with an explanation", async () => {
  const answers: unknown[] = [];
  const f = fakeTerminal(80);
  const term = new Terminal(f.input, f.output, false);
  const deps: Deps = {
    hostCall: (args) => (args[0] === "model" ? ok({ type: "model", provider: "g", model: "m" }) : ok({ type: "x" })),
    runSession: async (p) => {
      answers.push(await p.chat!("Write a.txt? Reply yes to allow it once, or no to decline."));
      answers.push(await p.ask({ type: "approval_request", category: "DELETE", reason: "DELETE requires approval", target: "a.txt" }));
      return { code: 0, result: null };
    },
  };
  const state: ReplState = { term, out: f.output, err: f.output, workspace: mkdtempSync(join(tmpdir(), "nexdra-ws-")), allow: ["READ"], history: [] };
  const done = repl(state, deps);
  await f.type("do something\r");
  const screen = () => f.screen.lines().join("\n");
  assert.ok(screen().includes("Write a.txt? Reply yes"), "the question is a chat message");
  await f.type("sure thing");
  await f.type("\r");
  assert.deepEqual(answers, ["sure thing", false], "the typed words go back unchanged (the host judges them); a question with no text is declined");
  assert.ok(screen().includes("declined"), "the person is told why");
  assert.ok(!/Approve .* for the rest of this session|Decline/.test(screen()), "no menu is drawn");
  await f.type("/exit\r");
  await done;
});

test("consecutive requests continue one conversation; /new starts another", async () => {
  const seen: string[][] = [];
  let n = 0;
  const f = fakeTerminal(80);
  const term = new Terminal(f.input, f.output, false);
  const deps: Deps = {
    hostCall: (args) => (args[0] === "model" ? ok({ type: "model", provider: "g", model: "m" }) : ok({ type: "x" })),
    runSession: async (p) => {
      seen.push(p.hostArgs);
      return { code: 0, result: { type: "result", session_id: `s${++n}`, outcome: "completed" } };
    },
  };
  const state: ReplState = { term, out: f.output, err: f.output, workspace: mkdtempSync(join(tmpdir(), "nexdra-ws-")), allow: ["READ"], history: [] };
  const done = repl(state, deps);
  await f.type("remember Alex\r");
  await f.type("what name?\r");
  await f.type("/new\r");
  await f.type("fresh start\r");
  assert.ok(!seen[0].includes("--resume"));
  assert.equal(seen[1][seen[1].indexOf("--resume") + 1], "s1");
  assert.ok(!seen[2].includes("--resume"), "/new forgets the conversation");
  await f.type("/exit\r");
  await done;
});

test("/conversations lists conversations, opens the chosen one as messages, and continues it", async () => {
  const seen: string[][] = [];
  const f = fakeTerminal(80);
  const term = new Terminal(f.input, f.output, false);
  const deps: Deps = {
    hostCall: (args) =>
      args[0] === "model"
        ? ok({ type: "model", provider: "g", model: "m" })
        : args[0] === "conversations" && args[1] === "--open"
          ? ok({ title: "Old chat", last_session_id: "s-old-2", messages: [{ role: "user", text: "hello there" }, { role: "assistant", text: "hi", tool_calls: ["read"] }] })
          : args[0] === "conversations"
            ? ok({ conversations: [{ conversation_id: "c-new", title: "Newest", updated_at: "t2", requests: 1, outcome: "completed" }, { conversation_id: "c-old", title: "Old chat", updated_at: "t1", requests: 2, outcome: "completed" }] })
            : ok({ type: "x" }),
    runSession: async (p) => {
      seen.push(p.hostArgs);
      return { code: 0, result: null };
    },
  };
  const state: ReplState = { term, out: f.output, err: f.output, workspace: mkdtempSync(join(tmpdir(), "nexdra-ws-")), allow: ["READ"], history: [] };
  const done = repl(state, deps);
  await f.type("/conversations\r");
  const shown = f.screen.lines().join("\n");
  assert.ok(shown.includes("Newest") && shown.includes("Old chat"), "titles are listed");
  await f.type(DOWN + "\r"); // second row: Old chat
  const opened = f.screen.lines().join("\n");
  assert.ok(opened.includes("you> hello there") && opened.includes("nexdra> hi [tools: read]"), opened);
  await f.type("go on\r");
  assert.equal(seen[0][seen[0].indexOf("--resume") + 1], "s-old-2", "continues from the newest session of that conversation");
  assert.equal(seen[0].indexOf("--mode"), -1, "no traditional flags unless the person set them: the agent's own permission mode applies");
  assert.equal(seen[0].indexOf("--allow"), -1);
  await f.type("/exit\r");
  await done;
});

test("/permission shows and changes the agent's permission mode through the host, with a reason", async () => {
  const calls: string[][] = [];
  const t = setup((args) => {
    calls.push(args);
    if (args[0] === "acs" && args[1] === "show") return ok({ type: "acs", mode: "acs", agent: "main", migrated: false });
    return args[0] === "model" ? ok({ type: "model", provider: "g", model: "m" }) : ok({ type: "x" });
  });
  await t.type("/permission show\r");
  assert.ok(t.screen.lines().join("\n").includes("Permission mode: acs"), t.screen.lines().join("\n"));
  await t.type("/permission hybrid\r");
  assert.ok(t.screen.lines().join("\n").includes("needs a reason"));
  assert.ok(!calls.some((c) => c[1] === "mode"), "nothing is sent without a reason");
  await t.type("/permission hybrid -- the project needs both checks\r");
  const c = calls.find((x) => x[0] === "acs" && x[1] === "mode")!;
  assert.equal(c[c.indexOf("--to") + 1], "hybrid");
  assert.equal(c[c.indexOf("--reason") + 1], "the project needs both checks");
  await t.type("/permission bogus -- x\r");
  assert.ok(t.screen.lines().join("\n").includes("Permission modes: acs, traditional, hybrid."));
  await t.type("/exit\r");
});

test("/mode shows and sets the mode, and the mode is passed to the host", async () => {
  const t = setup((args) => (args[0] === "model" ? ok({ type: "model", provider: "g", model: "m" }) : ok({ type: "x" })));
  await t.type("/mode ask\r");
  assert.ok(t.screen.lines().join("\n").includes("Mode is now ask"));
  await t.type("hello\r");
  assert.equal(t.sessions[0][t.sessions[0].indexOf("--mode") + 1], "ask");
  await t.type("/mode read\r");
  await t.type("again\r");
  assert.equal(t.sessions[1][t.sessions[1].indexOf("--mode") + 1], "read");
  await t.type("/mode bogus\r");
  assert.ok(t.screen.lines().join("\n").includes("Modes: dynamic, ask, read."));
  await t.type("/mode dynamic\r");
  assert.ok(t.screen.lines().join("\n").includes("never widens beyond the workspace"));
  await t.type("/exit\r");
  await t.done;
});

test("lines typed in the REPL are saved to the history file when one is configured", async () => {
  const file = join(mkdtempSync(join(tmpdir(), "nexdra-rh-")), "history");
  const t = setup((args) => (args[0] === "model" ? ok({ type: "model", provider: "g", model: "m" }) : ok({ type: "x" })), { historyFile: file });
  await t.type("hello world\r");
  await t.type("/mode ask\r");
  await t.type("/exit\r");
  await t.done;
  assert.deepEqual(readFileSync(file, "utf8").trim().split("\n").map((l) => JSON.parse(l)), ["hello world", "/mode ask", "/exit"]);
});

test("/rules: a rule without a reason never reaches the host; with one it does, as separate arguments", async () => {
  const t = setup((args) => (args[1] === "list" ? ok({ type: "rules", source: "defaults", warnings: [], rules: [{ id: "default-write-workspace", action: "ALLOW", category: "WRITE", pattern: "*", priority: 0, enabled: true, source: "default", reason: "Editing files is the normal work of a coding task." }] }) : ok({ type: "rules_changed" })));
  await t.type("/rules deny WRITE */secrets/*\r");
  assert.equal(t.calls.filter((c) => c.args[0] === "rules").length, 0, "no reason, no call");
  assert.ok(t.screen.lines().join("\n").includes("needs a category, a pattern and a reason"));
  await t.type("/rules deny WRITE */secrets/* priority=40 -- Secrets must never be edited by the agent.\r");
  const add = t.calls.find((c) => c.args[0] === "rules" && c.args[1] === "add")!;
  assert.deepEqual(add.args, ["rules", "add", "--action", "deny", "--category", "WRITE", "--pattern", "*/secrets/*", "--reason", "Secrets must never be edited by the agent.", "--priority", "40"]);
  await t.type("/rules delete user-1\r");
  assert.equal(t.calls.filter((c) => c.args[1] === "delete").length, 0, "removal needs a reason too");
  await t.type("/rules delete user-1 -- No longer needed because the folder is gone.\r");
  assert.deepEqual(t.calls.find((c) => c.args[1] === "delete")!.args.slice(0, 5), ["rules", "delete", "--id", "user-1", "--reason"]);
  await t.type("/rules disable user-2 -- Temporarily noisy during the migration.\r");
  assert.ok(t.calls.some((c) => c.args[1] === "disable"));
  await t.type("/rules enable user-2\r");
  assert.ok(t.calls.some((c) => c.args[1] === "enable"));
  await t.type("/rules edit user-3 priority=5 pattern=src/* -- Narrowed to the source folder only.\r");
  assert.deepEqual(t.calls.find((c) => c.args[1] === "edit")!.args.slice(0, 8), ["rules", "edit", "--id", "user-3", "--priority", "5", "--pattern", "src/*"]);
  await t.type("/rules bogus\r");
  assert.ok(t.screen.lines().join("\n").includes("Unknown rules command"));
  await t.type("/exit\r");
  await t.done;
});

test("/rules with no argument lists the rules with their reasons and offers a menu that adds a rule only with a reason", async () => {
  const t = setup((args) => (args[1] === "list" ? ok({ type: "rules", source: "file", warnings: [], rules: [{ id: "r1", action: "PROMPT", category: "EXECUTE", pattern: "cargo publish*", priority: 800, enabled: true, source: "default", reason: "Publishing is public and cannot be undone." }] }) : ok({ type: "rules_changed" })));
  await t.type("/rules\r"); // a command that takes arguments is completed first
  await t.type("\r");
  const screen = t.raw.join("");
  assert.ok(screen.includes("PROMPT EXECUTE cargo publish*") && screen.includes("why: Publishing is public and cannot be undone."));
  await t.type(DOWN + "\r"); // Add a rule
  await t.type("\r"); // allow
  await t.type("EXEC\r"); // category filtered to EXECUTE
  await t.type("make clean*\r"); // pattern
  await t.type("\r"); // empty reason: refused locally
  assert.equal(t.calls.filter((c) => c.args[1] === "add").length, 0);
  assert.ok(t.screen.lines().join("\n").includes("a rule needs a reason"));
  await t.type("/exit\r");
  await t.done;
});

test("/rollback previews, asks before undoing, and uses the last session", async () => {
  const t = setup((args) => {
    if (args[0] === "rollback") return ok({ type: "rollback", dry_run: args.includes("--dry-run"), restored: ["/ws/a.txt"], removed: ["/ws/b.txt"], conflicts: [], unrecoverable: [] });
    return ok({ type: "x" });
  }, { resume: "s123" });
  await t.type("/rollback preview\r");
  assert.ok(t.raw.join("").includes("restore  /ws/a.txt") && t.raw.join("").includes("remove   /ws/b.txt"));
  assert.ok(!t.calls.some((c) => c.args[0] === "rollback" && !c.args.includes("--dry-run")), "a preview never undoes");
  await t.type("/rollback\r");
  await t.type("\r"); // runs the command (completed first because it takes arguments)
  await t.type("\r"); // Go ahead? default: No
  assert.ok(!t.calls.some((c) => c.args[0] === "rollback" && !c.args.includes("--dry-run")), "declining changes nothing");
  await t.type("/rollback\r");
  await t.type("\r");
  await t.type(DOWN + "\r"); // Yes, undo
  const real = t.calls.find((c) => c.args[0] === "rollback" && !c.args.includes("--dry-run"))!;
  assert.deepEqual(real.args.slice(0, 3), ["rollback", "--session", "s123"]);
  await t.type("/exit\r");
  await t.done;
});

test("/rollback with nothing run yet says so", async () => {
  const t = setup(() => ok({ type: "x" }));
  await t.type("/rollback\r");
  await t.type("\r");
  assert.ok(t.raw.join("").includes("Nothing to undo yet"));
  await t.type("/exit\r");
  await t.done;
});

const withModel = (args: string[]) => ok({ type: "selection", provider: "p", model: "m", args });

test("after a failure a workaround is offered as a choice, applied only if chosen, and only for that request", async () => {
  const failed = { type: "result", outcome: "model_failed", detail: "the model did not submit a plan after 4 refusals", offer: "no_plan", session_id: "s1" } as HostLine;
  // declining: one run, nothing applied
  let t = setup(withModel, {}, () => failed);
  await t.type("change the file\r");
  assert.ok(t.screen.lines().join("\n").includes("Run it again without the plan requirement?"));
  await t.type("\r"); // first item is "No, leave it"
  assert.equal(t.sessions.length, 1);
  assert.ok(!t.sessions[0].includes("--no-plan"));
  // accepting: the second run has --no-plan, and the next request does not
  t = setup(withModel, {}, (n) => (n === 0 ? failed : null));
  await t.type("change the file\r");
  await t.type(DOWN + "\r");
  assert.equal(t.sessions.length, 2);
  assert.ok(t.sessions[1].includes("--no-plan"));
  await t.type("another request\r");
  assert.ok(!t.sessions[2].includes("--no-plan"), "a workaround is per request, never sticky");
});

test("a connection failure offers trying again, and again without streaming (--no-stream)", async () => {
  const failed = { type: "result", outcome: "model_failed", detail: "generation failed: g/m: connection reset", offer: "network", session_id: "s1" } as HostLine;
  const t = setup(withModel, {}, (n) => (n < 2 ? failed : null));
  await t.type("hello\r");
  const screen = t.screen.lines().join("\n");
  assert.ok(screen.includes("Continue where it stopped") && screen.includes("--no-stream"), screen);
  await t.type(DOWN + DOWN + "\r"); // "Continue without streaming"
  assert.ok(t.sessions[1].includes("--no-stream"));
  assert.ok(t.sessions[1].includes("--resume") && t.sessions[1].includes("s1") && t.sessions[1].join(" ").includes("interrupted by a connection problem"), "continues the FAILED session: " + t.sessions[1]);
  // failed again: the second prompt is answered "No"
  await t.type("\r");
  assert.equal(t.sessions.length, 2);
});

test("the offer prompt is not shown when the failure has no workaround", async () => {
  const t = setup(withModel, {}, () => ({ type: "result", outcome: "model_failed", detail: "auth problem", offer: null }) as HostLine);
  await t.type("hello\r");
  assert.ok(!t.screen.lines().join("\n").includes("No, leave it"));
  assert.equal(t.sessions.length, 1);
});

test("offers: --no-stream and --no-plan are not offered again once used; unknown kinds offer nothing", () => {
  const r = (offer: string) => ({ type: "result", detail: "x: connection y", offer }) as HostLine;
  assert.equal(offerFor(r("network"), []).choices.length, 2);
  assert.equal(offerFor(r("network"), ["--no-stream"]).choices.length, 1);
  assert.equal(offerFor(r("no_plan"), ["--no-plan"]), null);
  assert.equal(offerFor(r("something_else"), []), null);
  assert.equal(offerFor(null, []), null);
});

test("model picker: retry after a failure, refresh, and manual ID entry used exactly as typed with a notice", async () => {
  let tries = 0;
  const t = setup((args) => {
    if (args[0] === "providers" || (args[0] === "provider" && args[1] === "list")) return ok({ type: "providers", providers: [{ name: "gemini", kind: "gemini", key: "stored", selected: false, base_url: "x" }] });
    if (args[0] === "models") return ++tries === 1 ? { ok: false, line: null, error: "timeout" } : ok({ type: "models", problem: null, models: [{ model_id: "gemini-pro", tools: true }] });
    if (args[0] === "model" && args[1] === "select") return ok({ type: "model_selected" });
    return ok({ type: "x" });
  });
  await t.type("/models\r");
  await t.type("\r"); // Retry
  assert.equal(tries, 2);
  await t.type("manual");
  await t.type("\r"); // [Enter a model ID manually]
  await t.type("vendor/custom-1\r");
  const sel = t.calls.filter((c) => c.args[0] === "model" && c.args[1] === "select");
  assert.equal(sel.length, 1);
  assert.deepEqual(sel[0].args.slice(0, 6), ["model", "select", "--provider", "gemini", "--model", "vendor/custom-1"]);
  const screen = t.raw.join("");
  assert.ok(screen.includes("not in gemini's list") && screen.includes("nothing is substituted"));
  await t.type("/exit\r");
  assert.equal(await t.done, 0);
});

test("/context asks the host for a local report, never starts a request, and does not feed the model", async () => {
  const t = setup((args) => (args[0] === "context" ? ok({ type: "context", text: "NEXDRA CONTEXT\nUsage 1K\n" }) : ok({ type: "x" })));
  await t.type("/context usage");
  await t.type("\r");
  await t.type("/context bogus");
  await t.type("\r");
  await t.type("/exit");
  await t.type("\r");
  assert.equal(await t.done, 0);
  const c = t.calls.filter((x) => x.args[0] === "context");
  assert.equal(c.length, 1, "an unknown view is rejected locally");
  assert.ok(c[0].args.includes("--view") && c[0].args.includes("usage") && c[0].args.includes("--width"));
  assert.equal(t.sessions.length, 0, "no model request was started");
  assert.ok(t.screen.lines().some((l) => l.includes("NEXDRA CONTEXT")));
  assert.ok(t.screen.lines().some((l) => l.includes("Unknown view")));
});

test("/memory and /thinking are local report calls: sub-command and words pass through, no model request starts", async () => {
  const t = setup((args) => (args[0] === "memory" ? ok({ type: "memory", text: "MEMORY STATS\nActive memories: 2\n" }) : args[0] === "thinking" ? ok({ type: "thinking", text: "THINKING latest request\n" }) : ok({ type: "x" })));
  await t.type("/memory search deploy process");
  await t.type("\r");
  await t.type("/thinking tokens");
  await t.type("\r");
  await t.type("/exit");
  await t.type("\r");
  assert.equal(await t.done, 0);
  const m = t.calls.find((x) => x.args[0] === "memory");
  assert.deepEqual(m?.args.slice(0, 4), ["memory", "search", "deploy", "process"]);
  const k = t.calls.find((x) => x.args[0] === "thinking");
  assert.deepEqual(k?.args.slice(0, 2), ["thinking", "tokens"]);
  assert.equal(t.sessions.length, 0, "no model request was started");
  assert.ok(t.screen.lines().some((l) => l.includes("Active memories: 2")));
  assert.ok(t.screen.lines().some((l) => l.includes("THINKING latest request")));
});

test("/resource passes quoted options through to the host and starts no model request", async () => {
  const t = setup((args) => (args[0] === "resource" ? ok({ type: "resource", text: "RESOURCES\nnone\n" }) : ok({ type: "x" })));
  await t.type('/resource usage draft work-mail --text "- list messages"');
  await t.type("\r");
  await t.type("/exit");
  await t.type("\r");
  assert.equal(await t.done, 0);
  const r = t.calls.find((x) => x.args[0] === "resource");
  assert.deepEqual(r?.args.slice(0, 6), ["resource", "usage", "draft", "work-mail", "--text", "- list messages"]);
  assert.equal(t.sessions.length, 0);
  assert.ok(t.screen.lines().some((l) => l.includes("RESOURCES")));
});

test("/secrets set is never forwarded: a value must not pass through the chat or arguments", async () => {
  const t = setup(() => ok({ type: "x" }));
  await t.type("/secrets set mykey");
  await t.type("\r");
  await t.type("/exit");
  await t.type("\r");
  assert.equal(await t.done, 0);
  assert.equal(t.calls.filter((x) => x.args[0] === "secrets").length, 0);
  assert.ok(t.screen.lines().some((l) => l.includes("never typed into the chat")));
});

test("/models subcommands go to the host as local card/compare/discover calls; bare /models keeps the picker", async () => {
  const t = setup((args) => {
    if (args[0] === "models" && args[1] === "card") return ok({ type: "model_intel", text: "MODEL INFORMATION\nName x\n" });
    if (args[0] === "models" && args[1] === "refresh") return ok({ type: "model_intel", providers: [{ provider: "p", listed: 3, added: 3 }] });
    return ok({ type: "x" });
  });
  await t.type("/models card p/x");
  await t.type("\r");
  await t.type("/models discover");
  await t.type("\r");
  await t.type("/models compare onlyone");
  await t.type("\r");
  await t.type("/exit");
  await t.type("\r");
  assert.equal(await t.done, 0);
  const card = t.calls.find((x) => x.args[1] === "card");
  assert.ok(card && card.args.includes("--id") && card.args.includes("p/x") && card.args.includes("--width"));
  assert.ok(t.calls.some((x) => x.args[1] === "refresh" && !x.args.includes("--force")));
  assert.equal(t.calls.filter((x) => x.args[1] === "compare").length, 0, "usage error handled locally");
  assert.ok(t.screen.lines().some((l) => l.includes("MODEL INFORMATION")));
  assert.ok(t.screen.lines().some((l) => l.includes("p: 3 listed")));
  assert.equal(t.sessions.length, 0, "no model request");
});

test("the capability plan is made again when a permission setting changes (and says when it did not change)", async () => {
  const f = fakeTerminal(300);
  let automatic = true; // the fake host's policy: flipped by the permission change
  const deps: Deps = {
    hostCall: (args) => {
      if (args[0] === "acs" && args[1] === "plan") return ok({ type: "acs_plan", mode: "acs", task: "fix x.py", note: "Nothing is granted by this.", items: [{ risk: "YELLOW", capability: "filesystem.write", disposition: automatic ? "automatic" : "approval_required", operation: "change files", scope: "x.py", why: "policy" }] } as never);
      if (args[0] === "acs" && args[1] === "mode") { automatic = false; return ok({ type: "acs_changed" } as never); }
      return ok({} as never);
    },
    runSession: async () => ({ code: 0, result: null }),
  };
  const s: ReplState = { term: new Terminal(f.input, f.output, false), out: f.output, err: f.output, workspace: mkdtempSync(join(tmpdir(), "nexdra-ws-")), allow: ["READ"], history: [] };
  await handleLine(s, deps, "/capabilities fix x.py");
  assert.equal(s.lastPlan?.task, "fix x.py");
  await handleLine(s, deps, "/permission hybrid -- testing");
  const text = f.screen.lines().join("\n").replace(/\s+/g, "");
  assert.match(text, /Thecapabilityplanchangedafter\/permissionhybrid/);
  assert.match(text, /youwillbeasked/);
  // a command that changes nothing about the plan says so, and no plan is invented when none was shown
  await handleLine(s, deps, "/allow READ");
  assert.match(f.screen.lines().join("\n").replace(/\s+/g, ""), /re-checkedafter\/allowREAD:unchanged/);
  const s2: ReplState = { ...s, lastPlan: undefined };
  const before = f.screen.lines().join("\n").replace(/\s+/g, "").length;
  await handleLine(s2, deps, "/allow READ");
  assert.ok(!/re-checked/.test(f.screen.lines().join("\n").replace(/\s+/g, "").slice(before)));
});

test("every management command of the command line is also a slash command, and runs the same implementation", async () => {
  const { COMMANDS } = await import("../repl.ts");
  const names = COMMANDS.map((c) => c.name);
  for (const n of ["/acs", "/network", "/limits", "/features", "/hooks", "/sessions", "/inspect", "/recover", "/config", "/version", "/storage", "/doctor", "/access", "/trust", "/preset", "/help-files", "/pending", "/rules", "/models", "/provider", "/memory", "/thinking", "/resource", "/secrets", "/intent"]) assert.ok(names.includes(n), `${n} is missing from the menu`);
  assert.equal(new Set(names).size, names.length, "no duplicate entries");
  const f = fakeTerminal(300);
  const deps: Deps = { hostCall: () => ok({} as never), runSession: async () => ({ code: 0, result: null }) };
  const cfgDir = mkdtempSync(join(tmpdir(), "nexdra-cfg-"));
  const s: ReplState = { term: new Terminal(f.input, f.output, false), out: f.output, err: f.output, workspace: mkdtempSync(join(tmpdir(), "nexdra-ws-")), allow: ["READ"], history: [], config: cfgDir };
  await handleLine(s, deps, "/version");
  const version = readFileSync(join(import.meta.dirname, "..", "..", "..", "VERSION"), "utf8").trim();
  assert.ok(f.screen.lines().join("\n").includes(version), "the version command prints the VERSION");
  await handleLine(s, deps, "/network show");
  assert.match(f.screen.lines().join("\n"), /timeout|retries|network/i);
  await handleLine(s, deps, "/limits show");
  assert.match(f.screen.lines().join("\n"), /max_wait_s/);
});

test("recognizeStyleRequest: only a whole line that asks for a style is a request; a longer sentence is an ordinary message", async () => {
  const { recognizeStyleRequest } = await import("../repl.ts");
  for (const [line, want] of [["switch to strict mode", "strict"], ["Switch to Read Only mode.", "read-only"], ["use turbo", "turbo"], ["please set permissions to review", "review"], ["change to the edit style", "edit"], ["go unattended", "unattended"], ["set the permissions to standard!", "standard"]] as const) {
    assert.equal(recognizeStyleRequest(line), want, line);
  }
  for (const line of ["", "strict", "explain what switch to strict mode does", "switch to strict mode and then delete everything", "switch to strict mode\nrm -rf /", "use the turbo encabulator", "switch to yolo mode", "x".repeat(200)]) {
    assert.equal(recognizeStyleRequest(line), null, JSON.stringify(line));
  }
});

test("a style change typed in the conversation is confirmed by the person, never sent to the model, and changes nothing unless they type yes", async () => {
  const t = setup((args) => {
    if (args[0] === "acs" && args.length <= 3) return ok({ type: "acs_style", styles: [{ style: "turbo", summary: "fast and automatic", warning: "commands are not isolated without the sandbox" }, { style: "strict", summary: "everything asks" }] });
    if (args[0] === "acs" && args[3] === "--reason") return ok({ type: "acs_style_changed" });
    if (args[0] === "model") return ok({ type: "model", provider: "g", model: "m" }); // a model is selected, so an ordinary message reaches it
    return ok({ type: "x" });
  });
  // 1. the card is shown, a wrong answer cancels, and the model was never contacted
  await t.type("switch to turbo mode");
  await t.type("\r");
  // The terminal emulator wraps at 80 columns, so compare without whitespace.
  const flat = () => t.screen.lines().join("").replace(/\s+/g, "");
  assert.ok(flat().includes('Changethepermissionstyleto"turbo"?'));
  assert.ok(flat().includes("commandsarenotisolatedwithoutthesandbox"), "the warning of the style is shown before the person decides");
  assert.ok(flat().includes("nothingwassenttoit"));
  await t.type("y");
  await t.type("\r");
  assert.equal(t.sessions.length, 0, "no request reached the model");
  assert.equal(t.calls.filter((c) => c.args.includes("--reason")).length, 0, "'y' is not 'yes': nothing was changed");
  assert.ok(flat().includes("Cancelled:thepermissionstylewasnotchanged"));
  // 2. the whole word yes applies it, with a reason that says where it came from
  await t.type("use strict style");
  await t.type("\r");
  await t.type("yes");
  await t.type("\r");
  const change = t.calls.filter((c) => c.args[0] === "acs" && c.args.includes("--reason"));
  assert.equal(change.length, 1);
  assert.deepEqual(change[0].args.slice(0, 6), ["acs", "style", "--to", "strict", "--reason", "requested by you in the conversation"]);
  assert.equal(t.sessions.length, 0);
  // 3. a sentence that only mentions it is an ordinary message for the model
  await t.type("explain what switch to strict mode does");
  await t.type("\r");
  assert.equal(t.sessions.length, 1, "an ordinary sentence goes to the model");
  await t.type("/exit");
  await t.type("\r");
  assert.equal(await t.done, 0);
});

test("/workspace switch asks the Workspace Manager first: a refusal changes nothing, an accepted folder is used; /resume restores a conversation's workspace", async () => {
  const { workspaceSlash, conversationsCommand } = await import("../repl.ts");
  const calls: string[][] = [];
  const f = fakeTerminal(120);
  const good = mkdtempSync(join(tmpdir(), "nexdra-ws-good-"));
  const deps: Deps = {
    hostCall: (args) => {
      calls.push(args);
      if (args[0] === "workspace" && args[1] === "register") {
        return args[3].includes("state") ? { ok: false, line: null, error: "x is part of Nexdra itself" } : { ok: true, line: { type: "workspace_registered", root_path: args[3], workspace_id: "ws-abc" }, error: "" };
      }
      if (args[0] === "workspace" && args[1] === "for") return { ok: true, line: { type: "workspace_for", workspace_id: "ws-abc", root_path: good }, error: "" };
      if (args[0] === "conversations" && args[1] === "--open") return { ok: true, line: { title: "t", messages: [], last_session_id: "s9" }, error: "" };
      if (args[0] === "conversations") return { ok: true, line: { conversations: [{ conversation_id: "c1", title: "t", requests: 1 }] }, error: "" };
      return { ok: true, line: { type: "x" }, error: "" };
    },
    runSession: async () => ({ code: 0, result: null }),
  };
  const start = mkdtempSync(join(tmpdir(), "nexdra-ws-start-"));
  const s: ReplState = { term: new Terminal(f.input, f.output, false), out: f.output, err: f.output, workspace: start, allow: ["READ"], history: [] };
  workspaceSlash(s, deps, "switch /some/state/dir");
  assert.equal(s.workspace, start, "a refused folder changes nothing");
  assert.match(f.screen.lines().join("\n"), /part of Nexdra itself/);
  workspaceSlash(s, deps, `switch ${good}`);
  assert.equal(s.workspace, good);
  s.workspace = start;
  const p = conversationsCommand(s, deps);
  await new Promise((r) => setImmediate(r));
  await f.type("\r");
  await p;
  assert.equal(s.workspace, good, "the conversation's workspace is restored");
  assert.ok(calls.some((c) => c[0] === "workspace" && c[1] === "for" && c.includes("c1")));
});

test("a delegation said in the person's own words is shown, needs a yes, then travels with every request as --delegate; a no or a new workspace carries nothing", async () => {
  const { delegationRequest, chatHostArgs, handleLine } = await import("../repl.ts");
  const { recognizeDelegation } = await import("../delegation.ts");
  const f = fakeTerminal(120);
  const ws = mkdtempSync(join(tmpdir(), "nexdra-del-"));
  const s: ReplState = { term: new Terminal(f.input, f.output, false), out: f.output, err: f.output, workspace: ws, allow: ["READ"], history: [] };
  const d = recognizeDelegation("You may edit files and run build commands in this project for the whole session, don't ask me")!;
  assert.deepEqual(d, { kind: "grant", categories: ["WRITE", "EXECUTE"], broad: false });
  // a no: nothing is delegated
  await delegationRequest(s, d, async () => false);
  assert.equal(s.delegation, undefined);
  assert.ok(!chatHostArgs(s, "hi").includes("--delegate"));
  // a yes: applied, bounded to this folder, sent with the request
  const shown: string[][] = [];
  await delegationRequest(s, d, async (lines) => (shown.push(lines), true));
  assert.match(shown[0].join("\n"), /this folder only[^]*this session only[^]*network access, installing, secrets/);
  assert.deepEqual(s.delegation?.categories, ["WRITE", "EXECUTE"]);
  const args = chatHostArgs(s, "hi");
  assert.equal(args[args.indexOf("--delegate") + 1], "WRITE,EXECUTE");
  // another workspace: not in force
  const keep = s.workspace;
  s.workspace = mkdtempSync(join(tmpdir(), "nexdra-del2-"));
  assert.ok(!chatHostArgs(s, "hi").includes("--delegate"), "a delegation for one folder does not follow the person to another");
  s.workspace = keep;
  // withdrawing
  await delegationRequest(s, recognizeDelegation("Withdraw permission to run commands")!);
  assert.deepEqual(s.delegation?.categories, ["WRITE"]);
  await delegationRequest(s, recognizeDelegation("Stop all temporary powers.")!);
  assert.equal(s.delegation, undefined);
  // an ordinary sentence in handleLine is a request to the model, never a delegation
  const calls: string[][] = [];
  const deps: Deps = { hostCall: (a) => (calls.push(a), { ok: true, line: { type: "x" }, error: "" }), runSession: async () => ({ code: 0, result: null }) };
  await handleLine(s, deps, "/delegation");
  assert.match(f.screen.lines().join("\n"), /No session delegation/);
});

test("/lockdown, /waiting and /profiles pass exactly the host's own commands; turning Lockdown off needs the typed word and a bad id never reaches the host", async () => {
  const f = fakeTerminal(300);
  const calls: string[][] = [];
  const deps: Deps = {
    hostCall: (args) => {
      calls.push(args);
      if (args[0] === "lockdown") return ok({ type: "lockdown", on: args[1] === "on", ...(args[1] === "on" ? { withdrawn_prepared_actions: 2 } : {}) } as never);
      if (args[0] === "permissions-screen") return ok({ type: "permissions_screen", waiting_actions: [{ id: "pr_1", operation: "workspace.create_project", what: "Create project X?" }] } as never);
      if (args[0] === "permissions-cancel") return ok({ type: "permissions-cancel", withdrawn: true } as never);
      if (args[0] === "profiles") return ok({ type: "profiles", profiles: [{ profile: "read-only", summary: "Reads only", categories: [{ category: "WRITE", effect: "refused" }] }] } as never);
      return ok({} as never);
    },
    runSession: async () => ({ code: 0, result: null }),
  };
  const s: ReplState = { term: new Terminal(f.input, f.output, false), out: f.output, err: f.output, workspace: mkdtempSync(join(tmpdir(), "nexdra-ws-")), allow: ["READ"], history: [], state: "/tmp/st" };
  const screen = () => f.screen.lines().join("\n").replace(/\s+/g, "");
  await handleLine(s, deps, "/lockdown off");
  assert.deepEqual(calls, [], "turning it off without the typed word reaches nothing");
  assert.match(screen(), /Type\/lockdownoffconfirm/);
  await handleLine(s, deps, "/lockdown on");
  assert.deepEqual(calls.pop(), ["lockdown", "on", "--state", "/tmp/st"]);
  assert.match(screen(), /2waitingaction\(s\)werewithdrawnforgood/);
  await handleLine(s, deps, "/lockdown off confirm");
  assert.deepEqual(calls.pop(), ["lockdown", "off", "--state", "/tmp/st"]);
  await handleLine(s, deps, "/waiting");
  assert.deepEqual(calls.pop(), ["permissions-screen", "--state", "/tmp/st"]);
  assert.match(screen(), /pr_1workspace\.create_project/);
  await handleLine(s, deps, "/waiting withdraw --all");
  assert.deepEqual(calls, [], "a malformed id is refused here");
  await handleLine(s, deps, "/waiting withdraw pr_1");
  assert.deepEqual(calls.pop(), ["permissions-cancel", "--id", "pr_1", "--state", "/tmp/st"]);
  await handleLine(s, deps, "/profiles read-only");
  assert.deepEqual(calls.pop(), ["profiles", "--profile", "read-only", "--state", "/tmp/st"]);
  assert.match(screen(), /WRITE:refused/);
});
