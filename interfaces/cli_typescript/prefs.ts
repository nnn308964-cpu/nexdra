// Saved display preferences (narration on/off, terminal view). Missing or unreadable values fall back to the defaults,
// so an explicit saved choice is never overwritten by a new default and a damaged file never stops Nexdra from starting.

import { chmodSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

export type View = "compact" | "normal" | "detailed";
export const VIEWS: View[] = ["compact", "normal", "detailed"];
export type Prefs = { narration: boolean; view: View; tokens: boolean; /** Optional hard ceiling on tokens per request; unset when absent. */ budget?: number; /** Automatic compaction: percent of the model's context window (0 = off). Unset: the default (95). */ compact?: number };
export const DEFAULT_PREFS: Prefs = { narration: true, view: "compact", tokens: true };

export function loadPrefs(file?: string): Prefs {
  const p = { ...DEFAULT_PREFS };
  try {
    if (!file || !existsSync(file)) return p;
    const v = JSON.parse(readFileSync(file, "utf8")) as Record<string, unknown>;
    if (typeof v.narration === "boolean") p.narration = v.narration;
    if (typeof v.tokens === "boolean") p.tokens = v.tokens;
    if (typeof v.budget === "number" && Number.isFinite(v.budget) && v.budget > 0) p.budget = Math.floor(v.budget);
    if (typeof v.compact === "number" && Number.isFinite(v.compact) && v.compact >= 0 && v.compact <= 100) p.compact = Math.floor(v.compact);
    if (typeof v.view === "string" && (VIEWS as string[]).includes(v.view)) p.view = v.view as View;
  } catch {
    // damaged file: defaults
  }
  return p;
}

/** Writes through a temporary file and a rename, so a crash never leaves half a file. Returns false when it failed. */
export function savePrefs(file: string | undefined, p: Prefs): boolean {
  if (!file) return false;
  try {
    mkdirSync(dirname(file), { recursive: true });
    const tmp = `${file}.${process.pid}.tmp`;
    writeFileSync(tmp, JSON.stringify(p, null, 2) + "\n", { mode: 0o600 });
    renameSync(tmp, file);
    try {
      chmodSync(file, 0o600);
    } catch {
      /* not supported on this filesystem */
    }
    return true;
  } catch {
    return false;
  }
}
