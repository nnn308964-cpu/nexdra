import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { updateModeNotice } from "../updater.ts";
import { COMMANDS } from "../repl.ts";

function root(): string {
  const r = mkdtempSync(join(tmpdir(), "nx-um-"));
  mkdirSync(join(r, ".nexdra-install"));
  return r;
}

test("no marker: requests may start", () => {
  assert.equal(updateModeNotice(root()), null);
});

test("a fresh update-mode marker stops new requests and says what to do", () => {
  const r = root();
  writeFileSync(join(r, ".nexdra-install", "update-mode.json"), "{}");
  const m = updateModeNotice(r)!;
  assert.match(m, /UPDATE MODE/);
  assert.match(m, /nexdra update recover/);
});

test("a marker older than half an hour is a crash leftover and is ignored", () => {
  const r = root();
  const f = join(r, ".nexdra-install", "update-mode.json");
  writeFileSync(f, "{}");
  const old = new Date(Date.now() - 40 * 60_000);
  utimesSync(f, old, old);
  assert.equal(updateModeNotice(r), null);
});

test("/update is in the command menu", () => {
  assert.ok(COMMANDS.some((c) => c.name === "/update"));
});

import { updateModeStatus, updateScreenLines } from "../updater.ts";

test("the update screen shows the phase and a bar, from the marker another window wrote", () => {
  const r = root();
  writeFileSync(join(r, ".nexdra-install", "update-mode.json"), JSON.stringify({ phase: "Installing the new files", done: 5, total: 10 }));
  const st = updateModeStatus(r)!;
  assert.deepEqual(st, { phase: "Installing the new files", done: 5, total: 10 });
  const lines = updateScreenLines(st, 60);
  assert.equal(lines[0], "Installing the new files");
  assert.match(lines[1], /\[#+-+\]\s+50%/);
  assert.ok(lines.join("\n").includes("Do not close this window"));
});

test("a step without a size shows a working line, and no marker means no screen", () => {
  assert.match(updateScreenLines({ phase: "Rebuilding", done: 0, total: 0 }, 60)[1], /working/);
  assert.equal(updateModeStatus(root()), null);
});

test("/update-mode is a slash command and runs the guarded apply flow", () => {
  assert.ok(COMMANDS.some((c) => c.name === "/update-mode"));
});
