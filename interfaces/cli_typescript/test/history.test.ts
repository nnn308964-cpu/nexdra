import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, statSync, writeFileSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { appendHistory, configDir, loadHistory, MAX_ENTRIES } from "../history.ts";

const tmp = () => mkdtempSync(join(tmpdir(), "nexdra-hist-"));

test("history round-trips, keeps a multi-line paste as one entry, and is private to the user", () => {
  const f = join(tmp(), "cfg", "history");
  const cur: string[] = [];
  for (const e of ["first", "line one\nline two\nمهمة", "/model"]) {
    cur.push(e);
    appendHistory(f, e, cur);
  }
  assert.deepEqual(loadHistory(f), ["first", "line one\nline two\nمهمة", "/model"]);
  assert.equal(statSync(f).mode & 0o077, 0, "no group/other access");
});

test("torn, foreign and empty lines are skipped; a missing file is an empty history", () => {
  const d = tmp();
  assert.deepEqual(loadHistory(join(d, "nope")), []);
  const f = join(d, "h");
  writeFileSync(f, '"ok"\n{broken\n\n42\n""\n"also ok"\n"torn');
  assert.deepEqual(loadHistory(f), ["ok", "also ok"]);
});

test("the file is trimmed to the newest MAX_ENTRIES once it has grown to twice that", () => {
  const f = join(tmp(), "h");
  const cur: string[] = [];
  for (let i = 0; i < 2 * MAX_ENTRIES + 5; i++) {
    cur.push(`e${i}`);
    appendHistory(f, `e${i}`, cur);
  }
  const got = loadHistory(f);
  assert.equal(got.length, MAX_ENTRIES);
  assert.equal(got.at(-1), `e${2 * MAX_ENTRIES + 4}`);
  assert.ok(readFileSync(f, "utf8").split("\n").length <= 2 * MAX_ENTRIES + 2);
});

test("history never throws: unwritable location, oversized or empty entries", () => {
  const blocker = join(tmp(), "file");
  writeFileSync(blocker, "x"); // a file where a directory is needed
  assert.doesNotThrow(() => appendHistory(join(blocker, "sub", "h"), "x", ["x"]));
  const f = join(tmp(), "h");
  appendHistory(f, "", [""]);
  appendHistory(f, "x".repeat(30000), ["x"]);
  assert.deepEqual(loadHistory(f), []);
  const d = tmp();
  const g = join(d, "h");
  writeFileSync(g, "");
  chmodSync(g, 0o000);
  assert.doesNotThrow(() => loadHistory(g));
  chmodSync(g, 0o600);
});

test("the config directory follows the same order as the host", () => {
  assert.equal(configDir("/x"), "/x");
  assert.equal(configDir(undefined, { NEXDRA_CONFIG_DIR: "/a", XDG_CONFIG_HOME: "/b", HOME: "/c" }), "/a");
  assert.equal(configDir(undefined, { XDG_CONFIG_HOME: "/b", HOME: "/c" }), "/b/nexdra");
  assert.equal(configDir(undefined, { HOME: "/c" }), "/c/.config/nexdra");
});
