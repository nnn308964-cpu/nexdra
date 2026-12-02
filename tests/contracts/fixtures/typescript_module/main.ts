// Test fixture module (TypeScript). Includes deliberately misbehaving methods.
import { Module } from "../../../../protocols/sdk/typescript/nexdra_protocol.ts";

const m = new Module("fixture-typescript");
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

m.method("echo", (params) => params);
m.method("fail", () => {
  throw new Error("deliberate failure");
});
m.method("notify_then_reply", () => {
  m.notify("progress", { step: 1 });
  m.notify("progress", { step: 2 });
  return { done: true };
});
m.method("sleep", async (params) => {
  await sleep(Number(params["seconds"] ?? 1) * 1000);
  return {};
});
m.method("garbage", async () => {
  process.stdout.write("this is not json\n");
  await sleep(5000);
});
m.method("crash", () => process.exit(3));
m.method("huge", () => ({ blob: "x".repeat(2 * 1024 * 1024) }));
m.method("wrong_id", async () => {
  process.stdout.write('{"protocol_version":1,"kind":"response","id":"not-mine","result":{}}\n');
  await sleep(5000);
});
m.method("env", (params) => {
  const out: { [key: string]: boolean } = {};
  for (const name of (params["names"] as string[]) ?? []) out[name] = name in process.env;
  return out;
});

await m.serve();
