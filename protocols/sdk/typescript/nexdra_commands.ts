// The canonical slash-command catalog for every interface (terminal and web). Node.js built-ins only, erasable TypeScript syntax.
//
// ONE list of command names, categories, usage, examples, risk and per-interface support. The web palette reads it through
// GET /v1/commands; the terminal's COMMANDS list is checked against it by a test (interfaces/cli_typescript/test/commands_catalog.test.ts),
// so the two cannot drift silently. It holds metadata only: no command's behaviour lives here, except the fixed, read-only host calls in
// `webRead`, which are the ONLY host operations the web interface may run for a command (see Bridge: POST /v1/commands/execute).
//
// Support states (`web.state`):
//   ui            handled inside the browser interface itself (navigation, dialogs, display preferences); no host command
//   host-read     the bridge runs one fixed, read-only `nexdra-host` call listed in `webRead` and shows its reply
//   host-write    changed through a typed settings call (nexdra_settings.ts) after the person confirms in a dialog; no free-form arguments
//   not-exposed   a real command in the terminal that the web interface does not run yet; shown, labelled, never executable
//   terminal-only belongs to the terminal (screen control, starting/stopping the web interface itself)

export type Category = "Help & Navigation" | "Models & Providers" | "Workspace & Projects" | "Agent & Execution" | "Permissions & Security" | "Tools & Extensions" | "Memory & Context" | "System & Maintenance";
export type ExecutionKind = "ui" | "host-read" | "host-write" | "security-sensitive" | "terminal-only";
export type Confirmation = "none" | "confirm" | "typed-confirmation" | "core-approval";
export type WebState = "ui" | "host-read" | "host-write" | "not-exposed" | "terminal-only";

export type CommandDefinition = {
  id: string;
  name: string;
  category: Category;
  description: string;
  usage: string;
  examples: { input: string; explanation: string }[];
  /** What the command can do at its widest (a command with read and write subcommands is as risky as its riskiest). */
  executionKind: ExecutionKind;
  confirmation: Confirmation;
  interfaceSupport: ("web" | "terminal")[];
  web: { state: WebState; note?: string };
  /** host-read only: the exact argument lists (after the command word, joined by a space) the bridge may run, and the host call each maps to. */
  webRead?: Record<string, string[]>;
  keywords: string[];
};

type Row = [name: string, category: Category, description: string, usage: string, example: [string, string], kind: ExecutionKind, confirm: Confirmation, web: WebState, extra?: { note?: string; read?: Record<string, string[]>; keywords?: string[] }];

const H = "Help & Navigation", M = "Models & Providers", W = "Workspace & Projects", A = "Agent & Execution", P = "Permissions & Security", T = "Tools & Extensions", C = "Memory & Context", S = "System & Maintenance";
const TERMINAL = "This command belongs to the terminal.";
const NOT_YET = "Not available in the web interface yet. Run it in the terminal.";

const ROWS: Row[] = [
  // Help & Navigation
  ["/help", H, "Show what you can do and every command", "/help", ["/help", "Opens the command list"], "ui", "none", "ui"],
  ["/new", H, "Start a new conversation", "/new", ["/new", "Starts a fresh conversation"], "ui", "none", "ui"],
  ["/rename", H, "Rename the current conversation", "/rename <title>", ["/rename Nexdra UI redesign", "Sets the title of the open conversation"], "host-write", "none", "ui", { note: "Uses the same conversation API as the rename button." }],
  ["/delete", H, "Delete a conversation and everything kept for it", "/delete", ["/delete", "Asks you to confirm, then deletes the open conversation"], "host-write", "typed-confirmation", "ui", { note: "Always asks first; the deletion is irreversible." }],
  ["/conversations", H, "Browse saved conversations", "/conversations", ["/conversations", "Opens the conversation list"], "ui", "none", "ui"],
  ["/resume", H, "Choose and continue an earlier conversation", "/resume", ["/resume", "Opens the conversation list"], "ui", "none", "ui"],
  ["/projects", H, "Where conversation projects are kept (show or change)", "/projects [path]", ["/projects", "Shows the projects folder"], "host-write", "confirm", "not-exposed", { note: NOT_YET }],
  ["/clear", H, "Clear the screen", "/clear", ["/clear", "Clears the terminal screen"], "terminal-only", "none", "terminal-only", { note: TERMINAL }],
  ["/exit", H, "Quit", "/exit", ["/exit", "Leaves the terminal workspace"], "terminal-only", "none", "terminal-only", { note: TERMINAL }],
  // Models & Providers
  ["/provider", M, "Add an AI provider (Gemini, OpenRouter, OpenAI, Anthropic, Groq, Ollama Cloud, Cloudflare, custom)", "/provider", ["/provider", "Starts the provider setup flow (the key is typed hidden)"], "security-sensitive", "core-approval", "host-write", { note: "Opens a secure dialog: the key is masked, sent once to the host on standard input, and never shown or kept by the page." }],
  ["/providers", M, "List the configured providers", "/providers", ["/providers", "Lists configured providers (never their keys)"], "host-read", "none", "host-read", { read: { "": ["provider", "list"] } }],
  ["/remove", M, "Remove a provider and its stored key", "/remove [name]", ["/remove", "Removes a provider after confirmation"], "security-sensitive", "typed-confirmation", "not-exposed", { note: NOT_YET }],
  ["/models", M, "Choose a model; or: card <id> | compare <a> <b> | discover | refresh | filter | free | economical | local | list | benchmark <id>", "/models [status|card|compare|discover|refresh|filter|free|economical|local|list|benchmark] [args]", ["/models compare openai/gpt-x openrouter/model-y", "Compares two models"], "host-write", "confirm", "not-exposed", { note: NOT_YET }],
  ["/model", M, "Show the selected model (or /model [provider/]id to set it)", "/model [provider/]id", ["/model openrouter/deepseek-v4-flash", "Selects that model"], "host-write", "confirm", "host-read", { note: "Shows the selected model. /model provider/id opens a confirmation dialog to change it.", read: { "": ["model", "show"] } }],
  // Workspace & Projects
  ["/workspace", W, "Show or set the working directory", "/workspace [status|list|files|explain PATH|clean|switch PATH]", ["/workspace status", "Shows the active workspace"], "host-write", "confirm", "not-exposed", { note: NOT_YET }],
  ["/diff", W, "Show what the agent changed in the last request (a diff per file)", "/diff", ["/diff", "Shows the last request's file changes"], "host-read", "none", "not-exposed", { note: NOT_YET }],
  ["/rollback", W, "Undo the file changes the agent made in the last request (/rollback preview to see them first)", "/rollback [preview]", ["/rollback preview", "Shows what would be undone, without undoing it"], "host-write", "typed-confirmation", "not-exposed", { note: "Rollback changes files, so it stays in the terminal until the web interface has a safe preview-and-confirm flow for it." }],
  ["/deps", W, "Dependencies and what they enable: /deps, /deps install <name>, /deps verify <name>", "/deps [install <name>|verify <name>]", ["/deps", "Lists dependencies"], "host-write", "confirm", "not-exposed", { note: NOT_YET }],
  // Agent & Execution
  ["/capabilities", A, "Predict which capabilities a task will need and how each would be handled (grants nothing)", "/capabilities <task>", ["/capabilities refactor the parser", "Predicts what the task would need"], "host-read", "none", "not-exposed", { note: NOT_YET }],
  ["/delegation", A, "What you allowed the agent to do without asking, for this session", "/delegation [status|revoke]", ["/delegation status", "Shows delegated authority"], "security-sensitive", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/activity", A, "What the agent is doing: show, on|off, clear", "/activity [on|off|clear]", ["/activity on", "Turns the activity view on"], "ui", "none", "not-exposed", { note: "The web run view is always on; the terminal's /activity switch has no web equivalent." }],
  ["/narration", A, "Live narration of what the agent does (sentences derived from real events)", "/narration [on|off]", ["/narration on", "Turns narration on"], "ui", "none", "not-exposed", { note: "Narration is a terminal feature. The web run view shows the host's real events directly." }],
  ["/view", A, "How much is shown while the agent works: compact, normal or detailed", "/view [compact|normal|detailed]", ["/view detailed", "Shows the most detail"], "ui", "none", "ui", { note: "In the web interface this sets the run view's detail in this browser only." }],
  ["/update-mode", A, "Enter update mode: shows what would change, asks, then installs", "/update-mode", ["/update-mode", "Opens the guided update screen"], "host-write", "core-approval", "terminal-only", { note: "Updating replaces the running application, so it is done from the terminal." }],
  ["/update", A, "Update Nexdra: check, status, retry, diff, apply, rollback, verify, source, detach", "/update [check|status|retry|diff|apply|rollback|verify|source|detach]", ["/update status", "Shows the install and its update source"], "host-write", "core-approval", "terminal-only", { note: "Updating replaces the running application, so it is done from the terminal." }],
  ["/execution", A, "The last request's outcome: status, resume, stop", "/execution [status|resume|stop]", ["/execution status", "Shows what is running"], "host-write", "confirm", "not-exposed", { note: "The Stop button in the composer cancels the running request." }],
  ["/thinking", A, "What the agent did (observed events only; never private reasoning)", "/thinking [summary|plan|steps|tools|context|tokens|history]", ["/thinking tools", "Lists the tools the agent used"], "host-read", "none", "not-exposed", { note: NOT_YET }],
  ["/intent", A, "How requests were routed (recorded routing decisions)", "/intent", ["/intent", "Shows recorded routing decisions"], "host-read", "none", "not-exposed", { note: NOT_YET }],
  ["/compact", A, "Shrink this conversation: older messages become a short summary (local, no model call)", "/compact [auto <1-100>|off]", ["/compact", "Compacts older history"], "host-write", "confirm", "not-exposed", { note: NOT_YET }],
  ["/behavior", A, "Rules about how you want Nexdra to work (kept for future conversations)", "/behavior [list|add|edit|enable|disable|delete|undo|show|session]", ["/behavior list", "Lists your behavior rules"], "host-write", "confirm", "not-exposed", { note: NOT_YET }],
  // Permissions & Security
  ["/allow", P, "Show or set the agent's permissions, e.g. /allow READ,WRITE", "/allow [CATEGORY,...]", ["/allow READ,WRITE", "Allows reading and writing"], "security-sensitive", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/mode", P, "Traditional modes: dynamic, ask or read", "/mode [dynamic|ask|read]", ["/mode ask", "Every write or command asks first"], "security-sensitive", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/permission", P, "The agent's permission mode (acs, traditional, hybrid)", "/permission [acs|traditional|hybrid] -- reason", ["/permission acs -- safer project editing", "Switches to ACS with a recorded reason"], "security-sensitive", "core-approval", "not-exposed", { note: "Administration changes are never made from the web interface." }],
  ["/rules", P, "Policy rules (each has a reason): list, allow|prompt|deny, edit, delete, enable, disable, validate, reload, audit", "/rules [list|allow|prompt|deny|edit|delete|enable|disable|validate|reload|audit]", ["/rules list", "Lists the policy rules"], "security-sensitive", "core-approval", "host-read", { note: "Listing is available; changing rules stays in the terminal.", read: { list: ["rules", "list"] } }],
  ["/lockdown", P, "Emergency Lockdown: /lockdown (state), /lockdown on, /lockdown off confirm. Only you can change it", "/lockdown [on|off confirm]", ["/lockdown", "Shows whether Emergency Lockdown is on"], "security-sensitive", "core-approval", "not-exposed", { note: "In the web interface this is the AI Permissions screen." }],
  ["/waiting", P, "Actions you approved that have not run yet: /waiting, /waiting withdraw <id>", "/waiting [withdraw <id>]", ["/waiting", "Lists approved actions that are waiting"], "security-sensitive", "core-approval", "not-exposed", { note: "In the web interface this is the AI Permissions screen." }],
  ["/profiles", P, "Starting permission profiles and what each allows: /profiles [read-only|assistant|developer|autonomous]", "/profiles [name]", ["/profiles developer", "Shows what the developer profile allows"], "security-sensitive", "core-approval", "not-exposed", { note: "In the web interface this is the AI Permissions screen." }],
  ["/acs", P, "Capability grants and ACS policy: show, plan, policy, grant, revoke, audit, adopt", "/acs [show|plan --task <text>|policy|style|mode|revoke|audit|adopt]", ["/acs plan --task \"refactor the parser\"", "Predicts capability needs"], "security-sensitive", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/pending", P, "Requests waiting for you: list, approve <id>, reject <id>, clear (no approve-all)", "/pending [list|approve <id>|reject <id>|clear]", ["/pending list", "Lists requests waiting for you"], "security-sensitive", "core-approval", "host-read", { note: "Listing is available; approving or rejecting stays in the terminal.", read: { list: ["pending", "list"] } }],
  ["/preset", P, "Permission mode of this project: show, set acs|traditional|hybrid, clear", "/preset [show|set <mode>|clear]", ["/preset show", "Shows this project's preset"], "security-sensitive", "core-approval", "host-read", { note: "Showing is available; changing stays in the terminal.", read: { show: ["preset", "show"] } }],
  ["/trust", P, "Trusted GitHub sources: list, add, remove, check", "/trust [list|add <owner/name>|remove <owner/name>|check <owner/name>]", ["/trust list", "Lists trusted sources"], "security-sensitive", "core-approval", "host-read", { note: "Listing is available; changing trust stays in the terminal.", read: { list: ["trust", "list"] } }],
  ["/access", P, "Folders and files the sandboxed shell may see: list, grant, revoke, clear", "/access [list|grant <path> [--write] [--for 2h]|revoke <path>|clear]", ["/access list", "Lists granted folders"], "security-sensitive", "core-approval", "host-read", { note: "Listing is available; granting or revoking stays in the terminal.", read: { list: ["access", "list"] } }],
  ["/secrets", P, "Secrets are referenced by alias and never shown (values are never displayed)", "/secrets [list|revoke <alias>]", ["/secrets", "Shows secret aliases and help, never values"], "security-sensitive", "core-approval", "host-write", { note: "Opens a secure dialog to list aliases, store a value (masked, sent on standard input) or revoke one. Values are never shown." }],
  // Tools & Extensions
  ["/tools", T, "Tools: list (every tool and whether it can run here), memory", "/tools [list|memory|memory clear]", ["/tools list", "Lists registered tools"], "host-read", "none", "ui", { note: "The Tools panel lists the registry.", keywords: ["registry", "capabilities"] }],
  ["/mcp", T, "MCP servers: list, catalog, suggest, add, add-url, fetch-catalog, drop-catalog, remove, new", "/mcp [catalog|suggest <task>|add <id>|add-url <id> <address>|fetch-catalog <name> <address>|drop-catalog <name>|remove <id>|new <id> <purpose>]", ["/mcp catalog", "Browses the MCP catalog"], "host-write", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/extensions", T, "Installed extensions, MCP servers and skills; apps lists the applications on this device", "/extensions [list|remove <id>|apps]", ["/extensions list", "Lists installed extensions"], "host-write", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/skills", T, "Skills (guidance text): list or create", "/skills [new <name> <description> -- <text>]", ["/skills", "Lists skills"], "host-write", "confirm", "not-exposed", { note: NOT_YET }],
  ["/adapters", T, "Adapters (how Nexdra reaches a resource): list, show, add, edit, remove", "/adapters [list|show <id>|add|edit <id>|remove <id>]", ["/adapters list", "Lists adapters"], "host-write", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/workflows", T, "Workflows in your configuration folder", "/workflows", ["/workflows", "Lists workflows and their validation state"], "host-read", "none", "not-exposed", { note: NOT_YET }],
  ["/hooks", T, "Hooks and their order: list, disable, enable", "/hooks [list|disable --id ID --reason TEXT|enable --id ID]", ["/hooks list", "Lists hooks"], "security-sensitive", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/features", T, "Feature packages and registries: list, validate, install, enable, disable, search", "/features [list|validate|install|enable|disable|search ...]", ["/features list", "Lists installed packages"], "security-sensitive", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/resource", T, "Resources (mailboxes, repositories, APIs…): register, inspect, usage, audit, rules", "/resource [register|inspect|usage|advance|activate|disable|enable|revoke|remove|audit|rules]", ["/resource audit", "Shows resource audit state"], "security-sensitive", "core-approval", "not-exposed", { note: NOT_YET }],
  // Memory & Context
  ["/memory", C, "What Nexdra remembers: stats, search, recent, retrieved, inspect, sources, health", "/memory [stats|search <q>|recent|retrieved|inspect <id>|sources|health]", ["/memory stats", "Shows memory counts"], "host-write", "confirm", "host-write", { note: "Opens the memory manager: saved facts (add, edit, forget), on/off, export and import, clear all, and the read-only reports (stats, search, recent, retrieved, inspect, sources, health)." }],
  ["/context", C, "Where the context goes: usage, breakdown, driver, limits, cloud, history, optimize (local, read-only)", "/context [all|usage|breakdown|driver|limits|cloud|history|optimize]", ["/context breakdown", "Shows what takes the space"], "host-read", "none", "not-exposed", { note: NOT_YET }],
  ["/tokens", C, "Token usage of the last request (provider-reported)", "/tokens [on|off]", ["/tokens", "Shows the last request's token usage"], "host-read", "none", "not-exposed", { note: NOT_YET }],
  ["/budget", C, "Optional hard token limit per request", "/budget [configure <tokens>|off]", ["/budget configure 32000", "Sets a 32,000-token ceiling"], "host-write", "confirm", "not-exposed", { note: NOT_YET }],
  ["/compression", C, "Long tool results: kept whole, command output shortened safely (on/off, stats)", "/compression [show|stats|on|off]", ["/compression stats", "Shows what compression has done"], "host-write", "confirm", "not-exposed", { note: NOT_YET }],
  // System & Maintenance
  ["/doctor", S, "Check the running system: providers and keys, saved secrets, storage, tools, protections (local, read-only)", "/doctor", ["/doctor", "Runs the read-only health check"], "host-read", "none", "host-read", { read: { "": ["doctor"] } }],
  ["/network", S, "Network behaviour: show, set <key> <value>, reset", "/network [show|set <key> <value>|reset]", ["/network show", "Shows network behaviour settings"], "host-write", "confirm", "host-read", { note: "Showing is available; changing stays in the terminal.", read: { show: ["network", "show"] } }],
  ["/storage", S, "Storage and retention: show, set, reset, prune [--apply]", "/storage [show|set <key> <days|off>|reset|prune [--apply]]", ["/storage show", "Shows storage use and retention"], "host-write", "typed-confirmation", "host-read", { note: "Showing is available; changing or pruning stays in the terminal.", read: { show: ["storage", "show"] } }],
  ["/limits", S, "Request limits: show, set <key> <value>, reset", "/limits [show|set <key> <value>|reset]", ["/limits show", "Shows request limits"], "host-write", "confirm", "host-read", { note: "Showing is available; changing stays in the terminal.", read: { show: ["limits", "show"] } }],
  ["/sessions", S, "List the recorded sessions", "/sessions", ["/sessions", "Lists recorded sessions"], "host-read", "none", "host-read", { read: { "": ["sessions"] } }],
  ["/inspect", S, "One session's record: /inspect [session] [--transcript]", "/inspect [session] [--transcript]", ["/inspect", "Shows the last session's record"], "host-read", "none", "not-exposed", { note: NOT_YET }],
  ["/recover", S, "Report on and repair the durable state", "/recover", ["/recover", "Reports on and repairs durable state"], "host-write", "core-approval", "not-exposed", { note: "Repairing state is done from the terminal." }],
  ["/config", S, "Configuration: /config repair restores a damaged configuration file", "/config repair", ["/config repair", "Restores the last good configuration file"], "host-write", "core-approval", "not-exposed", { note: NOT_YET }],
  ["/version", S, "Show the Nexdra version", "/version", ["/version", "Shows the installed version"], "host-read", "none", "host-read", { read: { "": ["version"] } }],
  ["/help-files", S, "Feature pages the agent can read on demand: show, on, off", "/help-files [show|on|off]", ["/help-files show", "Shows the pages and their sizes"], "host-write", "confirm", "host-read", { note: "Showing is available; switching on or off stays in the terminal.", read: { show: ["help-files", "show"] } }],
  ["/terminal", S, "Run commands yourself: !<command>, !&<command> (background); sessions, open, focus, logs, wait, stop, status", "/terminal [sessions|open <command>|focus <id>|logs <id>|wait <id> [pattern] [seconds]|stop <id>|status]", ["/terminal sessions", "Lists your terminal sessions and their state"], "terminal-only", "none", "terminal-only", { note: TERMINAL }],
  ["/web", S, "Open Nexdra in your browser (local web interface); /web stop closes it", "/web [stop]", ["/web", "Starts the local web interface"], "terminal-only", "none", "terminal-only", { note: TERMINAL }],
  ["/scroll", S, "Test scrolling: shows what your terminal sends when you swipe", "/scroll [test|mouse on|off]", ["/scroll test", "Terminal scroll diagnostics"], "terminal-only", "none", "terminal-only", { note: TERMINAL }],
];

export const CATEGORIES: Category[] = [H, "Models & Providers", "Workspace & Projects", "Agent & Execution", "Permissions & Security", "Tools & Extensions", "Memory & Context", "System & Maintenance"];

export const COMMAND_CATALOG: CommandDefinition[] = ROWS.map(([name, category, description, usage, example, executionKind, confirmation, state, extra]) => ({
  id: name.slice(1),
  name,
  category,
  description,
  usage,
  examples: [{ input: example[0], explanation: example[1] }],
  executionKind,
  confirmation,
  interfaceSupport: state === "terminal-only" || state === "not-exposed" ? ["terminal"] : ["web", "terminal"],
  web: { state, ...(extra?.note ? { note: extra.note } : {}) },
  ...(extra?.read ? { webRead: extra.read } : {}),
  keywords: extra?.keywords ?? [],
}));

export function findCommand(name: string): CommandDefinition | undefined {
  const n = name.startsWith("/") ? name : "/" + name;
  return COMMAND_CATALOG.find((c) => c.name === n.toLowerCase());
}

/** The fixed host call for a read-only web command: null unless this exact id and argument list is in its `webRead` table. */
export function webReadCall(id: string, args: string[]): string[] | null {
  const c = findCommand(id);
  if (!c || c.web.state !== "host-read" || !c.webRead) return null;
  if (args.length > 1 || args.some((a) => typeof a !== "string" || a.length > 40)) return null;
  const key = args.join(" ");
  const call = Object.prototype.hasOwnProperty.call(c.webRead, key) ? c.webRead[key] : undefined;
  return call ? [...call] : null;
}

/** What /v1/commands returns: the catalog with no host details beyond the fact that a read-only call exists. */
export function publicCatalog(): { contract: 1; categories: Category[]; commands: Omit<CommandDefinition, "webRead">[] & { readSubcommands?: string[] }[] } {
  return {
    contract: 1,
    categories: CATEGORIES,
    commands: COMMAND_CATALOG.map(({ webRead, ...c }) => ({ ...c, ...(webRead ? { readSubcommands: Object.keys(webRead) } : {}) })) as never,
  };
}

// ---- secret redaction for anything shown from a command's output (defence in depth: the host never prints secrets, this guards a future mistake)
const SECRET_PATTERNS: RegExp[] = [
  /\bBearer\s+[A-Za-z0-9._~+\/=-]{12,}/gi,
  /\b(sk|pk|rk)-[A-Za-z0-9_-]{16,}/g,
  /\bgh[pousr]_[A-Za-z0-9]{20,}/g,
  /\bgithub_pat_[A-Za-z0-9_]{20,}/g,
  /\bAIza[0-9A-Za-z_-]{30,}/g,
  /\bAKIA[0-9A-Z]{16}\b/g,
  /\bxox[abprs]-[A-Za-z0-9-]{10,}/g,
  /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(-----END [A-Z ]*PRIVATE KEY-----|$)/g,
  /\b(api[_-]?key|token|secret|password|passwd)(["']?\s*[:=]\s*["']?)[^\s"',;]{6,}/gi,
];
export function redactSecrets(text: string): string {
  let s = String(text);
  for (const re of SECRET_PATTERNS) s = s.replace(re, (m, a, b) => (typeof a === "string" && typeof b === "string" && /[:=]/.test(b) ? `${a}${b}[redacted]` : "[redacted]"));
  return s;
}
