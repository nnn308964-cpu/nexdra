// Background refresh of the model registry. Starting Nexdra never waits for a provider: the registry on disk is read as it is (offline works),
// and a detached `nexdra-host models refresh` updates it in the background according to the refresh interval. What it found (new models, models
// that disappeared, the person's selected model gone) is announced ONCE at the next start; nothing else is said. The selected model is never
// changed by a refresh.

import { spawn } from "node:child_process";
import { closeSync, existsSync, mkdirSync, openSync, readFileSync, renameSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const OUT_FILE = "models-refresh.json";
const SEEN_FILE = "models-refresh.seen";
const STARTED_FILE = "models-refresh.started";

type Change = { new?: string[]; removed?: string[] };
export type RefreshOutcome = {
  providers?: Array<{ provider: string; error?: string | null; new_models?: string[]; removed_models?: string[] }>;
  selection?: { id: string; state: string; note?: string };
  busy?: boolean;
};

/** Minutes between background refreshes (NEXDRA_MODELS_REFRESH_MINUTES; 0 turns the background refresh off). Default: 15. */
export function refreshMinutes(env: NodeJS.ProcessEnv = process.env): number {
  const v = Number(env.NEXDRA_MODELS_REFRESH_MINUTES);
  return Number.isFinite(v) && env.NEXDRA_MODELS_REFRESH_MINUTES !== undefined && env.NEXDRA_MODELS_REFRESH_MINUTES !== "" ? Math.max(0, v) : 15;
}

/** True when a background refresh should start now: enabled, the last result is older than the interval, and none was started in the last 3 minutes. */
export function refreshDue(dir: string, now: number = Date.now(), env: NodeJS.ProcessEnv = process.env): boolean {
  const min = refreshMinutes(env);
  if (min <= 0) return false;
  const age = (f: string): number => {
    try {
      return now - statSync(join(dir, f)).mtimeMs;
    } catch {
      return Infinity;
    }
  };
  return age(OUT_FILE) > min * 60_000 && age(STARTED_FILE) > 180_000;
}

/** Starts the refresh without waiting for it. Its JSON reply goes to <config>/models-refresh.json. Returns false when it was not started. */
export function startBackgroundRefresh(dir: string, hostBin: string, selected: string | null, config?: string, env: NodeJS.ProcessEnv = process.env, prefix: string[] = []): boolean {
  if (!refreshDue(dir, Date.now(), env)) return false;
  try {
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, STARTED_FILE), String(process.pid));
    const tmp = join(dir, OUT_FILE + ".tmp");
    const fd = openSync(tmp, "w");
    const args = ["models", "refresh", ...(selected ? ["--selected", selected] : []), ...(config ? ["--config", config] : [])];
    const child = spawn(hostBin, [...prefix, ...args], { detached: true, stdio: ["ignore", fd, "ignore"], env });
    child.on("exit", () => {
      try {
        renameSync(tmp, join(dir, OUT_FILE));
      } catch {
        /* the next start will try again */
      }
    });
    child.on("error", () => {});
    child.unref();
    closeSync(fd);
    return true;
  } catch {
    return false;
  }
}

function parseOutcome(text: string): RefreshOutcome | null {
  for (const line of text.split("\n").reverse()) {
    const t = line.trim();
    if (!t.startsWith("{")) continue;
    try {
      return JSON.parse(t) as RefreshOutcome;
    } catch {
      /* not the reply line */
    }
  }
  return null;
}

/** The one-time announcement of what the last background refresh found, or null when there is nothing meaningful (or it was already announced). */
export function refreshNotice(dir: string): string | null {
  const file = join(dir, OUT_FILE);
  if (!existsSync(file)) return null;
  let mtime: number;
  let out: RefreshOutcome | null;
  try {
    mtime = statSync(file).mtimeMs;
    out = parseOutcome(readFileSync(file, "utf8"));
  } catch {
    return null;
  }
  try {
    if (Number(readFileSync(join(dir, SEEN_FILE), "utf8")) >= mtime) return null;
  } catch {
    /* never announced */
  }
  try {
    writeFileSync(join(dir, SEEN_FILE), String(mtime));
  } catch {
    /* announcing twice is better than never */
  }
  if (!out || out.busy) return null;
  const lines: string[] = [];
  for (const p of out.providers ?? []) {
    const n = p.new_models?.length ?? 0;
    const r = p.removed_models ?? [];
    if (n) lines.push(`${p.provider}: ${n} new model${n === 1 ? "" : "s"} (/models list)`);
    if (r.length) lines.push(`${p.provider}: no longer listed: ${r.slice(0, 5).join(", ")}${r.length > 5 ? ", ..." : ""}`);
  }
  if (out.selection?.state === "unavailable") lines.push(`Your selected model ${out.selection.id} is no longer listed by its provider. It was NOT changed; choose another with /models if it stops working.`);
  return lines.length ? "Model list updated in the background:\n  " + lines.join("\n  ") : null;
}

export type { Change };
