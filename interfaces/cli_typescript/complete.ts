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
  const wantNames = spec.names && (words.length === 0 || !spec.namedBy || spec.namedBy.includes(words[0]));
  if (wantNames && spec.names) out.push(...cached(`${command} ${spec.variant ? spec.variant(words) : ""}`, () => spec.names!(env, words)));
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
  subcommands: sub([["catalog", "servers Nexdra can configure"], ["suggest", "find a server for a task"], ["add", "configure a catalog server"], ["remove", "remove an installed server"], ["new", "create an empty custom server"]]),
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
registerCompletion("/view", { subcommands: values([["compact", "least detail"], ["normal", "default"], ["detailed", "most detail"]]) });
registerCompletion("/acs", { subcommands: sub([["show", "current grants"], ["plan", "predict a task's capabilities"], ["policy", "ACS policy"], ["grant", "grant a capability"], ["revoke", "revoke a grant"], ["audit", "the ACS audit log"], ["adopt", "adopt a plan"]]) });
registerCompletion("/rules", { subcommands: sub([["list", "the rules"], ["allow", "add an allow rule"], ["prompt", "add a prompt rule"], ["deny", "add a deny rule"], ["edit", "change a rule"], ["delete", "delete a rule"], ["enable", "enable a rule"], ["disable", "disable a rule"], ["validate", "check the rules file"], ["reload", "read the rules again"], ["audit", "the rules audit log"]]) });
registerCompletion("/update", { subcommands: sub([["check", "is there a newer release"], ["status", "this install and its source"], ["retry", "retry a waiting check"], ["diff", "what would change"], ["apply", "install the update"], ["rollback", "undo the last update"], ["recover", "resolve an interrupted update"], ["cleanup", "preview or remove safe updater caches and old backups"], ["verify", "check installed files"], ["source", "where updates come from"], ["detach", "stop following updates"]]) });
registerCompletion("/rollback", { subcommands: values([["preview", "show what would be undone"]]) });
registerCompletion("/compact", { subcommands: sub([["auto", "automatic compaction threshold or off"]]) });
