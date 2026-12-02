import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { cancelLine, parseInbound, requestLine } from "../protocolv2.ts";

const golden = JSON.parse(readFileSync(new URL("../../../runtime/request_manager/tests/fixtures/protocol_v2.golden.json", import.meta.url), "utf8"));

test("every golden case agrees with the Rust and Python parsers", () => {
  assert.ok(golden.cases.length >= 15);
  for (const c of golden.cases) {
    if (c.error) assert.throws(() => parseInbound(c.line), undefined, c.line);
    else assert.deepEqual(parseInbound(c.line), c.ok, c.line);
  }
});

test("lines the client writes are accepted by the parser", () => {
  assert.deepEqual(parseInbound(requestLine("ureq_0007", ["--prompt", "x"])), { type: "request", id: "ureq_0007", args: ["--prompt", "x"] });
  assert.deepEqual(parseInbound(cancelLine("ureq_0007")), { type: "cancel", target_id: "ureq_0007" });
});
