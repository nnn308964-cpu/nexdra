// End to end on a REAL pseudo-terminal: node nexdra.ts (raw-mode REPL) -> nexdra-host (Rust) -> intelligence module
// (Python) -> Gemini adapter -> a LOCAL MOCK server (host/tests/mock_llm.py). Not a real provider, not a real
// terminal emulator: it shows that raw mode, the menu, the wizard and a streamed tool-using run work together.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, readdirSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "..", "..", "..");
const cli = resolve(here, "..", "nexdra.ts");
const KEY = "test-key-123";

async function mock(log: string): Promise<{ port: number; stop: () => void }> {
  const p = spawn("python3", [join(repo, "host", "tests", "mock_llm.py"), log], { stdio: ["ignore", "pipe", "inherit"] });
  const port = await new Promise<number>((res) => createInterface({ input: p.stdout }).once("line", (l) => res(parseInt(l, 10))));
  return { port, stop: () => p.kill() };
}

function drive(steps: unknown[], env: Record<string, string>, cwd: string) {
  const r = spawnSync("python3", [join(here, "pty_drive.py"), JSON.stringify(steps), "--", process.execPath, cli], {
    encoding: "utf8",
    cwd,
    env: { ...process.env, TERM: "xterm-256color", NO_COLOR: "1", NEXDRA_ALL_TOOLS: "1", NEXDRA_MEMORY_CURATOR: "off", NEXDRA_AUTO_TITLE: "0", NEXDRA_UI: "0", ...env }, // scripted tool calls: discovery is tested elsewhere
    timeout: 90_000,
  });
  return { out: r.stdout ?? "", err: r.stderr ?? "", status: r.status };
}

function filesContaining(dir: string, needle: string): string[] {
  const hits: string[] = [];
  for (const n of readdirSync(dir)) {
    const p = join(dir, n);
    if (statSync(p).isDirectory()) hits.push(...filesContaining(p, needle));
    else if (readFileSync(p).includes(needle)) hits.push(p);
  }
  return hits;
}

test("pty: slash menu, add a provider, discover and select a model, run a streamed tool-using request", async () => {
  const base = mkdtempSync(join(tmpdir(), "nexdra-pty-"));
  const ws = join(base, "ws");
  const cfgDir = join(base, "cfg");
  const log = join(base, "requests.log");
  spawnSync("mkdir", ["-p", ws]);
  const m = await mock(log);
  try {
    const steps = [
      ["expect", "Nexdra. Type a request", 15],
      ["send", "/"],
      ["expect", "/provider", 5], // menu opened by the single character
      ["send", "mod"],
      ["expect", "/models", 5], // filtered live
      ["send", "\x15"], // clear the line (Ctrl-U)
      ["send", "/provider"],
      ["send", "\r"], // Enter on the highlighted /provider runs it at once
      ["expect", "Provider type:", 5],
      ["send", "gem"],
      ["send", "\r"],
      ["expect", "Name for this provider", 5],
      ["send", "\r"],
      ["expect", "Base URL", 5],
      ["send", `http://127.0.0.1:${m.port}\r`],
      ["expect", "API key:", 5],
      ["send", "\r"], // paste it now
      ["expect", "Paste the key", 5],
      ["send", `${KEY}\r`],
      ["expect", "Added provider", 20],
      ["expect", "Discover its models now?", 5],
      ["send", "\r"], // Yes
      ["expect", "Model on gemini:", 40],
      ["send", "planner"],
      ["send", "\r"],
      ["expect", "Selected gemini/planner.", 10],
      ["send", "/permission traditional -- the scripted run uses categories\r"],
      ["expect", "traditional", 10],
      ["send", "/allow READ,WRITE\r"],
      ["expect", "The agent may now", 5],
      ["send", "please write the file\r"],
      ["expect", "Planned and wrote.", 60], // streamed text from the mock model after its tool call
      ["expect", "nexdra> ", 10],
      ["send", "/exit\r"],
      ["sleep", 1],
    ];
    const r = drive(steps, { NEXDRA_CONFIG_DIR: cfgDir, NEXDRA_HOME: repo }, ws);
    assert.equal(r.err, "", r.err + "\n" + r.out.slice(-1500));
    assert.match(r.out, /EXIT 0/, r.out.slice(-1500));
    assert.equal(readFileSync(join(ws, "out.txt"), "utf8"), "from-planner");
    assert.ok(!r.out.includes(KEY), "the key must never appear on the terminal");
    assert.ok(r.out.includes("\x1b[?2004h"), "bracketed paste is enabled on a real terminal");
    assert.ok(!r.out.replace(/\x1b\[\?(2004|25)[hl]/g, "").includes("[?"), "no stray unparsed escape sequences are printed as text: " + r.out.slice(0, 200));
    assert.deepEqual(filesContaining(ws, KEY), [], "key must not be in the workspace");
    assert.ok(existsSync(join(cfgDir, "credentials.json")));
  } finally {
    m.stop();
    rmSync(base, { recursive: true, force: true });
  }
});

const TASK = "Build a TaskFlow app.\nRequirements:\n- SQLite persistence\n- Arabic titles: مهمة\n\nDocs: README and DESIGN.";

function posts(log: string): { contents: [string, string][] }[] {
  return readFileSync(log, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)).filter((r) => r.method === "POST");
}

test("pty: a long multi-line paste reaches the model unchanged (bracketed and plain), and later requests continue the conversation", async () => {
  const base = mkdtempSync(join(tmpdir(), "nexdra-pty2-"));
  const ws = join(base, "ws");
  const log = join(base, "requests.log");
  spawnSync("mkdir", ["-p", ws]);
  const m = await mock(log);
  try {
    const env = { NEXDRA_HOME: repo, NEXDRA_CONFIG_DIR: join(base, "cfg"), NEXDRA_PROVIDER: "gemini", NEXDRA_MEMORY_CURATOR: "off", NEXDRA_AUTO_TITLE: "0", NEXDRA_API_KEY: KEY, NEXDRA_MODEL: "talk", NEXDRA_BASE_URL: `http://127.0.0.1:${m.port}` };
    const steps = [
      ["expect", "Nexdra. Type a request", 15],
      ["send", `\x1b[200~${TASK}\x1b[201~`], // bracketed paste
      ["expect", "[pasted 6 lines", 5],
      ["send", "\r"],
      ["expect", "completed", 60],
      ["send", `${TASK}\n`], // no markers: lines arrive in one read
      ["expect", "[pasted 6 lines", 5],
      ["send", "\r"],
      ["expect", "completed", 60],
      ["send", "/new\r"],
      ["send", "Remember this name: Alex.\r"],
      ["expect", "completed", 60],
      ["send", "What name did I ask you to remember?\r"],
      ["expect", "completed", 60],
      ["send", "/exit\r"],
      ["sleep", 1],
    ];
    const r = drive(steps, env, ws);
    assert.equal(r.err, "", r.err + "\n" + r.out.slice(-1500));
    assert.match(r.out, /EXIT 0/, r.out.slice(-1200));
    const ps = posts(log);
    assert.equal(ps.length, 4, "four requests reached the model, one per request (not one per pasted line)");
    assert.equal(ps[0].contents.length, 1);
    assert.equal(ps[0].contents[0][1], TASK, "bracketed paste: every character and newline intact");
    assert.equal(ps[1].contents[0][1], TASK, "plain multi-line paste: intact");
    assert.equal(ps[1].contents.length, 3, "the second request continued the first conversation: user, assistant, user");
    assert.equal(ps[2].contents.length, 1, "/new started a fresh conversation");
    assert.equal(ps[3].contents.length, 3, "the follow-up sees the name request and the answer");
    assert.ok(ps[3].contents[0][1].includes("Alex"));
  } finally {
    m.stop();
    rmSync(base, { recursive: true, force: true });
  }
});
