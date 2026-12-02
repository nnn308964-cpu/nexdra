// Structured diagnostics that never touch the interactive terminal. Writing a line to the same terminal the line
// editor is repainting moves the cursor and strands the old prompt (the "repeated nexdra> lines" bug), so every
// diagnostic goes to a file. NEXDRA_INPUT_DEBUG=1 uses <config dir>/logs/input-debug.log; any other non-empty
// value is taken as the file path. Records hold categories and counts only, never typed or hidden text.

import { appendFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { configDir } from "./history.ts";

export function diagFile(env: NodeJS.ProcessEnv = process.env): string | null {
  const v = env.NEXDRA_INPUT_DEBUG;
  if (!v || v === "0") return null;
  if (v !== "1") return v;
  const base = configDir(undefined, env);
  return base ? join(base, "logs", "input-debug.log") : null;
}

/** One JSON line: time, category and safe fields. A write failure is swallowed: diagnostics never break input. */
export function diag(category: string, fields: Record<string, string | number | boolean> = {}, env: NodeJS.ProcessEnv = process.env): void {
  const f = diagFile(env);
  if (!f) return;
  try {
    mkdirSync(dirname(f), { recursive: true, mode: 0o700 });
    appendFileSync(f, JSON.stringify({ t: new Date().toISOString(), pid: process.pid, cat: category, ...fields }) + "\n", { mode: 0o600 });
  } catch {
    /* ignore */
  }
}
