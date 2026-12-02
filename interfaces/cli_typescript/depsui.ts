// Terminal side of the Dependency Manager (the logic lives in nexdra-host `deps`, kernel/src/deps.rs). It asks the host
// for the state, explains what is affected, offers the choices and only runs an installation after a yes to the exact
// command. It never installs anything by itself and never stores sensitive data without encryption.

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import type { HostReply } from "./host.ts";
import { pick, type Terminal } from "./tui.ts";

export type DepsEnv = {
  term: Terminal;
  say: (t: string) => void;
  hostCall: (args: string[]) => HostReply;
  /** Extra host arguments (config dir) are not needed: deps takes none. */
  declinedFile?: string;
};

type Dep = { id: string; state: string; detail: string; active: boolean; class: string; affects: string; still_works: string; functional_error?: string; install?: { manager: string; command: string; needs_root: boolean } };

export function readDeclined(file?: string): Set<string> {
  try {
    return file && existsSync(file) ? new Set(readFileSync(file, "utf8").split("\n").map((l) => l.trim()).filter(Boolean)) : new Set();
  } catch {
    return new Set();
  }
}

function remember(file: string | undefined, id: string): void {
  if (!file) return;
  try {
    mkdirSync(dirname(file), { recursive: true });
    const s = readDeclined(file);
    s.add(id);
    writeFileSync(file, [...s].join("\n") + "\n", { mode: 0o600 });
  } catch {
    /* the choice just applies to this run */
  }
}

export function loadDeps(h: (args: string[]) => HostReply): Dep[] | null {
  const r = h(["deps", "status"]);
  const list = r.ok ? (r.line as { dependencies?: Dep[] } | null)?.dependencies : undefined;
  return Array.isArray(list) ? list : null;
}

/** Offered at start for every inactive dependency that matters (optional and required; recommended ones are only
 * mentioned by /deps). A choice of "continue without" is remembered per dependency; "skip" is for this run only. */
export async function offerMissing(e: DepsEnv, only?: string): Promise<void> {
  const deps = loadDeps(e.hostCall);
  if (!deps) return;
  const declined = readDeclined(e.declinedFile);
  for (const d of deps) {
    if (d.active || d.class === "recommended" || (only && d.id !== only) || (!only && declined.has(d.id))) continue;
    await offerOne(e, d);
  }
}

export async function offerOne(e: DepsEnv, d: Dep): Promise<void> {
  const title = d.id === "openssl" ? "OPENSSL 3 NOT AVAILABLE" : `${d.id.toUpperCase()} NOT AVAILABLE`;
  e.say("");
  e.say(`${title}${d.state === "unsupported" ? " (unsupported version)" : d.state === "broken" ? " (present but not working)" : ""}`);
  e.say(`  Problem:            ${d.detail}${d.functional_error ? ` (${d.functional_error})` : ""}`);
  e.say(`  Affected capability: ${d.affects}`);
  e.say(`  Still works:         ${d.still_works}`);
  const plan = d.install;
  if (plan) e.say(`  Install command:     ${plan.command}`);
  const items = [
    { label: "Install now", description: plan ? (plan.needs_root ? "needs administrator rights: shown for you to run yourself" : "runs the command above after you confirm") : "no package manager found: shows manual steps", value: "install" },
    { label: "Continue without it", description: "the capability stays off; this choice is remembered", value: "continue" },
    { label: "Skip for this session", description: "ask again next time", value: "skip" },
  ];
  const choice = await pick(e.term, "Choose:", items);
  if (choice === "continue") {
    remember(e.declinedFile, d.id);
    e.say(`Continuing without ${d.id}. ${d.still_works}.`);
    return;
  }
  if (choice !== "install") {
    e.say("Skipped for this session.");
    return;
  }
  if (!plan || plan.needs_root || plan.manager === "none") {
    e.say(`Run this yourself, then use /deps verify ${d.id}:`);
    e.say(`  ${plan?.command ?? `install '${d.id}' with your system's package manager`}`);
    return;
  }
  const yes = await pick(e.term, `Run "${plan.command}"?`, [
    { label: "Yes, install", value: true },
    { label: "No, cancel", value: false },
  ]);
  if (!yes) {
    e.say("Installation cancelled. Nothing was run.");
    return;
  }
  e.say("Installing...");
  const r = e.hostCall(["deps", "install", "--id", d.id, "--approve"]);
  if (!r.ok) {
    e.say(`error: ${r.error}`);
    return;
  }
  const out = r.line as { command_ok?: boolean; output_tail?: string; dependency?: Dep };
  const after = out.dependency;
  if (after?.active) {
    e.say(`Installed and verified: ${after.detail}. ${d.affects} is now available (restart waiting sub-agent storage by starting a new session).`);
  } else {
    e.say(`The install command ${out.command_ok ? "finished" : "failed"}, but ${d.id} is still not usable: ${after?.detail ?? "unknown"}${after?.functional_error ? ` (${after.functional_error})` : ""}. The capability stays off.`);
    if (out.output_tail) e.say(out.output_tail);
  }
}

export function showDeps(e: DepsEnv): void {
  const deps = loadDeps(e.hostCall);
  if (!deps) return e.say("error: could not read the dependency state");
  for (const d of deps) e.say(`  ${d.active ? "ok     " : d.state.padEnd(7)} ${d.id.padEnd(8)} ${d.class.padEnd(11)} ${d.detail}`);
  const off = deps.filter((d) => !d.active);
  if (off.length) e.say("Use /deps install <name> to be offered the installation, or /deps verify <name> after installing by hand.");
}
