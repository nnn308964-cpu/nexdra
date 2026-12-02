// The runtime side of the Bootloader contract: record contents, real health, request/response rules, graceful
// shutdown (immediately when idle, after the task when busy). A tiny fake clock-free harness with short polling.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { startBootLink } from "../bootlink.ts";

function kv(path: string): Record<string, string> {
  const o: Record<string, string> = {};
  for (const l of readFileSync(path, "utf8").split("\n")) if (l.includes("=")) o[l.slice(0, l.indexOf("="))] = l.slice(l.indexOf("=") + 1);
  return o;
}
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
async function until(f: () => boolean, ms = 3000): Promise<boolean> {
  const t0 = Date.now();
  while (Date.now() - t0 < ms) {
    if (f()) return true;
    await sleep(15);
  }
  return false;
}
function setup(over: { healthy?: boolean } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "nx-link-"));
  const env = { NEXDRA_BOOT_PROTOCOL: "1", NEXDRA_BOOT_INSTANCE_ID: "i1", NEXDRA_BOOT_CONTROL_DIR: dir, NEXDRA_BOOT_PROJECT_ID: "nx-abc123456" } as NodeJS.ProcessEnv;
  let exited = 0;
  const link = startBootLink({ env, version: "9.9.9", health: () => over.healthy !== false, exit: () => void exited++, pollMs: 15, heartbeatMs: 40 });
  const request = (rid: string, fields: Record<string, string> = {}) => {
    const f = { protocol: "1", request_id: rid, type: "health", instance_id: "i1", created: "1", ...fields };
    writeFileSync(join(dir, "requests", `${rid}.req`), Object.entries(f).map(([k, v]) => `${k}=${v}`).join("\n") + "\n");
  };
  const res = async (rid: string) => {
    const p = join(dir, "responses", `${rid}.res`);
    assert.ok(await until(() => existsSync(p)), `no response for ${rid}`);
    return kv(p);
  };
  return { dir, link, request, res, exited: () => exited };
}

test("does nothing unless the Bootloader started the process", () => {
  assert.equal(startBootLink({ env: {}, version: "1", health: () => true, exit: () => {} }), null);
  assert.equal(startBootLink({ env: { NEXDRA_BOOT_PROTOCOL: "2" } as NodeJS.ProcessEnv, version: "1", health: () => true, exit: () => {} }), null);
  assert.equal(startBootLink({ env: { NEXDRA_BOOT_PROTOCOL: "1", NEXDRA_BOOT_INSTANCE_ID: "../x", NEXDRA_BOOT_CONTROL_DIR: "/tmp/a", NEXDRA_BOOT_PROJECT_ID: "p" } as NodeJS.ProcessEnv, version: "1", health: () => true, exit: () => {} }), null);
  assert.equal(startBootLink({ env: { NEXDRA_BOOT_PROTOCOL: "1", NEXDRA_BOOT_INSTANCE_ID: "i", NEXDRA_BOOT_CONTROL_DIR: "relative/dir", NEXDRA_BOOT_PROJECT_ID: "p" } as NodeJS.ProcessEnv, version: "1", health: () => true, exit: () => {} }), null);
});

test("publishes a complete record; healthy only after a real check succeeded", () => {
  const t = setup();
  const r = kv(join(t.dir, "instance.rec"));
  assert.deepEqual(Object.keys(r).sort(), ["capabilities", "health", "healthy_since", "heartbeat", "instance_id", "pid", "project_id", "protocol", "started", "state", "version"]);
  assert.equal(r.health, "healthy");
  assert.match(r.healthy_since, /^\d+$/);
  assert.equal(r.pid, String(process.pid));
  assert.equal(r.capabilities, "health,shutdown,service_info,drain,maintenance,attach");
  t.link!.stop();
});

test("a failing health check is never published as healthy", () => {
  const t = setup({ healthy: false });
  const r = kv(join(t.dir, "instance.rec"));
  assert.equal(r.health, "starting");
  assert.equal(r.healthy_since, "-");
  t.link!.stop();
});

test("health and service_info requests get explicit answers", async () => {
  const t = setup();
  t.request("r1");
  assert.deepEqual([(await t.res("r1")).status, (await t.res("r1")).code], ["ok", "OK"]);
  t.request("r2", { type: "service_info" });
  assert.match((await t.res("r2")).message, /version=9\.9\.9/);
  t.link!.stop();
  const u = setup({ healthy: false });
  u.request("r3");
  const r3 = await u.res("r3");
  assert.equal(r3.status, "failed");
  assert.equal(r3.code, "BL-RT-UNHEALTHY");
  u.link!.stop();
});

test("unsupported types, wrong protocol and wrong instance are refused explicitly", async () => {
  const t = setup();
  t.request("a", { type: "maintenance_prepare" });
  assert.equal((await t.res("a")).code, "BL-RT-UNSUPPORTED");
  t.request("b", { protocol: "7" });
  assert.equal((await t.res("b")).code, "BL-RT-PROTOCOL");
  t.request("c", { instance_id: "someone-else" });
  assert.equal((await t.res("c")).code, "BL-RT-IDENTITY");
  t.link!.stop();
});

test("a request whose id does not match its file name, or that is too large, gets no answer", async () => {
  const t = setup();
  writeFileSync(join(t.dir, "requests", "x1.req"), "protocol=1\nrequest_id=other\ntype=health\ninstance_id=i1\n");
  writeFileSync(join(t.dir, "requests", "x2.req"), "protocol=1\nrequest_id=x2\ntype=health\ninstance_id=i1\n" + "#".repeat(5000));
  await sleep(150);
  assert.equal(existsSync(join(t.dir, "responses", "x1.res")), false);
  assert.equal(existsSync(join(t.dir, "responses", "x2.res")), false);
  t.link!.stop();
});

test("shutdown when idle: answers first, then exits, record says stopping", async () => {
  const t = setup();
  t.request("s1", { type: "shutdown" });
  const r = await t.res("s1");
  assert.equal(r.status, "ok");
  assert.ok(await until(() => t.exited() === 1));
  assert.equal(kv(join(t.dir, "instance.rec")).state, "stopping");
  assert.notEqual(kv(join(t.dir, "instance.rec")).healthy_since, "-"); // the history of having been healthy is kept
});

test("shutdown while a task runs: accepted, but the process leaves only when the task ends", async () => {
  const t = setup();
  t.link!.busyChanged(true);
  t.request("s2", { type: "shutdown" });
  const r = await t.res("s2");
  assert.equal(r.status, "ok");
  assert.match(r.message, /after the current task/);
  await sleep(120);
  assert.equal(t.exited(), 0);
  assert.equal(t.link!.shutdownPending(), true);
  t.link!.busyChanged(false);
  assert.equal(t.exited(), 1);
});

test("the heartbeat advances", async () => {
  const t = setup();
  const h1 = Number(kv(join(t.dir, "instance.rec")).heartbeat);
  await sleep(1300);
  assert.ok(Number(kv(join(t.dir, "instance.rec")).heartbeat) > h1);
  t.link!.stop();
});

test("drain / resume / maintenance / attach: explicit states, honest refusals", async () => {
  const t = setup();
  const l = t.link!;
  assert.equal(l.accepting(), true);
  t.request("d1", { type: "drain" });
  assert.equal((await t.res("d1")).status, "ok");
  assert.equal(kv(join(t.dir, "instance.rec")).state, "draining");
  assert.equal(l.accepting(), false);
  t.request("d2", { type: "maintenance_enter" });
  assert.equal((await t.res("d2")).status, "ok"); // draining -> maintenance is allowed when idle
  assert.equal(kv(join(t.dir, "instance.rec")).state, "maintenance");
  t.request("d3", { type: "drain" });
  assert.equal((await t.res("d3")).code, "BL-RT-STATE");
  t.request("d4", { type: "maintenance_exit" });
  assert.equal((await t.res("d4")).status, "ok");
  assert.equal(l.accepting(), true);
  t.request("d5", { type: "resume" });
  assert.equal((await t.res("d5")).code, "BL-RT-STATE");
  t.request("d6", { type: "attach" });
  assert.match((await t.res("d6")).message, /does not take over the terminal/);
  l.busyChanged(true);
  t.request("d7", { type: "maintenance_enter" });
  assert.equal((await t.res("d7")).code, "BL-RT-BUSY");
  l.stop();
});
