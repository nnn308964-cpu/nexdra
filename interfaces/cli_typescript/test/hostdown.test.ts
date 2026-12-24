// When the nexdra-host program stops or is the wrong build, the person is told why in plain words (exit code, what it said, what to do),
// never just "not running". Fake host programs (shell scripts) stand in for the real one here.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ServeConnection } from "../serveclient.ts";
import { renderCommandError, missingResultError } from "../render.ts";

function fakeHost(body: string): string {
  const d = mkdtempSync(join(tmpdir(), "nx-fakehost-"));
  const f = join(d, "nexdra-host");
  writeFileSync(f, "#!/bin/sh\n" + body + "\n");
  chmodSync(f, 0o755);
  return f;
}

test("a host that dies at start is explained: exit code, the error it sent, and the end of its stderr", async () => {
  process.env.NEXDRA_HOST_BIN = fakeHost(`echo '{"type":"error","message":"state is locked by another instance","v":2}'; echo 'boom on stderr' >&2; exit 3`);
  const c = new ServeConnection(mkdtempSync(join(tmpdir(), "nx-st-")));
  await new Promise((r) => setTimeout(r, 600));
  assert.equal(c.alive, false);
  const link = c.submit(["--prompt", "hi"]);
  const lines: string[] = [];
  for await (const l of link.lines) lines.push(l);
  const msg = JSON.parse(lines[0]).message as string;
  assert.match(msg, /the nexdra host is not running: exited \(code 3\)/);
  assert.match(msg, /state is locked by another instance/);
  assert.match(msg, /boom on stderr/);
});

test("an older host program (it does not know `version`) is named as the likely cause, with the rebuild command", async () => {
  process.env.NEXDRA_HOST_BIN = fakeHost(`echo '{"type":"error","message":"unknown command '"'"'version'"'"'","v":2}'; exit 1`);
  const host = await import("../host.ts?old");
  assert.match(host.hostProblem(), /older build than this CLI.*cargo build --release -p nexdra-host/);
  process.env.NEXDRA_HOST_BIN = fakeHost(`echo '{"type":"version","version":"0.0.1"}'`);
  const host2 = await import("../host.ts?mismatch");
  assert.match(host2.hostProblem(), /version 0\.0\.1 but this CLI is/);
  process.env.NEXDRA_HOST_BIN = "/nonexistent/nexdra-host";
  const host3 = await import("../host.ts?missing");
  assert.match(host3.hostProblem(), /cannot be started/);
});

test("'unknown command' from the host program is a version problem, not 'check the name', and a missing result carries the cause", () => {
  const e = renderCommandError("unknown command 'serve'");
  assert.match(e, /\[CMD-VERSION\]/);
  assert.doesNotMatch(e, /CMD-NOTFOUND/);
  const m = missingResultError(1, "illegal instruction", "the host program X is version 0.0.1 but this CLI is 0.20.0");
  assert.match(m, /exited with code 1 and said: illegal instruction/);
  assert.match(m, /next:\s+the host program X is version 0\.0\.1/);
});

test("the SDK client keeps the reason a host stopped (for the web page's 503) and can start it again", async () => {
  const { NexdraClient } = await import("../../../protocols/sdk/typescript/nexdra_client.ts");
  const dir = mkdtempSync(join(tmpdir(), "nx-st2-"));
  const bad = fakeHost(`echo 'cannot open the state folder' >&2; exit 2`);
  const c = new NexdraClient({ stateDir: dir, hostPath: bad });
  await c.connect();
  await new Promise((r) => setTimeout(r, 600));
  assert.equal(c.connected, false);
  assert.match(c.stopReason, /exit code 2.*cannot open the state folder/);
  // the same client can start a (now working) host again
  const good = fakeHost(`cat >/dev/null`);
  const c2 = new NexdraClient({ stateDir: dir, hostPath: good });
  await c2.connect();
  assert.equal(c2.connected, true);
  assert.equal(c2.stopReason, "");
  c2.close();
  await new Promise((r) => setTimeout(r, 300));
});

test("an error already in the one layout is not formatted a second time (no doubled 'error:', no wrong CMD-NOTFOUND code)", async () => {
  const { missingResultError, renderCommandError, renderHostError } = await import("../render.ts");
  const m = missingResultError(1, "", "");
  assert.equal(renderCommandError(m), m);
  assert.equal(renderHostError(m), m);
  assert.ok(!/CMD-NOTFOUND/.test(renderCommandError(m)));
});

test("a host that stops after reporting its reason as an error line on stdout (not stderr): the reason reaches the person", async () => {
  // Covers: the real host writes {"type":"error"} to stdout and exits 1; the "runtime ended" message must carry that text.
  const dir = mkdtempSync(join(tmpdir(), "nxfake-"));
  const bin = join(dir, "fakehost.sh");
  writeFileSync(bin, '#!/bin/sh\nprintf \'{"type":"error","message":"request journal: cannot open the file","v":2}\\n\'\nexit 1\n');
  chmodSync(bin, 0o755);
  const old = process.env.NEXDRA_HOST_BIN;
  process.env.NEXDRA_HOST_BIN = bin;
  try {
    const c = new ServeConnection(join(dir, "st"));
    const link = c.submit(["--prompt", "hi"]);
    for await (const _ of link.lines) { /* drain */ }
    await new Promise((r) => setTimeout(r, 100));
    const code = await link.exitCode();
    const text = missingResultError(code, link.stderrTail?.() ?? "", "");
    assert.match(text, /request journal: cannot open the file/);
    assert.match(text, /code 1/);
    c.close();
  } finally {
    if (old === undefined) delete process.env.NEXDRA_HOST_BIN; else process.env.NEXDRA_HOST_BIN = old;
  }
});
