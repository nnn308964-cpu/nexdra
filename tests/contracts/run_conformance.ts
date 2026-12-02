// Checks the TypeScript SDK decoder against the shared conformance vectors.
import * as fs from "node:fs";
import * as path from "node:path";
import { decode, ProtocolError } from "../../protocols/sdk/typescript/nexdra_protocol.ts";

const file = path.join(import.meta.dirname, "..", "..", "protocols", "conformance", "messages.v1.jsonl");
let total = 0;
let failures = 0;
for (const line of fs.readFileSync(file, "utf8").split("\n")) {
  if (line.trim() === "") continue;
  const vec = JSON.parse(line) as { name: string; valid: boolean; raw: string };
  total++;
  let accepted: boolean;
  try {
    decode(vec.raw);
    accepted = true;
  } catch (e) {
    if (!(e instanceof ProtocolError)) throw e;
    accepted = false;
  }
  if (accepted !== vec.valid) {
    failures++;
    console.log(`MISMATCH: ${vec.name} expected valid=${vec.valid} got ${accepted}`);
  }
}
console.log(`typescript conformance: ${total} vectors, ${failures} mismatches`);
process.exit(failures ? 1 : 0);
