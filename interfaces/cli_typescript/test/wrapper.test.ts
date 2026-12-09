// The TypeScript wrapper's `features` and `hooks` commands against the REAL nexdra-host binary (no mocks): signed
// registries, built-in hooks, and several processes changing the same feature store at once.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync, existsSync, readFileSync, renameSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const cli = resolve(here, "..", "nexdra.ts");

function nx(args: string[]) {
  const r = spawnSync(process.execPath, [cli, ...args, "--json"], { encoding: "utf8", env: { ...process.env, NO_COLOR: "1" } }); // --json: these tests read the host replies
  return { out: (r.stdout ?? "") + (r.stderr ?? ""), ok: r.status === 0 };
}

function feature(dir: string, id: string, version = "1.0.0") {
  mkdirSync(join(dir, "skills", `${id}-skill`), { recursive: true });
  writeFileSync(join(dir, "feature.json"), JSON.stringify({ id, name: id, version, summary: `feature ${id}` }));
  writeFileSync(join(dir, "skills", `${id}-skill`, "skill.json"), JSON.stringify({ name: `${id}-skill`, description: `how to ${id}` }));
  writeFileSync(join(dir, "skills", `${id}-skill`, "SKILL.md"), `Guidance for ${id}`);
}

const openssl = spawnSync(process.env.NEXDRA_OPENSSL || "openssl", ["version"], { encoding: "utf8" });
const haveOpenssl = openssl.status === 0 && /OpenSSL 3/.test(openssl.stdout);

test("wrapper: signed registry flow (keygen, signed index, add with key, install, tamper refused)", { skip: !haveOpenssl && "OpenSSL 3 not available" }, () => {
  const base = mkdtempSync(join(tmpdir(), "nexdra-wrap-"));
  const cfg = join(base, "cfg");
  const reg = join(base, "reg");
  mkdirSync(cfg);
  mkdirSync(reg);
  feature(join(reg, "greeting-1.0.0"), "greeting");
  const prefix = join(base, "pub");
  assert.ok(nx(["features", "registry-keygen", "--path", prefix, "--config", cfg]).ok);
  const key = `${prefix}.key.pem`;
  const pub = `${prefix}.pub.pem`;
  assert.ok(nx(["features", "registry-index", "--path", reg, "--sign-key", key, "--config", cfg]).ok);
  assert.ok(existsSync(join(reg, "index.sig")));
  const refused = nx(["features", "registry-add", "--id", "main", "--path", reg, "--config", cfg]);
  assert.ok(!refused.ok && /allow-unsigned/.test(refused.out), refused.out);
  const added = nx(["features", "registry-add", "--id", "main", "--path", reg, "--key", pub, "--config", cfg]);
  assert.ok(added.ok && /signature verified/.test(added.out), added.out);
  const got = nx(["features", "get", "--id", "greeting", "--config", cfg]);
  assert.ok(got.ok && /index signature verified/.test(got.out), got.out);
  const idx = readFileSync(join(reg, "index.json"), "utf8");
  writeFileSync(join(reg, "index.json"), idx.replace("greeting-1.0.0", "greeting-1.0.0 "));
  const bad = nx(["features", "search", "--query", "greeting", "--config", cfg]);
  assert.ok(!bad.ok && /signature is invalid/.test(bad.out), bad.out);
  // the unsigned path works only with the explicit flag
  const reg2 = join(base, "reg2");
  mkdirSync(reg2);
  feature(join(reg2, "plain-1.0.0"), "plain");
  assert.ok(nx(["features", "registry-index", "--path", reg2, "--config", cfg]).ok);
  const u = nx(["features", "registry-add", "--id", "open", "--path", reg2, "--allow-unsigned", "--config", cfg]);
  assert.ok(u.ok, u.out);
  assert.match(nx(["features", "registry-list", "--config", cfg]).out, /UNSIGNED|unsigned/);
});

test("wrapper: hooks list shows both built-in hooks, disabling needs a reason and is reported", () => {
  const cfg = mkdtempSync(join(tmpdir(), "nexdra-wraph-"));
  const l = nx(["hooks", "list", "--config", cfg]);
  assert.ok(l.ok && l.out.includes("builtin:session-close") && l.out.includes("builtin:secret-in-arguments"), l.out);
  const noReason = nx(["hooks", "disable", "--id", "builtin:secret-in-arguments", "--config", cfg]);
  assert.ok(!noReason.ok && /reason/.test(noReason.out), noReason.out);
  assert.ok(nx(["hooks", "disable", "--id", "builtin:secret-in-arguments", "--reason", "wrapper test", "--config", cfg]).ok);
  assert.match(nx(["hooks", "list", "--config", cfg]).out, /wrapper test/);
  assert.ok(nx(["hooks", "enable", "--id", "builtin:secret-in-arguments", "--config", cfg]).ok);
});

test("wrapper: several processes installing into one feature store at once leave it consistent", async () => {
  const base = mkdtempSync(join(tmpdir(), "nexdra-wrapc-"));
  const cfg = join(base, "cfg");
  mkdirSync(cfg);
  const ids = ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"];
  for (const id of ids) feature(join(base, id), id);
  const results = await Promise.all(
    ids.map(
      (id) =>
        new Promise<{ id: string; ok: boolean; out: string }>((res) => {
          const p = spawn(process.execPath, [cli, "features", "install", "--path", join(base, id), "--config", cfg], { env: { ...process.env, NO_COLOR: "1" } });
          let out = "";
          p.stdout.on("data", (d) => (out += d));
          p.stderr.on("data", (d) => (out += d));
          p.on("close", (c) => res({ id, ok: c === 0, out }));
        }),
    ),
  );
  for (const r of results.filter((r) => !r.ok)) assert.match(r.out, /another feature operation is running/, `unexpected failure for ${r.id}: ${r.out}`);
  const text = nx(["features", "list", "--config", cfg]).out;
  for (const r of results.filter((r) => r.ok)) assert.ok(text.includes(r.id), `${r.id} reported installed but is not listed`);
  // whatever lost the race simply runs again, and then everything is installed with nothing half-written
  for (const r of results.filter((r) => !r.ok)) assert.ok(nx(["features", "install", "--path", join(base, r.id), "--config", cfg]).ok);
  const final = nx(["features", "list", "--config", cfg]).out;
  for (const id of ids) assert.ok(final.includes(id), `${id} missing from ${final}`);
  const rec = nx(["features", "recover", "--config", cfg]);
  assert.ok(rec.ok, rec.out);
});
