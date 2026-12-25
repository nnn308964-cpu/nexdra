// The local web interface: `nexdra web` and `/web`. It starts the SDK bridge (loopback only, random token) and serves the plain
// HTML/CSS/JavaScript page in protocols/sdk/web. The page has no logic of its own: it uses the same Core as the terminal.
import { saveAttachment } from "./attachments.ts";
import { spawn } from "node:child_process";
import { join } from "node:path";
import { hostBinary, hostCall, repoRoot } from "./host.ts";
import { argItems } from "./complete.ts";
import { runManager } from "./extmgr.ts";

export type WebHandle = { url: string; port: number; stop: () => void };

export async function startWeb(o: { state?: string; config?: string; port?: number }): Promise<WebHandle> {
  const { NexdraClient } = await import("../../protocols/sdk/typescript/nexdra_client.ts");
  const { Bridge } = await import("../../protocols/sdk/typescript/nexdra_bridge.ts");
  let stateDir = o.state;
  if (!stateDir) {
    const r = hostCall(["paths", ...(o.config ? ["--config", o.config] : [])]);
    if (!r.ok || typeof r.line?.root !== "string") throw new Error("cannot find the state folder: pass --state DIR");
    stateDir = String(r.line.root);
  }
  const state = stateDir;
  const client = new NexdraClient({ stateDir: state, hostPath: hostBinary(), hostArgs: o.config ? ["--config", o.config] : [], shared: true, clientName: "web" });
  await client.connect();
  // Conversation management goes through the host's own `conversations` command; the bridge only passes fixed argument lists.
  const admin = (args: string[], stdin?: string) => {
    const r = hostCall([...args, "--state", state, ...(o.config ? ["--config", o.config] : [])], stdin);
    return { ok: r.ok, line: (r.line ?? null) as Record<string, unknown> | null, error: String(r.error ?? "") };
  };
  // Argument suggestions come from the same registries as the terminal's menu (complete.ts); the bridge only lists them.
  const completion = (command: string, words: string[]) => argItems({ host: (a) => hostCall(a) as never, manager: runManager, config: o.config }, command, words);
  // Files attached in the browser become the same state-folder attachments the terminal makes for long pastes (text only, never converted).
  const saveAttachmentText = (text: string, source: string) => saveAttachment(state, text, source);
  const bridge = new Bridge({ client, webDir: join(repoRoot, "protocols", "sdk", "web"), admin, completion, saveAttachment: saveAttachmentText, port: o.port ?? 0 });
  const { port, token } = await bridge.listen();
  return { url: `http://127.0.0.1:${port}/#token=${token}`, port, stop: () => (bridge.close(), client.close()) };
}

/** Opens the address in the person's browser when there is one (best effort; the address is printed anyway). */
export function openInBrowser(url: string): boolean {
  try {
    const tryCmd = (cmd: string, args: string[]) => (spawn(cmd, args, { stdio: "ignore", detached: true, shell: false }).on("error", () => {}).unref(), true);
    if (process.env.PREFIX && process.env.PREFIX.includes("com.termux")) return tryCmd("termux-open-url", [url]);
    if (process.platform === "win32") return tryCmd("cmd", ["/c", "start", "", url.replace(/&/g, "^&")]);
    if (process.platform === "darwin") return tryCmd("open", [url]);
    return tryCmd("xdg-open", [url]);
  } catch {
    return false;
  }
}
