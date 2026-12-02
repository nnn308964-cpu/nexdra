// Runtime side of the Nexdra Bootloader integration contract v1 (docs/contracts/bootloader-runtime-protocol.v1.md).
// Active only when the Bootloader started this process (NEXDRA_BOOT_PROTOCOL=1 plus the instance variables); otherwise
// nothing here runs. Transport: files in a per-instance directory the Bootloader created (mode 700) because sh and
// PowerShell have no sockets. The record says only what is true: "healthy" is set after a real check, and a capability is
// listed only if it is implemented. Requests are answered with an explicit result; nothing is simulated.
import { mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { isAbsolute, join } from "node:path";

export const BOOT_PROTOCOL = "1";
export const CAPABILITIES = ["health", "shutdown", "service_info", "drain", "maintenance", "attach"] as const;
const SAFE_ID = /^[A-Za-z0-9._-]{1,80}$/;
const MAX_REQUEST_BYTES = 4096;

export type BootLinkOptions = {
  env: NodeJS.ProcessEnv;
  version: string;
  /** A real check of the runtime's own dependencies (for example that the host binary answers). */
  health: () => boolean;
  /** Leaves the process cleanly (restores the terminal first). Called only when no task is running. */
  exit: () => void;
  /** Where a person finds this instance (terminal name, working directory); used by `attach`. */
  where?: () => string;
  pollMs?: number;
  heartbeatMs?: number;
  now?: () => number;
};
export type BootLink = {
  /** The REPL tells the link when a task starts and ends: a shutdown request waits for the task to finish. */
  busyChanged: (busy: boolean) => void;
  /** False while draining or in maintenance: the REPL then refuses new requests (the current one is never interrupted). */
  accepting: () => boolean;
  /** Normal end of the process: the record says `stopping` (it is left in place; the Bootloader sees it as stale). */
  stop: () => void;
  shutdownPending: () => boolean;
};

function parseKv(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const raw of text.split("\n")) {
    const line = raw.replace(/\r$/, "");
    if (line === "" || line.startsWith("#")) continue;
    const i = line.indexOf("=");
    if (i <= 0) return {};
    out[line.slice(0, i)] = line.slice(i + 1);
  }
  return out;
}
const oneLine = (s: string): string => s.replace(/[\r\n]+/g, " ").slice(0, 300);

function atomicWrite(path: string, text: string): void {
  const tmp = `${path}.tmp-${process.pid}`;
  writeFileSync(tmp, text, { mode: 0o600 });
  renameSync(tmp, path);
}

export function startBootLink(o: BootLinkOptions): BootLink | null {
  const env = o.env;
  if (env.NEXDRA_BOOT_PROTOCOL !== BOOT_PROTOCOL) return null;
  const id = env.NEXDRA_BOOT_INSTANCE_ID ?? "";
  const dir = env.NEXDRA_BOOT_CONTROL_DIR ?? "";
  const project = env.NEXDRA_BOOT_PROJECT_ID ?? "";
  if (!SAFE_ID.test(id) || !SAFE_ID.test(project) || !isAbsolute(dir)) return null;
  const now = o.now ?? (() => Math.floor(Date.now() / 1000));
  const reqDir = join(dir, "requests");
  const resDir = join(dir, "responses");
  try {
    mkdirSync(reqDir, { recursive: true, mode: 0o700 });
    mkdirSync(resDir, { recursive: true, mode: 0o700 });
  } catch {
    return null;
  }
  const started = now();
  let health: "starting" | "healthy" | "degraded" = "starting";
  let healthySince = "-";
  let state: "running" | "draining" | "maintenance" | "stopping" = "running";
  let busy = false;
  let pending = false;
  let finished = false;

  const writeRecord = (): void => {
    try {
      atomicWrite(
        join(dir, "instance.rec"),
        [`protocol=${BOOT_PROTOCOL}`, `instance_id=${id}`, `project_id=${project}`, `pid=${process.pid}`, `started=${started}`, `heartbeat=${now()}`, `health=${health}`, `healthy_since=${healthySince}`, `state=${state}`, `version=${oneLine(o.version) || "unknown"}`, `capabilities=${CAPABILITIES.join(",")}`, ""].join("\n"),
      );
    } catch {
      /* the Bootloader will see a stale or missing record: it never assumes health it was not told about */
    }
  };
  const respond = (rid: string, status: "ok" | "failed", code: string, message: string): void => {
    try {
      atomicWrite(join(resDir, `${rid}.res`), [`protocol=${BOOT_PROTOCOL}`, `request_id=${rid}`, `instance_id=${id}`, `status=${status}`, `code=${code}`, `message=${oneLine(message)}`, ""].join("\n"));
    } catch {
      /* unanswerable: the Bootloader reports a timeout, which is the truth */
    }
  };
  const checkHealth = (): void => {
    let ok = false;
    try {
      ok = o.health();
    } catch {
      ok = false;
    }
    if (ok) {
      health = "healthy";
      if (healthySince === "-") healthySince = String(now());
    } else health = healthySince === "-" ? "starting" : "degraded";
    writeRecord();
  };
  const shutdownNow = (): void => {
    if (finished) return;
    finished = true;
    state = "stopping";
    writeRecord();
    clearTimers();
    o.exit();
  };
  const handle = (file: string): void => {
    const path = join(reqDir, file);
    let text = "";
    try {
      if (statSync(path).size > MAX_REQUEST_BYTES) {
        rmSync(path, { force: true });
        return;
      }
      text = readFileSync(path, "utf8");
    } catch {
      return;
    }
    const stem = file.replace(/\.req$/, "");
    const kv = parseKv(text);
    rmSync(path, { force: true });
    if (!SAFE_ID.test(stem) || kv.request_id !== stem) return; // not a request we can answer by name: ignored, never guessed at
    if (kv.protocol !== BOOT_PROTOCOL) return respond(stem, "failed", "BL-RT-PROTOCOL", `protocol ${kv.protocol ?? "?"} is not supported (this runtime speaks ${BOOT_PROTOCOL})`);
    if (kv.instance_id !== id) return respond(stem, "failed", "BL-RT-IDENTITY", "the request is addressed to another instance");
    switch (kv.type) {
      case "health":
        checkHealth();
        return respond(stem, health === "healthy" ? "ok" : "failed", health === "healthy" ? "OK" : "BL-RT-UNHEALTHY", `health=${health}`);
      case "service_info":
        return respond(stem, "ok", "OK", `version=${o.version}; pid=${process.pid}; busy=${busy}; capabilities=${CAPABILITIES.join(",")}`);
      case "drain":
        if (state === "stopping") return respond(stem, "failed", "BL-RT-STATE", "the instance is stopping");
        if (state === "maintenance") return respond(stem, "failed", "BL-RT-STATE", "already in maintenance (leave it first)");
        state = "draining";
        writeRecord();
        return respond(stem, "ok", "OK", busy ? "draining: the current task finishes, new requests are refused" : "draining: new requests are refused");
      case "resume":
        if (state !== "draining" && state !== "maintenance") return respond(stem, "failed", "BL-RT-STATE", `nothing to resume (state=${state})`);
        state = "running";
        writeRecord();
        return respond(stem, "ok", "OK", "accepting requests again");
      case "maintenance_enter":
        if (state === "stopping") return respond(stem, "failed", "BL-RT-STATE", "the instance is stopping");
        if (busy) return respond(stem, "failed", "BL-RT-BUSY", "a task is running; use drain first and enter maintenance when it has finished");
        state = "maintenance";
        writeRecord();
        return respond(stem, "ok", "OK", "maintenance: idle, new requests are refused");
      case "maintenance_exit":
        if (state !== "maintenance") return respond(stem, "failed", "BL-RT-STATE", `not in maintenance (state=${state})`);
        state = "running";
        writeRecord();
        return respond(stem, "ok", "OK", "maintenance ended: accepting requests");
      case "attach":
        return respond(stem, "ok", "OK", `pid=${process.pid}; ${o.where ? o.where() : "location unknown"}; this does not take over the terminal: switch to it yourself`);
      case "shutdown":
        if (busy) {
          pending = true;
          return respond(stem, "ok", "OK", "accepted: stopping after the current task finishes");
        }
        respond(stem, "ok", "OK", "accepted: stopping now");
        return shutdownNow();
      default:
        return respond(stem, "failed", "BL-RT-UNSUPPORTED", `request type '${kv.type ?? ""}' is not supported`);
    }
  };
  const poll = (): void => {
    if (finished) return;
    let files: string[] = [];
    try {
      files = readdirSync(reqDir).filter((f) => f.endsWith(".req")).sort();
    } catch {
      return;
    }
    for (const f of files) {
      handle(f);
      if (finished) return;
    }
  };
  const timers: ReturnType<typeof setInterval>[] = [];
  function clearTimers(): void {
    for (const t of timers) clearInterval(t);
    timers.length = 0;
  }
  writeRecord(); // "starting" is published before the first (possibly slow) health check
  checkHealth();
  const a = setInterval(poll, o.pollMs ?? 250);
  const b = setInterval(writeRecord, o.heartbeatMs ?? 5000);
  a.unref();
  b.unref();
  timers.push(a, b);
  return {
    accepting: () => state === "running",
    busyChanged: (v) => {
      busy = v;
      if (!v && pending) shutdownNow();
    },
    stop: () => {
      if (finished) return;
      finished = true;
      state = "stopping";
      writeRecord();
      clearTimers();
    },
    shutdownPending: () => pending,
  };
}
