// /mcp, /extensions and /skills: the person's view of what Nexdra can be extended with. The work is done by
// capabilities/mcp/mcp_manager.py (one implementation, shared with the model's own tools); this file only runs it and
// presents the answer. Nothing here installs software, stores a secret or starts a server.

import { spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

export const MANAGER = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "capabilities", "mcp", "mcp_manager.py");

let python: string | null | undefined;

/** The first interpreter that really runs Python 3 (a bare `python3` is a Microsoft Store stub on Windows). */
export function findPython(env: NodeJS.ProcessEnv = process.env): string | null {
  if (env.NEXDRA_PYTHON) return env.NEXDRA_PYTHON;
  if (python !== undefined) return python;
  const names = process.platform === "win32" ? ["python", "py", "python3"] : ["python3", "python"];
  python = names.find((n) => spawnSync(n, ["-c", "import sys; sys.exit(0 if sys.version_info[0] == 3 else 1)"], { stdio: "ignore" }).status === 0) ?? null;
  return python;
}

export type ManagerResult = { ok: boolean; data: Record<string, any> };

export function runManager(args: string[], input?: string): ManagerResult {
  const py = findPython();
  if (!py) return { ok: false, data: { error: "Python 3 was not found. Install it, or set NEXDRA_PYTHON to its path." } };
  const r = spawnSync(py, [MANAGER, ...args], { encoding: "utf8", input, timeout: 60_000 });
  const line = (r.stdout ?? "").trim().split("\n").filter(Boolean).pop() ?? "";
  try {
    const data = JSON.parse(line);
    return { ok: !data.error, data };
  } catch {
    return { ok: false, data: { error: (r.stderr || r.stdout || "the extension manager gave no answer").trim().slice(0, 400) } };
  }
}

const list = (xs: unknown): string[] => (Array.isArray(xs) ? xs.map(String) : []);

export function renderList(d: Record<string, any>): string {
  const ext: Record<string, any>[] = d.extensions ?? [];
  const sk: Record<string, any>[] = d.skills ?? [];
  const L: string[] = [];
  const mcp = ext.filter((e) => e.type === "mcp");
  const other = ext.filter((e) => e.type !== "mcp");
  L.push(`MCP servers (${mcp.length})`);
  for (const e of mcp) {
    L.push(`  ${e.id}  ${e.name}`);
    L.push(`    runs: ${e.command}   permissions: ${list(e.permissions).join(", ") || "none"}`);
    if (list(e.missing_env).length) L.push(`    NEEDS environment variable(s): ${list(e.missing_env).join(", ")}  (set before starting Nexdra)`);
  }
  if (!mcp.length) L.push("  none. /mcp catalog lists servers you can add; /mcp suggest <task> finds one for a task.");
  L.push(`Tool and hook extensions (${other.length})`);
  for (const e of other) L.push(`  ${e.id}  [${e.type}] ${e.name}${e.tools ? "  tools: " + list(e.tools).join(", ") : ""}${e.hooks ? "  hooks: " + list(e.hooks).join(", ") : ""}${e.problem ? "  PROBLEM: " + e.problem : ""}`);
  if (!other.length) L.push("  none installed (bundled extensions are always loaded; see docs/EXTENDING_NEXDRA.md to write one).");
  L.push(`Skills (${sk.length})`);
  for (const s of sk) L.push(`  ${s.name}  ${s.description}`);
  if (!sk.length) L.push("  none. /skills new <name> <description> -- <text> creates one.");
  L.push(`Folder: ${d.config_dir}`);
  return L.join("\n");
}

export function renderCatalog(d: Record<string, any>): string {
  return (d.servers ?? []).map((s: Record<string, any>) => `  ${String(s.id).padEnd(18)} ${s.installed ? "[installed] " : ""}${s.summary}`).join("\n") + "\n/mcp add <id> configures one (a server that needs a folder or file takes id key=value).";
}

export function renderSuggest(d: Record<string, any>): string {
  const s: Record<string, any>[] = d.suggestions ?? [];
  if (!s.length) return `Nothing in the catalog fits "${d.task}". /mcp new <id> <what it should do> creates a custom server you can fill in.`;
  return (
    s
      .map((x) => `  ${x.id}  ${x.installed ? "[installed] " : ""}${x.summary}\n    matched: ${list(x.matched).join(", ")}${list(x.needs).length ? "   needs: " + list(x.needs).join(", ") : ""}${list(x.env).length ? "   env: " + list(x.env).join(", ") : ""}${x.caution ? "\n    note: " + x.caution : ""}`)
      .join("\n") + `\n/mcp add ${s[0].id} configures the first one.`
  );
}

export function renderAdd(d: Record<string, any>): string {
  const L = [`Configured "${d.installed}" in ${d.dir}`, `  permissions it may ask for: ${list(d.permissions).join(", ")}`];
  if (list(d.missing_env).length) L.push(`  Before starting Nexdra, set: ${list(d.missing_env).join(", ")} (Nexdra never stores these)`);
  if (list(d.missing_programs).length) L.push(`  Not found on this system: ${list(d.missing_programs).join(", ")}`);
  if (d.setup) L.push(`  ${d.setup}`);
  if (d.caution) L.push(`  Note: ${d.caution}`);
  L.push("  Restart Nexdra to load it; you will be asked before the server is started.");
  return L.join("\n");
}

/** Splits `add id key=value ...` into the id and the parameters. */
export function addArgs(words: string[]): string[] {
  const [id, ...kv] = words;
  return ["add", id ?? "", ...kv.filter((w) => w.includes("=")).flatMap((w) => ["--param", w])];
}

export type Say = (text: string) => void;

export function mcpCommand(say: Say, arg: string): void {
  const w = arg.trim().split(/\s+/).filter(Boolean);
  const sub = w[0] ?? "";
  const show = (r: ManagerResult, f: (d: Record<string, any>) => string) => say(r.ok ? f(r.data) : `error: ${r.data.error}`);
  switch (sub) {
    case "":
    case "list":
      return show(runManager(["list"]), (d) => renderList({ ...d, skills: [], extensions: d.extensions.filter((e: any) => e.type === "mcp") }));
    case "catalog":
      return show(runManager(["catalog"]), renderCatalog);
    case "suggest":
      if (w.length < 2) return say("Usage: /mcp suggest <what you want to do>");
      return show(runManager(["suggest", ...w.slice(1)]), renderSuggest);
    case "add":
      if (!w[1]) return say("Usage: /mcp add <id> [key=value ...]   (/mcp catalog lists ids)");
      return show(runManager(addArgs(w.slice(1))), renderAdd);
    case "add-url": {
      if (!w[1] || !w[2]) return say("Usage: /mcp add-url <id> <https://address> [bearer=ENV_NAME]   (the token stays in your environment; only its name is saved)");
      const bearer = w.slice(3).find((x) => x.startsWith("bearer="))?.slice(7);
      return show(runManager(["add-url", w[1], w[2], ...(bearer ? ["--bearer-env", bearer] : [])]), (d) =>
        `Configured "${d.installed}" at ${d.url}. Nothing was contacted; the first run asks before starting it.\n  every tool is treated as needing: ${list(d.permissions).join(", ")}` +
        (list(d.missing_env).length ? `\n  set ${list(d.missing_env).join(", ")} in your environment before starting` : ""));
    }
    case "fetch-catalog": {
      if (!w[1] || !w[2]) return say("Usage: /mcp fetch-catalog <name> <https://address> sha256=<digest> | key=<public key file>");
      const opt = w.slice(3).map((x) => x.match(/^(sha256|key)=(.+)$/)).find(Boolean);
      return show(runManager(["fetch-catalog", w[1], w[2], ...(opt ? ["--" + opt[1], opt[2]] : [])]), (d) =>
        `Saved catalog "${d.saved}": ${d.entries} server(s), checked by ${d.checked_by}. Nothing was installed. See /mcp catalog.` +
        (list(d.rejected).length ? `\n  refused: ${list(d.rejected).join("; ")}` : ""));
    }
    case "drop-catalog":
      if (!w[1]) return say("Usage: /mcp drop-catalog <name>");
      return show(runManager(["drop-catalog", w[1]]), (d) => `Dropped catalog "${d.dropped}".`);
    case "remove":
      if (!w[1]) return say("Usage: /mcp remove <id>");
      return show(runManager(["remove", w[1]]), (d) => `Removed "${d.removed}". Restart Nexdra to unload it.`);
    case "new":
      if (!w[1]) return say("Usage: /mcp new <id> <what the server should do>");
      return show(runManager(["scaffold", w[1], ...w.slice(2)]), (d) => `Created "${d.created}" in ${d.dir}\n  files: ${list(d.files).join(", ")}\n  ${d.next}`);
    default:
      return say("Usage: /mcp [list|catalog|suggest <task>|add <id>|add-url <id> <address>|fetch-catalog <name> <address>|drop-catalog <name>|remove <id>|new <id> <purpose>]");
  }
}

export function extensionsCommand(say: Say, arg: string): void {
  const w = arg.trim().split(/\s+/).filter(Boolean);
  if (w[0] === "remove" && w[1]) {
    const r = runManager(["remove", w[1]]);
    return say(r.ok ? `Removed "${r.data.removed}". Restart Nexdra to unload it.` : `error: ${r.data.error}`);
  }
  if (w[0] === "bundled") {
    const r = runManager(["bundled", ...w.slice(1, 2)]);
    return say(r.ok ? `Bundled extensions (extension manager, device apps): ${r.data.bundled ? "ON" : "off"}.${r.data.note ? " " + r.data.note : ""}` : `error: ${r.data.error}`);
  }
  if (w[0] === "apps") {
    const running = w.includes("--running") || w.includes("running");
    const r = runManager(["apps", ...(running ? ["--running"] : []), ...w.slice(1).filter((x) => x !== "--running" && x !== "running")]);
    if (!r.ok) return say(`error: ${r.data.error}`);
    const d = r.data;
    return say(`${d.count} ${running ? "running program(s)" : "application(s)"} (method: ${d.method})${d.note ? "\n" + d.note : ""}\n` + (d.apps as Record<string, any>[]).slice(0, 60).map((a) => `  ${a.name}`).join("\n") + (d.count > 60 ? `\n  ... ${d.count - 60} more (filter with /extensions apps <text>)` : ""));
  }
  if (w.length && w[0] !== "list") return say("Usage: /extensions [list|remove <id>|bundled [on|off]|apps [running] [filter]]   (hooks: /hooks, MCP: /mcp, skills: /skills)");
  const r = runManager(["list"]);
  say(r.ok ? renderList(r.data) + "\nHooks: /hooks list shows them and /hooks disable|enable switches one." : `error: ${r.data.error}`);
}

export function skillsCommand(say: Say, arg: string): void {
  const m = /^new\s+(\S+)\s+(.+?)(?:\s+--\s+([\s\S]+))?$/.exec(arg.trim());
  if (m) {
    const r = runManager(["skill", m[1], m[2]], m[3] ?? `# ${m[1]}\n\n${m[2]}\n`);
    return say(r.ok ? `Created skill "${r.data.created}" in ${r.data.dir}. Edit SKILL.md there; it is available after a restart.` : `error: ${r.data.error}`);
  }
  if (arg.trim() && arg.trim() !== "list") return say("Usage: /skills | /skills new <name> <description> [-- <text of the skill>]");
  const r = runManager(["list"]);
  say(r.ok ? renderList({ ...r.data, extensions: [] }).split("\n").filter((l) => !/^(MCP|Tool and hook)|^  none (\.|installed)/.test(l) || l.startsWith("Skills")).join("\n") : `error: ${r.data.error}`);
}
