// `nexdra update` and /update: a thin front door to update/nexdra_update.py (one implementation, nothing duplicated here).

import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { findPython } from "./extmgr.ts";

export const INSTALL_ROOT = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
export const UPDATER = join(INSTALL_ROOT, "update", "nexdra_update.py");

export type UpdateRun = { code: number; text: string };

/** Runs the updater and returns what it printed (for the slash command). */
export function runUpdate(args: string[], env: NodeJS.ProcessEnv = process.env): UpdateRun {
  const py = findPython(env);
  if (!py) return { code: 2, text: "error: Python 3 was not found. Install it, or set NEXDRA_PYTHON to its path." };
  const r = spawnSync(py, [UPDATER, "--root", INSTALL_ROOT, ...args], { encoding: "utf8", env, timeout: 15 * 60_000 });
  return { code: r.status ?? 2, text: ((r.stdout ?? "") + (r.stderr ?? "")).trim() };
}

/** UPDATE MODE: while an update replaces files no new request may start. Returns the message to show, or null. A marker older than half an
 * hour is the leftover of a crash and is ignored (`nexdra update recover` removes it). */
export function updateModeNotice(root: string = INSTALL_ROOT): string | null {
  try {
    const f = join(root, ".nexdra-install", "update-mode.json");
    if (!existsSync(f) || Date.now() - statSync(f).mtimeMs > 30 * 60_000) return null;
    return "Nexdra is in UPDATE MODE: files are being replaced, so no new request can start. Wait for the update to end (it prints UPDATE MODE ENDED). If no update is running: nexdra update recover";
  } catch {
    return null;
  }
}

/** What the last update still asks of the person (rebuild, restart), shown once at start. A pure restart reminder is cleared by this very
 * start; a rebuild reminder stays until the runtime has been rebuilt. */
export function pendingNotice(env: NodeJS.ProcessEnv = process.env): string | null {
  try {
    const r = runUpdate(["--json", "pending", "--ack"], env);
    if (r.code !== 0) return null;
    const p = JSON.parse(r.text.split("\n").filter(Boolean).pop() ?? "{}").pending;
    if (!p) return null;
    return p.rebuild ? `The update to ${p.version} is installed, but the runtime must be REBUILT before it is used (Bootloader: rebuild). \`nexdra update status\` shows what is waiting.` : null;
  } catch {
    return null;
  }
}

/** `/update apply` shows the update-mode screen, so it runs with the terminal handed over (its progress bar redraws in place). */
export function runUpdateInteractive(args: string[], env: NodeJS.ProcessEnv = process.env): number {
  const py = findPython(env);
  if (!py) return 2;
  return spawnSync(py, [UPDATER, "--root", INSTALL_ROOT, ...args], { stdio: "inherit", env }).status ?? 2;
}

export type ModeStatus = { phase: string; done: number; total: number };

/** The running update's phase and progress, read from its marker: any other Nexdra window can show the same bar. Null when no update is running. */
export function updateModeStatus(root: string = INSTALL_ROOT): ModeStatus | null {
  try {
    if (updateModeNotice(root) === null) return null;
    const m = JSON.parse(readFileSync(join(root, ".nexdra-install", "update-mode.json"), "utf8"));
    return { phase: String(m.phase ?? "updating"), done: Number(m.done ?? 0), total: Number(m.total ?? 0) };
  } catch {
    return null;
  }
}

/** The overlay lines of the update screen: the phase, a bar when the step has a size, and what the person must not do. */
export function updateScreenLines(st: ModeStatus, width: number): string[] {
  const n = Math.max(10, Math.min(width - 14, 50));
  const pct = st.total > 0 ? Math.min(100, Math.floor((100 * st.done) / st.total)) : -1;
  const bar = pct >= 0 ? `[${"#".repeat(Math.floor((n * pct) / 100))}${"-".repeat(n - Math.floor((n * pct) / 100))}] ${String(pct).padStart(3)}%` : "working...";
  return [st.phase, bar, "", "Do not close this window or turn the device off.", "Requests are paused until the update ends."];
}

/** Whether the person wants Nexdra opened by itself after an update (default yes; `after_update.start: false` in update.json turns it off). */
export function autoStartEnabled(cfgDir: string | null): boolean {
  try {
    if (!cfgDir) return true;
    const f = join(cfgDir, "update.json");
    if (!existsSync(f)) return true;
    return JSON.parse(readFileSync(f, "utf8")).after_update?.start !== false;
  } catch {
    return true;
  }
}

/** True when an update was installed at or after `sinceSec` (seconds since the epoch), judged from the updater's own history. */
export function updateAppliedFromHistory(history: unknown, sinceSec: number): boolean {
  if (!Array.isArray(history)) return false;
  const last = history.at(-1) as { at?: unknown; stage?: unknown } | undefined;
  const at = Number(last?.at);
  return !!last && Number.isFinite(at) && at >= sinceSec && last.stage !== "updater";
}

export function updateAppliedSince(sinceSec: number, env: NodeJS.ProcessEnv = process.env): boolean {
  try {
    const r = runUpdate(["--json", "history"], env);
    return updateAppliedFromHistory(JSON.parse(r.text.split("\n").filter(Boolean).pop() ?? "{}").history, sinceSec);
  } catch {
    return false;
  }
}

/** Opens the (updated) Nexdra in this terminal and returns its exit code: on Linux, macOS and Termux the package launcher, which lets the
 * Bootloader rebuild a stale runtime first; on Windows the terminal interface directly. */
export function relaunchNexdra(): number {
  const cmd = process.platform === "win32" ? [process.execPath, join(INSTALL_ROOT, "interfaces", "cli_typescript", "nexdra.ts")] : ["sh", join(INSTALL_ROOT, "nexdra")];
  return spawnSync(cmd[0], cmd.slice(1), { stdio: "inherit", cwd: process.cwd() }).status ?? 1;
}

/** The one-line notice shown at start when the person opted in (`update notify on`): null when off, offline, fresh or up to date.
 * Reuses a check made in the last 12 hours, so it makes at most one small request per half day; it never installs anything. */
export function startupNotice(cfgDir: string, env: NodeJS.ProcessEnv = process.env): string | null {
  try {
    const f = join(cfgDir, "update.json");
    if (!existsSync(f) || JSON.parse(readFileSync(f, "utf8")).check_on_start !== true) return null;
    const r = runUpdate(["--json", "check", "--max-age", "43200"], env);
    if (r.code !== 0) return null;
    const d = JSON.parse(r.text.split("\n").filter(Boolean).pop() ?? "{}");
    if (d.available === true || d.newer_version === true) return `Nexdra ${d.remote_version || "update"} is available (you have ${d.installed_version}). Run /update diff to see what changes.`;
    return null;
  } catch {
    return null;
  }
}

/** `nexdra update ...` from the command line: the output goes straight to the terminal. */
export function runUpdateCli(args: string[]): number {
  const py = findPython();
  if (!py) {
    console.error("error: Python 3 was not found. Install it, or set NEXDRA_PYTHON to its path.");
    return 2;
  }
  return spawnSync(py, [UPDATER, "--root", INSTALL_ROOT, ...args], { stdio: "inherit" }).status ?? 2;
}
