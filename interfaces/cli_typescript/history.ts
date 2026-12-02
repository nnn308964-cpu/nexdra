// Persistent REPL history: one JSON string per line (so a multi-line paste stays one entry), newest last,
// at most MAX entries, file mode 0600. Every failure is swallowed: history is a convenience, never a reason to crash.

import { appendFileSync, chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { homedir } from "node:os";

export const MAX_ENTRIES = 500;
export const MAX_ENTRY_CHARS = 20000;

/** Same lookup order as the host's config directory. */
export function configDir(explicit?: string, env: NodeJS.ProcessEnv = process.env): string | null {
  if (explicit) return explicit;
  if (env.NEXDRA_CONFIG_DIR) return env.NEXDRA_CONFIG_DIR;
  if (env.XDG_CONFIG_HOME) return join(env.XDG_CONFIG_HOME, "nexdra");
  const h = env.HOME ?? safeHome();
  return h ? join(h, ".config", "nexdra") : null;
}

function safeHome(): string | null {
  try {
    return homedir() || null;
  } catch {
    return null;
  }
}

export function loadHistory(file: string): string[] {
  try {
    if (!existsSync(file)) return [];
    const out: string[] = [];
    for (const l of readFileSync(file, "utf8").split("\n")) {
      if (!l) continue;
      try {
        const v = JSON.parse(l);
        if (typeof v === "string" && v.length > 0) out.push(v);
      } catch {
        // a torn or foreign line: skip it
      }
    }
    return out.slice(-MAX_ENTRIES);
  } catch {
    return [];
  }
}

/** Appends one entry; when the file has grown past twice the cap it is rewritten with the newest MAX_ENTRIES. */
export function appendHistory(file: string, entry: string, current: string[]): void {
  try {
    if (!entry || entry.length > MAX_ENTRY_CHARS) return;
    mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
    if (current.length > 2 * MAX_ENTRIES) {
      writeFileSync(file, current.slice(-MAX_ENTRIES).map((e) => JSON.stringify(e)).join("\n") + "\n", { mode: 0o600 });
    } else {
      appendFileSync(file, JSON.stringify(entry) + "\n", { mode: 0o600 });
    }
    chmodSync(file, 0o600);
  } catch {
    // ignore
  }
}
