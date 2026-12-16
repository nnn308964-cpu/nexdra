// Pure helpers for the slash-command palette: filtering, grouping and parsing a typed line. No DOM, no network.

/** True while the line is "/" followed by non-space characters: the command word is still being typed. */
export const paletteActive = (text) => /^\/[^\s]*$/.test(text);

/** Commands matching what was typed after "/": exact name first, then prefix, then substring of name, then of description or keywords. Stable within a rank. */
export function filterCommands(all, typed) {
  const q = String(typed || "").replace(/^\//, "").toLowerCase();
  if (!q) return all.slice();
  const rank = (c) => {
    const n = c.name.replace(/^\//, "").toLowerCase();
    if (n === q) return 0;
    if (n.startsWith(q)) return 1;
    if (n.includes(q)) return 2;
    if ((c.description || "").toLowerCase().includes(q) || (c.keywords || []).some((k) => k.toLowerCase().includes(q))) return 3;
    return 4;
  };
  return all.map((c, i) => ({ c, i, r: rank(c) })).filter((x) => x.r < 4).sort((a, b) => a.r - b.r || a.i - b.i).map((x) => x.c);
}

/** Groups commands by category, keeping the category order given and each group's command order. Empty groups are dropped. */
export function groupByCategory(commands, categories) {
  return categories.map((cat) => ({ category: cat, commands: commands.filter((c) => c.category === cat) })).filter((g) => g.commands.length);
}

/** "/models compare a b" -> {name:"/models", args:["compare","a","b"], raw}. Returns null when the text is not a slash command. */
export function parseSlash(text) {
  const m = /^\s*(\/[A-Za-z][\w-]*)(?:\s+([\s\S]*))?$/.exec(String(text || ""));
  if (!m) return null;
  return { name: m[1].toLowerCase(), args: (m[2] || "").trim().split(/\s+/).filter(Boolean), raw: (m[2] || "").trim() };
}

/** The argument being typed: "/mcp ge" -> {command:"/mcp", words:[], prefix:"ge", head:"/mcp "}; null if the line is not "/command " plus arguments on one line. */
export function argContext(text) {
  const m = /^(\/[A-Za-z][\w-]*) (.*)$/s.exec(text);
  if (!m || text.includes("\n")) return null;
  const rest = m[2], cut = rest.lastIndexOf(" ");
  return { command: m[1].toLowerCase(), words: (cut >= 0 ? rest.slice(0, cut) : "").split(" ").filter(Boolean), prefix: rest.slice(cut + 1), head: `${m[1]} ${cut >= 0 ? rest.slice(0, cut + 1) : ""}` };
}

/** Argument suggestions starting with what was typed (case-insensitive), kind "subcommand" first. */
export function filterArgs(items, prefix) {
  const p = String(prefix || "").toLowerCase();
  return items.filter((i) => i.name.toLowerCase().startsWith(p)).sort((a, b) => (a.kind === "subcommand" ? 0 : 1) - (b.kind === "subcommand" ? 0 : 1));
}

/** Whether a command may be run from the web interface at all. */
export const runnable = (c) => c.web.state === "ui" || c.web.state === "host-read" || c.web.state === "host-write";
