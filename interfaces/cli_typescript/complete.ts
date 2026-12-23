// Argument completion after a command name ("/mcp ge" -> the MCP servers and tools starting with "ge").
//
// Every command that takes names registers ONE source here; the menu then works for it in both interfaces with no other code.
// Lists come from the real registries (nexdra-host `complete`, the extension manager), so a tool, skill, hook, workflow,
// adapter or MCP server added later appears by itself. Completion is deterministic and local: it never calls the model.
// A source's answer is cached for a few seconds so typing does not start a process per key.

import type { ArgItem } from "./menu.ts";

export type HostLike = (args: string[]) => { ok: boolean; line: Record<string, unknown> | null; error: string };
export type ManagerLike = (args: string[]) => { ok: boolean; data: Record<string, any> };
export type SourceEnv = { host: HostLike; manager: ManagerLike; config?: string };

/** `subcommands` are offered as the first word; `names(env, words)` gives the items (all positions unless `firstOnly`). */
export type CompletionSpec = {
  subcommands?: { name: string; description: string; kind?: string }[];
  names?: (env: SourceEnv, words: string[]) => ArgItem[];
  /** Subcommands whose argument is a name from `names` (e.g. show, edit). Default: every position offers the names. */
  namedBy?: string[];
  /** Options offered once a subcommand is typed (e.g. `--reason TEXT`); they start with `--`, so they only show when the person types it. */
  /** Names are read (and the host asked) only after a subcommand is typed, so typing the command alone costs no call. */
  afterSubcommand?: boolean;
  /** Items that depend on the position and on the words before it (e.g. a category after `deny`, a risk level after `--auto-max-risk`). */
  at?: (words: string[]) => ArgItem[] | null;
  options?: { name: string; description: string }[];
  /** Cache key part when the names depend on the words typed (e.g. /mcp add lists the catalog). Default: one list per command. */
  variant?: (words: string[]) => string;
};

const REGISTRY = new Map<string, CompletionSpec>();

/** Registers a command's completion source (once, at load). A later registration for the same command replaces it. */
export function registerCompletion(command: string, spec: CompletionSpec): void {
  REGISTRY.set(command.toLowerCase(), spec);
}

export function completionCommands(): string[] {
  return [...REGISTRY.keys()].sort();
}

const CACHE_MS = 5000;
const cache = new Map<string, { at: number; items: ArgItem[] }>();

export function clearCompletionCache(): void {
  cache.clear();
}

function cached(key: string, f: () => ArgItem[]): ArgItem[] {
  const hit = cache.get(key);
  if (hit && Date.now() - hit.at < CACHE_MS) return hit.items;
  let items: ArgItem[] = [];
  try {
    items = f();
  } catch {
    items = [];
  }
  cache.set(key, { at: Date.now(), items });
  return items;
}

const sub = (xs: [string, string][]) => xs.map(([name, description]) => ({ name, description }));
/** Final values (nothing follows them): no trailing space is added when one is chosen. */
const values = (xs: [string, string][]) => xs.map(([name, description]) => ({ name, description, kind: "value" }));

/** The items the menu offers for `command` after the words already typed, or null when the command offers none. */
export function argItems(env: SourceEnv, command: string, words: string[]): ArgItem[] | null {
  const spec = REGISTRY.get(command.toLowerCase());
  if (!spec) return null;
  const out: ArgItem[] = [];
  if (words.length === 0 && spec.subcommands) out.push(...spec.subcommands.map((s) => ({ name: s.name, kind: s.kind ?? "subcommand", description: s.description })));
  const wantNames = spec.names && !(spec.afterSubcommand && words.length === 0) && (words.length === 0 || !spec.namedBy || spec.namedBy.includes(words[0]));
  if (wantNames && spec.names) out.push(...cached(`${command} ${spec.variant ? spec.variant(words) : ""}`, () => spec.names!(env, words)));
  const here = spec.at?.(words);
  if (here) out.push(...here);
  if (spec.options && words.length > 0) out.push(...spec.options.map((o) => ({ name: o.name, kind: "option", description: o.description })));
  return out.length ? out : null;
}

function hostItems(env: SourceEnv, kind: string): ArgItem[] {
  const r = env.host(["complete", "--kind", kind, ...(env.config ? ["--config", env.config] : [])]);
  const items = (r.line?.items as Record<string, unknown>[] | undefined) ?? [];
  return items.map((i) => ({ name: String(i.name ?? ""), kind: String(i.kind ?? kind), description: String(i.description ?? ""), ...(i.blocked ? { blocked: String(i.blocked) } : {}) })).filter((i) => i.name);
}

function mcpItems(env: SourceEnv, words: string[]): ArgItem[] {
  if (words[0] === "add") {
    const c = env.manager(["catalog"]);
    return ((c.data.servers ?? []) as Record<string, any>[]).map((s) => ({ name: String(s.id), kind: "catalog server", description: `${s.installed ? "[installed] " : ""}${s.summary ?? ""}` }));
  }
  const l = env.manager(["list"]);
  const out: ArgItem[] = [];
  for (const e of (l.data.extensions ?? []) as Record<string, any>[]) {
    if (e.type !== "mcp") continue;
    const missing: string[] = Array.isArray(e.missing_env) ? e.missing_env.map(String) : [];
    out.push({ name: String(e.id), kind: "MCP server", description: String(e.name ?? ""), ...(missing.length ? { blocked: `needs ${missing.join(", ")}` } : {}) });
    for (const t of Array.isArray(e.tools) ? e.tools : []) out.push({ name: String(t), kind: `tool (${e.id})`, description: "" });
  }
  return out;
}

function skillItems(env: SourceEnv): ArgItem[] {
  const l = env.manager(["list"]);
  return ((l.data.skills ?? []) as Record<string, any>[]).map((s) => ({ name: String(s.name), kind: "skill", description: String(s.description ?? "") }));
}

registerCompletion("/mcp", {
  subcommands: sub([["list", "your MCP servers and their tools"], ["catalog", "servers Nexdra can configure"], ["suggest", "find a server for a task"], ["add", "configure a catalog server"], ["add-url", "configure a server reached over HTTP"], ["fetch-catalog", "download a checked catalog of servers"], ["drop-catalog", "forget a downloaded catalog"], ["remove", "remove an installed server"], ["new", "create an empty custom server"]]),
  names: mcpItems,
  namedBy: ["add", "remove"],
  variant: (w) => (w[0] === "add" ? "add" : ""),
});
registerCompletion("/adapters", {
  subcommands: sub([["list", "all adapters and their status"], ["show", "details of one adapter"], ["add", "declare an adapter (step by step)"], ["edit", "change a declaration (shows the difference first)"], ["remove", "remove a declaration"]]),
  names: (env) => hostItems(env, "adapters"),
  namedBy: ["show", "edit", "remove"],
});
registerCompletion("/skills", { subcommands: sub([["new", "create a skill"]]), names: (env) => skillItems(env), namedBy: [] });
registerCompletion("/hooks", {
  subcommands: sub([["list", "hooks and their order"], ["disable", "disable a hook (needs --reason)"], ["enable", "enable a hook"]]),
  names: (env) => hostItems(env, "hooks"),
  namedBy: ["disable", "enable"],
});
registerCompletion("/workflows", { names: (env) => hostItems(env, "workflows") });
registerCompletion("/tools", { subcommands: sub([["list", "every tool and whether it can run here"], ["memory", "the session tool reference memory"]]), names: (env) => hostItems(env, "tools"), namedBy: [] });
registerCompletion("/permission", { subcommands: values([["acs", "capability grants decided by the engine"], ["traditional", "the classic modes"], ["hybrid", "both"]]) });
registerCompletion("/mode", { subcommands: values([["dynamic", "default: workspace writes and build/test approved and logged"], ["ask", "every write or command asks"], ["read", "read only"]]) });
registerCompletion("/lockdown", { subcommands: sub([["on", "turn Emergency Lockdown on now"], ["off", "turn it off (type: off confirm)"], ["status", "show the state"]]) });
registerCompletion("/profiles", { subcommands: values([["read-only", "read only"], ["assistant", "reads, asks before changes"], ["developer", "edits and runs in the workspace"], ["autonomous", "works on its own inside the workspace"]]) });
registerCompletion("/view", { subcommands: values([["compact", "least detail"], ["normal", "default"], ["detailed", "most detail"]]) });
registerCompletion("/acs", { subcommands: sub([["show", "current grants"], ["plan", "predict a task's capabilities"], ["policy", "ACS policy"], ["style", "named permission styles (standard, strict, turbo, ...)"], ["mode", "acs, traditional or hybrid for an agent"], ["new-agent-mode", "the mode new agents start in"], ["revoke", "revoke a grant"], ["revoke-all", "revoke every grant"], ["audit", "the ACS audit log"], ["adopt", "accept the configuration files as they are"]]) });
registerCompletion("/rules", { subcommands: sub([["list", "the rules"], ["allow", "add an allow rule"], ["prompt", "add a prompt rule"], ["deny", "add a deny rule"], ["edit", "change a rule"], ["delete", "delete a rule"], ["enable", "enable a rule"], ["disable", "disable a rule"], ["validate", "check the rules file"], ["reload", "read the rules again"], ["audit", "the rules audit log"]]) });
registerCompletion("/update", { subcommands: sub([["check", "is there a newer release"], ["status", "this install and its source"], ["retry", "retry a waiting check"], ["diff", "what would change"], ["apply", "install the update"], ["rollback", "undo the last update"], ["recover", "resolve an interrupted update"], ["cleanup", "preview or remove safe updater caches and old backups"], ["verify", "check installed files"], ["restore", "restore a removed system file"], ["source", "where updates come from"], ["detach", "stop following updates"], ["attach", "follow updates again"], ["protect", "keep a file out of updates"], ["history", "past updates"]]) });
registerCompletion("/rollback", { subcommands: values([["preview", "show what would be undone"]]) });
registerCompletion("/compact", { subcommands: sub([["auto", "automatic compaction threshold or off"]]) });

// ---- commands with fixed subcommands or values (completion for the rest of the list) ----------------------------------
const CATEGORIES: [string, string][] = [["READ", "read files"], ["WRITE", "write files"], ["EXECUTE", "run commands"], ["NETWORK", "use the network"], ["DELETE", "delete files"], ["INSTALL", "install packages"]];
const ON_OFF: [string, string][] = [["on", "turn on"], ["off", "turn off"]];
const NETWORK_KEYS: [string, string][] = [["idle_timeout_s", "seconds of silence before a stream is cut (5-600)"], ["total_factor", "total time as a multiple of the idle timeout (1-60)"], ["max_stream_s", "longest single stream in seconds (30-3600)"], ["retries_same", "retries on the same provider (0-5)"], ["continue_min_chars", "shortest partial reply worth continuing"], ["stream_fallback", "true or false: fall back to a plain request"], ["partial_continue", "true or false: continue a cut reply"], ["status_after_s", "seconds before a waiting notice (1-60)"]];
const LIMIT_KEYS: [string, string][] = [["max_wait_s", "longest wait for a free slot"], ["global.requests_per_minute", "requests per minute, all providers"], ["global.max_concurrent", "simultaneous requests, all providers"], ["provider.NAME.requests_per_minute", "per provider, per minute"], ["provider.NAME.max_concurrent", "per provider, simultaneous"]];
const showSetReset: [string, string][] = [["show", "current settings"], ["set", "change one: set KEY VALUE"], ["reset", "restore the defaults"]];

registerCompletion("/models", { subcommands: sub([["status", "background refresh state"], ["card", "details of one model"], ["compare", "compare models"], ["discover", "find models at your providers"], ["refresh", "refresh the model list now"], ["filter", "models matching a need"], ["free", "free models"], ["economical", "low-cost models"], ["local", "models on this machine"], ["list", "all known models"], ["benchmark", "measure a model"]]) });
registerCompletion("/allow", { subcommands: values(CATEGORIES) });
registerCompletion("/activity", { subcommands: values([...ON_OFF, ["clear", "clear the activity lines"]]) });
registerCompletion("/narration", { subcommands: values(ON_OFF) });
registerCompletion("/tokens", { subcommands: values(ON_OFF) });
registerCompletion("/context", { subcommands: values([["all", "everything"], ["usage", "how full the context is"], ["breakdown", "what takes the space"], ["driver", "what drives growth"], ["limits", "the limits in force"], ["cloud", "provider-side figures"], ["history", "past usage"], ["optimize", "how to use less"]]) });
registerCompletion("/memory", { subcommands: sub([["stats", "counts"], ["search", "find memory"], ["recent", "latest items"], ["retrieved", "what was retrieved"], ["inspect", "one item"], ["sources", "where items came from"], ["health", "memory health"], ["status", "on or off"], ["list", "your saved facts"], ["add", "save a fact"], ["update", "change a fact"], ["forget", "remove a fact"], ["clear", "remove all facts"], ["export", "write them to a file"], ["import", "read them from a file"], ["on", "turn memory on"], ["off", "turn memory off"]]) });
registerCompletion("/extensions", { subcommands: sub([["list", "installed extensions"], ["remove", "remove one"], ["apps", "applications on this device"]]) });
registerCompletion("/budget", { subcommands: sub([["show", "current budget"], ["configure", "change the budget"]]) });
registerCompletion("/execution", { subcommands: sub([["status", "what is running"], ["resume", "continue a suspended task"], ["stop", "stop the task"]]) });
registerCompletion("/thinking", { subcommands: sub([["summary", "what the agent did"], ["plan", "its plan"], ["steps", "its steps"], ["tools", "the tools it used"], ["context", "its context"], ["tokens", "token use"], ["history", "earlier runs"]]) });
registerCompletion("/resource", { subcommands: sub([["register", "add a resource"], ["inspect", "show one"], ["usage", "its usage specification"], ["advance", "move its status forward"], ["activate", "make it usable"], ["disable", "switch it off"], ["enable", "switch it on"], ["revoke", "revoke its access"], ["remove", "remove it"], ["audit", "its audit log"], ["rules", "its rules"]]) });
// Names only: the value of a secret is never typed into the interface, so there is no `set` here (run `nexdra secrets set NAME` in a terminal).
registerCompletion("/secrets", { subcommands: sub([["list", "the names of stored secrets (never values)"], ["revoke", "remove a stored secret"]]) });
registerCompletion("/network", { subcommands: sub(showSetReset) });
registerCompletion("/limits", { subcommands: sub(showSetReset) });
registerCompletion("/features", { subcommands: sub([["list", "installed packages"], ["recover", "recover after an interrupted operation"], ["validate", "check a package folder"], ["install", "install a package (disabled)"], ["upgrade", "upgrade a package"], ["enable", "enable a package"], ["disable", "disable a package"], ["rollback", "go back one version"], ["remove", "remove a package"], ["search", "search the registries"], ["get", "install from a registry"], ["registry-list", "your registries"], ["registry-add", "add a registry"], ["registry-remove", "remove a registry"], ["registry-keygen", "make a signing key pair"], ["registry-index", "write a registry index"]]) });
registerCompletion("/config", { subcommands: sub([["repair", "set aside a damaged file and restore the last good one"], ["encrypt-credentials", "keep stored provider keys encrypted"]]) });
registerCompletion("/deps", { subcommands: sub([["install", "install what is missing"], ["verify", "check what is installed"]]) });
registerCompletion("/storage", { subcommands: sub([["show", "what uses space"], ["set", "set a retention age: set KEY DAYS"], ["reset", "remove the policy"], ["prune", "remove old data (dry run unless --apply)"]]) });
registerCompletion("/access", { subcommands: sub([["list", "folders the sandbox may see"], ["grant", "let the sandbox see a folder: grant PATH"], ["revoke", "close one: revoke PATH"], ["clear", "close all"]]) });
registerCompletion("/trust", { subcommands: sub([["list", "trusted GitHub sources"], ["add", "trust one: add OWNER/NAME"], ["remove", "stop trusting one"], ["check", "is one trusted"]]) });
registerCompletion("/preset", { subcommands: sub([["show", "this project's mode"], ["set", "set it: set acs|traditional|hybrid"], ["clear", "remove it"]]) });
registerCompletion("/pending", { subcommands: sub([["list", "requests waiting for you"], ["approve", "approve one: approve ID"], ["reject", "reject one: reject ID"], ["clear", "reject all"]]) });
registerCompletion("/help-files", { subcommands: sub([["show", "the pages and their sizes"], ["on", "let the agent read them"], ["off", "stop that"]]) });

registerCompletion("/workspace", { subcommands: sub([["status", "this workspace: identity, files, what the agent created"], ["list", "every workspace Nexdra has worked in"], ["files", "files the agent created or changed, with their owner"], ["explain", "who owns a file and whether the agent may change it: explain PATH"], ["clean", "remove the scratch files the agent left (dry run unless --apply)"], ["switch", "work in another folder: switch PATH"]]) });

registerCompletion("/behavior", { subcommands: sub([["list", "your behavioral rules and which apply here"], ["add", "add one: add TEXT --scope global|project|task"], ["edit", "change one: edit ID TEXT"], ["enable", "turn one on"], ["disable", "turn one off"], ["delete", "remove one"], ["undo", "undo the last change"], ["show", "what the model is told"], ["session", "a rule for this conversation only: session TEXT"]]) });

registerCompletion("/compression", { subcommands: sub([["show", "is it on, and what it has done"], ["stats", "the same, with totals"], ["on", "turn it on"], ["off", "turn it off"]]) });
registerCompletion("/scroll", { subcommands: sub([["test", "show what the terminal sends when you swipe"], ["mouse", "turn mouse reporting on or off: mouse on|off"]]) });
registerCompletion("/delegation", { subcommands: sub([["status", "what is delegated now"], ["revoke", "withdraw everything delegated"]]) });

/** Commands that take no arguments, or only free text, declared on purpose so a new command cannot be forgotten. */
const NO_COMPLETION = new Map<string, string>([
  ["/help", "no arguments"], ["/provider", "a step-by-step wizard"], ["/providers", "no arguments"], ["/remove", "chooses from a list it shows"],
  ["/new", "no arguments"], ["/conversations", "chooses from a list it shows"], ["/resume", "chooses from a list it shows"], ["/capabilities", "free text"], ["/waiting", "an id shown by the command itself"], ["/diff", "no arguments"],
  ["/view", "values registered above"], ["/update-mode", "no arguments"], ["/intent", "no fixed arguments"], ["/sessions", "no arguments"], ["/inspect", "a session id typed by the person"],
  ["/recover", "no arguments"], ["/version", "no arguments"], ["/clear", "no arguments"], ["/exit", "no arguments"], ["/doctor", "no arguments"],
]);

/** Every command must either register a completion source or say, with a reason, that it has none. */
export function completionDeclared(command: string): boolean {
  const c = command.toLowerCase();
  return REGISTRY.has(c) || NO_COMPLETION.has(c);
}

// ---- items read from the real lists (what the person has now), never typed from memory --------------------------------
/** Rows of one host list as menu items. `rows` is the reply key, `id` the field to offer, `desc` builds the description. */
function listItems(env: SourceEnv, args: string[], rows: string, id: string, kind: string, desc: (r: Record<string, unknown>) => string): ArgItem[] {
  const r = env.host([...args, ...(env.config ? ["--config", env.config] : [])]);
  const list = (r.line?.[rows] as Record<string, unknown>[] | undefined) ?? [];
  return list.filter((x) => x && x[id] !== undefined && x[id] !== "").map((x) => ({ name: String(x[id]), kind, description: desc(x).slice(0, 80) }));
}
const s = (v: unknown) => (v === undefined || v === null ? "" : String(v));

const rulesItems = (env: SourceEnv) => listItems(env, ["rules", "list"], "rules", "id", "rule", (r) => `${s(r.action)} ${s(r.category)} ${s(r.pattern)}`);
const featureItems = (env: SourceEnv) => listItems(env, ["features", "list"], "features", "id", "package", (r) => `v${s(r.version)}${r.enabled === false ? " (disabled)" : ""}`);
const pendingItems = (env: SourceEnv) => listItems(env, ["pending", "list"], "pending", "id", "request", (r) => `${s(r.mode)} ${s(r.path)}`);
const trustItems = (env: SourceEnv) => listItems(env, ["trust", "list"], "sources", "repo", "source", (r) => s(r.note));
const accessItems = (env: SourceEnv) => listItems(env, ["access", "list"], "grants", "path", "folder", (r) => s(r.mode));
const sessionItems = (env: SourceEnv) => listItems(env, ["sessions"], "sessions", "session_id", "session", (r) => `${s(r.state)} ${s(r.outcome)}`.trim());
const conversationItems = (env: SourceEnv) => listItems(env, ["conversations"], "conversations", "conversation_id", "conversation", (r) => `${s(r.title)} (${s(r.requests)} requests)`);
const providerItems = (env: SourceEnv) => listItems(env, ["provider", "list"], "providers", "id", "provider", (r) => `${s(r.kind ?? r.type)} ${s(r.model)}`.trim());

const BOTH = ["acs", "traditional", "hybrid"];
registerCompletion("/rules", { ...REGISTRY.get("/rules")!, afterSubcommand: true, names: rulesItems, namedBy: ["edit", "delete", "enable", "disable"] });
registerCompletion("/features", { ...REGISTRY.get("/features")!, afterSubcommand: true, names: featureItems, namedBy: ["upgrade", "enable", "disable", "rollback", "remove"] });
registerCompletion("/pending", { ...REGISTRY.get("/pending")!, afterSubcommand: true, names: pendingItems, namedBy: ["approve", "reject"] });
registerCompletion("/trust", { ...REGISTRY.get("/trust")!, afterSubcommand: true, names: trustItems, namedBy: ["remove", "check"] });
registerCompletion("/access", { ...REGISTRY.get("/access")!, afterSubcommand: true, names: accessItems, namedBy: ["revoke"] });
registerCompletion("/resume", { names: conversationItems });
registerCompletion("/conversations", { names: conversationItems });
registerCompletion("/inspect", { names: sessionItems });
registerCompletion("/remove", { names: providerItems });
registerCompletion("/providers", { names: providerItems });
registerCompletion("/preset", { subcommands: sub([["show", "this project's mode"], ["clear", "remove it"], ["set", "set it: set acs|traditional|hybrid"]]), names: () => BOTH.map((name) => ({ name, kind: "value", description: "permission mode" })), namedBy: ["set"] });
registerCompletion("/hooks", { ...REGISTRY.get("/hooks")!, afterSubcommand: true, names: (env) => hostItems(env, "hooks"), namedBy: ["enable", "disable", "show"] });
registerCompletion("/acs", { ...REGISTRY.get("/acs")!, afterSubcommand: true, names: (_e, w) => (["mode", "new-agent-mode"].includes(w[0]) ? BOTH.map((name) => ({ name, kind: "value", description: "permission system" })) : []), namedBy: ["mode", "new-agent-mode"] });
registerCompletion("/allow", { subcommands: values(CATEGORIES), names: () => CATEGORIES.map(([name, description]) => ({ name, kind: "category", description })), namedBy: [] });
registerCompletion("/network", { ...REGISTRY.get("/network")!, names: () => NETWORK_KEYS.map(([name, description]) => ({ name, kind: "setting", description })), namedBy: ["set"] });
registerCompletion("/limits", { ...REGISTRY.get("/limits")!, names: () => LIMIT_KEYS.map(([name, description]) => ({ name, kind: "setting", description })), namedBy: ["set"] });

const REASON = { name: "--reason", description: "why: written to the audit log (required)" };
for (const [cmd, opts] of [
  ["/rules", [REASON, { name: "--priority", description: "lower numbers are checked first" }]],
  ["/hooks", [REASON]],
  ["/acs", [REASON, { name: "--agent", description: "which agent" }, { name: "--temporary", description: "grant for a limited time" }]],
  ["/features", [{ name: "--enable", description: "enable after installing" }, { name: "--allow-unsigned", description: "accept an unsigned registry" }]],
  ["/access", [{ name: "--write", description: "allow writing, not only reading" }, REASON]],
  ["/storage", [{ name: "--apply", description: "really delete (otherwise a dry run)" }]],
] as [string, { name: string; description: string }[]][]) registerCompletion(cmd, { ...REGISTRY.get(cmd)!, options: opts });

// ---- values that depend on the position or on the option just typed -------------------------------------------------------
const RISKS: [string, string][] = [["GREEN", "low risk: reading"], ["YELLOW", "medium: workspace writes, build and test"], ["RED", "high: delete, network, install"]];
const asValues = (xs: [string, string][], kind: string) => xs.map(([name, description]) => ({ name, kind, description }));
/** The value that goes with the option typed last, or null. */
function optionValue(words: string[]): ArgItem[] | null {
  const last = words[words.length - 1] ?? "";
  if (last === "--auto-max-risk" || last === "--max-risk") return asValues(RISKS, "risk");
  if (last === "--auto-categories" || last === "--category") return asValues(CATEGORIES, "category");
  if (last === "--baseline") return asValues(CATEGORIES.slice(0, 1), "category");
  if (last === "--auto-delegation") return asValues(ON_OFF.map(([n, d]) => [n === "on" ? "true" : "false", d] as [string, string]), "value");
  if (last === "--action") return asValues([["allow", "allow it"], ["prompt", "ask each time"], ["deny", "refuse it"]], "action");
  return null;
}
for (const cmd of ["/rules", "/acs"]) {
  const base = REGISTRY.get(cmd)!;
  registerCompletion(cmd, { ...base, at: (w) => optionValue(w) ?? (cmd === "/rules" && ["allow", "prompt", "deny"].includes(w[0]) && w.length === 1 ? asValues(CATEGORIES, "category") : null) });
}
// /model takes provider/model: the configured providers are offered as "provider/" (the model list needs the network, so it is chosen from /models).
registerCompletion("/model", { names: (env) => providerItems(env).map((i) => ({ ...i, name: `${i.name}/`, kind: "value", description: "then pick a model: /model " + i.name + "/MODEL" })) });
registerCompletion("/rename", {});
registerCompletion("/delete", { names: conversationItems });
registerCompletion("/projects", { subcommands: sub([["show", "where conversation projects are kept"]]) });
registerCompletion("/web", { subcommands: sub([["stop", "close the web interface"], ["no-open", "start it without opening the browser"]]) });
registerCompletion("/terminal", { subcommands: sub([["sessions", "list terminal sessions and their state"], ["open", "start an interactive session and switch to it"], ["focus", "switch your keys to an interactive session (Ctrl-] returns)"], ["logs", "show a session's output"], ["wait", "wait for a pattern or for the end of a session"], ["stop", "stop a session and what it started"], ["status", "what this machine can do, with the evidence"]]) });
