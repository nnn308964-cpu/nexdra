#!/usr/bin/env node
// Nexdra command line. A thin presentation layer over `nexdra-host` (the Rust binary): it spawns the
// host, renders its JSON Lines, asks the user about approvals and forwards Ctrl-C as a cancel request.
// It has no policy of its own: every permission decision is made by the kernel.

import { OutputCoordinator, through } from "./output.ts";
import { spawnSync } from "node:child_process";
import { createInterface } from "node:readline";
import { readFileSync, readlinkSync } from "node:fs";
import { join } from "node:path";
import { startBootLink } from "./bootlink.ts";
import { hostBinary, hostCall, repoRoot } from "./host.ts";
import { parseLine, renderCommandError } from "./render.ts";
import { readable } from "./readable.ts";
import { realDeps, repl } from "./repl.ts";
import { runWorkspace } from "./ui/app.ts";
import { fullScreenSupported } from "./ui/screen.ts";
import { configDir, loadHistory } from "./history.ts";
import { refreshNotice, startBackgroundRefresh } from "./modelsync.ts";
import { MAX_RERUNS, nextArgs, offerFor } from "./offers.ts";
import { runSession, statusAfterSeconds } from "./session.ts";
import { Terminal } from "./tui.ts";
import { pendingNotice, runUpdateCli, startupNotice, updateModeNotice } from "./updater.ts";

const USAGE = `usage:
  nexdra run <prompt> [--permission-mode acs|traditional|hybrid] [--agent NAME] [--mode dynamic|ask|read] [--profile read-only|assistant|developer|autonomous] [--allow READ,WRITE,...] [--workspace DIR] [--state DIR] [--session ID]
                      [--max-steps N] [--deadline SECONDS] [--extensions DIR] [--skills DIR] [--agents DIR]
                      [--resume SESSION] [--providers FILE] [--register provider/model] [--config DIR] [--no-stream] [--no-plan] [--all-tools] [--yes] [--json] [--developer]
                      (--all-tools offers every tool up front instead of discovery; the agent must submit a plan before it may change anything; --no-plan removes that rule: use it only for a model you trust to act without one)
  nexdra                         interactive mode (type / for the command menu); needs a terminal
  nexdra ui                      full-screen workspace (the default on a terminal that supports it; falls back to the classic interface when it cannot)
  nexdra classic                 the classic line interface (also --classic, NEXDRA_UI=0 or NEXDRA_CLASSIC=1)
  nexdra provider add --name N --kind gemini|openrouter|openai|anthropic|groq|ollama-cloud|cloudflare|custom [--account-id ID (cloudflare)]
                      [--base-url URL] [--key-env VAR | --key-stdin] [--config DIR]
  nexdra network [show] | set KEY VALUE | reset   timeouts, retries and continuation (stored in network.json)
  nexdra limits [show] | set KEY VALUE | reset   how many model requests may run per minute and at once, overall and per provider (stored in limits.json; nothing is limited until you set a limit)
  nexdra secrets list | set NAME | revoke NAME   the encrypted secret vault; "set" asks for the value with the keyboard echo off. The agent uses one as {{secret:NAME}} in a shell command and never sees the value
  nexdra create scaffold DRAFT_FOLDER --id ID [--description TEXT] | check DRAFT_FOLDER   draft a data-only skill package (a model writes it, you check it; nothing is installed until you run nexdra features install)
  nexdra install-github OWNER/NAME [--commit SHA] [--confirm]   install a feature package from a TRUSTED GitHub repository (see nexdra trust): the first run only inspects it and names the commit; installing needs --commit SHA --confirm and installs it disabled
  nexdra pending [list] | approve ID | reject ID | clear   requests the agent made while nobody could be asked (access to a folder); nothing takes effect until you approve one; no approve-all
  nexdra help-files [show] | on | off   whether the agent can read short pages that explain Nexdra features on demand (the nexdra_help tool); shows the size of each page
  nexdra preset [show] | set acs|traditional|hybrid | clear   the permission mode the project in this folder starts in (used when no --permission-mode is given; kept with your settings, not in the project)
  nexdra trust [list] | add OWNER/NAME [--note TEXT] | remove OWNER/NAME | check OWNER/NAME   the GitHub repositories Nexdra may install or update from (default: only the official one)
  nexdra access [list] | grant PATH [--write] [--for 2h|--forever] | revoke PATH | clear   the folders and files outside the workspace that the sandboxed shell may see (only while the sandbox is on; you decide, read-only unless --write)
  nexdra doctor [--config DIR] [--state DIR]   check the running system: providers and keys, saved secrets, storage, python/node/openssl, sandbox (local, read-only; prints no key)
  nexdra sandbox   whether the optional Bubblewrap sandbox for shell commands is on and usable (turn it on with NEXDRA_SANDBOX=bwrap; Linux only; off by default)
  nexdra storage [show] | set KEY DAYS|off | reset | prune [--apply]   what uses the state directory, and an optional retention policy (retention.json; nothing is removed until a policy is set and prune --apply is run)
  nexdra config encrypt-credentials [--config DIR]   keep stored provider keys encrypted (credentials.sealed) instead of in a plaintext file; needs OpenSSL 3
  nexdra config repair [--config DIR]   set aside a damaged config file and restore the last good copy
  nexdra provider list|remove [--name N] [--config DIR]
  nexdra models --provider N [--cached] [--config DIR]   discover the models a provider offers
  nexdra model select --provider N --model ID [--no-tools] | nexdra model show
  nexdra features list|recover | validate|install|upgrade --path DIR | enable|disable|rollback|remove --id ID  [--config DIR]
  nexdra features registry-keygen --path PREFIX | registry-index --path DIR [--sign-key KEY] | registry-add --id NAME --path DIR (--key PUB.pem | --allow-unsigned) | registry-remove --id NAME | registry-list | registry-index --path DIR | search --query WORDS | get --id ID [--version REQ] [--enable]
                      (feature packages are data: skills, workflows, agent cards; only you manage them, the agent can only discover them)
  nexdra update status|check|diff|apply|rollback|verify|restore|source|detach|attach|history|recover|cleanup|notify|keygen|sign  [--help]   update the harness from GitHub (system files only; see docs/UPDATES.md)
  nexdra hooks list [--extensions DIR] | disable --id EXT:HOOK --reason TEXT --extensions DIR | enable --id EXT:HOOK  [--config DIR]
                      (a hook can only block calls; disabling one removes that safety check, so only you can, with a reason, and it is audited)
  nexdra acs show [--agent NAME] | mode --to acs|traditional|hybrid --reason TEXT [--agent NAME] | new-agent-mode --to MODE --reason TEXT
  nexdra acs policy --reason TEXT [--auto-delegation on|off] [--temporary on|off] [--auto-categories READ,WRITE,..] [--auto-max-risk GREEN|YELLOW|RED] [--baseline CATS] [--default-duration S] [--max-duration S] [--max-active N] [--agent NAME]
  nexdra acs revoke --id ID --reason TEXT | revoke-all --reason TEXT | audit [--limit N] | adopt --reason TEXT   (the permission mode and ACS policy: only you change them, every change needs a reason and is audited)
  nexdra rules list|validate|reload|audit [--config DIR]
  nexdra rules add --action allow|prompt|deny --category CAT --pattern GLOB --reason TEXT [--id ID] [--priority N]
  nexdra rules edit --id ID [--action A] [--category C] [--pattern P] [--priority N] [--reason TEXT]
  nexdra rules delete|disable --id ID --reason TEXT | nexdra rules enable --id ID   (every rule carries its reason)
  nexdra rollback <session> [--path FILE] [--dry-run] [--state DIR]   undo the file changes the agent made with the write tool (all, or one file)
  nexdra sessions [--state DIR]
  nexdra conversations [--open ID] [--state DIR]   list conversations, or show one as messages
  nexdra inspect <session> [--state DIR] [--transcript]
  nexdra recover [--state DIR]
  nexdra version

Permission modes (per agent): acs = the agent asks for capabilities and gets scoped, temporary, revocable grants within your policy
(default for new agents); traditional = the categories and approvals below; hybrid = both must allow. --allow/--ask/--mode apply to
traditional and hybrid. An agent that existed before ACS keeps traditional until you change it (nexdra acs mode).

Traditional modes (default dynamic): dynamic = the agent starts with READ and the host approves WRITE and build/test commands
inside the workspace automatically (each one logged); riskier things (delete, network, install, commands that cannot
be analyzed) still ask. ask = every write or command asks. read = nothing but reading. Approvals are asked
interactively; without a terminal they are declined. --yes approves every request automatically (unsafe; use deliberately).`;

/** What a person sees for one host reply: readable text, or the raw JSON only when they typed --json themselves. */
let jsonOutput = false;
function printLine(l: unknown): void {
  if (jsonOutput) console.log(JSON.stringify(l, null, 2));
  else console.log(readable(l, process.stdout.columns || 80));
}

type Opts = { positional: string[]; values: Map<string, string[]>; flags: Set<string> };
const FLAG_NAMES = new Set(["yes", "json", "transcript", "allow-test-providers", "key-stdin", "cached", "no-tools", "no-stream", "no-plan", "all-tools", "dry-run", "enable", "model-ranking", "no-model-ranking", "no-model-assist", "allow-unsigned", "allow-system-edit", "apply", "keep-project", "no-open"]);

function parseArgs(argv: string[]): Opts {
  const o: Opts = { positional: [], values: new Map(), flags: new Set() };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a.startsWith("--")) {
      const k = a.slice(2);
      if (FLAG_NAMES.has(k)) o.flags.add(k);
      else {
        const v = argv[++i];
        if (v === undefined) throw new Error(`--${k} needs a value`);
        o.values.set(k, [...(o.values.get(k) ?? []), v]);
      }
    } else o.positional.push(a);
  }
  return o;
}

const val = (o: Opts, k: string): string | undefined => o.values.get(k)?.at(-1);

function passthrough(o: Opts, keys: string[]): string[] {
  const out: string[] = [];
  for (const k of keys) for (const v of o.values.get(k) ?? []) out.push(`--${k}`, v);
  return out;
}

function ttyName(): string {
  try {
    return readlinkSync("/proc/self/fd/0");
  } catch {
    return "unknown";
  }
}

function readVersion(): string {
  try {
    return readFileSync(join(repoRoot, "VERSION"), "utf8").trim() || "unknown";
  } catch {
    return "unknown";
  }
}

async function run(o: Opts): Promise<number> {
  const prompt = o.positional.join(" ").trim();
  if (!prompt) throw new Error("run needs a prompt");
  const hostArgs = [...(o.flags.has("no-plan") ? ["--no-plan"] : []), ...(o.flags.has("all-tools") ? ["--all-tools"] : []), "--prompt", prompt, ...passthrough(o, ["allow", "ask", "mode", "profile", "permission-mode", "agent", "context-tokens", "resume", "workspace", "state", "session", "max-steps", "max-tokens", "deadline", "extensions", "skills", "agents", "providers", "register", "config"])];
  if (o.flags.has("allow-test-providers")) hostArgs.push("--allow-test-providers");
  // Only the person can authorize changes to Nexdra's own system files; the model and the tools cannot pass this.
  if (o.flags.has("allow-system-edit")) hostArgs.push("--allow-system-edit");
  // Categories the person delegates for this run (READ, WRITE, DELETE, EXECUTE): their approvals inside the workspace are given and logged.
  if (val(o, "delegate")) hostArgs.push("--delegate", val(o, "delegate")!);
  if (o.flags.has("no-stream")) hostArgs.push("--no-stream");
  for (const f of ["model-ranking", "no-model-ranking", "no-model-assist"]) if (o.flags.has(f)) hostArgs.push(`--${f}`);
  const json = o.flags.has("json");
  const tty = process.stdin.isTTY === true && !json ? createInterface({ input: process.stdin, output: process.stderr }) : null;
  const ask = (): Promise<boolean | "session"> =>
    new Promise((res) => (tty ? tty.question("Approve? [y = once, s = for this session, N = decline] ", (a) => res(/^s(ession)?$/i.test(a.trim()) ? "session" : /^y(es)?$/i.test(a.trim()))) : res(false)));
  try {
    const after = tty ? statusAfterSeconds(hostCall(["network", "show", ...passthrough(o, ["config"])])) : undefined;
    let out = await runSession({ hostArgs, json, yes: o.flags.has("yes"), ask, stdout: process.stdout, stderr: process.stderr, statusAfter: after });
    // At a terminal the person is asked before a workaround is used; with --json, --yes or no terminal nothing is
    // applied automatically (the failure message names the flag).
    const used: string[] = [];
    let args = hostArgs;
    for (let round = 0; tty && !o.flags.has("yes") && round < MAX_RERUNS; round++) {
      const offer = offerFor(out.result, used);
      if (!offer) break;
      const lines = offer.choices.map((c, i) => `  ${i + 1}) ${c.label}${c.description ? ` - ${c.description}` : ""}`).join("\n");
      const a = await new Promise<string>((res) => tty.question(`${offer.notice}\n${offer.question}\n${lines}\n  N) No, leave it\nChoose [1-${offer.choices.length}/N]: `, res));
      const n = Number.parseInt(a.trim(), 10);
      const picked = Number.isInteger(n) ? offer.choices[n - 1] : undefined;
      if (!picked) break;
      used.push(...picked.extra);
      args = nextArgs(args, picked, out.result);
      out = await runSession({ hostArgs: args, json, yes: false, ask, stdout: process.stdout, stderr: process.stderr, statusAfter: after });
    }
    return out.code;
  } finally {
    tty?.close();
  }
}

/** provider / models / model: forwarded to the host, which owns the configuration. A key given with
 * --key-stdin is read from this process's stdin and passed to the host the same way, never as an argument. */
async function manage(cmd: string, sub: string | undefined, o: Opts): Promise<number> {
  const args = [cmd, ...(sub ? [sub] : []), ...passthrough(o, ["name", "kind", "base-url", "account-id", "key-env", "provider", "model", "config"])];
  for (const f of ["key-stdin", "cached", "no-tools"]) if (o.flags.has(f)) args.push(`--${f}`);
  let input: string | undefined;
  if (o.flags.has("key-stdin")) {
    input = await new Promise<string>((res) => {
      let b = "";
      process.stdin.setEncoding("utf8");
      process.stdin.on("data", (d) => (b += d));
      process.stdin.on("end", () => res(b));
    });
  }
  const r = hostCall(args, input);
  if (r.line) printLine(r.line);
  if (!r.ok) process.stderr.write(renderCommandError(String(r.error)) + "\n");
  return r.ok ? 0 : 1;
}

/** Reads a secret without echoing it: raw mode on a terminal (Backspace edits, Ctrl-C cancels), the whole of stdin otherwise (a pipe). */
function readHidden(prompt: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const stdin = process.stdin;
    if (!stdin.isTTY) {
      let d = "";
      stdin.setEncoding("utf8");
      stdin.on("data", (c) => { d += c; });
      stdin.on("end", () => resolve(d.replace(/[\r\n]+$/, "")));
      return;
    }
    process.stderr.write(prompt);
    stdin.setRawMode(true);
    stdin.resume();
    stdin.setEncoding("utf8");
    let v = "";
    const cleanup = () => { stdin.removeListener("data", onData); stdin.setRawMode(false); stdin.pause(); };
    const onData = (chunk: string) => {
      for (const ch of chunk) {
        if (ch === "\u0003") { cleanup(); process.stderr.write("\n"); reject(new Error("cancelled")); return; }
        if (ch === "\r" || ch === "\n" || ch === "\u0004") { cleanup(); process.stderr.write("\n"); resolve(v); return; }
        if (ch === "\u007f" || ch === "\b") v = v.slice(0, -1);
        else v += ch;
      }
    };
    stdin.on("data", onData);
  });
}

function simple(sub: string, o: Opts, extra: string[]): number {
  const r = spawnSync(hostBinary(), [sub, ...extra, ...passthrough(o, ["state"])], { encoding: "utf8" });
  const lines = r.stdout.split("\n").map(parseLine).filter((x) => x !== null);
  for (const l of lines) printLine(l);
  if (r.status !== 0) {
    for (const l of lines) if (l.type === "error") process.stderr.write(renderCommandError(String(l.message)) + "\n");
  }
  return r.status ?? 1;
}

async function main(): Promise<number> {
  // --developer: engine detail in the activity lines (same as NEXDRA_VIEW=developer); --standard turns it back off.
  const argv = process.argv.slice(2).filter((a) => {
    if (a === "--developer") { process.env.NEXDRA_VIEW = "developer"; return false; }
    if (a === "--standard") { process.env.NEXDRA_VIEW = "standard"; return false; }
    if (a === "--classic") { process.env.NEXDRA_UI = "0"; return false; }
    return true;
  });
  // --json (typed by the person) asks every command for the raw host reply. `run` handles it itself, so it keeps the flag; for the other
  // commands it is removed here so it can stand anywhere on the line (`nexdra limits --json`, `nexdra limits show --json`).
  if (argv[0] !== "run" && argv.includes("--json")) {
    jsonOutput = true;
    for (let i = argv.length - 1; i >= 0; i--) if (argv[i] === "--json") argv.splice(i, 1);
  }
  const [cmd, ...rest] = argv;
  if (!cmd || cmd === "ui" || cmd === "classic") {
    if (process.stdin.isTTY === true && process.stdout.isTTY === true) {
      const term = new Terminal(process.stdin, process.stdout, process.env.NO_COLOR === undefined);
      const dir = configDir();
      const historyFile = dir && process.env.NEXDRA_NO_HISTORY === undefined ? `${dir}/history` : undefined;
      // When the Bootloader started this process it gets a real instance record, health and graceful shutdown (bootlink.ts).
      // Terminal ownership ends with the runtime: whatever way it exits, attributes, cursor and paste mode are put
      // back and raw mode is switched off (the Bootloader also restores the saved tty modes afterwards).
      process.once("exit", () => {
        try {
          (process.stdin as { setRawMode?: (b: boolean) => void }).setRawMode?.(false);
          process.stdout.write("\x1b[0m\x1b[?25h\x1b[?2004l");
        } catch {
          /* terminal already gone */
        }
      });
      const link = startBootLink({
        env: process.env,
        version: readVersion(),
        health: () => hostCall(["version"]).ok,
        where: () => `terminal=${ttyName()}; cwd=${process.cwd()}`,
        exit: () => {
          try {
            (process.stdin as { setRawMode?: (b: boolean) => void }).setRawMode?.(false);
          } catch {
            /* not a terminal any more */
          }
          process.stdout.write("\n");
          process.exit(0);
        },
      });
      try {
        // Opt-in (`update notify on`): one line when a newer Nexdra exists. Never installs.
        const note = dir ? startupNotice(dir) : null;
        if (note) process.stdout.write(note + "\n");
        // After an update: update mode in progress, or work the update left (a rebuild). A restart reminder ends with this very start.
        for (const n of [updateModeNotice(), pendingNotice()]) if (n) process.stdout.write(n + "\n");
        // The model registry is read from disk as it is (offline works). What an earlier background refresh found is announced once; a new
        // refresh starts in the background when the interval has passed. It never waits for a provider and never changes the selected model.
        try {
          const ms = dir ? refreshNotice(dir) : null;
          if (ms) process.stdout.write(ms + "\n");
          if (dir) {
            const cur = hostCall(["model", "show", "--config", dir]);
            const sel = cur.ok && cur.line?.provider && cur.line?.model ? `${String(cur.line.provider)}/${String(cur.line.model)}` : null;
            startBackgroundRefresh(dir, hostBinary(), sel, dir);
          }
        } catch {
          /* no host yet, or no config folder: nothing to refresh in the background */
        }
        // An unfinished task saved by an earlier run (even before a restart) is announced once, never resumed on its own.
        try {
          const sus = hostCall(["suspended"]);
          if (sus.ok && sus.line?.type === "suspended_task") process.stdout.write(`Unfinished task from an earlier run: ${String(sus.line.objective).slice(0, 120)}
  (${String(sus.line.reason)}). Type /execution resume to continue it.
`);
        } catch {
          /* the host is not available yet: nothing to announce */
        }
        // Every write of the interactive session goes through one coordinator (output.ts): prompt-safe, and status lines never cut an answer.
        const co = new OutputCoordinator({ write: (t) => void process.stdout.write(t), get columns() { return process.stdout.columns; }, color: term.color, get promptHooks() { return term.promptHooks; } });
        const rs = { term, out: through(process.stdout, co), err: through(process.stderr, co), coordinator: co, workspace: process.cwd(), allow: ["READ"], history: historyFile ? loadHistory(historyFile) : [], historyFile, prefsFile: dir ? `${dir}/ui.json` : undefined, onBusy: link ? (b: boolean) => link.busyChanged(b) : undefined, accepting: link ? () => link.accepting() : undefined };
        // The full-screen workspace is the default on a terminal that can run it. It has been tested on an emulated terminal
        // only (Termux, ARM32, Windows are UNVERIFIED), so the classic interface stays one switch away: `nexdra classic`,
        // `--classic`, NEXDRA_UI=0 or NEXDRA_CLASSIC=1. A terminal it cannot use falls back to the classic interface by itself.
        if (cmd === "ui" || (cmd !== "classic" && process.env.NEXDRA_UI !== "0" && process.env.NEXDRA_CLASSIC !== "1")) {
          const ok = fullScreenSupported(process.stdout, process.env);
          if (ok.ok) {
            try {
              return await runWorkspace(rs, realDeps, { input: process.stdin, output: process.stdout, env: process.env, version: readVersion() });
            } finally {
              rs.serveConn?.close();
            }
          }
          process.stderr.write(`full-screen workspace not used (${ok.reason}); using the classic interface\n`);
        }
        return await repl(rs);
      } finally {
        link?.stop();
      }
    }
    console.log(USAGE);
    return 2;
  }
  if (cmd === "--help" || cmd === "help") {
    console.log(USAGE);
    return 0;
  }
  if (cmd === "update") return runUpdateCli(rest);
  if (cmd === "config") {
    if (rest[0] !== "repair" && rest[0] !== "encrypt-credentials") throw new Error("usage: nexdra config repair | encrypt-credentials [--config DIR]");
    const o3 = parseArgs(rest.slice(1));
    return simple("config", o3, [rest[0], ...passthrough(o3, ["config"])]);
  }
  if (cmd === "network") {
    const sub = rest[0] ?? "show";
    const o4 = parseArgs(rest.slice(1));
    if (sub === "show" || sub === "reset") return simple("network", o4, [sub, ...passthrough(o4, ["config"])]);
    if (sub === "set" && o4.positional.length === 2) return simple("network", o4, ["set", "--key", o4.positional[0], "--value", o4.positional[1], ...passthrough(o4, ["config"])]);
    throw new Error("usage: nexdra network [show] | set KEY VALUE | reset   (keys: idle_timeout_s, total_factor, max_stream_s, retries_same, continue_min_chars, status_after_s, stream_fallback, partial_continue)");
  }
  if (cmd === "secrets") {
    // `set` asks for the value with the keyboard echo off and hands it to the host on standard input: it is never an argument, never in
    // the chat and never in the shell history. The vault is encrypted at rest (see SECURITY.md).
    const sub = rest[0] ?? "list";
    const o9 = parseArgs(rest.slice(1));
    const extra = passthrough(o9, ["state", "config"]);
    let input: string | undefined;
    if (sub === "set") {
      if (o9.positional.length !== 1) throw new Error("usage: nexdra secrets set NAME   (the value is typed hidden, or piped on standard input)");
      input = await readHidden(`Value for ${o9.positional[0]} (not shown): `);
      if (!input) throw new Error("an empty secret is refused");
    } else if (sub !== "list" && sub !== "revoke") throw new Error("usage: nexdra secrets list | set NAME | revoke NAME");
    const r = spawnSync(hostBinary(), ["secrets", sub, ...o9.positional, ...extra], { encoding: "utf8", input });
    for (const l of r.stdout.split("\n").map(parseLine).filter((x) => x !== null)) console.log(typeof l.text === "string" ? l.text.trimEnd() : readable(l, process.stdout.columns || 80));
    if (r.status !== 0) process.stderr.write(renderCommandError(String(r.stderr || "secrets failed").trim()) + "\n");
    return r.status ?? 1;
  }
  if (cmd === "create") {
    const sub = rest[0] ?? "";
    const o15 = parseArgs(rest.slice(1));
    if (sub === "scaffold" && o15.positional.length === 1) {
      const extra = ["--dir", o15.positional[0]];
      for (const k of ["id", "description"]) { const i = rest.indexOf(`--${k}`); if (i >= 0 && rest[i + 1]) extra.push(`--${k}`, rest[i + 1]); }
      return simple("create", o15, ["scaffold", ...extra]);
    }
    if (sub === "check" && o15.positional.length === 1) return simple("create", o15, ["check", "--path", o15.positional[0]]);
    throw new Error("usage: nexdra create scaffold DRAFT_FOLDER --id ID [--description TEXT] | check DRAFT_FOLDER   (drafts a data-only skill package; installing it stays your decision: nexdra features install)");
  }
  if (cmd === "install-github") {
    const o14 = parseArgs(rest);
    if (o14.positional.length !== 1) throw new Error("usage: nexdra install-github OWNER/NAME [--commit SHA] [--confirm]   (first without --confirm to inspect; then with --commit SHA --confirm)");
    const extra = ["--repo", o14.positional[0], ...passthrough(o14, ["config"])];
    const i = rest.indexOf("--commit");
    if (i >= 0 && rest[i + 1]) extra.push("--commit", rest[i + 1]);
    if (rest.includes("--confirm")) extra.push("--confirm");
    return simple("install-github", o14, extra);
  }
  if (cmd === "pending") {
    const sub = rest[0] ?? "list";
    const o13 = parseArgs(rest.slice(1));
    if (sub === "list" || sub === "clear") return simple("pending", o13, [sub, ...passthrough(o13, ["config"])]);
    if ((sub === "approve" || sub === "reject") && o13.positional.length === 1) return simple("pending", o13, [sub, "--id", o13.positional[0], ...passthrough(o13, ["config"])]);
    throw new Error("usage: nexdra pending [list] | approve ID | reject ID | clear   (what the agent asked for while nobody could be asked; there is no approve-all)");
  }
  if (cmd === "help-files") {
    const sub = rest[0] ?? "show";
    const o12 = parseArgs(rest.slice(1));
    if (sub === "show" || sub === "on" || sub === "off") return simple("help-files", o12, [sub, ...passthrough(o12, ["config"])]);
    throw new Error("usage: nexdra help-files [show] | on | off   (whether the agent can read the feature pages with nexdra_help)");
  }
  if (cmd === "preset") {
    const sub = rest[0] ?? "show";
    const o11 = parseArgs(rest.slice(1));
    const ws = ["--workspace", process.cwd()];
    if (sub === "show" || sub === "list" || sub === "clear") return simple("preset", o11, [sub, ...ws, ...passthrough(o11, ["config"])]);
    if (sub === "set" && o11.positional.length === 1) return simple("preset", o11, ["set", "--mode", o11.positional[0], ...ws, ...passthrough(o11, ["config"])]);
    throw new Error("usage: nexdra preset [show] | set acs|traditional|hybrid | clear   (for the project in the current folder)");
  }
  if (cmd === "hostd") {
    // The one shared host of a state folder: `nexdra hostd status` shows who is attached; `nexdra hostd stop` stops it.
    const o16 = parseArgs(rest);
    const { statusHostd, stopHostd } = await import("../../protocols/sdk/typescript/nexdra_hostd.ts");
    let stateDir = val(o16, "state");
    if (!stateDir) {
      const r = hostCall(["paths"]);
      if (!r.ok || typeof r.line?.root !== "string") throw new Error("cannot find the state folder: pass --state DIR");
      stateDir = String(r.line.root);
    }
    const what = o16.positional[0] ?? "status";
    if (what === "stop") {
      process.stdout.write((await stopHostd(stateDir)) ? "The shared host was asked to stop.\n" : "No shared host is running for this state folder.\n");
      return 0;
    }
    if (what !== "status") throw new Error("usage: nexdra hostd [status|stop] [--state DIR]");
    const st = await statusHostd(stateDir);
    if (!st) {
      process.stdout.write("No shared host is running for this state folder. One starts when the terminal or the web interface is opened.\n");
      return 0;
    }
    const open = (st.open_requests as string[]) ?? [];
    const names = ((st.clients as string[]) ?? []).filter((n) => n !== "admin");
    process.stdout.write(`Shared host running (host pid ${st.host_pid}, owner pid ${st.owner_pid}).\nAttached: ${names.length ? names.join(", ") : "none"}.\nRunning requests: ${open.length ? open.join(", ") : "none"}.\n`);
    return 0;
  }
  if (cmd === "bridge") {
    // An HTTP + SSE interface to the same Core (see docs/SDK.md): loopback only, a random bearer token, authority flags refused.
    const o15 = parseArgs(rest);
    const { NexdraClient } = await import("../../protocols/sdk/typescript/nexdra_client.ts");
    const { Bridge } = await import("../../protocols/sdk/typescript/nexdra_bridge.ts");
    let stateDir = val(o15, "state");
    if (!stateDir) {
      const r = hostCall(["paths"]);
      if (!r.ok || typeof r.line?.root !== "string") throw new Error("cannot find the state folder: pass --state DIR");
      stateDir = String(r.line.root);
    }
    const client = new NexdraClient({ stateDir, hostPath: hostBinary(), shared: true, clientName: "bridge" });
    await client.connect();
    const page = readFileSync(join(repoRoot, "protocols", "sdk", "web", "index.html"), "utf8");
    const bridge = new Bridge({ client, page, webDir: join(repoRoot, "protocols", "sdk", "web"), port: Number(val(o15, "port") ?? 0) || 0 });
    const { port, token } = await bridge.listen();
    process.stdout.write(`Nexdra bridge listening on 127.0.0.1 only.
Open:  http://127.0.0.1:${port}/#token=${token}
The token is the password for this bridge: keep it private. Ctrl-C stops it.
`);
    await new Promise<void>((resolve) => {
      process.once("SIGINT", resolve);
      process.once("SIGTERM", resolve);
    });
    bridge.close();
    client.close();
    return 0;
  }
  if (cmd === "web") {
    // The web interface (plain HTML, CSS, JavaScript) on this computer only: nexdra web [--port N] [--open] [--state DIR]
    const ow = parseArgs(rest);
    const { startWeb, openInBrowser } = await import("./web.ts");
    const h = await startWeb({ state: val(ow, "state"), config: val(ow, "config"), port: Number(val(ow, "port") ?? 0) || 0 });
    process.stdout.write(`Nexdra web interface (this computer only). Open:
  ${h.url}
The part after # is the access key: keep it private. Ctrl-C stops it.
`);
    if (!ow.flags.has("no-open") && !openInBrowser(h.url)) process.stdout.write("(Could not open a browser here: open the address above yourself.)" + String.fromCharCode(10));
    await new Promise<void>((resolve) => {
      process.once("SIGINT", resolve);
      process.once("SIGTERM", resolve);
    });
    h.stop();
    return 0;
  }
  if (cmd === "compression") {
    // NACL: whether long tool results are kept whole and command output shortened, and what it has done (bytes, not tokens).
    const sub = rest[0] && !rest[0].startsWith("--") ? rest[0] : "show";
    const o14 = parseArgs(rest[0] && !rest[0].startsWith("--") ? rest.slice(1) : rest);
    if (!["show", "stats", "on", "off"].includes(sub)) throw new Error("usage: nexdra compression [show|stats] | on | off");
    return simple("compression", o14, [sub, ...passthrough(o14, ["config"])]);
  }
  if (cmd === "behavior") {
    // Persistent behavioral rules: how the person wants the agent to work in future conversations (not permissions, not memory).
    const sub = rest[0] && !rest[0].startsWith("--") ? rest[0] : "list";
    const o13 = parseArgs(rest[0] && !rest[0].startsWith("--") ? rest.slice(1) : rest);
    const ws = ["--workspace", val(o13, "workspace") ?? process.cwd()];
    const cfg = passthrough(o13, ["config"]);
    const usage = "usage: nexdra behavior [list] | add TEXT [--scope global|project|task] [--task-type KIND] [--topic T] [--priority N] | edit ID [TEXT] [--priority N] | enable|disable|delete ID | undo | show";
    if (sub === "list" || sub === "undo" || sub === "show") return simple("behavior", o13, [sub, ...ws, ...cfg]);
    if (sub === "add" && o13.positional.length >= 1) return simple("behavior", o13, ["add", "--text", o13.positional.join(" "), ...passthrough(o13, ["scope", "task-type", "topic", "priority"]), ...ws, ...cfg]);
    if (sub === "edit" && o13.positional.length >= 1) return simple("behavior", o13, ["edit", "--id", o13.positional[0], ...(o13.positional.length > 1 ? ["--text", o13.positional.slice(1).join(" ")] : []), ...passthrough(o13, ["priority", "topic"]), ...ws, ...cfg]);
    if (["enable", "disable", "delete"].includes(sub) && o13.positional.length === 1) return simple("behavior", o13, [sub, "--id", o13.positional[0], ...ws, ...cfg]);
    throw new Error(usage);
  }
  if (cmd === "workspace") {
    // The Workspace Manager: identity and file provenance of the folder the agent works in (the current folder unless --workspace).
    const sub = rest[0] && !rest[0].startsWith("--") ? rest[0] : "status";
    const o12 = parseArgs(rest[0] && !rest[0].startsWith("--") ? rest.slice(1) : rest);
    if (!["status", "list", "files", "explain", "for", "clean"].includes(sub)) throw new Error("usage: nexdra workspace [status] | list | files | explain PATH | clean [--apply] [--older-than-hours N] | for --conversation ID   [--workspace DIR]");
    if (sub === "clean") return simple("workspace", o12, ["clean", "--workspace", val(o12, "workspace") ?? process.cwd(), ...(o12.flags.has("apply") ? ["--apply"] : []), ...passthrough(o12, ["older-than-hours", "config"])]);
    if (sub === "for") return simple("workspace", o12, ["for", "--conversation", val(o12, "conversation") ?? "", ...passthrough(o12, ["config"])]);
    if (sub === "explain" && o12.positional.length !== 1) throw new Error("usage: nexdra workspace explain PATH   (who owns the file and whether the agent may change it)");
    return simple("workspace", o12, [sub, "--workspace", val(o12, "workspace") ?? process.cwd(), ...(sub === "explain" ? ["--path", o12.positional[0]] : []), ...passthrough(o12, ["config"])]);
  }
  if (cmd === "trust") {
    const sub = rest[0] ?? "list";
    const o10 = parseArgs(rest.slice(1));
    if (sub === "list") return simple("trust", o10, ["list", ...passthrough(o10, ["config"])]);
    if ((sub === "add" || sub === "remove" || sub === "check") && o10.positional.length === 1) {
      const extra = ["--repo", o10.positional[0], ...passthrough(o10, ["config"])];
      const i = rest.indexOf("--note");
      if (sub === "add" && i >= 0 && rest[i + 1]) extra.push("--note", rest[i + 1]);
      return simple("trust", o10, [sub, ...extra]);
    }
    throw new Error("usage: nexdra trust [list] | add OWNER/NAME [--note TEXT] | remove OWNER/NAME | check OWNER/NAME");
  }
  if (cmd === "access") {
    const sub = rest[0] ?? "list";
    const o8 = parseArgs(rest.slice(1));
    if (sub === "list" || sub === "clear") return simple("access", o8, [sub]);
    if ((sub === "grant" || sub === "revoke") && o8.positional.length === 1) {
      const extra = ["--path", o8.positional[0]];
      if (sub === "grant") for (const f of ["write", "forever"]) if (rest.includes(`--${f}`)) extra.push(`--${f}`);
      for (const k of ["for", "reason"]) { const i = rest.indexOf(`--${k}`); if (sub === "grant" && i >= 0 && rest[i + 1]) extra.push(`--${k}`, rest[i + 1]); }
      return simple("access", o8, [sub, ...extra, ...passthrough(o8, ["config"])]);
    }
    throw new Error("usage: nexdra access [list] | grant PATH [--write] [--for 30m|2h|7d | --forever] [--reason TEXT] | revoke PATH | clear");
  }
  if (cmd === "doctor") { const o7 = parseArgs(rest); return simple("doctor", o7, [...passthrough(o7, ["config"])]); }
  if (cmd === "sandbox") return simple("sandbox", parseArgs(rest.slice(1)), []);
  if (cmd === "storage") {
    const sub = rest[0] ?? "show";
    const o6 = parseArgs(rest.slice(1));
    if (sub === "show" || sub === "reset") return simple("storage", o6, [sub]);
    if (sub === "prune") return simple("storage", o6, ["prune", ...(rest.includes("--apply") ? ["--apply"] : [])]);
    if (sub === "set" && o6.positional.length === 2) return simple("storage", o6, ["set", "--key", o6.positional[0], "--value", o6.positional[1]]);
    throw new Error("usage: nexdra storage [show] | set KEY DAYS|off | reset | prune [--apply]   (keys: snapshots_days, journal_days, checkpoints_days, tasks_days, tool_memory_days)");
  }
  if (cmd === "limits") {
    const sub = rest[0] ?? "show";
    const o5 = parseArgs(rest.slice(1));
    if (sub === "show" || sub === "reset") return simple("limits", o5, [sub, ...passthrough(o5, ["config"])]);
    if (sub === "set" && o5.positional.length === 2) return simple("limits", o5, ["set", "--key", o5.positional[0], "--value", o5.positional[1], ...passthrough(o5, ["config"])]);
    throw new Error("usage: nexdra limits [show] | set KEY VALUE | reset   (keys: max_wait_s, global.requests_per_minute, global.max_concurrent, provider.NAME.requests_per_minute, provider.NAME.max_concurrent; the value off removes a limit)");
  }
  if (cmd === "provider" || cmd === "model") {
    const sub = rest[0];
    return manage(cmd, sub, parseArgs(rest.slice(1)));
  }
  if (cmd === "memory" || cmd === "thinking") {
    // Non-interactive form of /memory and /thinking: `nexdra memory search deploy`, `nexdra thinking tokens --lang ar`.
    const o5 = parseArgs(rest);
    const words = o5.positional;
    const r = spawnSync(hostBinary(), [cmd, ...words, ...passthrough(o5, ["state", "conversation", "lang", "limit", "config"])], { encoding: "utf8" });
    const lines = r.stdout.split("\n").map(parseLine).filter((x) => x !== null);
    for (const l of lines) {
      if (l.type === "error") process.stderr.write(renderCommandError(String(l.message)) + "\n");
      else if (typeof l.text === "string") process.stdout.write(l.text.endsWith("\n") ? l.text : l.text + "\n");
    }
    return (r.status ?? 1) !== 0 ? 1 : 0;
  }
  if (cmd === "hooks") {
    const o2 = parseArgs(rest.slice(1));
    const r = spawnSync(hostBinary(), ["hooks", rest[0] ?? "list", ...passthrough(o2, ["id", "reason", "extensions", "config"])], { encoding: "utf8" });
    for (const l of r.stdout.split("\n").map(parseLine).filter((x) => x !== null)) {
      printLine(l);
      if (l.type === "error") process.stderr.write(renderCommandError(String(l.message)) + "\n");
    }
    return (r.status ?? 1) !== 0 ? 1 : 0;
  }
  if (cmd === "features") {
    const o2 = parseArgs(rest.slice(1));
    const r = spawnSync(hostBinary(), ["features", rest[0] ?? "list", ...passthrough(o2, ["id", "path", "query", "version", "key", "sign-key", "config"]), ...(o2.flags.has("enable") ? ["--enable"] : []), ...(o2.flags.has("allow-unsigned") ? ["--allow-unsigned"] : [])], { encoding: "utf8" });
    let failed = (r.status ?? 1) !== 0;
    for (const l of r.stdout.split("\n").map(parseLine).filter((x) => x !== null)) {
      printLine(l);
      if (l.type === "error") process.stderr.write(renderCommandError(String(l.message)) + "\n");
    }
    return failed ? 1 : 0;
  }
  if (cmd === "acs") {
    const o2 = parseArgs(rest.slice(1));
    const r = spawnSync(hostBinary(), ["acs", rest[0] ?? "show", ...passthrough(o2, ["agent", "to", "reason", "id", "auto-delegation", "temporary", "auto-categories", "auto-max-risk", "task", "baseline", "default-duration", "max-duration", "max-active", "limit", "config"])], { encoding: "utf8" });
    for (const l of r.stdout.split("\n").map(parseLine).filter((x) => x !== null)) {
      printLine(l);
      if (l.type === "error") process.stderr.write(renderCommandError(String(l.message)) + "\n");
    }
    return (r.status ?? 1) !== 0 ? 1 : 0;
  }
  if (cmd === "rules") {
    const o2 = parseArgs(rest.slice(1));
    const r = spawnSync(hostBinary(), ["rules", rest[0] ?? "list", ...passthrough(o2, ["id", "action", "category", "pattern", "priority", "reason", "limit", "config"])], { encoding: "utf8" });
    for (const l of r.stdout.split("\n").map(parseLine).filter((x) => x !== null)) {
      printLine(l);
      if (l.type === "error") process.stderr.write(renderCommandError(String(l.message)) + "\n");
    }
    return r.status ?? 1;
  }
  const o = parseArgs(rest);
  switch (cmd) {
    case "run":
      return run(o);
    case "models":
      return manage("models", undefined, o);
    case "sessions":
      return simple("sessions", o, []);
    case "rollback": {
      const id = o.positional[0];
      if (!id) throw new Error("rollback needs a session id (see: nexdra sessions)");
      return simple("rollback", o, ["--session", id, ...(val(o, "path") ? ["--path", val(o, "path") as string] : []), ...(o.flags.has("dry-run") ? ["--dry-run"] : [])]);
    }
    case "conversations": {
      // list | --open ID | rename ID TITLE | delete ID [--keep-project] --yes | projects-dir [PATH]
      const sub = o.positional[0];
      if (sub === "rename") {
        if (o.positional.length < 3) throw new Error("usage: nexdra conversations rename ID NEW TITLE");
        return simple("conversations", o, ["--rename", o.positional[1], "--title", o.positional.slice(2).join(" ")]);
      }
      if (sub === "delete") {
        if (o.positional.length !== 2) throw new Error("usage: nexdra conversations delete ID [--keep-project] --yes   (removes the conversation and everything kept for it: saved text, memory, rollback copies, attachments, and the project folder Nexdra made for it)");
        if (!o.flags.has("yes")) throw new Error("this deletes the conversation and everything kept for it, and cannot be undone: add --yes to confirm");
        return simple("conversations", o, ["--delete", o.positional[1], ...(o.flags.has("keep-project") ? ["--keep-project"] : [])]);
      }
      if (sub === "projects-dir") return simple("conversations", o, ["--projects-dir", o.positional[1] ?? "show", ...passthrough(o, ["config"])]);
      return simple("conversations", o, val(o, "open") ? ["--open", val(o, "open") as string] : []);
    }
    case "inspect": {
      const id = o.positional[0];
      if (!id) throw new Error("inspect needs a session id");
      return simple("inspect", o, ["--session", id, ...(o.flags.has("transcript") ? ["--transcript"] : [])]);
    }
    case "recover": {
      const bin = process.env.NEXDRA_RECOVER_BIN ?? hostBinary().replace(/nexdra-host$/, "nexdra-recover");
      const r = spawnSync(bin, ["report", ...(val(o, "state") ? [val(o, "state")!] : [])], { encoding: "utf8" });
      process.stdout.write(r.stdout);
      process.stderr.write(r.stderr);
      return r.status ?? 1;
    }
    case "version":
      return simple("version", o, []);
    default:
      console.error(USAGE);
      return 2;
  }
}

main().then(
  (c) => process.exit(c),
  (e) => {
    console.error(renderCommandError(e instanceof Error ? e.message : String(e)));
    process.exit(1);
  },
);
