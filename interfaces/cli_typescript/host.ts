// Locating and calling the nexdra-host binary. Management commands print one JSON line; sessions stream lines.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, readFileSync, statSync } from "node:fs";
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

let problemCache: string | undefined;
/** A mismatch between this CLI and the nexdra-host program it would run (older build, wrong file), or "" when they agree. Checked once per process
 * by asking the program itself (`nexdra-host version`) and comparing with the VERSION file next to this CLI. */
export function hostProblem(): string {
  if (problemCache !== undefined) return problemCache;
  let bin = "";
  try {
    bin = hostBinary();
    const r = spawnSync(bin, ["version"], { encoding: "utf8", timeout: 15_000, env: process.env });
    if (r.error) return (problemCache = `the host program ${bin} cannot be started: ${r.error.message} (wrong architecture, or not executable)`);
    const line = r.stdout.split("\n").map(parseLine).find((l): l is HostLine => l !== null);
    if (!line || line.type !== "version") return (problemCache = `the host program ${bin} did not answer \`version\` (it is probably an older build than this CLI): rebuild it with \`cargo build --release -p nexdra-host\``);
    let want = "";
    try { want = readFileSync(join(repoRoot, "VERSION"), "utf8").trim(); } catch { /* no VERSION file: nothing to compare */ }
    if (want && String(line.version) !== want) return (problemCache = `the host program ${bin} is version ${String(line.version)} but this CLI is ${want}: rebuild it with \`cargo build --release -p nexdra-host\``);
    return (problemCache = "");
  } catch (e) {
    return (problemCache = (e as Error).message);
  }
}

export type HostReply = { ok: boolean; line: HostLine | null; error: string };

/** Runs a management command (provider/model/models) and returns its single JSON reply. `stdin` is used to pass
 * a key without putting it on a command line. Errors come back as text, never thrown. */
export function hostCall(args: string[], stdin?: string): HostReply {
  const r = spawnSync(hostBinary(), args, { encoding: "utf8", input: stdin, env: process.env, timeout: 120_000 });
  return toReply(r.status, r.stdout ?? "", r.stderr ?? "", r.error?.message);
}

function toReply(status: number | null, stdout: string, stderrText: string, spawnError?: string): HostReply {
  const lines = stdout.split("\n").map(parseLine).filter((x): x is HostLine => x !== null);
  const err = lines.find((l) => l.type === "error");
  const stderr = stderrText.trim();
  const error = err ? String(err.message) : stderr || spawnError || "";
  const line = lines.find((l) => l.type !== "error") ?? null;
  return { ok: status === 0 && line !== null, line, error: status === 0 && line ? "" : error || `nexdra-host exited with status ${status}` };
}

/** Like `hostCall`, but does not block the interface while the host works (a model request can take minutes). Never throws. */
export function hostCallAsync(args: string[], timeoutMs: number = 600_000): Promise<HostReply> {
  return new Promise((resolve) => {
    let bin: string;
    try {
      bin = hostBinary();
    } catch (e) {
      return resolve({ ok: false, line: null, error: String((e as Error).message) });
    }
    const child = spawn(bin, args, { env: process.env, stdio: ["ignore", "pipe", "pipe"] });
    let out = "";
    let err = "";
    const timer = setTimeout(() => child.kill(), timeoutMs);
    child.stdout.on("data", (d) => (out += String(d)));
    child.stderr.on("data", (d) => (err += String(d)));
    child.on("error", (e) => {
      clearTimeout(timer);
      resolve({ ok: false, line: null, error: String(e.message) });
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      resolve(toReply(code, out, err));
    });
  });
}
