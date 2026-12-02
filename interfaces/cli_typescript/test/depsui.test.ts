import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Terminal } from "../tui.ts";
import { offerMissing, readDeclined } from "../depsui.ts";
import { fakeTerminal } from "./emulator.ts";

const DOWN = "\x1b[B";
const missing = { id: "openssl", state: "missing", detail: "cannot run 'openssl'", active: false, class: "optional", affects: "Encrypted persistent storage for waiting sub-agent sessions", still_works: "Everything else", install: { manager: "pkg", command: "pkg install -y openssl-tool", needs_root: false } };
const ok = (line: unknown) => ({ ok: true, line: line as never, error: "" });

function rig(install?: (args: string[]) => unknown, dep: Record<string, unknown> = missing) {
  const f = fakeTerminal(80);
  const term = new Terminal(f.input, f.output, false);
  const said: string[] = [];
  const calls: string[][] = [];
  const dir = mkdtempSync(join(tmpdir(), "nx-depsui-"));
  const env = {
    term,
    say: (t: string) => said.push(t),
    declinedFile: join(dir, "deps-declined"),
    hostCall: (a: string[]) => {
      calls.push(a);
      if (a[1] === "status") return ok({ type: "deps", dependencies: [dep] });
      return ok(install ? install(a) : {});
    },
  };
  return { f, env, said, calls, dir };
}

test("continue without it: the capability stays off, the choice is remembered and nothing is installed", async () => {
  const r = rig();
  const p = offerMissing(r.env);
  await r.f.type(DOWN + "\r");
  await p;
  assert.ok(r.said.join("\n").includes("Affected capability: Encrypted persistent storage"));
  assert.ok(r.said.join("\n").includes("pkg install -y openssl-tool"));
  assert.deepEqual([...readDeclined(r.env.declinedFile)], ["openssl"]);
  assert.ok(!r.calls.some((c) => c[1] === "install"));
  const again = offerMissing(r.env); // remembered: no prompt this time
  await again;
  assert.equal(r.calls.filter((c) => c[1] === "status").length, 2);
  rmSync(r.dir, { recursive: true, force: true });
});

test("skip for this session is not remembered", async () => {
  const r = rig();
  const p = offerMissing(r.env);
  await r.f.type(DOWN + DOWN + "\r");
  await p;
  assert.ok(!existsSync(r.env.declinedFile));
  assert.ok(r.said.join("\n").includes("Skipped for this session"));
  rmSync(r.dir, { recursive: true, force: true });
});

test("install runs only after the second, explicit yes, and success is reported only when verified", async () => {
  const r = rig(() => ({ type: "deps_install", command_ok: true, output_tail: "done", dependency: { ...missing, state: "present", detail: "OpenSSL 3.0.13", active: true } }));
  const p = offerMissing(r.env);
  await r.f.type("\r"); // Install now
  assert.ok(!r.calls.some((c) => c[1] === "install"), "choosing install is not approval");
  await r.f.type("\r"); // Yes, install
  await p;
  const inst = r.calls.find((c) => c[1] === "install")!;
  assert.deepEqual(inst, ["deps", "install", "--id", "openssl", "--approve"]);
  assert.ok(r.said.join("\n").includes("Installed and verified: OpenSSL 3.0.13"));
  rmSync(r.dir, { recursive: true, force: true });
});

test("cancelling the confirmation runs nothing", async () => {
  const r = rig();
  const p = offerMissing(r.env);
  await r.f.type("\r");
  await r.f.type(DOWN + "\r"); // No, cancel
  await p;
  assert.ok(!r.calls.some((c) => c[1] === "install"));
  assert.ok(r.said.join("\n").includes("Nothing was run"));
  rmSync(r.dir, { recursive: true, force: true });
});

test("an install that finishes but still does not work is reported as failed and the capability stays off", async () => {
  const r = rig(() => ({ type: "deps_install", command_ok: true, output_tail: "ok", dependency: { ...missing, state: "broken", detail: "OpenSSL 3.0.0", functional_error: "round trip failed" } }));
  const p = offerMissing(r.env);
  await r.f.type("\r");
  await r.f.type("\r");
  await p;
  const said = r.said.join("\n");
  assert.ok(said.includes("still not usable") && said.includes("round trip failed") && said.includes("stays off"));
  rmSync(r.dir, { recursive: true, force: true });
});

test("a plan that needs administrator rights is shown, never run", async () => {
  const r = rig(undefined, { ...missing, install: { manager: "apt", command: "sudo apt-get install -y openssl", needs_root: true } });
  const p = offerMissing(r.env);
  await r.f.type("\r");
  await p;
  assert.ok(!r.calls.some((c) => c[1] === "install"));
  assert.ok(r.said.join("\n").includes("Run this yourself"));
  rmSync(r.dir, { recursive: true, force: true });
});
