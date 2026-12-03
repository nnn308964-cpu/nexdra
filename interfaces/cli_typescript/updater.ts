// `nexdra update` and /update: a thin front door to update/nexdra_update.py (one implementation, nothing duplicated here).

import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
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
