# Nexdra

> **Release channel: Alpha (public Alpha; the version is in the `VERSION` file).** Nexdra is experimental software. Interfaces, file formats and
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
| Updates | `nexdra update`: a git-like updater for the harness itself. Compares what was installed, what is on disk and what a GitHub repository (yours, if you fork) now contains; adds, changes and deletes system files only, never your own files; refuses to run if you changed a system file; update mode with a progress screen; backup, rollback and self-updating updater; when GitHub rate-limits requests it tells you how long to wait and sends nothing until then ([guide](docs/UPDATES.md)) |
| Context | Token budgeting per request; `/compact` shrinks a long conversation (the model writes the summary in one separate request; a mechanical summary is the fallback) and Nexdra does it by itself at 95% of the selected model's context window (adjustable with `/compact auto`) |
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
unzip nexdra-<version>.zip && cd nexdra-<version>
sh START-NEXDRA-UNIX.sh        # or: sh nexdra   (builds on first use, then starts)
```

### Getting the source

There are three ways to clone the repository. They download exactly the same files; they differ in how you **authenticate**, which
matters only when you push, use a private fork, or sit behind a restrictive network.

```sh
git clone https://github.com/nnn308964-cpu/nexdra.git        # 1. HTTPS
git clone git@github.com:nnn308964-cpu/nexdra.git           # 2. SSH
gh repo clone nnn308964-cpu/nexdra                           # 3. GitHub CLI
```

| | HTTPS | SSH | `gh repo clone` |
|---|---|---|---|
| What you need | Only `git` | `git` and an SSH key added to your GitHub account | The GitHub CLI (`gh`), signed in with `gh auth login` |
| Reading this public repository | Works with no account or setup | Needs the SSH key set up first, even to read | Needs `gh auth login` first (it asks GitHub about the repository before cloning) |
| Pushing | Asks for your username and a **personal access token** (not your password); a credential manager can remember it | Uses the key; no password or token prompts afterwards | Uses the protocol `gh` is configured for (HTTPS by default) and its stored login |
| Network | Port 443, passes almost every firewall and proxy | Port 22, blocked on some networks and hotspots | Same as the protocol it uses |
| Forks | You add `upstream` yourself | You add `upstream` yourself | If you clone **your fork**, it sets `upstream` for you |
| Best for | Trying Nexdra, CI, read-only use, Termux without keys | Contributors who push often | Contributors who already use `gh` (pull requests, issues) |

On Termux, `pkg install git` (and `pkg install gh` for the third way). **A clone is a git checkout, so you update it with `git pull`**; the
built-in updater (`nexdra update`) is for installs from the zip and refuses to touch a git checkout (see [docs/UPDATES.md](docs/UPDATES.md)).
Do not edit system files in a copy you want to keep updated; make changes in your own fork and follow it with
`nexdra update source set yourname/nexdra`.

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
| [Installation](docs/INSTALLATION.md) · [User guide](docs/USER_GUIDE.md) · [Learning guide](docs/LEARNING_GUIDE.md) | [Architecture](ARCHITECTURE.md) · [Extending Nexdra](docs/EXTENDING_NEXDRA.md) · [MCP, skills, tools, hooks](docs/CREATING_EXTENSIONS.md) · [Updating](docs/UPDATES.md) · [Contributing](CONTRIBUTING.md) · [Rules for AI assistants](AGENTS.md) |
| [Commands](docs/COMMANDS.md) · [Modes](docs/MODES.md) · [Configuration](docs/CONFIGURATION.md) | [Decisions](DECISIONS.md) · [Contracts](docs/contracts/README.md) · [Coding standards](docs/development/CODING_STANDARDS.md) |
| [Features and status](docs/FEATURES.md) · [Troubleshooting](docs/TROUBLESHOOTING.md) | [Security model](SECURITY.md) · [Test report](TEST_REPORT.md) · [Roadmap](ROADMAP.md) |

## Current limitations

- Only Linux and Android 32-bit/Termux have been exercised; Windows and macOS have not been tested (the updater and the command-line interface were run on Windows during development, which is not a platform verification).
- The most recent releases (0.15.x) were compiled for Linux and, as a compile check, for ARM by GitHub's automated checks; they were not run on an Android device by the maintainers. See [TEST_REPORT.md](TEST_REPORT.md) for exactly what was and was not run.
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
