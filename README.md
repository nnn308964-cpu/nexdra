# Nexdra

> **Release channel: Alpha (public Alpha, version 0.15.0).** Nexdra is experimental software. Interfaces, file formats and
> behaviour may change between releases. Do not use it for work whose loss or exposure you cannot accept.
> See [ALPHA_RELEASE_NOTES.md](ALPHA_RELEASE_NOTES.md) for the verified capabilities and the known limitations.

Nexdra is a modular, event-driven, model-agnostic agent runtime. It lets a language model work on the files of one folder
(the *workspace*) through a small set of tools, while a permission engine, not the model, decides what may happen.

## Philosophy

- **The model proposes, the runtime decides.** Every tool call passes one authorisation engine. Default is deny.
- **Everything is explained and recorded.** Permission decisions carry a reason and a risk tier; changes to policy need a
  reason and are written to an audit log; file changes made by the agent can be viewed and rolled back.
- **Model-agnostic.** Providers are adapters behind one normalised interface; models can be discovered, ranked and switched.
- **No third-party dependencies.** Rust standard library, Python standard library, Node built-ins. The only optional
  external program is the system OpenSSL 3 command-line tool (see [DEPENDENCIES.md](DEPENDENCIES.md)).
- **Extend with data and small processes.** Skills, workflows and agent cards are plain files; tools and hooks are
  separate processes speaking a documented protocol.

## Key capabilities

| Area | Summary |
|---|---|
| Models | Gemini, OpenRouter, OpenAI-compatible endpoints, Anthropic, Groq, Ollama Cloud, Cloudflare Workers AI; model discovery, a capability-aware router, fallback, streaming |
| Agent loop | Plan-before-acting gate, step/deadline/token limits, context budgeting, retries, cancellation, sub-agent delegation |
| Permissions | Three modes per agent: **ACS** (scoped, temporary, revocable capabilities), **Traditional** (dynamic / ask / read) and **Hybrid**; rules with mandatory reasons; risk tiers GREEN/YELLOW/RED/CRITICAL |
| Tools | Read, write, shell, artifacts, memory, task/todo, discovery; extension tools over a documented process protocol; MCP adapter |
| Extensibility | Skills, workflows, agent cards, feature packages and local signed registries, hooks, extensions, MCP servers (`/mcp`, [guide](docs/CREATING_EXTENSIONS.md)), resources (RAL) |
| Updates | `nexdra update`: a git-like updater for the harness itself. Compares what was installed, what is on disk and what a GitHub repository (yours, if you fork) now contains; adds, changes and deletes system files only, never your own files; refuses to run if you changed a system file; update mode with a progress screen; backup, rollback and self-updating updater ([guide](docs/UPDATES.md)) |
| Interface | Full-screen workspace (default on a terminal) and a classic line interface; JSON-Lines machine interface (`nexdra-host`) |
| State | Checksummed event log, snapshots, conversations, rollback journal and diff viewer, memory, crash recovery tool |
| Platform | Portable and installed modes, Bootstrap and Bootloader scripts (POSIX shell), Termux-aware storage handling |

## Architecture at a glance

```mermaid
flowchart LR
  U[User terminal] --> CLI[TypeScript CLI / workspace]
  CLI -->|JSON Lines| H[nexdra-host (Rust)]
  H --> A[Agent loop]
  A -->|protocol v1| I[Intelligence module (Python)]
  I --> P[(Model providers)]
  A --> T[Tool executor]
  T --> PE{Permission engine}
  PE --> BT[Built-in tools]
  PE --> EX[Extensions / MCP]
  H --> S[(State: events, snapshots, memory)]
```

Details: [ARCHITECTURE.md](ARCHITECTURE.md).

## Verified platform compatibility

| Platform | Verification Status |
|---|---|
| Linux | Tested |
| Android 32-bit / Termux | Tested |
| Windows | Not Tested |
| macOS | Not Tested |

"Not Tested" does not mean incompatible; it means compatibility has not been verified for this release. The exact
environments and what each status rests on are in [TEST_REPORT.md](TEST_REPORT.md).

## System requirements

- Rust toolchain (the project is checked with 1.97.0; see `TESTED_RUST_VERSION`), edition 2021
- Python 3.10 or newer
- Node.js 22 or newer (native TypeScript type stripping)
- A POSIX shell (`sh`) for the Bootstrap/Bootloader; `openssl` 3 command-line tool only for encrypted waiting sub-agent
  conversations and signed registries
- A terminal, and an API key for at least one model provider (or a local OpenAI-compatible server)

## Installation

Full instructions, including Android/Termux: [docs/INSTALLATION.md](docs/INSTALLATION.md). In short:

```sh
unzip nexdra-0.15.0-alpha.zip && cd nexdra-0.15.0
sh START-NEXDRA-UNIX.sh        # or: sh nexdra   (builds on first use, then starts)
```

From a source checkout you can also build and install by hand:

```sh
cargo build --release -p nexdra-host
scripts/install.sh --prefix ~/.local
```

## First-time setup and quick start

```sh
cd /path/to/your/workspace
nexdra                      # opens the workspace; type / for the command menu
```

1. `/provider` — add a provider (the key is typed hidden and stored in an owner-only file, or referenced by an
   environment-variable name).
2. `/models` — list the provider's models and choose one.
3. Type a request, for example: `Read README.md and summarise it.`

Non-interactive:

```sh
nexdra run "add a unit test for parse()" --workspace . --permission-mode acs
```

## Documentation

| For users | For developers |
|---|---|
| [Installation](docs/INSTALLATION.md) · [User guide](docs/USER_GUIDE.md) · [Learning guide](docs/LEARNING_GUIDE.md) | [Architecture](ARCHITECTURE.md) · [Extending Nexdra](docs/EXTENDING_NEXDRA.md) · [MCP, skills, tools, hooks](docs/CREATING_EXTENSIONS.md) · [Updating](docs/UPDATES.md) · [Contributing](CONTRIBUTING.md) |
| [Commands](docs/COMMANDS.md) · [Modes](docs/MODES.md) · [Configuration](docs/CONFIGURATION.md) | [Decisions](DECISIONS.md) · [Contracts](docs/contracts/README.md) · [Coding standards](docs/development/CODING_STANDARDS.md) |
| [Features and status](docs/FEATURES.md) · [Troubleshooting](docs/TROUBLESHOOTING.md) | [Security model](SECURITY.md) · [Test report](TEST_REPORT.md) · [Roadmap](ROADMAP.md) |

## Current limitations

- Only Linux and Android 32-bit/Termux have been exercised; Windows and macOS have not been tested.
- Nexdra is not a sandbox. Approved commands and extensions run with your user's rights.
- Only some providers have been run against the live service by the maintainers; the others are tested against local
  mock servers. See [docs/FEATURES.md](docs/FEATURES.md).
- No adapters for external resources (mail, repositories, APIs) ship in this release.
- No installers or signed packages: the archive is unsigned.

The full list is in [ALPHA_RELEASE_NOTES.md](ALPHA_RELEASE_NOTES.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report security issues as described in [SECURITY.md](SECURITY.md).

## License

This project is licensed under the [GNU General Public License v3.0](LICENSE). See [NOTICE](NOTICE) for project and
repository attribution requirements.
