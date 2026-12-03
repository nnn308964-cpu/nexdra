# Contributing to Nexdra

Nexdra is an Alpha. Do not edit system files in an installed copy if you want updates; develop in a clone or fork (see [docs/UPDATES.md](docs/UPDATES.md)). Contributions of any kind are welcome, subject to the project rules and the owner's review.
Read [ARCHITECTURE.md](ARCHITECTURE.md) and [docs/development/CODING_STANDARDS.md](docs/development/CODING_STANDARDS.md) first.
See [PROJECT_RULES.md](PROJECT_RULES.md), [GOVERNANCE.md](GOVERNANCE.md), and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)
before contributing. Do not report security issues in public Issues; use the private process in [SECURITY.md](SECURITY.md).

## Development setup

Requirements: Rust (see `TESTED_RUST_VERSION`), Python 3.10+, Node.js 22+, a POSIX shell, `bash`; `dash` is used by some tests
when present. There are no third-party packages to install. [docs/INSTALLATION.md](docs/INSTALLATION.md) lists everything.

```sh
cargo build --workspace
cargo test --workspace
```

## Repository layout

| Path | Contents |
|---|---|
| `kernel/`, `runtime/`, `orchestration/`, `capabilities/`, `memory/`, `host/` | Rust crates (library code and the `nexdra-host` binary) |
| `intelligence/` | Python model-provider module (standard library only) |
| `interfaces/cli_typescript/` | TypeScript CLI and full-screen workspace |
| `bootstrap/`, `bootloader/`, `rescue/` | POSIX shell start-up, build and recovery scripts |
| `protocols/` | Protocol definitions and SDKs |
| `tests/`, `scripts/` | Conformance tests; check, audit and release scripts |
| `docs/` | Documentation |

## Workflow

1. Create a feature branch or work from a fork, then open a Pull Request against `main`. All types of changes are accepted
   if they pass the tests and the owner's review.
2. Add or update tests. Every security or state-transition rule needs a negative test. Do not weaken or delete a test to make
   it pass.
3. Do not add third-party code or dependencies. The project uses its own code and the standard libraries described in the README.
4. Keep data formats backward compatible, or bump the version of the contract and add a migration.
5. Update the documentation that your change makes wrong (commands in `docs/COMMANDS.md`, statuses in `docs/FEATURES.md`,
   an entry in `CHANGELOG.md`).
6. Regenerate the file manifest after editing any file: `sh scripts/gen_manifests.sh .`, and the design tokens if you touched
   them: `python3 scripts/gen_tokens.py`.
7. Run the full gate: `bash scripts/check.sh`. It runs formatting, build, tests of all languages, clippy (warnings denied),
   conformance, bootstrap/bootloader tests, the project audit and version consistency. It takes many minutes. A missing tool
   is reported as a failure, not skipped.

## Standards

- Rust formatted with `cargo fmt` and free of clippy warnings; platform-specific code only in `platform.rs`.
- One authoritative implementation per responsibility across Rust, Python and TypeScript.
- Shell scripts must work in POSIX `sh` (tested with `dash` and `bash`).
- Documentation must describe what the code actually does. Label unverified behaviour as unverified; never document planned
  features as available. Use the status words in [docs/FEATURES.md](docs/FEATURES.md).
- The authoritative version is the `VERSION` file; `python3 scripts/release_check.py` checks the rest.

## Review criteria

A change is accepted when it is correct, minimal, tested (with the commands you ran and their results in the description),
keeps `scripts/check.sh` green, does not widen what a tool or extension may do, and does not include secrets, personal paths
or generated build output.

## Review and license

The owner is the sole reviewer and final merger. The `main` branch is protected; contributors must use Pull Requests,
while the owner may bypass protection when necessary. Required CI checks must be green, review conversations must be resolved,
and the owner must approve before merging. Pull Requests should use squash merging and include a clear description, reason,
successful tests, updated documentation when needed, and no secrets, private data or temporary build output.

The project is licensed under [GPLv3](LICENSE). Contributions merged into Nexdra become part of the project under GPLv3.
When copying or deriving from Nexdra, retain the name **nexdra** and link to
<https://github.com/nnn308964-cpu/nexdra>.

See [RELEASE.md](RELEASE.md) for versioning, tags, pre-releases, and maintenance branches.

## Using an AI assistant

If you use an AI coding assistant, point it at [AGENTS.md](AGENTS.md) first. Its version rules (one source of truth, no "current version" in documents, every test result naming its release and environment) are checked by `python3 scripts/release_check.py --audit` and by `scripts/check.sh`.
