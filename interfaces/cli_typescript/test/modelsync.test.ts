// Background model refresh: due only when enabled and old, announced once, never blocks, offline start reads nothing from the network.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync, utimesSync, existsSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { refreshDue, refreshMinutes, refreshNotice, startBackgroundRefresh, OUT_FILE } from "../modelsync.ts";

const tmp = () => mkdtempSync(join(tmpdir(), "nx-ms-"));
const age = (f: string, ms: number) => {
  const t = (Date.now() - ms) / 1000;
  utimesSync(f, t, t);
};

test("the interval is configurable and 0 turns the background refresh off", () => {
  assert.equal(refreshMinutes({}), 15);
  assert.equal(refreshMinutes({ NEXDRA_MODELS_REFRESH_MINUTES: "5" }), 5);
  assert.equal(refreshMinutes({ NEXDRA_MODELS_REFRESH_MINUTES: "0" }), 0);
  assert.equal(refreshDue(tmp(), Date.now(), { NEXDRA_MODELS_REFRESH_MINUTES: "0" }), false);
});

test("a refresh is due when there is no result or the result is older than the interval, not while a recent one exists", () => {
  const d = tmp();
  assert.equal(refreshDue(d), true);
  const f = join(d, OUT_FILE);
  writeFileSync(f, "{}");
  assert.equal(refreshDue(d), false, "a fresh result: nothing to do");
  age(f, 16 * 60_000);
  assert.equal(refreshDue(d), true, "older than 15 minutes");
});

test("what the background refresh found is announced once, and only when it is meaningful", () => {
  const d = tmp();
  writeFileSync(join(d, OUT_FILE), JSON.stringify({ providers: [{ provider: "p1", new_models: ["p1/x", "p1/y"], removed_models: ["p1/old"] }, { provider: "p2", error: "timeout" }], selection: { id: "p1/old", state: "unavailable" } }) + "\n");
  const first = refreshNotice(d);
  assert.ok(first && first.includes("p1: 2 new models") && first.includes("p1: no longer listed: p1/old") && first.includes("NOT changed"), String(first));
  assert.ok(!first!.includes("timeout"), "a provider that was merely unreachable is not announced: the cached list is unchanged");
  assert.equal(refreshNotice(d), null, "the same result is never announced twice");
  const quiet = tmp();
  writeFileSync(join(quiet, OUT_FILE), JSON.stringify({ providers: [{ provider: "p1", cached: true }] }) + "\n");
  assert.equal(refreshNotice(quiet), null, "nothing changed: nothing said");
  assert.equal(refreshNotice(tmp()), null, "no result yet: nothing said");
});

test("the refresh starts in the background without waiting and its reply is saved for the next start", async () => {
  const d = tmp();
  const script = join(d, "fake-host.mjs");
  writeFileSync(script, 'console.log(JSON.stringify({type:"model_intel",providers:[{provider:"p1",new_models:["p1/z"]}],args:process.argv.slice(2)}))\n');
  const t0 = Date.now();
  const started = startBackgroundRefresh(d, process.execPath, "p1/a", d, {}, [script]);
  assert.equal(started, true);
  assert.ok(Date.now() - t0 < 1000, "starting it does not wait for it");
  assert.equal(startBackgroundRefresh(d, process.execPath, "p1/a", d, {}, [script]), false, "a second start within minutes is refused: one refresh at a time");
  for (let i = 0; i < 100 && !existsSync(join(d, OUT_FILE)); i++) await new Promise((r) => setTimeout(r, 50));
  const out = JSON.parse(readFileSync(join(d, OUT_FILE), "utf8").trim().split("\n").pop()!);
  assert.deepEqual(out.args, ["models", "refresh", "--selected", "p1/a", "--config", d]);
  assert.ok(refreshNotice(d)!.includes("p1: 1 new model"));
});
