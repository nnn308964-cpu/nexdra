// Locating and calling the nexdra-host binary. Management commands print one JSON line; sessions stream lines.

import { spawnSync } from "node:child_process";
import { existsSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseLine, type HostLine } from "./render.ts";

const here = dirname(fileURLToPath(import.meta.url));
export const repoRoot = resolve(here, "..", "..");

export function hostBinary(): string {
  const env = process.env.NEXDRA_HOST_BIN;
  if (env) return env;
  // When both builds exist, use the newer one: a stale release binary must not shadow a fresh debug build.
  // Compiled files live in NEXDRA_TARGET_DIR/CARGO_TARGET_DIR when the project folder cannot run programs (Android
  // shared storage); otherwise in the project's own target/ folder.
  const base = process.env.NEXDRA_TARGET_DIR || process.env.CARGO_TARGET_DIR || join(repoRoot, "target");
  const found = ["release/nexdra-host", "debug/nexdra-host"].map((p) => join(base, p)).filter((p) => existsSync(p));
  found.sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs);
  if (found.length > 0) return found[0];
  throw new Error("nexdra-host not found: build it (cargo build --release -p nexdra-host) or set NEXDRA_HOST_BIN");
}

export type HostReply = { ok: boolean; line: HostLine | null; error: string };

/** Runs a management command (provider/model/models) and returns its single JSON reply. `stdin` is used to pass
 * a key without putting it on a command line. Errors come back as text, never thrown. */
export function hostCall(args: string[], stdin?: string): HostReply {
  const r = spawnSync(hostBinary(), args, { encoding: "utf8", input: stdin, env: process.env, timeout: 120_000 });
  const lines = (r.stdout ?? "").split("\n").map(parseLine).filter((x): x is HostLine => x !== null);
  const err = lines.find((l) => l.type === "error");
  const stderr = (r.stderr ?? "").trim();
  const error = err ? String(err.message) : stderr || (r.error ? String(r.error.message) : "");
  const line = lines.find((l) => l.type !== "error") ?? null;
  return { ok: r.status === 0 && line !== null, line, error: r.status === 0 && line ? "" : error || `nexdra-host exited with status ${r.status}` };
}
