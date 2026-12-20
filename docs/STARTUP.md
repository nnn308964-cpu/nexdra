# Startup path (Roadmap Phase 1 and 2)

What a normal start does, in order, and what changed.

| Stage | What runs | Cost driver |
|---|---|---|
| Bootstrap | checks 22 files against `manifests/files.sha256` | 22 hashes, small |
| Environment | `doctor start` (node, python3, host present) | a few process launches |
| Build state | `bl_build_state`: platform, version, host checksum, source fingerprint | hashing the Rust/Python/TypeScript sources |
| Launch | runtime handed the terminal | the runtime's own startup |

## What changed

- **A normal start does not compile.** If a compiled host exists that runs, matches this platform and version and is the recorded file, it is launched. Build states `ok`, `unverified` and `changed` launch it. When sources changed, a note says so and names the commands: `build`, or `NEXDRA_AUTOBUILD=1` to rebuild at launch (the old behaviour).
- **Recovery states still build or recover.** `not-built`, `corrupted`, `incompatible` and `stale` never launch a bad binary.
- **Source fingerprints are hashed in one batch**, not one process per file, and once per command (a per-process cache that a build clears). The result is byte-identical to the old per-file definition. Paths with spaces or quotes fall back to the per-file loop.
- **Bug fixed:** the Rust source list left out `memory`, `state` and `workspace`, so changes there were never noticed.
- **Timing:** every start appends a numbers-only record to `startup-timing.jsonl` in the project state directory (last 200 kept). `--command startup-report` prints p50, p95 and max.

## Measured (this Linux x86_64 sandbox only)

Fingerprinting 308 Rust files: 506 ms per-file, 12 ms batch. That is one measurement of one part of the path.

**Not measured:** a real phone, Termux or ARM, and the runtime's own startup. The under-3-seconds target is therefore **not claimed as met**. Run `--command startup-report` on the device to get its numbers.
