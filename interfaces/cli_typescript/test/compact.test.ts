import { test } from "node:test";
import assert from "node:assert/strict";
import { autoCommand, compactNow, compactPolicy, DEFAULT_PERCENT, FALLBACK_TOKENS } from "../compact.ts";
import type { HostReply } from "../host.ts";

const reply = (line: Record<string, unknown>): HostReply => ({ ok: true, line, error: "" });

test("the rule: 95% by default, the saved choice, environment overrides, and off", () => {
  assert.deepEqual(compactPolicy({}), { percent: DEFAULT_PERCENT });
  assert.equal(DEFAULT_PERCENT, 95);
  assert.deepEqual(compactPolicy({}, 80), { percent: 80 });
  assert.equal(compactPolicy({}, 0), null);
  assert.deepEqual(compactPolicy({ NEXDRA_COMPACT_PERCENT: "90" }, 80), { percent: 90 });
  assert.equal(compactPolicy({ NEXDRA_COMPACT_PERCENT: "0" }, 80), null);
  assert.deepEqual(compactPolicy({ NEXDRA_COMPACT_AT_TOKENS: "50000", NEXDRA_COMPACT_PERCENT: "90" }), { percent: 0, tokens: 50000 });
  assert.deepEqual(compactPolicy({ NEXDRA_COMPACT_AT_TOKENS: "10" }), { percent: 0, tokens: 2000 });
  assert.equal(compactPolicy({ NEXDRA_COMPACT_AT_TOKENS: "0" }), null);
  assert.deepEqual(compactPolicy({ NEXDRA_COMPACT_AT_TOKENS: "lots", NEXDRA_COMPACT_PERCENT: "150" }), { percent: 100 });
});

test("/compact asks the host without a limit and reports the sizes", async () => {
  let seen: string[] = [];
  const msg = await compactNow({ resume: "s1" }, (a) => ((seen = a), reply({ compacted: true, tokens_before: 20000, tokens_after: 3000, exchanges_summarized: 7 })), true, {});
  assert.ok(!seen.includes("--if-over") && !seen.includes("--percent"));
  assert.deepEqual(seen.slice(0, 3), ["compact", "--resume", "s1"]);
  assert.match(String(msg), /20,000 -> 3,000 tokens/);
  assert.match(String(msg), /7 older exchange/);
});

test("automatic: 95% of the model's window is asked of the host, with the config and state, and the line names the limit", async () => {
  let seen: string[] = [];
  const msg = await compactNow({ resume: "s1", state: "/st", config: "/cf" }, (a) => ((seen = a), reply({ compacted: true, tokens_before: 122000, tokens_after: 9000, exchanges_summarized: 30, limit_tokens: 121600, window_tokens: 128000 })), false, {});
  assert.equal(seen[seen.indexOf("--percent") + 1], "95");
  assert.equal(seen[seen.indexOf("--fallback") + 1], String(FALLBACK_TOKENS));
  assert.deepEqual(seen.slice(-4), ["--state", "/st", "--config", "/cf"]);
  assert.match(String(msg), /121,600 tokens, the limit set for a 128,000-token window/);
});

test("automatic: the saved percent is used, an absolute limit wins, and off means no host call at all", async () => {
  let seen: string[] = [];
  const call = (a: string[]) => ((seen = a), reply({ compacted: false, reason: "below the limit", tokens_before: 100 }));
  assert.equal(await compactNow({ resume: "s1", prefs: { compact: 80 } }, call, false, {}), null);
  assert.equal(seen[seen.indexOf("--percent") + 1], "80");
  assert.equal(await compactNow({ resume: "s1" }, call, false, { NEXDRA_COMPACT_AT_TOKENS: "30000" }), null);
  assert.equal(seen[seen.indexOf("--if-over") + 1], "30000");
  assert.ok(!seen.includes("--percent"));
  seen = [];
  assert.equal(await compactNow({ resume: "s1", prefs: { compact: 0 } }, call, false, {}), null);
  assert.deepEqual(seen, []);
});

test("/compact auto shows, sets, turns off and on, and rejects nonsense", () => {
  assert.match(autoCommand("", {}, undefined).text, /95% of the selected model's context window/);
  assert.equal(autoCommand("90", {}).set, 90);
  assert.equal(autoCommand("90%", {}).set, 90);
  assert.equal(autoCommand("off", {}).set, 0);
  assert.match(autoCommand("off", {}).text, /off/);
  assert.equal(autoCommand("on", {}).set, 95);
  assert.equal(autoCommand("150", {}).set, undefined);
  assert.match(autoCommand("abc", {}).text, /Usage/);
  assert.match(autoCommand("70", { NEXDRA_COMPACT_PERCENT: "90" }).text, /environment variable is set/);
});

test("no conversation yet, and failures: the command says so, the automatic path never gets in the way", async () => {
  const bad = (): HostReply => ({ ok: false, line: null, error: "boom" });
  assert.match(String(await compactNow({}, bad, true, {})), /no conversation/i);
  assert.equal(await compactNow({}, bad, false, {}), null);
  assert.match(String(await compactNow({ resume: "s1" }, bad, true, {})), /Could not compact: boom/);
  assert.equal(await compactNow({ resume: "s1" }, bad, false, {}), null);
});

test("/compact when nothing can be compacted says why", async () => {
  const m = await compactNow({ resume: "s1" }, () => reply({ compacted: false, reason: "nothing older than the recent exchanges can be made smaller", tokens_before: 900 }), true, {});
  assert.match(String(m), /Nothing to compact: nothing older/);
});

test("the summary is requested from the model, the conversation continues from the new session, and the line says how it was made", async () => {
  let seen: string[] = [];
  let resumed = "";
  const msg = await compactNow(
    { resume: "s1", setResume: (id) => (resumed = id) },
    async (a) => ((seen = a), reply({ compacted: true, method: "model", session_id: "s2", tokens_before: 20000, tokens_after: 3000, exchanges_summarized: 7 })),
    true,
    {},
  );
  assert.ok(seen.includes("--summarize"));
  assert.equal(resumed, "s2");
  assert.match(String(msg), /summarized by the model in a separate request/);
});

test("when the model could not write the summary the line says the mechanical one was used, and why", async () => {
  const msg = await compactNow({ resume: "s1" }, () => reply({ compacted: true, method: "mechanical", fallback_reason: "the summarising request ended with outcome 'model_failed'", tokens_before: 9000, tokens_after: 4000, exchanges_summarized: 3 }), false, {});
  assert.match(String(msg), /summarized mechanically because the model could not do it \(the summarising request ended with outcome 'model_failed'\)/);
});

test("a compaction that keeps the same session does not change where the conversation continues", async () => {
  let resumed = "unchanged";
  await compactNow({ resume: "s1", setResume: (id) => (resumed = id) }, () => reply({ compacted: true, method: "mechanical", tokens_before: 9000, tokens_after: 4000, exchanges_summarized: 3 }), true, {});
  assert.equal(resumed, "unchanged");
});
