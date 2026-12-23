import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { COMMANDS } from "../repl.ts";
import { extensionsCommand, mcpCommand, skillsCommand, addArgs } from "../extmgr.ts";

function rig() {
  process.env.NEXDRA_CONFIG_DIR = mkdtempSync(join(tmpdir(), "nx-ext-"));
  const said: string[] = [];
  return { dir: process.env.NEXDRA_CONFIG_DIR, said, say: (t: string) => said.push(t) };
}

test("the new commands are in the menu", () => {
  for (const c of ["/mcp", "/extensions", "/skills"]) assert.ok(COMMANDS.some((x) => x.name === c), c);
});

test("/mcp suggest finds GitHub for a pull-request task and says when nothing fits", () => {
  const { say, said } = rig();
  mcpCommand(say, "suggest review my github pull requests");
  assert.match(said[0], /github/);
  assert.match(said[0], /GITHUB_PERSONAL_ACCESS_TOKEN/);
  said.length = 0;
  mcpCommand(say, "suggest xyzzy plugh");
  assert.match(said[0], /Nothing in the catalog fits/);
});

test("/mcp add writes only a manifest with the variable NAME, never a value, and /mcp list shows what is missing", () => {
  const { dir, say, said } = rig();
  process.env.GITHUB_PERSONAL_ACCESS_TOKEN = "";
  delete process.env.GITHUB_PERSONAL_ACCESS_TOKEN;
  mcpCommand(say, "add github");
  assert.match(said[0], /Configured "github"/);
  const manifest = JSON.parse(readFileSync(join(dir, "extensions", "github", "extension.json"), "utf8"));
  assert.equal(manifest.type, "mcp");
  assert.deepEqual(manifest.mcp.env, ["GITHUB_PERSONAL_ACCESS_TOKEN"]);
  assert.ok(!JSON.stringify(manifest).includes("ghp_"));
  said.length = 0;
  mcpCommand(say, "list");
  assert.match(said[0], /NEEDS environment variable\(s\): GITHUB_PERSONAL_ACCESS_TOKEN/);
  said.length = 0;
  mcpCommand(say, "add github");
  assert.match(said[0], /already installed/);
  mcpCommand(say, "remove github");
  assert.ok(!existsSync(join(dir, "extensions", "github")));
});

test("a server that needs a folder asks for it, and gets it as key=value", () => {
  const { say, said } = rig();
  mcpCommand(say, "add filesystem");
  assert.match(said[0], /needs --param dir=/);
  assert.deepEqual(addArgs(["filesystem", "dir=C:/work"]), ["add", "filesystem", "--param", "dir=C:/work"]);
  said.length = 0;
  mcpCommand(say, "add filesystem dir=C:/work");
  assert.match(said[0], /Configured "filesystem"/);
});

test("/mcp new creates a runnable server project", () => {
  const { dir, say, said } = rig();
  mcpCommand(say, "new weather lookups of the weather");
  assert.match(said[0], /Created "weather"/);
  assert.ok(existsSync(join(dir, "extensions", "weather", "server.py")));
  const m = JSON.parse(readFileSync(join(dir, "extensions", "weather", "extension.json"), "utf8"));
  assert.deepEqual(m.permissions, ["READ"]);
  said.length = 0;
  mcpCommand(say, "new Bad/Name x");
  assert.match(said[0], /error/);
});

test("/skills new creates a skill and /extensions lists everything; apps lists the device read-only", () => {
  const { dir, say, said } = rig();
  skillsCommand(say, "new release-notes How to write release notes -- Write short notes.");
  assert.ok(existsSync(join(dir, "skills", "release-notes", "SKILL.md")));
  said.length = 0;
  extensionsCommand(say, "");
  assert.match(said[0], /Skills \(1\)/);
  assert.match(said[0], /release-notes/);
  said.length = 0;
  extensionsCommand(say, "apps");
  assert.match(said[0], /application\(s\) \(method: /);
});

test("/mcp add-url saves the address and only the token's variable NAME, refuses an unsafe address without writing, and /mcp list shows the address", () => {
  const { dir, say, said } = rig();
  delete process.env.MY_REMOTE_TOKEN;
  mcpCommand(say, "add-url remote https://mcp.example.com/mcp bearer=MY_REMOTE_TOKEN");
  assert.match(said[0], /Configured "remote" at https:\/\/mcp\.example\.com\/mcp/);
  assert.match(said[0], /set MY_REMOTE_TOKEN/);
  const manifest = JSON.parse(readFileSync(join(dir, "extensions", "remote", "extension.json"), "utf8"));
  assert.equal(manifest.mcp.url, "https://mcp.example.com/mcp");
  assert.equal(manifest.mcp.bearer_env, "MY_REMOTE_TOKEN");
  said.length = 0;
  mcpCommand(say, "add-url bad http://example.com/mcp");
  assert.match(said[0], /error: .*https/);
  assert.equal(existsSync(join(dir, "extensions", "bad")), false, "nothing was written");
  said.length = 0;
  mcpCommand(say, "add-url bad2 https://user:pw@example.com/mcp");
  assert.match(said[0], /error: .*user name or password/);
  said.length = 0;
  mcpCommand(say, "list");
  assert.match(said[0], /remote/);
  assert.match(said[0], /NEEDS environment variable\(s\): MY_REMOTE_TOKEN/);
});

test("/mcp fetch-catalog refuses an unchecked catalog and an unsafe address before any download, and drop-catalog says when there is nothing to drop", () => {
  const { say, said } = rig();
  mcpCommand(say, "fetch-catalog team https://catalog.example.com/c.json");
  assert.match(said[0], /error: .*--sha256/);
  said.length = 0;
  mcpCommand(say, "fetch-catalog team http://catalog.example.com/c.json sha256=" + "a".repeat(64));
  assert.match(said[0], /error: .*https/);
  said.length = 0;
  mcpCommand(say, "drop-catalog team");
  assert.match(said[0], /error: no downloaded catalog/);
  said.length = 0;
  mcpCommand(say, "fetch-catalog team");
  assert.match(said[0], /Usage: \/mcp fetch-catalog/);
});
