// Interactive mode: a prompt with a live slash-command menu, provider/model management and chat turns.
// Every action goes through nexdra-host; this file holds no policy and never stores or prints an API key.

import { existsSync, statSync } from "node:fs";
import { resolve } from "node:path";
import { hostCall, hostCallAsync, type HostReply } from "./host.ts";
import { autoCommand, compactNow, type CompactTarget } from "./compact.ts";
import { renderCommandError, renderDiff } from "./render.ts";
import { MAX_RERUNS, nextArgs, offerFor, type Choice } from "./offers.ts";
import { runSession, statusAfterSeconds, type SessionParams, type SessionOutcome } from "./session.ts";
import { ServeConnection } from "./serveclient.ts";
import type { ArgItem, Command } from "./menu.ts";
import { argItems } from "./complete.ts";
import { runManager } from "./extmgr.ts";
import { pick, readLine, readSecret, type Terminal } from "./tui.ts";
import type { HostLine } from "./render.ts";
import { ActivityMonitor } from "./activity.ts";
import { VIEWS, loadPrefs, savePrefs, type Prefs, type View } from "./prefs.ts";
import { appendHistory, configDir } from "./history.ts";
import { extensionsCommand, mcpCommand, skillsCommand } from "./extmgr.ts";
import { autoStartEnabled, relaunchNexdra, runUpdate, runUpdateInteractive, updateAppliedSince, updateModeNotice } from "./updater.ts";
import { loadDeps, offerMissing, offerOne, showDeps, type DepsEnv } from "./depsui.ts";
import { dirname, join as joinPath } from "node:path";
import { spawnSync } from "node:child_process";
import { readable } from "./readable.ts";
import { expandAttachments, longPaste } from "./attachments.ts";
import { applyDelegation, describeDelegation, recognizeDelegation, type Delegation, type DelegationState } from "./delegation.ts";
import { fileURLToPath } from "node:url";
import { OutputCoordinator } from "./output.ts";
import { chatAsker } from "./chat_approval.ts";
import { bangCommand, coordinatorOf, terminalCommand } from "./terminal_cmd.ts";
import type { TerminalClient } from "./terminal_client.ts";

export const COMMANDS: Command[] = [
  { name: "/help", description: "Show what you can do" },
  { name: "/provider", description: "Add an AI provider (Gemini, OpenRouter, OpenAI, Anthropic, Groq, Ollama Cloud, Cloudflare, custom)" },
  { name: "/providers", description: "List the configured providers" },
  { name: "/models", description: "Choose a model; or: card <id> | compare <a> <b> | discover | refresh | filter | free | economical | local | list | benchmark <id>" },
  { name: "/model", description: "Show the selected model (or /model [provider/]id to set it)", takesArgs: true },
  { name: "/remove", description: "Remove a provider and its stored key" },
  { name: "/allow", description: "Show or set the agent's permissions, e.g. /allow READ,WRITE", takesArgs: true },
  { name: "/workspace", description: "Show or set the working directory", takesArgs: true },
  { name: "/delegation", description: "What you allowed the agent to do without asking, for this session", takesArgs: true },
  { name: "/scroll", description: "Test scrolling: shows what your terminal sends when you swipe", takesArgs: false },
  { name: "/compression", description: "Long tool results: kept whole, command output shortened safely (on/off, stats)", takesArgs: true },
  { name: "/behavior", description: "Rules about how you want Nexdra to work (kept for future conversations)", takesArgs: true },
  { name: "/web", description: "Open Nexdra in your browser (local web interface); /web stop closes it", takesArgs: true },
  { name: "/rename", description: "Rename this conversation", takesArgs: true },
  { name: "/delete", description: "Delete a conversation and everything kept for it", takesArgs: true },
  { name: "/projects", description: "Where conversation projects are kept (show or change)", takesArgs: true },
  { name: "/new", description: "Start a new conversation (the agent forgets the current one)" },
  { name: "/conversations", description: "List your conversations, pick one to read and continue" },
  { name: "/resume", description: "Same as /conversations" },
  { name: "/mode", description: "Traditional modes: dynamic, ask or read (apply when the agent runs in traditional or hybrid permission mode)", takesArgs: true },
  { name: "/capabilities", description: "Predict which capabilities a task will need and how each would be handled: /capabilities <task>", takesArgs: true },
  { name: "/permission", description: "The agent's permission mode (acs, traditional, hybrid): show, or /permission acs|traditional|hybrid -- why", takesArgs: true },
  { name: "/lockdown", description: "Emergency Lockdown: /lockdown (state), /lockdown on, /lockdown off confirm. Only you can change it", takesArgs: true },
  { name: "/waiting", description: "Actions you approved that have not run yet: /waiting, /waiting withdraw <id>", takesArgs: true },
  { name: "/profiles", description: "Starting permission profiles and what each allows: /profiles [read-only|assistant|developer|autonomous]", takesArgs: true },
  { name: "/rules", description: "Policy rules (each has a reason): list, allow|prompt|deny, edit, delete, enable, disable, validate, reload, audit", takesArgs: true },
  { name: "/diff", description: "Show what the agent changed in the last request (a diff per file)" },
  { name: "/rollback", description: "Undo the file changes the agent made in the last request (/rollback preview to see them first)", takesArgs: true },
  { name: "/deps", description: "Dependencies and what they enable: /deps, /deps install <name>, /deps verify <name>", takesArgs: true },
  { name: "/activity", description: "What the agent is doing: /activity, /activity on|off, /activity clear", takesArgs: true },
  { name: "/narration", description: "Live narration of what the agent does: /narration, /narration on|off", takesArgs: true },
  { name: "/view", description: "How much is shown while the agent works: /view compact|normal|detailed", takesArgs: true },
  { name: "/update-mode", description: "Enter update mode: shows what would change, asks, then installs on the update screen (explanation, progress)" },
  { name: "/update", description: "Update Nexdra in one step: /update checks, shows what is new and asks; also check, status (with the GitHub wait time, if any), retry, diff, apply, rollback, verify, source, detach", takesArgs: true },
  { name: "/mcp", description: "MCP servers: /mcp, /mcp catalog, /mcp suggest <task>, /mcp add <id>, /mcp remove <id>, /mcp new <id> <purpose>", takesArgs: true },
  { name: "/extensions", description: "Installed extensions, MCP servers and skills; /extensions apps lists the applications on this device", takesArgs: true },
  { name: "/skills", description: "Skills (guidance text): /skills, /skills new <name> <description> -- <text>", takesArgs: true },
  { name: "/tokens", description: "Token usage of the last request (provider-reported): /tokens, /tokens on|off", takesArgs: true },
  { name: "/budget", description: "Optional hard token limit per request: /budget, /budget configure <tokens>|off", takesArgs: true },
  { name: "/execution", description: "The last request's outcome: /execution status|resume|stop", takesArgs: true },
  { name: "/tools", description: "Tools: /tools list (every tool and whether it can run here), /tools memory, /tools memory clear", takesArgs: true },
  { name: "/adapters", description: "Adapters (how Nexdra reaches a resource): list | show <id> | add (step by step) | edit <id> | remove <id>", takesArgs: true },
  { name: "/workflows", description: "Workflows in your configuration folder: /workflows lists them", takesArgs: true },
  { name: "/compact", description: "Shrink this conversation: older messages become a short summary, the latest stay as they are (local, no model call). Nexdra also does it by itself at 95% of the model's context window; /compact auto <1-100>|off changes that", takesArgs: true },
  { name: "/context", description: "Where the context goes: /context, then all|usage|breakdown|driver|limits|cloud|history|optimize (local, read-only, no model call)", takesArgs: true },
  { name: "/memory", description: "What Nexdra remembers: /memory, then stats|search <q>|recent|retrieved|inspect <id>|sources|health (local, read-only, no model call)", takesArgs: true },
  { name: "/thinking", description: "What the agent did: /thinking, then summary|plan|steps|tools|context|tokens|history (observed events only; local, no model call)", takesArgs: true },
  { name: "/resource", description: "Resources (mailboxes, repositories, APIs…): /resource, then register|inspect|usage|advance|activate|disable|enable|revoke|remove|audit|rules (local, no model call)", takesArgs: true },
  { name: "/secrets", description: "Secrets are referenced by alias and never shown (stored encrypted; values are never shown)", takesArgs: true },
  { name: "/intent", description: "How requests were routed: /intent shows recorded routing decisions (local, no model call)", takesArgs: true },
  { name: "/acs", description: "Capability grants and ACS policy: show | plan --task <text> | policy | grant | revoke | audit | adopt ... (same as: nexdra acs ...)", takesArgs: true },
  { name: "/network", description: "Network behaviour: /network, then show | set <key> <value> | reset (same as: nexdra network ...)", takesArgs: true },
  { name: "/pending", description: "Requests waiting for you: /pending, then list | approve <id> | reject <id> | clear (same as: nexdra pending ...; no approve-all)", takesArgs: true },
  { name: "/help-files", description: "Feature pages the agent can read on demand: /help-files, then show | on | off (same as: nexdra help-files ...)", takesArgs: true },
  { name: "/preset", description: "Permission mode of this project: /preset, then show | set acs|traditional|hybrid | clear (same as: nexdra preset ...)", takesArgs: true },
  { name: "/trust", description: "Trusted GitHub sources: /trust, then list | add <owner/name> | remove <owner/name> | check <owner/name> (same as: nexdra trust ...; default: only the official repository)", takesArgs: true },
  { name: "/access", description: "Folders and files the sandboxed shell may see: /access, then list | grant <path> [--write] [--for 2h] | revoke <path> | clear (same as: nexdra access ...)", takesArgs: true },
  { name: "/terminal", description: "Run commands yourself: !<command> runs one, !&<command> in the background; /terminal sessions|open|focus|logs|wait|stop|status", takesArgs: true },
  { name: "/doctor", description: "Check the running system: providers and keys, saved secrets, storage, tools, protections (same as: nexdra doctor; local, read-only)", takesArgs: false },
  { name: "/storage", description: "Storage and retention: /storage, then show | set <key> <days|off> | reset | prune [--apply] (same as: nexdra storage ...)", takesArgs: true },
  { name: "/limits", description: "Request limits: /limits, then show | set <key> <value> | reset (same as: nexdra limits ...)", takesArgs: true },
  { name: "/features", description: "Feature packages and registries: list | validate | install | enable | disable | search ... (same as: nexdra features ...)", takesArgs: true },
  { name: "/hooks", description: "Hooks and their order: list | disable --id ID --reason TEXT | enable --id ID (same as: nexdra hooks ...)", takesArgs: true },
  { name: "/sessions", description: "List the recorded sessions (same as: nexdra sessions)", takesArgs: true },
  { name: "/inspect", description: "One session's record: /inspect [session] [--transcript] (default: this conversation's last session; same as: nexdra inspect ...)", takesArgs: true },
  { name: "/recover", description: "Report on and repair the durable state (same as: nexdra recover)", takesArgs: true },
  { name: "/config", description: "Configuration: /config repair restores a damaged configuration file (same as: nexdra config ...)", takesArgs: true },
  { name: "/version", description: "Show the Nexdra version" },
  { name: "/clear", description: "Clear the screen" },
  { name: "/exit", description: "Quit" },
];

const KINDS = [
  { label: "gemini", description: "Google Gemini API" },
  { label: "openrouter", description: "OpenRouter (many models, one key)" },
  { label: "openai", description: "OpenAI API" },
  { label: "anthropic", description: "Anthropic API" },
  { label: "groq", description: "Groq (fast hosted open models)" },
  { label: "ollama-cloud", description: "Ollama Cloud (ollama.com, needs an Ollama API key)" },
  { label: "cloudflare", description: "Cloudflare Workers AI (needs your account id and an API token)" },
  { label: "custom", description: "Any OpenAI-compatible endpoint (you give the URL)" },
];

export type Mode = "dynamic" | "ask" | "read";
export const MODES: { label: Mode; description: string }[] = [
  { label: "dynamic", description: "Default. Write and run build/test tools inside the workspace are approved automatically and logged; riskier things still ask you" },
  { label: "ask", description: "Read only; every write or command asks you first" },
  { label: "read", description: "Read only; the agent cannot write or run anything" },
];

export type ReplState = {
  term: Terminal;
  /** Replaces how a permission question is asked in chat (tests); by default it is shown as a chat message and the typed words come back. */
  chatApproval?: (question: string) => Promise<string>;
  out: NodeJS.WritableStream;
  err: NodeJS.WritableStream;
  config?: string;
  workspace: string;
  state?: string;
  allow: string[];
  history: string[];
  /** Where history is saved between runs (unset: not saved). */
  historyFile?: string;
  /** How the agent gets permissions in the traditional modes. Dynamic when unset. */
  mode?: Mode;
  /** /allow or /mode was used: only then are the traditional flags sent (they do not apply to an ACS agent). */
  traditionalSet?: boolean;
  /** The agent's profile (permission settings) this conversation uses. The host's default when unset. */
  agent?: string;
  /** Session whose saved conversation the next request continues. */
  resume?: string;
  /** The conversation being worked in and its title (from the last result or when it was opened). */
  convId?: string;
  /** Gives the terminal back (leaves the full-screen workspace, raw input off) before another program takes it over, for example the Bootloader after an update. */
  releaseTerminal?: () => void;
  /** The running web interface started with /web. */
  web?: { url: string; stop: () => void };
  convTitle?: string;
  /** Behavioral rules the person set for this conversation only (`/behavior session TEXT`); sent with every request, never stored. */
  sessionRules?: string[];
  /** What the person delegated for this running session (`you may edit files for the whole session`): sent with every request as --delegate. Never stored. */
  delegation?: DelegationState;
  /** Told when a request starts and ends (the Bootloader link waits for the end of a task before a graceful shutdown). */
  onBusy?: (busy: boolean) => void;
  /** False while the Bootloader has put this instance in drain or maintenance: new requests are refused. */
  accepting?: () => boolean;
  /** The last capability plan shown (task and text). It is re-made when a permission setting changes. */
  lastPlan?: { task: string; text: string };
  /** What the host reported for each request (/activity). Created on first use. */
  monitor?: ActivityMonitor;
  /** Where /narration and /view are saved (unset: kept for this run only). */
  prefsFile?: string;
  prefs?: Prefs;
  /** The session tool-memory report and outcome details of the last request (/tools memory, /execution). */
  lastToolMemory?: string;
  lastRun?: Record<string, unknown>;
  /** Conversation of the last request (its tool memory and unfinished-task record are keyed by it). */
  conversation?: string;
  /** The long-lived `serve` connection requests run on (created on first request; closed when the REPL ends). */
  serveConn?: ServeConnection;
  /** The host process behind `!command` and /terminal (started on first use, stopped when the REPL ends). */
  terminal?: TerminalClient;
  /** The single writer for lines that can arrive while the person is typing (see output.ts). */
  coordinator?: OutputCoordinator;
};

export type Deps = {
  hostCall: (args: string[], stdin?: string) => HostReply;
  /** Like `hostCall` without blocking the interface (a model request can take minutes). Unset: `hostCall` is used. */
  hostCallAsync?: (args: string[]) => Promise<HostReply>;
  runSession: (p: SessionParams) => Promise<SessionOutcome>;
  /** The serve connection to run a request on, or undefined to use a one-shot `run` process. */
  serve?: (s: ReplState) => ServeConnection | undefined;
};

/** Requests run on one `nexdra-host serve` process per state directory (durable journal, per-request cancel and approvals).
 * NEXDRA_NO_SERVE=1 keeps the one-process-per-request behaviour. */
let centralState: string | undefined;
export function serveFor(s: ReplState): ServeConnection | undefined {
  if (process.env.NEXDRA_NO_SERVE) return undefined;
  // The host decides where state lives (never the current directory); ask it once instead of guessing.
  let state = s.state ? resolve(s.state) : centralState;
  if (!state) {
    const r = hostCall(["paths"]);
    if (!r.ok || typeof r.line?.root !== "string") return undefined;
    state = centralState = String(r.line.root);
  }
  if (s.serveConn && s.serveConn.alive && s.serveConn.stateDir === state) return s.serveConn;
  s.serveConn?.close();
  s.serveConn = new ServeConnection(state, cfg(s), { shared: true, client: "terminal" });
  return s.serveConn;
}
/** The folder where the host keeps state (and so the attachments): the one given with --state, else what the host reports. */
export function attachmentStateDir(s: ReplState): string | undefined {
  if (s.state) return resolve(s.state);
  if (centralState) return centralState;
  const r = hostCall(["paths"]);
  return r.ok && typeof r.line?.root === "string" ? (centralState = String(r.line.root)) : undefined;
}

/** A paste that is long enough becomes an attachment (see attachments.ts); the hook the input line and the workspace screen use. */
export const longPasteHook = (s: ReplState) => (text: string) => longPaste(attachmentStateDir(s), text);

export const realDeps: Deps = { hostCall, hostCallAsync, runSession, serve: serveFor };

/** The host call compaction uses: the asynchronous one when the dependencies have it, otherwise their own `hostCall` (tests inject a fake host). */
export const asyncCall = (d: Deps) => (a: string[]): Promise<HostReply> => (d.hostCallAsync ? d.hostCallAsync(a) : Promise.resolve(d.hostCall(a)));

const cfg = (s: ReplState): string[] => (s.config ? ["--config", s.config] : []);
const say = (s: ReplState, text: string) => void s.out.write(text + "\n");
const arr = (v: unknown): HostLine[] => (Array.isArray(v) ? (v as HostLine[]) : []);

function yesNo(v: unknown): string {
  return v === true ? "yes" : v === false ? "no" : "unknown";
}

async function ask(s: ReplState, prompt: string, fallback = ""): Promise<string | null> {
  const r = await readLine(s.term, { prompt, commands: [] });
  if (r.kind !== "line") return null;
  return r.text.trim() || fallback;
}

export async function listProviders(s: ReplState, d: Deps): Promise<HostLine[]> {
  const r = d.hostCall(["provider", "list", ...cfg(s)]);
  if (!r.ok) {
    say(s, renderCommandError(String(r.error)));
    return [];
  }
  return arr(r.line?.providers);
}

async function choose(s: ReplState, d: Deps, title: string): Promise<string | null> {
  const ps = await listProviders(s, d);
  if (ps.length === 0) {
    say(s, "No providers yet. Add one with /provider.");
    return null;
  }
  if (ps.length === 1) return String(ps[0].name);
  return pick(s.term, title, ps.map((p) => ({ label: String(p.name), description: `${String(p.kind)}${p.selected ? " (selected)" : ""}`, value: String(p.name) })));
}

export async function showProviders(s: ReplState, d: Deps): Promise<void> {
  const ps = await listProviders(s, d);
  if (ps.length === 0) return say(s, "No providers configured. Add one with /provider, or set NEXDRA_PROVIDER, NEXDRA_API_KEY and NEXDRA_MODEL in the environment.");
  for (const p of ps) say(s, `  ${p.selected ? "*" : " "} ${String(p.name).padEnd(16)} ${String(p.kind).padEnd(11)} key: ${String(p.key)}  ${String(p.base_url)}`);
}

export async function addProvider(s: ReplState, d: Deps): Promise<void> {
  const kind = await pick(s.term, "Provider type:", KINDS.map((k) => ({ ...k, value: k.label })));
  if (!kind) return say(s, "Cancelled.");
  const name = await ask(s, `Name for this provider [${kind}]: `, kind);
  if (name === null) return say(s, "Cancelled.");
  const args = ["provider", "add", "--name", name, "--kind", kind, ...cfg(s)];
  if (kind === "cloudflare") {
    const id = await ask(s, "Cloudflare account id (32 characters, from the dashboard): ");
    if (!id) return say(s, "Cancelled.");
    args.push("--account-id", id.trim());
  }
  const url = kind === "cloudflare" ? "" : await ask(s, kind === "custom" ? "Base URL (https://..., or http://localhost...): " : "Base URL [Enter for the standard endpoint]: ");
  if (url === null || (kind === "custom" && !url)) return say(s, kind === "custom" ? "Cancelled: a custom provider needs a URL." : "Cancelled.");
  if (url) args.push("--base-url", url);
  const how = await pick(s.term, "API key:", [
    { label: "Paste it now", description: "stored in your Nexdra config folder (owner-only file); never shown again", value: "paste" },
    { label: "Use an environment variable", description: "only the variable's name is stored; you keep the key", value: "env" },
  ]);
  if (!how) return say(s, "Cancelled.");
  let stdin: string | undefined;
  if (how === "paste") {
    const key = await readSecret(s.term, "Paste the key (it will not be shown): ");
    if (!key) return say(s, "Cancelled.");
    args.push("--key-stdin");
    stdin = key + "\n";
  } else {
    const v = await ask(s, "Variable name (e.g. GEMINI_API_KEY): ");
    if (!v) return say(s, "Cancelled.");
    args.push("--key-env", v);
  }
  const r = d.hostCall(args, stdin);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  say(s, `Added provider "${name}" (key: ${String(r.line?.key)}).`);
  const next = await pick(s.term, "Discover its models now?", [
    { label: "Yes", value: true },
    { label: "Later", value: false },
  ]);
  if (next) await chooseModel(s, d, name);
}

export async function removeProvider(s: ReplState, d: Deps): Promise<void> {
  const name = await choose(s, d, "Remove which provider?");
  if (!name) return;
  const sure = await pick(s.term, `Remove "${name}" and its stored key?`, [
    { label: "No, keep it", value: false },
    { label: "Yes, remove", value: true },
  ]);
  if (!sure) return say(s, "Kept.");
  const r = d.hostCall(["provider", "remove", "--name", name, ...cfg(s)]);
  say(s, r.ok ? `Removed "${name}".` : renderCommandError(String(r.error)));
}

type ModelPick = { kind: "model"; m: Record<string, unknown> } | { kind: "refresh" } | { kind: "manual" };

async function manualModel(s: ReplState, d: Deps, p: string, known: string[] | null): Promise<void> {
  const id = (await ask(s, `Model ID on ${p}: `))?.trim();
  if (!id) return say(s, "No change.");
  if (known && !known.includes(id)) say(s, `note: "${id}" is not in ${p}'s list. It is used exactly as typed; nothing is substituted, and its capabilities (tools, images, streaming) are not verified.`);
  else if (!known) say(s, "note: the model list could not be read, so this ID and its capabilities are not verified.");
  await selectModel(s, d, p, id);
}

/** Discover, search (type to filter), refresh, or type an ID by hand. The current selection only changes when the
 * person picks something; failures offer a retry or manual entry, and no other model is ever substituted. */
export async function chooseModel(s: ReplState, d: Deps, provider?: string): Promise<void> {
  const p = provider ?? (await choose(s, d, "Which provider?"));
  if (!p) return;
  for (;;) {
    say(s, `Asking ${p} for its models...`);
    const r = d.hostCall(["models", "--provider", p, ...cfg(s)]);
    if (!r.ok) {
      say(s, renderCommandError(String(r.error)));
      const next = await pick(s.term, "What now?", [
        { label: "Retry", value: "retry" },
        { label: "Enter a model ID manually", value: "manual" },
        { label: "Cancel (keep the current model)", value: "cancel" },
      ]);
      if (next === "retry") continue;
      if (next === "manual") await manualModel(s, d, p, null);
      else say(s, "No change.");
      return;
    }
    if (r.line?.problem) say(s, `note: ${String(r.line.problem)}`);
    const models = arr(r.line?.models);
    say(s, models.length === 0 ? `${p} returned no models.` : `${models.length} models. Type to search by id or name.`);
    const items: { label: string; description?: string; value: ModelPick }[] = [
      ...models.map((m) => ({
        label: String(m.model_id),
        description: `${m.display_name && m.display_name !== m.model_id ? `${String(m.display_name)} · ` : ""}context ${m.context_tokens ?? "?"} · tools ${m.tools === undefined ? "unknown" : yesNo(m.tools)}`,
        value: { kind: "model", m } as ModelPick,
      })),
      { label: "[Refresh the list]", description: "ask the provider again", value: { kind: "refresh" } },
      { label: "[Enter a model ID manually]", description: "for a model that is not listed", value: { kind: "manual" } },
    ];
    const chosen = await pick(s.term, `Model on ${p}:`, items);
    if (!chosen) return say(s, "No change.");
    if (chosen.kind === "refresh") continue;
    if (chosen.kind === "manual") return manualModel(s, d, p, models.map((m) => String(m.model_id)));
    return selectModel(s, d, p, String(chosen.m.model_id), chosen.m.tools === false);
  }
}

export async function selectModel(s: ReplState, d: Deps, provider: string, model: string, noTools = false): Promise<void> {
  const r = d.hostCall(["model", "select", "--provider", provider, "--model", model, ...(noTools ? ["--no-tools"] : []), ...cfg(s)]);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  say(s, `Selected ${provider}/${model}.`);
  if (noTools) say(s, "warning: this model is reported as not supporting tools; the agent needs tool calls, so runs will probably be refused.");
}

export async function modelCommand(s: ReplState, d: Deps, arg: string): Promise<void> {
  if (arg) {
    const [a, b] = arg.includes("/") ? [arg.slice(0, arg.indexOf("/")), arg.slice(arg.indexOf("/") + 1)] : [undefined, arg];
    const provider = a ?? (await choose(s, d, "Which provider?"));
    if (!provider) return;
    return selectModel(s, d, provider, b);
  }
  const r = d.hostCall(["model", "show", ...cfg(s)]);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  const l = r.line!;
  if (l.env_override) say(s, `The environment variable NEXDRA_PROVIDER=${String(l.env_override)} is set and takes priority over any saved selection.`);
  say(s, l.provider ? `Selected model: ${String(l.provider)}/${String(l.model)}` : "No model selected. Use /models to discover and choose one.");
}

export function allowCommand(s: ReplState, arg: string): void {
  if (!arg) return say(s, `The agent may: ${s.allow.join(", ")}. Change with /allow READ,WRITE,... (names as in the permission list).`);
  const parts = arg.split(/[,\s]+/).filter(Boolean).map((x) => x.toUpperCase());
  if (!parts.every((x) => /^[A-Z_]+$/.test(x))) return say(s, "Permissions are names such as READ, WRITE, EXECUTE (comma separated).");
  s.allow = parts;
  s.traditionalSet = true;
  say(s, `The agent may now: ${parts.join(", ")}. The runtime still asks you before anything that needs approval.`);
  if (parts.some((x) => ["EXECUTE", "DELETE", "INSTALL", "NETWORK", "ADMINISTRATION", "ACCESS_SECRET", "EXTERNAL_SIDE_EFFECT"].includes(x))) say(s, "note: these permissions let the agent act beyond reading and writing files; grant only what the task needs.");
}

/** /behavior: persistent behavioral rules through the host; `session TEXT` sets one for this conversation only (kept here, never stored). */
export function behaviorSlash(s: ReplState, arg: string): void {
  const [sub, ...rest] = splitWords(arg);
  if (sub === "session") {
    const text = rest.join(" ").trim();
    const mine = s.sessionRules ?? [];
    if (!text) return say(s, mine.length ? "Rules for this conversation only:" + String.fromCharCode(10) + mine.map((r, i) => `  ${i + 1}. ${r}`).join(String.fromCharCode(10)) : "No rules for this conversation only. Usage: /behavior session TEXT   (or /behavior session clear)");
    if (text === "clear") {
      s.sessionRules = [];
      return say(s, "Conversation-only rules cleared.");
    }
    if (text.length > 600) return say(s, renderCommandError("a rule is at most 600 characters"));
    s.sessionRules = [...(s.sessionRules ?? []), text];
    return say(s, `For this conversation only (not stored): ${text}`);
  }
  const quoted = rest.map((w) => (/\s/.test(w) ? `"${w}"` : w)).join(" ");
  cliCommand(s, "behavior", `${sub ?? "list"} ${quoted} --workspace "${s.workspace}"`.trim());
}

/** /workspace: status, list, files and switch go through the Workspace Manager (the host); a bare path still just changes folder. */
export function workspaceSlash(s: ReplState, d: Deps, arg: string): void {
  const [sub, ...rest] = splitWords(arg);
  const here = ["--workspace", s.workspace];
  if (!sub || sub === "status") return cliCommand(s, "workspace", ["status", ...here].map((w) => (/\s/.test(w) ? `"${w}"` : w)).join(" "));
  if (sub === "list") return cliCommand(s, "workspace", "list");
  if (sub === "files") return cliCommand(s, "workspace", `files --workspace "${s.workspace}"`);
  if (sub === "clean") return cliCommand(s, "workspace", `clean --workspace "${s.workspace}" ${rest.join(" ")}`.trim());
  if (sub === "explain") return rest.length ? cliCommand(s, "workspace", `explain "${rest.join(" ")}" --workspace "${s.workspace}"`) : say(s, "Usage: /workspace explain PATH   (who owns the file and whether the agent may change it)");
  if (sub === "switch" || sub === "open") {
    const target = rest.join(" ");
    if (!target) return say(s, "Usage: /workspace switch PATH   (the folder must exist and must not be part of Nexdra itself)");
    const dir = resolve(s.workspace, target);
    const r = d.hostCall(["workspace", "register", "--workspace", dir, ...(s.state ? ["--state", s.state] : []), ...(s.config ? ["--config", s.config] : [])]);
    if (!r.ok) return say(s, renderCommandError(String(r.error)));
    s.workspace = String(r.line?.root_path ?? dir);
    return say(s, `Workspace: ${s.workspace}  (${String(r.line?.workspace_id ?? "")})`);
  }
  workspaceCommand(s, arg);
}

export function workspaceCommand(s: ReplState, arg: string): void {
  if (!arg) return say(s, `Workspace: ${s.workspace}`);
  const dir = resolve(s.workspace, arg);
  if (!existsSync(dir) || !statSync(dir).isDirectory()) return say(s, renderCommandError(`${dir} is not a directory`));
  s.workspace = dir;
  say(s, `Workspace: ${dir}`);
}

function depsEnv(s: ReplState, d: Deps): DepsEnv {
  return { term: s.term, say: (t) => say(s, t), hostCall: (a) => d.hostCall(a), declinedFile: s.historyFile ? joinPath(dirname(s.historyFile), "deps-declined") : undefined };
}

async function depsCommand(s: ReplState, d: Deps, arg: string): Promise<void> {
  const [sub, name] = arg.split(/\s+/).filter(Boolean);
  const e = depsEnv(s, d);
  if (!sub) return showDeps(e);
  if (sub === "install" || sub === "verify") {
    const all = loadDeps(e.hostCall);
    const dep = all?.find((x) => x.id === name);
    if (!dep) return say(s, `Usage: /deps ${sub} <name>  (names: ${(all ?? []).map((x) => x.id).join(", ")})`);
    if (dep.active) return say(s, `${dep.id}: working (${dep.detail}).`);
    if (sub === "verify") return say(s, `${dep.id}: still ${dep.state}: ${dep.detail}${dep.functional_error ? ` (${dep.functional_error})` : ""}`);
    return offerOne(e, dep);
  }
  say(s, "Usage: /deps | /deps install <name> | /deps verify <name>");
}

/** Saved display preferences for this run (loaded once; defaults are narration on, compact view). */
export function prefsOf(s: ReplState): Prefs {
  return (s.prefs ??= loadPrefs(s.prefsFile));
}

/** The activity monitor, created on first use with the saved narration and view applied. */
export function monitorOf(s: ReplState): ActivityMonitor {
  if (!s.monitor) {
    const m = new ActivityMonitor();
    const p = prefsOf(s);
    m.narration = p.narration;
    m.view = p.view;
    m.live = p.narration; // live display follows narration; /activity on still turns it on by itself
    s.monitor = m;
  }
  return s.monitor;
}

function savePref(s: ReplState): string {
  return savePrefs(s.prefsFile, prefsOf(s)) ? "" : " (not saved: no writable configuration directory; this applies to this run only)";
}

export function narrationCommand(s: ReplState, arg: string): void {
  const m = monitorOf(s);
  const p = prefsOf(s);
  switch (arg.trim().toLowerCase()) {
    case "":
      say(s, `Narration is ${p.narration ? "on" : "off"}. Activity recording is ${m.enabled ? "on" : "off"} (separate: /activity).`);
      break;
    case "on":
      p.narration = m.narration = m.live = true;
      m.enabled = true;
      say(s, `Narration on: short sentences describe real events only.${savePref(s)}`);
      break;
    case "off":
      p.narration = m.narration = false;
      m.live = false;
      say(s, `Narration off. Activity recording is unchanged.${savePref(s)}`);
      break;
    default:
      say(s, "Usage: /narration | /narration on | /narration off");
  }
}

export function viewCommand(s: ReplState, arg: string): void {
  const m = monitorOf(s);
  const p = prefsOf(s);
  const v = arg.trim().toLowerCase();
  if (v === "") return say(s, `View: ${p.view} (compact, normal or detailed).`);
  if (!(VIEWS as string[]).includes(v)) return say(s, "Usage: /view compact | /view normal | /view detailed");
  p.view = m.view = v as View;
  say(s, `View set to ${v}.${savePref(s)}`);
}

/** Keeps what the last request reported and, when token display is on, shows one compact usage line. */
export function recordRun(s: ReplState, r: HostLine | null | undefined): void {
  if (!r) return;
  s.lastRun = r as Record<string, unknown>;
  if (typeof r.tool_memory === "string" && r.tool_memory) s.lastToolMemory = r.tool_memory;
  if (typeof r.conversation_id === "string") s.conversation = r.conversation_id;
  if (prefsOf(s).tokens) say(s, tokenLine(r));
  if (r.suspended === true) say(s, `The task is not finished (${String(r.outcome)}). The work done so far is kept. Type /execution resume to continue it; this also works after restarting Nexdra.`);
}

const kilo = (n: number): string => (n >= 1000 ? `${(n / 1000).toFixed(1)}K` : String(n));

/** Provider-reported usage only: a response that reported nothing is said to be unavailable, never filled in. */
export function tokenLine(r: Record<string, unknown>): string {
  const models = Array.isArray(r.usage_by_model) ? (r.usage_by_model as Record<string, unknown>[]) : [];
  const num = (v: unknown): number => (typeof v === "number" ? v : 0);
  const unreported = models.reduce((a, m) => a + num(m.unreported), 0);
  const responses = models.reduce((a, m) => a + num(m.responses), 0);
  if (responses === 0) return "TOKENS unavailable (no model response)";
  if (unreported === responses) return "TOKENS unavailable (the provider reported no usage)";
  const i = num(r.input_tokens);
  const o = num(r.output_tokens);
  let line = `TOKENS ${kilo(i + o)}  |  IN ${kilo(i)} \u00b7 OUT ${kilo(o)}`;
  if (unreported > 0) line += `  (${unreported} response(s) reported no usage)`;
  if (models.length > 1) line += "\n" + models.map((m) => `  ${String(m.model)}: IN ${kilo(num(m.input))} \u00b7 OUT ${kilo(num(m.output))}`).join("\n");
  else if (models.length === 1 && models[0].model) line += `  |  ${String(models[0].model)}`;
  return line;
}

export function tokensCommand(s: ReplState, arg: string): void {
  const p = prefsOf(s);
  switch (arg.trim().toLowerCase()) {
    case "":
      return say(s, `Token display is ${p.tokens ? "on" : "off"}.${s.lastRun ? "\n" + tokenLine(s.lastRun) : ""}`);
    case "on":
    case "off":
      p.tokens = arg.trim().toLowerCase() === "on";
      return say(s, `Token display ${p.tokens ? "on" : "off"}.${savePref(s)}`);
    default:
      return say(s, "Usage: /tokens | /tokens on | /tokens off");
  }
}

export function budgetCommand(s: ReplState, arg: string): void {
  const p = prefsOf(s);
  const [sub, val] = arg.trim().split(/\s+/);
  if (!sub || sub === "show") {
    return say(s, `Hard token limit per request: ${p.budget ? p.budget.toLocaleString("en-US") : "none (only the provider's limits and the loop safeguards apply)"}.\nSteps per request: 50 by default (a soft limit the host reports; it is not changed here).`);
  }
  if (sub === "configure") {
    if (val === "off" || val === "none") {
      delete p.budget;
      return say(s, `Hard token limit removed.${savePref(s)}`);
    }
    const n = Number(val);
    if (!Number.isFinite(n) || n < 1000) return say(s, "Usage: /budget configure <tokens, at least 1000> | /budget configure off");
    p.budget = Math.floor(n);
    return say(s, `Hard token limit set to ${p.budget.toLocaleString("en-US")} per request (input plus output).${savePref(s)}`);
  }
  say(s, "Usage: /budget | /budget show | /budget configure <tokens>|off");
}

/** Prints the items of one completion kind (tools, workflows) as a table: name, kind, description, and why it is blocked. */
function listKind(s: ReplState, d: Deps, kind: string, empty: string): void {
  const r = d.hostCall(["complete", "--kind", kind, ...cfg(s)]);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  const items = arr(r.line?.items);
  if (!items.length) return say(s, empty);
  const w = Math.min(28, Math.max(...items.map((i) => String(i.name).length)));
  for (const i of items) say(s, `  ${String(i.name).padEnd(w)}  ${i.blocked ? `[blocked: ${i.blocked}] ` : ""}${String(i.description ?? "")}`);
}

/** The items a command offers after its name, for the menu (see complete.ts). Never calls the model. */
export function completionSource(s: ReplState, d: Deps): (command: string, words: string[]) => ArgItem[] | null {
  return (command, words) => argItems({ host: (a) => d.hostCall(a) as never, manager: runManager, config: s.config }, command, words);
}

export function workflowsCommand(s: ReplState, d: Deps): void {
  listKind(s, d, "workflows", "No workflows. A workflow is a folder with a workflow.json in the workflows folder of your configuration directory.");
}

export function toolsCommand(s: ReplState, arg: string, d: Deps): void {
  const w = arg.trim().split(/\s+/).filter(Boolean);
  if (w[0] === "list" || w.length === 0) return listKind(s, d, "tools", "No tools are registered.");
  if (w[0] !== "memory") return say(s, "Usage: /tools list | /tools memory | /tools memory clear");
  if (w[1] === "clear") {
    s.lastToolMemory = undefined;
    if (s.conversation) d.hostCall(["toolmem", "clear", "--conversation", s.conversation, ...cfg(s), ...(s.state ? ["--state", s.state] : [])]);
    return say(s, "Session tool reference memory cleared (only this display; the tool registry, persistent memory and settings are untouched).");
  }
  say(s, s.lastToolMemory ?? "SESSION TOOL MEMORY\nNo tool has been dispatched yet in this conversation.");
}

export async function executionCommand(s: ReplState, d: Deps, arg: string): Promise<void> {
  const sub = arg.trim().toLowerCase();
  // After a restart nothing is in memory: the unfinished task comes from the record the host saved on disk.
  const saved = (): Record<string, unknown> | null => {
    const h = d.hostCall(["suspended", ...(s.state ? ["--state", s.state] : [])]);
    return h.ok && h.line?.type === "suspended_task" ? (h.line as Record<string, unknown>) : null;
  };
  const r = s.lastRun;
  if (sub === "" || sub === "status") {
    if (!r) {
      const t = saved();
      if (!t) return say(s, "No request has run yet, and no unfinished task is saved.");
      return say(s, `Unfinished task (${String(t.status)}): ${String(t.objective).slice(0, 200)}
Stopped because ${String(t.reason)}; ${String(t.steps)} step(s) ran. /execution resume continues it.`);
    }
    return say(s, `Last request: ${String(r.outcome)} after ${String(r.steps)} step(s). ${r.completion ? "Completion: " + String(r.completion) + "." : ""}${r.detail ? "\n" + String(r.detail) : ""}`);
  }
  if (sub === "stop") return say(s, "Nothing is running. While a request runs, Ctrl-C cancels it and keeps the work already done.");
  if (sub === "resume") {
    let objective = "";
    if (r && r.outcome !== "completed") objective = "";
    else {
      const t = saved();
      if (!t) return say(s, "There is no unfinished request to resume.");
      if (typeof t.session === "string") s.resume = t.session;
      objective = ` The original task was: ${String(t.objective)}`;
    }
    say(s, "Continuing the previous task in the same conversation...");
    return chat(s, d, `Continue the previous task from where it stopped. Do not repeat work that is already done; check the files and results you already have first.${objective}`);
  }
  say(s, "Usage: /execution status | /execution resume | /execution stop");
}

/** /lockdown, /waiting, /profiles: the person's own controls over what the AI may do. They run the host's own commands (the same ones the web
 * AI Permissions screen uses); nothing here is ever offered to the model. Turning Lockdown on is immediate; turning it off must be typed with "confirm". */
export function permissionsControlCommand(s: ReplState, d: Deps, which: "lockdown" | "waiting" | "profiles", arg: string): void {
  const w = splitWords(arg);
  const st = s.state ? ["--state", s.state] : [];
  const fail = (r: HostReply) => say(s, renderCommandError(String(r.error)));
  if (which === "lockdown") {
    const sub = w[0] ?? "status";
    if (!["status", "on", "off"].includes(sub)) return say(s, "Use /lockdown, /lockdown on, or /lockdown off confirm.");
    if (sub === "off" && w[1] !== "confirm") return say(s, "Turning Lockdown off lets the AI work again within its permissions. Actions withdrawn earlier stay withdrawn. Type /lockdown off confirm to do it.");
    const r = d.hostCall(["lockdown", sub, ...st]);
    if (!r.ok) return fail(r);
    const on = r.line?.on === true;
    const n = Number(r.line?.withdrawn_prepared_actions ?? 0);
    return say(s, `Emergency Lockdown is ${on ? "on: the AI can only read" : "off"}.${n > 0 ? ` ${n} waiting action(s) were withdrawn for good.` : ""}`);
  }
  if (which === "profiles") {
    const r = d.hostCall(["profiles", ...(w[0] ? ["--profile", w[0]] : []), ...st]);
    if (!r.ok) return fail(r);
    const list = ((r.line?.profiles as Record<string, unknown>[] | undefined) ?? (r.line?.profile ? [r.line as Record<string, unknown>] : []));
    if (!list.length) return say(s, "No such profile.");
    for (const p of list) {
      say(s, `${String(p.profile)}: ${String(p.summary)}`);
      if (w[0]) for (const c of (p.categories as Record<string, unknown>[] | undefined) ?? []) say(s, `  ${String(c.category)}: ${String(c.effect)}`);
    }
    return;
  }
  if (w[0] === "withdraw") {
    if (!/^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/.test(w[1] ?? "")) return say(s, "Use /waiting withdraw <id> (the id is shown by /waiting).");
    const r = d.hostCall(["permissions-cancel", "--id", w[1]!, ...st]);
    if (!r.ok) return fail(r);
    return say(s, r.line?.withdrawn === true ? "Withdrawn. It can never be used." : "Nothing was waiting under that id.");
  }
  const r = d.hostCall(["permissions-screen", ...st]);
  if (!r.ok) return fail(r);
  const wa = (r.line?.waiting_actions as Record<string, unknown>[] | undefined) ?? [];
  say(s, wa.length ? wa.map((a) => `${String(a.id)}  ${String(a.operation)}  ${String(a.what)}`).join("\n") : "Nothing you approved is waiting to run.");
}

export function memoryCommand(s: ReplState, d: Deps, arg: string): void {
  const words = splitWords(arg);
  const sub = words[0] ?? "";
  const USER = ["status", "list", "add", "update", "forget", "clear", "export", "import", "on", "off"];
  if (!USER.includes(sub)) return introspectCommand(s, d, "memory", arg);
  const rest = words.slice(1);
  const args = ["usermem", sub, ...cfg(s)];
  if (s.state) args.push("--state", s.state);
  if (sub === "add") args.push("--text", rest.join(" "));
  else if (sub === "update") args.push("--id", rest[0] ?? "", "--text", rest.slice(1).join(" "));
  else if (sub === "forget") args.push("--id", rest[0] ?? "");
  else if (sub === "clear" && rest[0] === "confirm") args.push("--confirm");
  else if (sub === "export" && rest[0]) args.push("--file", rest[0]);
  else if (sub === "import" && rest[0]) args.push("--file", rest[0], ...(rest[1] === "overwrite" ? ["--confirm"] : []));
  else if (sub === "list" && rest[0]) args.push("--scope", rest[0]);
  const r = d.hostCall(args);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  const l = r.line ?? {};
  if (sub === "status") return say(s, `Persistent memory: ${l.enabled ? "on" : "off"}. User ${String(l.user)}, project ${String(l.project)}, episodic ${String(l.episodic)}. File: ${String(l.file)}${Number(l.rejected_on_load) > 0 ? `\n${String(l.rejected_on_load)} unreadable record(s) were set aside.` : ""}`);
  if (sub === "list") {
    const facts = (l.facts as Record<string, unknown>[] | undefined) ?? [];
    return say(s, facts.length ? facts.map((f) => `${String(f.id)}  [${String(f.scope)}] ${String(f.key)}: ${String(f.value)}`).join("\n") : "Nothing is saved yet.");
  }
  if (sub === "on" || sub === "off") return say(s, `Persistent memory ${l.enabled ? "on" : "off"}. Saved facts are kept.`);
  if (sub === "export") return say(s, l.file ? `Exported to ${String(l.file)}.` : String(l.data ?? ""));
  if (sub === "import") return say(s, `Imported ${String(l.added)} fact(s); ${String(l.skipped)} skipped (duplicates, malformed or secret).`);
  const why = l.reason ? ` (${String(l.reason)})` : "";
  say(s, `${String(l.status)}${why}${l.id ? ` id ${String(l.id)}` : ""}`);
}

/** /update: runs the updater. `apply` first shows what would change and asks, so nothing is installed by a stray command. */
/** Keep Git checkout guidance distinct from snapshot-only discard behavior. */
export function updateBlockedMessage(result: Record<string, unknown>): string {
  const count = String(result.local_changes);
  if (result.engine === "git" || result.installation_type === "GIT_CHECKOUT") {
    return `${count} local Git change(s) block the update. /update status lists them. Commit, move, or revert them yourself before retrying; Nexdra will not stash or overwrite them, and --discard-changes is not supported for Git checkouts.`;
  }
  return `${count} of Nexdra's own files were changed here, so a snapshot update would refuse to overwrite them. /update status lists them; /update apply --discard-changes replaces them (backed up first).`;
}

/** /update: runs the updater. `apply` first shows what would change and asks, so nothing is installed by a stray command. */
export async function updateCommand(s: ReplState, arg: string): Promise<void> {
  const words = splitWords(arg);
  const sub = words[0] || "guide";
  const show = (t: string) => say(s, t);
  const rest = words.slice(1).filter((w) => w !== "--yes");
  /** Preview what would change, ask, install on the update-mode screen (download, install, verify and rebuild are shown there), then continue in the new version. */
  const applyFlow = async (extra: string[]): Promise<void> => {
    const preview = runUpdate(["apply", "--dry-run", ...extra]);
    show(preview.text);
    if (preview.code !== 0) return;
    const ok = await pick(s.term, "Install this update?", [{ label: "No, not now", value: false }, { label: "Yes, install it", value: true }]);
    if (!ok) return show("Nothing was changed.");
    // The update-mode screen draws its own progress bar, so the terminal is handed over for it.
    const started = Math.floor(Date.now() / 1000) - 1;
    // `--no-start`: the updater must not open a second Nexdra inside this one; this session hands over below instead.
    const code = runUpdateInteractive(["apply", "--no-start", ...extra]);
    if (code !== 0) return show("The update did not complete (see above). Nothing was lost: `/update status` says where things stand, `/update rollback` undoes it.");
    if (updateAppliedSince(started) && autoStartEnabled(configDir())) {
      // Hand over cleanly: the web interface (if open) and the full-screen workspace are closed first, so the Bootloader that starts next
      // (it rebuilds a stale runtime with its own progress board, then starts the new version) owns an ordinary terminal.
      show("Opening the updated Nexdra through the Bootloader (this window continues as the new one)...");
      try {
        s.web?.stop();
        s.web = undefined;
        s.releaseTerminal?.();
        process.stdin.setRawMode?.(false);
        process.stdin.pause?.();
      } catch {
        /* the hand-over goes on even if a part was already closed */
      }
      process.exit(relaunchNexdra());
    }
    return show("Update finished. Restart Nexdra to use it.");
  };
  if (sub === "guide") {
    // One action: check, say what is available, and offer to install it. Nothing is installed without the person's yes.
    const c = runUpdate(["--json", "check"]);
    let j: Record<string, unknown> | null = null;
    try {
      j = JSON.parse(c.text.trim().split(String.fromCharCode(10)).pop() ?? "") as Record<string, unknown>;
    } catch {
      /* not JSON: show what the updater said */
    }
    if (c.code !== 0 || !j) return show(j && typeof j.error === "string" ? j.error : c.text || "The update check failed.");
    show(`Installed: ${String(j.installed_version)}   Available: ${String(j.remote_version ?? "?")}`);
    if (j.blocked) return show(updateBlockedMessage(j));
    if (j.available === false) return show("Nexdra is up to date.");
    return applyFlow(rest);
  }
  if (sub === "apply" && !words.includes("--dry-run") && !words.includes("--yes")) return applyFlow(rest);
  const r = runUpdate([sub, ...rest]);
  show(r.text || "(no output)");
}

/** The conversation to compact and the settings that decide when (shared by the classic prompt and the full-screen UI). */
export function compactTarget(s: ReplState): CompactTarget {
  return { resume: s.resume, state: s.state, config: s.config, prefs: prefsOf(s), setResume: (id) => void (s.resume = id) };
}

/** /compact: shrink the conversation now. /compact auto [<1-100>|on|off]: when it happens by itself (saved). */
export async function compactCommand(s: ReplState, d: Deps, arg: string): Promise<void> {
  const words = arg.trim().split(/\s+/);
  if (words[0]?.toLowerCase() === "auto") {
    const p = prefsOf(s);
    const r = autoCommand(words.slice(1).join(" "), process.env, p.compact);
    if (r.set !== undefined) {
      p.compact = r.set;
      return say(s, r.text + savePref(s));
    }
    return say(s, r.text);
  }
  if (arg.trim()) return say(s, "Usage: /compact | /compact auto [<1-100>|on|off]");
  if (s.resume) say(s, "Asking the model to summarise this conversation (a separate request; it can take a little while)...");
  say(s, (await compactNow(compactTarget(s), asyncCall(d), true)) ?? "");
}

export function activityCommand(s: ReplState, arg: string): void {
  const m = monitorOf(s);
  switch (arg.trim()) {
    case "":
      for (const l of m.render()) say(s, l);
      break;
    case "on":
      m.enabled = true;
      m.live = true;
      say(s, "Activity monitor on: each operation's state is shown as it changes (real host events only).");
      break;
    case "off":
      m.live = false;
      m.enabled = false;
      m.clear();
      say(s, "Activity monitor off: nothing is recorded or shown.");
      break;
    case "clear":
      m.clear();
      say(s, "Activity record cleared.");
      break;
    default:
      say(s, "Usage: /activity | /activity on | /activity off | /activity clear");
  }
}

export function help(s: ReplState): void {
  say(s, "Type a request to run the agent, or / to see the commands:");
  for (const c of COMMANDS) say(s, `  ${c.name.padEnd(11)} ${c.description}`);
  say(s, "Requests in a row continue the same conversation until you use /new. Ctrl-C cancels a running request; Ctrl-D or /exit quits.");
}

export async function hasModel(s: ReplState, d: Deps): Promise<boolean> {
  if ((process.env.NEXDRA_PROVIDER ?? "") !== "") return true;
  const r = d.hostCall(["model", "show", ...cfg(s)]);
  return r.ok && !!r.line?.provider;
}

/** The host arguments for one request. Shared by the classic REPL and the full-screen workspace so both behave the same. */
export function chatHostArgs(s: ReplState, promptIn: string): string[] {
  const { prompt, names } = expandAttachments(promptIn);
  const hostArgs = [...(names.length ? ["--attachments", names.join(",")] : []), "--prompt", prompt, "--workspace", s.workspace, ...(s.traditionalSet ? ["--allow", s.allow.join(","), "--mode", s.mode ?? "dynamic"] : []), ...(s.agent ? ["--agent", s.agent] : []), ...cfg(s)];
  for (const r of s.sessionRules ?? []) hostArgs.push("--session-rule", r);
  if (s.delegation && s.delegation.workspace === s.workspace && s.delegation.categories.length) hostArgs.push("--delegate", s.delegation.categories.join(","));
  if (s.state) hostArgs.push("--state", s.state);
  if (s.resume) hostArgs.push("--resume", s.resume);
  const budget = prefsOf(s).budget;
  if (budget) hostArgs.push("--max-tokens", String(budget));
  return hostArgs;
}

/** How an approval is asked in the interactive CLI (used by agent requests and by the explicit shell route alike). */
/** The model's question is answered in chat (see chat_approval.ts). This is only reached when a host line carries no question text: nothing is
 *  shown as a menu, the request is declined and the person is told how to retry. */
export function approvalPicker(s: ReplState): (line: HostLine) => Promise<boolean | "session"> {
  return async () => {
    say(s, "A permission question arrived without its text, so it was declined. Ask again; the question will appear here in the chat and you answer by typing yes or no.");
    return false;
  };
}

/** Permission questions always appear in the chat and are answered by typing; the host judges the reply (only a plain yes or no counts). */
export function chatApprovalAsker(s: ReplState): (question: string) => Promise<string> {
  return s.chatApproval ?? chatAsker(s.term, (t) => say(s, t));
}

export async function chat(s: ReplState, d: Deps, prompt: string): Promise<void> {
  const updating = updateModeNotice();
  if (updating) return say(s, updating);
  if (!(await hasModel(s, d))) return say(s, "No model is selected yet. Add a provider with /provider, then choose a model with /models (or set NEXDRA_PROVIDER, NEXDRA_API_KEY and NEXDRA_MODEL).");
  // A conversation that has grown large is compacted first (announced once, in one line), so the context does not fill up by surprise.
  const compacted = await compactNow(compactTarget(s), asyncCall(d), false);
  if (compacted) say(s, compacted);
  // Without an explicit /allow or /mode the host applies the agent's own permission mode (ACS for a new agent).
  const hostArgs = chatHostArgs(s, prompt);
  if (planPreviewEnabled()) say(s, capabilityPlanText(s, d, prompt).text);
  const approve = approvalPicker(s);
  const question = async (line: HostLine): Promise<string[]> => {
    const opts = Array.isArray(line.options) ? (line.options as unknown[]).map(String) : [];
    const r = await pick(s.term, String(line.question ?? "Question"), opts.map((o) => ({ label: o, value: o })));
    return r === null ? [] : [r];
  };
  const after = statusAfterSeconds(d.hostCall(["network", "show", ...cfg(s)]));
  const mon = monitorOf(s);
  let out = await d.runSession({ hostArgs, json: false, yes: false, ask: approve, question, chat: chatApprovalAsker(s), stdout: s.out, stderr: s.err, statusAfter: after, monitor: mon, requestId: mon.newRequestId(), serve: d.serve?.(s) });
  // A failure may come with a workaround (no plan, no streaming, try again). The person is asked; nothing is applied
  // on their behalf, and the choice lasts for this request only.
  const used: string[] = [];
  let args = hostArgs;
  for (let round = 0; round < MAX_RERUNS; round++) {
    const offer = offerFor(out.result, used);
    if (!offer) break;
    const items = [{ label: "No, leave it", value: null as Choice | null }, ...offer.choices.map((c) => ({ label: c.label, description: c.description, value: c as Choice | null }))];
    say(s, offer.notice);
    const picked = await pick(s.term, offer.question, items);
    if (!picked) break;
    used.push(...picked.extra);
    args = nextArgs(args, picked, out.result);
    out = await d.runSession({ hostArgs: args, json: false, yes: false, ask: approve, question, chat: chatApprovalAsker(s), stdout: s.out, stderr: s.err, statusAfter: after, monitor: mon, requestId: mon.newRequestId(), serve: d.serve?.(s) });
  }
  if (out.code !== 0 && out.code !== 3) say(s, `(exit status ${out.code})`);
  recordRun(s, out.result);
  adoptRunResult(s, out.result, (t) => say(s, t));
  // The next request continues this conversation. A failed start (no result) keeps the previous one.
  const id = out.result?.session_id;
  if (typeof id === "string" && id) s.resume = id;
}

/** Text of the capability plan for a task (a prediction from the task text and the real ACS policy; it grants nothing). */
export function capabilityPlanText(s: ReplState, d: Deps, task: string): { ok: boolean; text: string } {
  const agent = s.agent ? ["--agent", s.agent] : [];
  const r = d.hostCall(["acs", "plan", "--task", task.trim(), ...agent, ...cfg(s)]);
  if (!r.ok || !r.line) return { ok: false, text: renderCommandError(String(r.error)) };
  const how: Record<string, string> = { baseline: "available now", automatic: "granted automatically when needed", approval_required: "you will be asked", never_delegable: "never delegated (refused)", traditional_rules: "decided by categories, rules and approvals" };
  const out = [`Capability plan (${String(r.line.mode)} mode) for: ${String(r.line.task)}`];
  const remember = (text: string) => { s.lastPlan = { task: task.trim(), text }; };
  for (const i of arr(r.line.items)) out.push(`  ${String(i.risk).padEnd(8)} ${String(i.capability).padEnd(18)} ${how[String(i.disposition)] ?? String(i.disposition)}\n           ${String(i.operation)}; scope: ${String(i.scope)}\n           ${String(i.why)}`);
  out.push(String(r.line.note ?? ""));
  remember(out.join("\n"));
  return { ok: true, text: out.join("\n") };
}

/** Commands that change what the agent may do: after one of them the last capability plan is made again, so it never goes stale. */
const PERMISSION_COMMANDS = new Set(["/permission", "/allow", "/mode", "/rules"]);

/** Re-makes the last capability plan (if one was shown) and says whether it changed. Nothing is granted by this. */
export function refreshPlan(s: ReplState, d: Deps, why: string): void {
  const last = s.lastPlan;
  if (!last) return;
  const fresh = capabilityPlanText(s, d, last.task);
  if (!fresh.ok) return say(s, `The capability plan could not be re-made after ${why}: ${fresh.text}`);
  if (fresh.text === last.text) return say(s, `Capability plan re-checked after ${why}: unchanged for "${last.task}".`);
  say(s, `The capability plan changed after ${why}:`);
  say(s, fresh.text);
}

/** NEXDRA_PLAN_PREVIEW=1 shows the plan before each request. Off by default: it adds a screenful to every message. */
export function planPreviewEnabled(env: Record<string, string | undefined> = process.env): boolean {
  return env.NEXDRA_PLAN_PREVIEW === "1";
}

export function capabilitiesCommand(s: ReplState, d: Deps, arg: string): void {
  if (!arg.trim()) return say(s, "Usage: /capabilities <what you want done>   (a prediction; nothing is granted)");
  say(s, capabilityPlanText(s, d, arg).text);
}

export async function permissionCommand(s: ReplState, d: Deps, arg: string): Promise<void> {
  const sep = arg.indexOf(" -- ");
  const head = (sep >= 0 ? arg.slice(0, sep) : arg).trim().toLowerCase();
  const reason = sep >= 0 ? arg.slice(sep + 4).trim() : "";
  const agent = s.agent ? ["--agent", s.agent] : [];
  if (!head || head === "show") {
    const r = d.hostCall(["acs", "show", ...agent, ...cfg(s)]);
    if (!r.ok || !r.line) return say(s, renderCommandError(String(r.error)));
    const l = r.line;
    say(s, `Permission mode: ${String(l.mode)} (agent ${String(l.agent)}${l.migrated ? ", kept from before ACS existed" : ""}).`);
    say(s, "acs = the agent asks for scoped, temporary capabilities within your policy; traditional = categories and approvals; hybrid = both must allow.");
    say(s, "Change with /permission acs|traditional|hybrid -- why. The change applies from the next request and every earlier grant is revoked.");
    return;
  }
  if (!["acs", "traditional", "hybrid"].includes(head)) return say(s, "Permission modes: acs, traditional, hybrid.");
  if (!reason) return say(s, "A change needs a reason: /permission " + head + " -- why you are changing it");
  const r = d.hostCall(["acs", "mode", "--to", head, "--reason", reason, ...agent, ...cfg(s)]);
  say(s, r.ok ? `Permission mode is now ${head}. Applies from the next request; earlier delegations are revoked.` : renderCommandError(String(r.error)));
}

export async function modeCommand(s: ReplState, arg: string): Promise<void> {
  let m: string | null = arg.trim().toLowerCase();
  if (!m) {
    say(s, `Mode: ${s.mode ?? "dynamic"}.`);
    m = await pick(s.term, "Choose a mode", MODES.map((x) => ({ label: x.label, description: x.description, value: x.label as string })));
    if (!m) return say(s, "No change.");
  }
  const found = MODES.find((x) => x.label === m);
  if (!found) return say(s, "Modes: dynamic, ask, read.");
  s.mode = found.label;
  s.traditionalSet = true;
  say(s, `Mode is now ${found.label}. ${found.description}.`);
  if (found.label === "dynamic") say(s, "Dynamic Mode never widens beyond the workspace and still asks about deletion, network, installs and commands it cannot analyze; every automatic approval is shown and logged.");
}

const RULE_CATEGORIES = ["WRITE", "EXECUTE", "DELETE", "INSTALL", "NETWORK", "EXTERNAL_SIDE_EFFECT", "READ"];

const RULES_USAGE = [
  "Rules: every rule is an action, a category, a pattern and a REASON. A rule without a reason is refused.",
  "  /rules                                  list the rules, then a menu",
  "  /rules allow|prompt|deny CATEGORY PATTERN [priority=N] [id=NAME] -- why this rule exists",
  "  /rules edit ID [pattern=..] [action=..] [category=..] [priority=N] [-- new reason]",
  "  /rules delete ID -- why it is being removed      /rules disable ID -- why      /rules enable ID",
  "  /rules validate | reload | audit",
  "A pattern uses * and ? and is matched against each command segment or a resolved path. Rules apply to the next request.",
].join("\n");

function showRules(s: ReplState, line: HostLine): void {
  const rules = arr(line.rules);
  if (line.source && line.source !== "file") say(s, `(rules from: ${String(line.source)})`);
  for (const w of Array.isArray(line.warnings) ? (line.warnings as unknown[]) : []) say(s, `warning: ${String(w)}`);
  if (rules.length === 0) return say(s, "No rules.");
  for (const r of rules) {
    say(s, `  ${r.enabled ? "on " : "off"} ${String(r.id)}  ${String(r.action)} ${String(r.category)} ${String(r.pattern)}  (priority ${String(r.priority)}, ${String(r.source)})`);
    say(s, `        why: ${String(r.reason)}`);
  }
}

export async function rulesCommand(s: ReplState, d: Deps, arg: string): Promise<void> {
  const run = (args: string[]) => d.hostCall(["rules", ...args, ...cfg(s)]);
  const sep = arg.indexOf(" -- ");
  const head = (sep >= 0 ? arg.slice(0, sep) : arg).trim();
  const reason = sep >= 0 ? arg.slice(sep + 4).trim() : "";
  const [sub = "", ...rest] = head.split(/\s+/).filter(Boolean);
  const changed = (r: ReturnType<typeof run>, what: string) => say(s, r.ok ? `${what} Applies from the next request.` : renderCommandError(String(r.error)));
  switch (sub) {
    case "": {
      const r = run(["list"]);
      if (!r.ok || !r.line) return say(s, renderCommandError(String(r.error)));
      showRules(s, r.line);
      const rules = arr(r.line.rules);
      const act = await pick(s.term, "Rules", [
        { label: "Done", value: "done" },
        { label: "Add a rule", value: "add" },
        { label: "Disable a rule", value: "disable" },
        { label: "Enable a rule", value: "enable" },
        { label: "Delete a rule", value: "delete" },
        { label: "Check the rules file", value: "validate" },
        { label: "Show the change log", value: "audit" },
      ]);
      if (!act || act === "done") return;
      if (act === "validate" || act === "audit") return rulesCommand(s, d, act);
      if (act === "add") {
        const action = await pick(s.term, "What should the rule do?", [
          { label: "allow", description: "approve automatically (only what the engine allows to be relaxed)", value: "allow" },
          { label: "prompt", description: "always ask me", value: "prompt" },
          { label: "deny", description: "always refuse", value: "deny" },
        ]);
        if (!action) return say(s, "Cancelled.");
        const category = await pick(s.term, "For which category?", RULE_CATEGORIES.map((c) => ({ label: c, value: c })));
        if (!category) return say(s, "Cancelled.");
        const pattern = await ask(s, "Pattern (e.g. git push*, or */secrets/*): ");
        if (!pattern) return say(s, "Cancelled.");
        const why = await ask(s, "Why does this rule exist? (required): ");
        if (!why) return say(s, "Cancelled: a rule needs a reason.");
        return changed(run(["add", "--action", action, "--category", category, "--pattern", pattern, "--reason", why]), "Rule added.");
      }
      const target = await pick(s.term, `${act[0].toUpperCase()}${act.slice(1)} which rule?`, rules.filter((x) => (act === "enable" ? !x.enabled : act === "disable" ? x.enabled : true)).map((x) => ({ label: String(x.id), description: `${String(x.action)} ${String(x.category)} ${String(x.pattern)}`, value: String(x.id) })));
      if (!target) return say(s, "No change.");
      if (act === "enable") return changed(run(["enable", "--id", target]), "Rule enabled.");
      const why = await ask(s, `Why ${act === "delete" ? "remove" : "disable"} it? (required): `);
      if (!why) return say(s, "Cancelled: say why.");
      return changed(run([act, "--id", target, "--reason", why]), act === "delete" ? "Rule deleted." : "Rule disabled.");
    }
    case "list": {
      const r = run(["list"]);
      return r.ok && r.line ? showRules(s, r.line) : say(s, renderCommandError(String(r.error)));
    }
    case "allow": case "prompt": case "deny": {
      const [category, pattern, ...opts] = rest;
      if (!category || !pattern || !reason) return say(s, `A rule needs a category, a pattern and a reason.\n${RULES_USAGE}`);
      const args = ["add", "--action", sub, "--category", category, "--pattern", pattern, "--reason", reason];
      for (const o of opts) {
        const m = /^(priority|id)=(.+)$/.exec(o);
        if (!m) return say(s, `Unknown option ${o}. Use priority=N or id=NAME.`);
        args.push(`--${m[1]}`, m[2]);
      }
      return changed(run(args), "Rule added.");
    }
    case "edit": {
      const [id, ...opts] = rest;
      if (!id) return say(s, RULES_USAGE);
      const args = ["edit", "--id", id];
      for (const o of opts) {
        const m = /^(pattern|action|category|priority)=(.+)$/.exec(o);
        if (!m) return say(s, `Unknown option ${o}. Use pattern=, action=, category= or priority=.`);
        args.push(`--${m[1]}`, m[2]);
      }
      if (reason) args.push("--reason", reason);
      return changed(run(args), "Rule changed.");
    }
    case "delete": case "disable": {
      const [id] = rest;
      if (!id || !reason) return say(s, `Say which rule and why: /rules ${sub} ID -- the reason`);
      return changed(run([sub, "--id", id, "--reason", reason]), sub === "delete" ? "Rule deleted." : "Rule disabled.");
    }
    case "enable": {
      const [id] = rest;
      if (!id) return say(s, "Say which rule: /rules enable ID");
      return changed(run(["enable", "--id", id]), "Rule enabled.");
    }
    case "validate": {
      const r = run(["validate"]);
      if (!r.ok || !r.line) return say(s, renderCommandError(String(r.error)));
      const errs = Array.isArray(r.line.errors) ? (r.line.errors as unknown[]) : [];
      return say(s, r.line.valid ? `The rules file is valid.${r.line.note ? ` (${String(r.line.note)})` : ""}` : `The rules file is NOT valid; the last valid rules stay in force:\n${errs.map((e) => `  - ${String(e)}`).join("\n")}`);
    }
    case "reload": {
      const r = run(["reload"]);
      if (!r.ok || !r.line) return say(s, renderCommandError(String(r.error)));
      showRules(s, r.line);
      return say(s, `${String(r.line.note ?? "")}`);
    }
    case "audit": {
      const r = run(["audit"]);
      if (!r.ok || !r.line) return say(s, renderCommandError(String(r.error)));
      const entries = arr(r.line.entries);
      if (r.line.chain_ok === false) say(s, `WARNING: the change log was altered: ${String(r.line.chain)}`);
      if (entries.length === 0) return say(s, "No changes recorded yet.");
      for (const e of entries) say(s, `  ${new Date(Number(e.ts) * 1000).toISOString()}  ${String(e.action)} ${String(e.rule_id)}: ${String(e.reason)}`);
      return;
    }
    default:
      return say(s, `Unknown rules command '${sub}'.\n${RULES_USAGE}`);
  }
}

export function diffCommand(s: ReplState, d: Deps): void {
  if (!s.resume) return say(s, "Nothing to show yet: no request has run in this conversation.");
  const st = s.state ? ["--state", s.state] : [];
  const r = d.hostCall(["diff", "--session", s.resume, ...st]);
  if (!r.ok || !r.line) return say(s, renderCommandError(String(r.error)));
  say(s, renderDiff(r.line));
}

export async function rollbackCommand(s: ReplState, d: Deps, arg: string): Promise<void> {
  if (!s.resume) return say(s, "Nothing to undo yet: no request has run in this conversation.");
  const preview = arg.trim().toLowerCase() === "preview";
  if (arg.trim() && !preview) return say(s, "Use /rollback (undo) or /rollback preview (show what it would do).");
  const st = s.state ? ["--state", s.state] : [];
  const run = (dry: boolean) => d.hostCall(["rollback", "--session", s.resume as string, ...(dry ? ["--dry-run"] : []), ...st]);
  const show = (l: HostLine) => {
    for (const k of ["restored", "removed", "conflicts", "unrecoverable"] as const) for (const f of Array.isArray(l[k]) ? (l[k] as unknown[]) : []) say(s, `  ${k === "restored" ? "restore " : k === "removed" ? "remove  " : k === "conflicts" ? "CONFLICT" : "cannot  "} ${String(f)}${k === "conflicts" ? " (changed after the agent wrote it; left alone)" : ""}`);
  };
  const first = run(true);
  if (!first.ok || !first.line) return say(s, renderCommandError(String(first.error)));
  const total = ["restored", "removed", "conflicts", "unrecoverable"].reduce((n, k) => n + (Array.isArray(first.line![k]) ? (first.line![k] as unknown[]).length : 0), 0);
  if (total === 0) return say(s, "No file changes to undo in the last request.");
  say(s, preview ? "This would happen:" : "Undoing the last request's file changes:");
  show(first.line);
  say(s, "Files changed with the write tool, and by commands the agent ran, are restored. Files listed as \"cannot\" had no copy (very large, secret-looking names, or past the copy budget).");
  if (preview) return;
  const ok = await pick(s.term, "Go ahead?", [
    { label: "No", value: false },
    { label: "Yes, undo", value: true },
  ]);
  if (!ok) return say(s, "Nothing changed.");
  const r = run(false);
  say(s, r.ok ? "Done." : renderCommandError(String(r.error)));
}

function termStyle(s: ReplState): string[] {
  const out = s.term.output;
  const width = Math.max(24, Math.min(100, (out.columns ?? 60) - 2));
  const unicode = !/^(C|POSIX)$/.test(process.env.LC_ALL || process.env.LANG || "") && process.env.TERM !== "linux" && !(process.platform === "win32" && !process.env.WT_SESSION);
  return ["--width", String(width), ...(s.term.color ? ["--color"] : []), ...(unicode ? ["--unicode"] : [])];
}

/** `--selected provider/model` for the model service, so a refresh or status can say what happened to the person's own model (it never changes it). */
function selectedArg(s: ReplState, d: Deps): string[] {
  try {
    const r = d.hostCall(["model", "show", ...cfg(s)]);
    const l = r.ok ? r.line : null;
    return l && l.provider && l.model ? ["--selected", `${String(l.provider)}/${String(l.model)}`] : [];
  } catch {
    return [];
  }
}

/** /models <sub>: model cards, comparison, discovery, filters, benchmarks. `/models` alone keeps the old picker.
 * Everything here is local except `discover`/`refresh` (the provider catalogs) and `benchmark` (real requests, which
 * refuse unless you say `authorize`). */
export function modelsIntel(s: ReplState, d: Deps, arg: string): void {
  const words = arg.trim().split(/\s+/);
  const sub = words[0].toLowerCase();
  const rest = words.slice(1);
  const base = [...cfg(s), ...termStyle(s)];
  let args: string[];
  switch (sub) {
    case "list": args = ["models", "cards", ...base]; break;
    case "free": args = ["models", "cards", "--view", "free", ...base]; break;
    case "economical": args = ["models", "cards", "--view", "economical", ...base]; break;
    case "local": {
      const paths = rest.filter((w) => !w.startsWith("http") && !w.endsWith(".json"));
      const url = rest.find((w) => w.startsWith("http"));
      const manifest = rest.find((w) => w.endsWith(".json"));
      if (paths.length || url || manifest) args = ["models", "local", ...(paths.length ? ["--paths", paths.join(",")] : []), ...(url ? ["--ollama-url", url] : []), ...(manifest ? ["--manifest", manifest] : []), ...cfg(s)];
      else args = ["models", "cards", "--view", "local", ...base];
      break;
    }
    case "card":
      if (!rest[0]) return say(s, "Usage: /models card <provider/model>");
      args = ["models", "card", "--id", rest[0], ...base];
      break;
    case "compare":
      if (rest.length < 2) return say(s, "Usage: /models compare <id1> <id2> [id3...]");
      args = ["models", "compare", "--ids", rest.join(","), ...base];
      break;
    case "discover": args = ["models", "refresh", ...(rest[0] ? ["--provider", rest[0]] : []), ...cfg(s)]; break;
    case "refresh": args = ["models", "refresh", "--force", ...(rest[0] ? ["--provider", rest[0]] : []), ...selectedArg(s, d), ...cfg(s)]; break;
    case "status": args = ["models", "status", ...(rest[0] ? ["--provider", rest[0]] : []), ...selectedArg(s, d), ...cfg(s)]; break;
    case "filter": {
      // /models filter provider=NAME ctx=32000 price=2 cap=tools,image
      const a: string[] = ["models", "cards"];
      for (const w of rest) {
        const [k, v] = w.split("=");
        if (!v) return say(s, "Usage: /models filter provider=NAME ctx=TOKENS price=USD_PER_1M cap=tools,vision,reasoning");
        if (k === "provider") a.push("--provider", v);
        else if (k === "ctx") a.push("--min-context", v);
        else if (k === "price") a.push("--max-price", v);
        else if (k === "cap") a.push("--capability", v.replace(/\bvision\b/, "image").replace(/\btools\b/, "tool_calling"));
        else return say(s, `Unknown filter '${k}'.`);
      }
      args = [...a, ...base];
      break;
    }
    case "benchmark": {
      if (!rest[0]) return say(s, "Usage: /models benchmark <id> [plan] [authorize] [max=USD]");
      const a = ["models", "benchmark", "--id", rest[0], ...cfg(s)];
      if (rest.includes("plan")) a.push("--plan-only");
      if (rest.includes("authorize")) a.push("--authorize");
      const m = rest.find((w) => w.startsWith("max="));
      if (m) a.push("--max-cost", m.slice(4));
      const r = d.hostCall(a);
      if (!r.ok) return say(s, renderCommandError(String(r.error)));
      const l = r.line ?? {};
      if (l.refused) return say(s, String(l.refused));
      const res = l.result as { overall?: number; tests?: number; date?: string; median_latency_ms?: number; ttft_ms?: number; model_version?: string } | undefined;
      if (res) return say(s, `Benchmark ${rest[0]}: ${Math.round((res.overall ?? 0) * 100)}% of ${res.tests} checks, median ${res.median_latency_ms} ms, first token ${res.ttft_ms ?? "n/a"} ms, version ${res.model_version} (${res.date}). Saved; see /models card ${rest[0]}.`);
      const p = l.plan as { requests?: number; worst_case_usd?: number | null; cost_known?: boolean } | undefined;
      return say(s, p ? `Plan: ${p.requests} requests, worst case ${p.cost_known ? "$" + p.worst_case_usd : "unknown cost"}. Add 'authorize' to run.` : "No result.");
    }
    default:
      return say(s, `Unknown: /models ${sub}. Try /models list | status | refresh [provider] | card <id> | compare <a> <b> | discover | filter | free | economical | local | benchmark <id>.`);
  }
  const r = d.hostCall(args);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  const l = r.line ?? {};
  if (typeof l.text === "string") return void s.out.write(l.text.endsWith("\n") ? l.text : l.text + "\n");
  if (Array.isArray(l.providers)) {
    const rows = (l.providers as Array<{ provider: string; cached?: boolean; listed?: number; added?: number; error?: string | null }>).map((p) =>
      `${p.provider}: ${p.error ? "error: " + p.error : p.cached ? "cached (fresh)" : `${p.listed ?? 0} listed, ${p.added ?? 0} new`}`);
    const sel = l.selection as { id?: string; state?: string; note?: string } | undefined;
    const removed = (l.providers as Array<{ provider: string; removed_models?: string[] }>).flatMap((p) => (p.removed_models ?? []).map((m) => `${p.provider}: no longer listed: ${m}`));
    return say(s, [...rows, ...removed, ...(l.busy ? ["Another refresh is already running; its result will be in the registry."] : []), ...(sel && sel.state === "unavailable" ? [`Your model ${sel.id} is no longer listed. ${sel.note ?? ""}`] : [])].join("\n"));
  }
  say(s, typeof l.found === "number" ? `Local: ${l.found} found, ${l.added} new${(l.problems as string[])?.length ? "; " + (l.problems as string[]).join("; ") : ""}.` : "Done.");
}

const CONTEXT_VIEWS = ["all", "usage", "breakdown", "driver", "limits", "cloud", "history", "optimize"];

/** /context: read-only. It asks the host for a report built from telemetry already on disk. It never starts a model, never
 * goes through `chat`, and its output is printed, not appended to anything the model sees. */
export function contextCommand(s: ReplState, d: Deps, arg: string): void {
  const view = arg.trim().toLowerCase();
  if (view && !CONTEXT_VIEWS.includes(view)) return say(s, `Unknown view '${view}'. Use /context ${CONTEXT_VIEWS.join(" | ")}.`);
  const out = s.term.output;
  const width = Math.max(24, Math.min(100, (out.columns ?? 60) - 2));
  const color = s.term.color;
  const unicode = !/^(C|POSIX)$/.test(process.env.LC_ALL || process.env.LANG || "") && process.env.TERM !== "linux" && !(process.platform === "win32" && !process.env.WT_SESSION);
  const args = ["context", "--view", view || "summary", "--width", String(width), ...(color ? ["--color"] : []), ...(unicode ? ["--unicode"] : []), ...cfg(s)];
  if (s.state) args.push("--state", s.state);
  if (s.resume) args.push("--session", s.resume);
  const r = d.hostCall(args);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  const text = typeof r.line?.text === "string" ? r.line.text : "";
  s.out.write(text.endsWith("\n") ? text : text + "\n");
}

/** /memory and /thinking: read-only reports from data already on disk (the host builds them; no model request is made).
 * Words after the sub-command (a search query, an id) are passed through as words, never re-parsed as options. */
export function introspectCommand(s: ReplState, d: Deps, which: "memory" | "thinking", arg: string): void {
  const words = arg.trim().split(/\s+/).filter(Boolean).filter((w) => !w.startsWith("--"));
  const args = [which, ...words, ...cfg(s)];
  if (s.state) args.push("--state", s.state);
  const r = d.hostCall(args);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  const text = typeof r.line?.text === "string" ? r.line.text : "";
  s.out.write(text.endsWith("\n") ? text : text + "\n");
}

/** Splits a line into words, keeping "quoted text" together, so `--text "- list messages"` stays one value. */
export function splitWords(line: string): string[] {
  const out: string[] = [];
  const re = /"([^"]*)"|'([^']*)'|(\S+)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(line))) out.push(m[1] ?? m[2] ?? m[3] ?? "");
  return out;
}

/** /resource, /secrets, /intent: the host does the work (no model request). Options such as --type are passed through. */
/** Runs the same command line as `nexdra <name> <arg>` and shows what it printed. One implementation of each command:
 * the slash command is a front door to the command-line one, so the two cannot drift apart. */
const CLI_NEEDS_CONFIG = new Set(["compression", "behavior", "workspace", "acs", "network", "limits", "features", "hooks", "config", "doctor", "access", "trust", "preset", "help-files", "pending"]);
const CLI_NEEDS_STATE = new Set(["compression", "workspace", "sessions", "recover", "inspect", "storage", "doctor", "access"]);
export function cliCommand(s: ReplState, name: string, arg: string): void {
  const words = splitWords(arg);
  if (name === "inspect" && !words.some((w) => !w.startsWith("--")) && s.resume) words.unshift(s.resume);
  const args = [name, ...words];
  if (CLI_NEEDS_CONFIG.has(name) && s.config && !words.includes("--config")) args.push("--config", s.config);
  if (CLI_NEEDS_STATE.has(name) && s.state && !words.includes("--state")) args.push("--state", s.state);
  const exec = process.execArgv.filter((a) => /^--(experimental-strip-types|no-warnings|disable-warning)/.test(a));
  const r = spawnSync(process.execPath, [...exec, joinPath(dirname(fileURLToPath(import.meta.url)), "nexdra.ts"), ...args], { encoding: "utf8", env: process.env, timeout: 120_000 });
  const text = `${r.stdout ?? ""}${r.stderr ?? ""}`.trimEnd();
  if (r.status !== 0 && !text) return say(s, renderCommandError(`nexdra ${name} exited with status ${r.status}`));
  s.out.write((text || "(no output)") + "\n");
}

export function resourceCommand(s: ReplState, d: Deps, which: "resource" | "secrets" | "intent", arg: string): void {
  if (which === "secrets" && /^\s*(set|add)\b/.test(arg)) {
    return say(s, "A secret value is never typed into the chat or passed as an argument (it would be kept in history). In a terminal run:  nexdra secrets set <NAME>  (the value is typed hidden)");
  }
  const args = [which, ...splitWords(arg), ...cfg(s)];
  if (s.state) args.push("--state", s.state);
  const r = d.hostCall(args);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  // The host answers with ready text; a reply without it goes through the generic renderer, never shown as JSON.
  const text = typeof r.line?.text === "string" ? r.line.text : r.line ? readable(r.line, 80) : "";
  s.out.write(text.endsWith("\n") ? text : text + "\n");
}

const flags0 = (w: string[]): string[] => w.filter((x) => x.startsWith("--"));

/** /adapters: the host keeps the declarations (user area) and the audit log; this only asks and shows. A change is shown
 * first and saved only after the person confirms here, with a reason. No secret VALUE is ever asked for: only its alias. */
export async function adaptersCommand(s: ReplState, d: Deps, arg: string): Promise<void> {
  const w = splitWords(arg);
  const sub = w[0] ?? "list";
  const host = (args: string[]): HostReply => d.hostCall(["adapters", ...args, ...cfg(s)]);
  const show = (r: HostReply): boolean => {
    if (!r.ok) {
      say(s, renderCommandError(String(r.error)));
      return false;
    }
    const t = String(r.line?.text ?? "");
    s.out.write(t.endsWith("\n") ? t : t + "\n");
    return r.line?.preview === true;
  };
  if (sub === "list") return void show(host(["list"]));
  if (sub === "show") return w[1] ? void show(host(["show", "--id", w[1]])) : say(s, "Usage: /adapters show <id>");
  if (flags0(w).includes("--confirm")) return void show(host([w[0], ...(w[0] !== "add" && w[1] ? ["--id", w[1]] : []), ...w.slice(w[0] === "add" ? 1 : 2)]));
  if (!["add", "edit", "remove"].includes(sub)) return say(s, "Usage: /adapters list | show <id> | add | edit <id> [--hosts ...] | remove <id>");
  const flags = w.slice(sub === "add" ? 1 : 2);
  const args = [sub, ...(sub === "add" ? [] : w[1] ? ["--id", w[1]] : []), ...flags];
  if (sub !== "add" && !w[1]) return say(s, `Usage: /adapters ${sub} <id>`);
  if (sub === "add" && !flags.includes("--id")) {
    // Step by step. Each answer is checked by the host when the preview is made.
    const steps: [string, string, string][] = [
      ["--id", "Adapter id (lower-case letters, digits, '-'): ", ""],
      ["--description", "What it is for: ", ""],
      ["--types", "Resource types (comma separated, e.g. repository): ", ""],
      ["--auth", "Authentication (none, api_key, password, oauth, ssh_key, certificate, custom): ", "none"],
      ["--secrets", "Secret NAMES it needs, comma separated (e.g. GITHUB_TOKEN; never the value; empty for none): ", ""],
      ["--hosts", "Hosts it may contact, comma separated (e.g. api.github.com): ", ""],
      ["--operations", "Operations as id:effect (effects: read_only, write, external_side_effect, destructive), comma separated: ", ""],
    ];
    for (const [flag, q, def] of steps) {
      const a = await ask(s, q, def);
      if (a === null) return say(s, "Cancelled. Nothing was saved.");
      if (a.trim()) args.push(flag, a.trim());
    }
  }
  if (!show(host(args))) return; // an error, or nothing to confirm
  if (s.term.input.isTTY !== true) return say(s, "Nothing was saved (confirm at a terminal, or add --confirm --reason TEXT).");
  const ok = await pick(s.term, "Save this change?", [
    { label: "no", description: "keep everything as it is", value: false },
    { label: "yes", description: "save it (recorded in the adapters audit log)", value: true },
  ]);
  if (!ok) return say(s, "Nothing was saved.");
  const reason = flags.includes("--reason") ? "" : await ask(s, "Reason (recorded in the audit log): ");
  if (reason === null) return say(s, "Cancelled. Nothing was saved.");
  show(host([...args, "--confirm", ...(reason ? ["--reason", reason] : [])]));
}

/** What a finished request tells the interface about its conversation: the folder it works in (a new conversation gets its own project
 * folder when the current one is the home folder) and its title (made once from the first message). Said once, when it changes. */
export function adoptRunResult(s: ReplState, result: HostLine | null | undefined, tell: (t: string) => void): void {
  if (!result) return;
  if (typeof result.conversation_id === "string") s.convId = result.conversation_id;
  const project = typeof result.project_path === "string" ? result.project_path : "";
  if (project && project !== s.workspace) {
    s.workspace = project;
    tell(`Working folder for this conversation: ${project}`);
  }
  const title = typeof result.conversation_title === "string" ? result.conversation_title : "";
  if (title && title !== s.convTitle) {
    s.convTitle = title;
    tell(`Conversation title: ${title}  (change it with /rename NEW TITLE)`);
  }
}

/** /rename TITLE: the person's own title for the current conversation; an automatic title never replaces it. */
export function renameCommand(s: ReplState, d: Deps, arg: string): void {
  if (!s.convId) return say(s, "There is no conversation to rename yet: send a message first, or open one with /conversations.");
  if (!arg.trim()) return say(s, `Usage: /rename NEW TITLE   (now: ${s.convTitle ?? s.convId})`);
  const r = d.hostCall(["conversations", "--rename", s.convId, "--title", arg.trim(), ...(s.state ? ["--state", s.state] : [])]);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  s.convTitle = String(r.line?.title ?? arg.trim());
  say(s, `Renamed: ${s.convTitle}`);
}

/** /web [stop|no-open]: starts the web interface on this computer only, opens it in the browser, and prints its address (the part after # is the access key). */
export async function webCommand(s: ReplState, arg: string): Promise<void> {
  if (arg.trim() === "stop") {
    if (!s.web) return say(s, "The web interface is not running.");
    s.web.stop();
    s.web = undefined;
    return say(s, "The web interface is stopped.");
  }
  try {
    if (!s.web) {
      const { startWeb } = await import("./web.ts");
      s.web = await startWeb({ state: s.state, config: s.config });
    }
    say(s, `Web interface (this computer only):
  ${s.web.url}
The part after # is the access key: keep it private. /web stop closes it.`);
    if (arg.trim() !== "no-open" && !(await import("./web.ts")).openInBrowser(s.web.url)) say(s, "(Could not open a browser here: open the address above yourself.)");
  } catch (e) {
    say(s, renderCommandError(String(e instanceof Error ? e.message : e)));
  }
}

/** /projects [PATH]: where the folders of conversations live (never the home folder itself). */
export function projectsCommand(s: ReplState, d: Deps, arg: string): void {
  const r = d.hostCall(["conversations", "--projects-dir", arg.trim() || "show", ...(s.state ? ["--state", s.state] : []), ...(s.config ? ["--config", s.config] : [])]);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  say(s, `Projects folder: ${String(r.line?.projects_dir ?? "")}${r.line?.exists === false ? "  (created when a conversation first needs it)" : ""}`);
}

/** /delete [ID]: removes a conversation and everything kept for it, after the person types the word. */
export async function deleteCommand(s: ReplState, d: Deps, arg: string): Promise<void> {
  const st = s.state ? ["--state", s.state] : [];
  let id = arg.trim() || s.convId || "";
  if (!id) {
    const r = d.hostCall(["conversations", ...st]);
    const all = arr(r.line?.conversations);
    if (!r.ok || all.length === 0) return say(s, "There is no conversation to delete.");
    const picked = await pick(s.term, "Delete which conversation?", all.slice(0, 50).map((x) => ({ label: String(x.title || x.conversation_id), description: `${String(x.updated_at ?? "")}  ${String(x.requests ?? 1)} request(s)`, value: String(x.conversation_id) })));
    if (!picked) return say(s, "No change.");
    id = picked;
  }
  say(s, `This deletes conversation ${id} and EVERYTHING kept for it: the saved messages, its memory, rollback copies, attachments, and the project folder Nexdra made for it (a folder you chose yourself is never deleted). It cannot be undone.`);
  const answer = await ask(s, "Type DELETE to confirm> ");
  if (answer === null || answer.trim() !== "DELETE") return say(s, "Cancelled: nothing was deleted.");
  const r = d.hostCall(["conversations", "--delete", id, ...st, ...(s.config ? ["--config", s.config] : [])]);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  const line = r.line ?? {};
  say(s, `Deleted. Project: ${String(line.project ?? "none")}. Memory records erased: ${String(line.memory_records_erased ?? 0)}.`);
  for (const n of arr(line.not_removed)) say(s, `  note: ${String(n)}`);
  if (s.convId === id || s.resume === id) {
    s.resume = undefined;
    s.convId = undefined;
    s.convTitle = undefined;
  }
}

export async function conversationsCommand(s: ReplState, d: Deps): Promise<void> {
  const st = s.state ? ["--state", s.state] : [];
  const r = d.hostCall(["conversations", ...st]);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  const all = arr(r.line?.conversations);
  if (all.length === 0) return say(s, "No conversations in this state folder yet.");
  const id = await pick(
    s.term,
    "Open which conversation?",
    all.slice(0, 50).map((x) => ({ label: String(x.title || x.conversation_id), description: `${String(x.updated_at ?? "")}  ${String(x.requests ?? 1)} request(s)  ${String(x.outcome ?? "")}`, value: String(x.conversation_id) })),
  );
  if (!id) return say(s, "No change.");
  const o = d.hostCall(["conversations", "--open", id, ...st]);
  if (!o.ok || !o.line) return say(s, renderCommandError(String(o.error || "could not open the conversation")));
  say(s, `--- conversation: ${String(o.line.title ?? id)} ---`);
  for (const m of arr(o.line.messages)) {
    const text = String(m.text ?? "");
    const calls = Array.isArray(m.tool_calls) && m.tool_calls.length ? ` [tools: ${(m.tool_calls as unknown[]).join(", ")}]` : "";
    say(s, `${m.role === "user" ? "you" : "nexdra"}> ${text.length > 2000 ? text.slice(0, 2000) + " ..." : text}${calls}`);
  }
  say(s, "--- end ---");
  s.resume = String(o.line.last_session_id);
  s.convId = String(o.line.conversation_id ?? id);
  s.convTitle = String(o.line.title ?? "");
  say(s, "Your next request continues this conversation. /new starts a fresh one.");
  // The conversation reopens in the folder it worked in: its own project when it has one, else the workspace the Workspace Manager remembers.
  const own = typeof o.line.project_path === "string" ? o.line.project_path : "";
  if (own && existsSync(own) && own !== s.workspace) {
    s.workspace = own;
    say(s, `Working folder restored: ${own}`);
    return;
  }
  const w = d.hostCall(["workspace", "for", "--conversation", id, ...st, ...(s.config ? ["--config", s.config] : [])]);
  const root = w.ok && typeof w.line?.root_path === "string" ? String(w.line.root_path) : "";
  if (root && root !== s.workspace) {
    s.workspace = root;
    say(s, `Workspace restored: ${root}`);
  } else if (!root) say(s, `Workspace unchanged: ${s.workspace} (the conversation's own folder is unknown or no longer exists).`);
}

/** Runs one input line. Returns false when the REPL should end. */
const STYLE_NAMES = ["standard", "strict", "read-only", "edit", "review", "turbo", "unattended"];

/**
 * Recognises, in the PERSON's own typed line and by fixed rules (no model is involved), a request to change the permission style:
 * "switch to strict mode", "use read only style", "set permissions to turbo". The whole line must be such a request; a longer sentence
 * that merely contains the words is an ordinary message. Only text the person typed reaches this function, so nothing a model, a tool
 * or a file says can trigger it. Returns the style name or null.
 */
export function recognizeStyleRequest(line: string): string | null {
  if (line.includes("\n") || line.length > 80) return null;
  const m = /^(?:please\s+)?(?:switch|change|set|go|use)\s+(?:to\s+)?(?:the\s+)?(?:permissions?\s+(?:to\s+)?(?:the\s+)?)?(standard|strict|read[- ]only|edit|review|turbo|unattended)(?:\s+(?:mode|style|permissions?))?\s*[.!]?$/i.exec(line.trim());
  if (!m) return null;
  const name = m[1].toLowerCase().replace(/\s+/g, "-");
  return STYLE_NAMES.includes(name) ? name : null;
}

/** The host-drawn confirmation for a style change: shows what the style means and needs the whole word "yes" typed. Nothing is sent to the model. */
/** A delegation the person asked for in their own words: shown exactly, applied only after a yes (`confirm`), for this session only. */
export async function delegationRequest(s: ReplState, d: Delegation, confirm?: (lines: string[]) => Promise<boolean>): Promise<void> {
  const now = s.delegation && s.delegation.workspace === s.workspace ? s.delegation.categories : [];
  if (d.kind === "revoke") {
    const next = applyDelegation(s.delegation, d, s.workspace);
    if (!s.delegation) return say(s, "Nothing was delegated in this session, so there is nothing to withdraw. (Permission styles and rules are changed with /acs and /rules.)");
    s.delegation = next;
    return say(s, next ? `Withdrawn. Still delegated: ${next.categories.join(", ")}.` : "All session delegations withdrawn: the agent asks again as before.");
  }
  const after = applyDelegation(s.delegation, d, s.workspace)!;
  const lines = [d.broad ? "SESSION DELEGATION (broad: everything ordinary the task needs)" : "SESSION DELEGATION", ...describeDelegation(after.categories, s.workspace), "", "This is your decision, not the model's: nothing was sent to it."];
  if (now.length && now.join() === after.categories.join()) return say(s, `Already delegated: ${after.categories.join(", ")}.`);
  let ok: boolean;
  if (confirm) ok = await confirm(lines);
  else {
    for (const l of lines) say(s, l);
    const answer = await ask(s, "Type yes to confirm> ");
    ok = answer !== null && answer.toLowerCase() === "yes";
  }
  if (!ok) return say(s, "Cancelled: nothing was delegated.");
  s.delegation = after;
  say(s, `Session delegation active: ${after.categories.join(", ")} in ${s.workspace}. See it with /delegation, withdraw it with /delegation revoke.`);
}

export function delegationStatus(s: ReplState, arg: string): void {
  if (arg.trim() === "revoke") return void (s.delegation ? ((s.delegation = undefined), say(s, "All session delegations withdrawn.")) : say(s, "Nothing is delegated in this session."));
  if (!s.delegation) return say(s, "No session delegation. Say it in your own words (\"you may edit files in this project for the whole session, don't ask me\") and you will be shown exactly what it covers before it starts.");
  for (const l of ["SESSION DELEGATION: active", ...describeDelegation(s.delegation.categories, s.delegation.workspace), `  Since:    ${s.delegation.since}`]) say(s, l);
  if (s.delegation.workspace !== s.workspace) say(s, `  (not in force here: your workspace is now ${s.workspace})`);
}

async function styleRequest(s: ReplState, d: Deps, style: string): Promise<void> {
  const listed = d.hostCall(["acs", "style", ...cfg(s)]);
  const row = arr(listed.line?.styles).find((x) => x.style === style);
  say(s, `Change the permission style to "${style}"?`);
  if (row) say(s, `  ${String(row.summary)}`);
  if (row?.warning) say(s, `  Warning: ${String(row.warning)}`);
  say(s, "  This is your decision, not the model's: nothing was sent to it. Type yes to confirm; anything else cancels.");
  const answer = await ask(s, "confirm> ");
  if (answer === null || answer.toLowerCase() !== "yes") return say(s, "Cancelled: the permission style was not changed.");
  const r = d.hostCall(["acs", "style", "--to", style, "--reason", "requested by you in the conversation", ...cfg(s)]);
  if (!r.ok) return say(s, renderCommandError(String(r.error)));
  say(s, `Permission style is now "${style}". A running session picks it up before its next decision.`);
}

export async function handleLine(s: ReplState, d: Deps, raw: string): Promise<boolean> {
  const line = raw.trim();
  if (!line) return true;
  s.history.push(line);
  if (s.historyFile) appendHistory(s.historyFile, line, s.history);
  if (line.startsWith("!")) {
    // The explicit shell route: only a line that starts with "!" is ever a command. "!!text" falls through as an ordinary message.
    if (await bangCommand(s, approvalPicker(s), line)) return true;
    await chat(s, d, line.slice(1));
    return true;
  }
  if (!line.startsWith("/")) {
    const style = recognizeStyleRequest(line);
    if (style) {
      await styleRequest(s, d, style);
      return true;
    }
    const delegation = recognizeDelegation(line);
    if (delegation) {
      await delegationRequest(s, delegation);
      return true;
    }
    await chat(s, d, line);
    return true;
  }
  const sp = line.indexOf(" ");
  const cmd = sp < 0 ? line : line.slice(0, sp);
  const arg = sp < 0 ? "" : line.slice(sp + 1).trim();
  switch (cmd) {
    case "/help": help(s); break;
    case "/provider": await addProvider(s, d); break;
    case "/providers": await showProviders(s, d); break;
    case "/remove": await removeProvider(s, d); break;
    case "/models": if (arg.trim()) modelsIntel(s, d, arg); else await chooseModel(s, d); break;
    case "/model": await modelCommand(s, d, arg); break;
    case "/allow": allowCommand(s, arg); break;
    case "/workspace": workspaceSlash(s, d, arg); break;
    case "/behavior": behaviorSlash(s, arg); break;
    case "/compression": cliCommand(s, "compression", arg); break;
    case "/delegation": delegationStatus(s, arg); break;
    case "/scroll": say(s, "The scroll test belongs to the workspace screen (the default on a terminal). This classic prompt does not take over the screen: your terminal scrolls its own history."); break;
    case "/new": s.resume = undefined; s.convId = undefined; s.convTitle = undefined; say(s, "Started a new conversation."); break;
    case "/web": await webCommand(s, arg); break;
    case "/rename": renameCommand(s, d, arg); break;
    case "/delete": await deleteCommand(s, d, arg); break;
    case "/projects": projectsCommand(s, d, arg); break;
    case "/conversations": case "/resume": await conversationsCommand(s, d); break;
    case "/mode": await modeCommand(s, arg); break;
    case "/rules": await rulesCommand(s, d, arg); break;
    case "/lockdown": permissionsControlCommand(s, d, "lockdown", arg); break;
    case "/waiting": permissionsControlCommand(s, d, "waiting", arg); break;
    case "/profiles": permissionsControlCommand(s, d, "profiles", arg); break;
    case "/permission": await permissionCommand(s, d, arg); break;
    case "/capabilities": capabilitiesCommand(s, d, arg); break;
    case "/rollback": await rollbackCommand(s, d, arg); break;
    case "/diff": diffCommand(s, d); break;
    case "/activity": activityCommand(s, arg); break;
    case "/narration": narrationCommand(s, arg); break;
    case "/view": viewCommand(s, arg); break;
    case "/deps": await depsCommand(s, d, arg); break;
    case "/compact": await compactCommand(s, d, arg); break;
    case "/context": contextCommand(s, d, arg); break;
    case "/memory": memoryCommand(s, d, arg); break;
    case "/tokens": tokensCommand(s, arg); break;
    case "/update": await updateCommand(s, arg); break;
    case "/update-mode": await updateCommand(s, "apply"); break;
    case "/mcp": mcpCommand((t) => say(s, t), arg); break;
    case "/extensions": extensionsCommand((t) => say(s, t), arg); break;
    case "/skills": skillsCommand((t) => say(s, t), arg); break;
    case "/budget": budgetCommand(s, arg); break;
    case "/tools": toolsCommand(s, arg, d); break;
    case "/adapters": await adaptersCommand(s, d, arg); break;
    case "/workflows": workflowsCommand(s, d); break;
    case "/execution": await executionCommand(s, d, arg); break;
    case "/thinking": introspectCommand(s, d, "thinking", arg); break;
    case "/resource": resourceCommand(s, d, "resource", arg); break;
    case "/secrets": resourceCommand(s, d, "secrets", arg); break;
    case "/intent": resourceCommand(s, d, "intent", arg); break;
    case "/acs": case "/network": case "/limits": case "/features": case "/hooks": case "/sessions": case "/inspect": case "/recover": case "/config": case "/version": case "/storage": case "/doctor": case "/access": case "/trust": case "/preset": case "/help-files": case "/pending":
      cliCommand(s, cmd.slice(1), arg); break;
    case "/terminal": await terminalCommand(s, approvalPicker(s), arg); break;
    case "/clear": s.term.write("\x1b[2J\x1b[H"); break;
    case "/exit": case "/quit": return false;
    default: say(s, `Unknown command ${cmd}. Type / to see the commands.`);
  }
  if (PERMISSION_COMMANDS.has(cmd) && arg.trim()) refreshPlan(s, d, `${cmd} ${arg.split(" -- ")[0]}`.trim());
  return true;
}

export async function repl(s: ReplState, d: Deps = realDeps): Promise<number> {
  try {
    return await replLoop(s, d);
  } finally {
    s.serveConn?.close();
    s.terminal?.close(); // sessions still running are ended by the host; none outlives this CLI
  }
}

async function replLoop(s: ReplState, d: Deps): Promise<number> {
  say(s, "Nexdra. Type a request, or / for commands.");
  say(s, s.traditionalSet ? `Mode: ${s.mode ?? "dynamic"} (change with /mode).` : "Permissions follow the agent's permission mode (see /permission); /allow and /mode set the traditional modes.");
  if (s.term.input.isTTY) await offerMissing(depsEnv(s, d)); // only on a real terminal; the answer is remembered
  let interrupts = 0;
  for (;;) {
    const r = await readLine(s.term, { prompt: "nexdra> ", commands: COMMANDS, history: s.history, args: completionSource(s, d), longPaste: longPasteHook(s) });
    if (r.kind === "eof") return 0;
    if (r.kind === "interrupt") {
      if (++interrupts >= 2) return 0;
      say(s, "(press Ctrl-C again, Ctrl-D or type /exit to quit)");
      continue;
    }
    interrupts = 0;
    if (s.accepting && !s.accepting() && !/^\/(exit|quit)\b/.test(r.text.trim())) {
      say(s, "This Nexdra is draining or in maintenance (set by the Bootloader): new requests are not accepted. /exit leaves.");
      continue;
    }
    s.onBusy?.(true);
    coordinatorOf(s).setBusy(true);
    try {
      if (!(await handleLine(s, d, r.text))) return 0;
    } catch (e) {
      say(s, renderCommandError(String(e instanceof Error ? e.message : String(e))));
    } finally {
      coordinatorOf(s).setBusy(false);
      s.onBusy?.(false);
    }
  }
}
