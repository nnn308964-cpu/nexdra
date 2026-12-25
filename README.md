# Nexdra

> **Alpha (the version is in the `VERSION` file).** Experimental software: interfaces, file formats and behaviour may change between releases.
> **No operating-system sandbox:** commands you approve run with your account's rights. Release archives are **not signed** (no signing key is
> published yet); verify them against `SHA256SUMS`. Known limitations: [ALPHA_RELEASE_NOTES.md](ALPHA_RELEASE_NOTES.md).
>
> **The only official repository is [github.com/nnn308964-cpu/nexdra](https://github.com/nnn308964-cpu/nexdra).** Copies, forks or archives
> from anywhere else are not official.

**An AI agent runtime that runs on Android/Termux as well as Linux, has no third-party dependencies, and lets a permission engine, not the
model, decide what may happen.**

If you run AI agents on your own machine or phone and worry that the agent could wreck your files, burn through your tokens or run commands
you never approved, that is why Nexdra is built the way it is.

```sh
curl -fsSLO https://raw.githubusercontent.com/nnn308964-cpu/nexdra/main/scripts/get-nexdra.sh
sh get-nexdra.sh        # downloads the newest release, checks its SHA-256 checksum, unpacks it; runs nothing
```

<!-- A screenshot or short recording of the workspace belongs here; none has been recorded yet. -->

## Problems it solves

Every answer below has a limit, and the limit is part of the answer.

| The problem you have | What Nexdra does | Its limit |
|---|---|---|
| [The agent may wreck your files](docs/problems/FILES.md) | `/diff` shows what the agent changed in the last request; `/rollback` undoes it | Covers the file-writing tool and, by copying the workspace before each command, shell commands; not secret-named, very large or excluded files, directories, permissions, or anything outside the workspace |
| [A model writes shell commands on your system](docs/problems/COMMANDS.md) | A permission engine that denies by default; ACS gives scoped, temporary, revocable capabilities; rules need reasons | No operating-system sandbox: approved commands run with your account's rights |
| [The context fills up and tokens run out](docs/problems/CONTEXT.md) | `/compact`, automatic compaction at 95% of the model's window, `/budget` and `/tokens` | Sizes are estimates (about four characters per token): there is no real tokenizer |
| [An update breaks your setup or needs heavy tools](docs/problems/UPDATES.md) | `nexdra update` changes system files only, never yours; backup and rollback; no third-party dependencies | The update archive is not signed |
| [A crash or a closed terminal loses the work](docs/problems/CRASHES.md) | Conversations resume; checksummed event log; `/recover` | An interrupted execution plan is not resumed after a crash |
| [Being tied to one model provider](docs/problems/PROVIDERS.md) | Several providers behind one interface; switching and fallback | Most providers are tested against a local mock server only |
| [A constrained device (a phone)](docs/problems/DEVICES.md) | Runs on Termux with no third-party dependencies | Windows and macOS are not tested |

The full list of features and the status of each (Implemented, Tested, Experimental...) is in [docs/FEATURES.md](docs/FEATURES.md).

## Philosophy

- **The model proposes, the runtime decides.** Every tool call passes one authorisation engine. Default is deny.
- **Everything is explained and recorded.** Permission decisions carry a reason and a risk tier; changes to policy need a
  reason and are written to an audit log; file changes made by the agent can be viewed and rolled back.
- **Model-agnostic.** Providers are adapters behind one normalised interface; models can be discovered, ranked and switched.
- **No third-party dependencies.** Rust standard library, Python standard library, Node built-ins. The only optional
  external program is the system OpenSSL 3 command-line tool (see [DEPENDENCIES.md](DEPENDENCIES.md)).
- **Extend with data and small processes.** Skills, workflows and agent cards are plain files; tools and hooks are
  separate processes speaking a documented protocol.

## Architecture at a glance

```mermaid
flowchart LR
  subgraph UX[User interface]
    U["User terminal"]
    CLI["TypeScript CLI / workspace"]
  end

  subgraph HOST[Host runtime]
    H["nexdra-host · Rust"]
    A["Agent loop"]
    T["Tool executor"]
  end

  subgraph INT[Intelligence and policy]
    I["Intelligence module · Python"]
    P["Model providers"]
    PE{"Permission engine"}
  end

  subgraph EXT[Tools and extensions]
    BT["Built-in tools"]
    EX["Extensions / MCP"]
  end

  S["State · events, snapshots, memory"]

  U --> CLI
  CLI -->|JSON Lines| H
  H --> A
  A -->|protocol v1| I
  I --> P
  A --> T
  T --> PE
  PE --> BT
  PE --> EX
  H --> S

  classDef interface fill:#172554,stroke:#60a5fa,color:#eff6ff,stroke-width:1px
  classDef runtime fill:#172b2b,stroke:#2dd4bf,color:#ecfeff,stroke-width:1px
  classDef intelligence fill:#312e81,stroke:#a78bfa,color:#f5f3ff,stroke-width:1px
  classDef tools fill:#3f2a14,stroke:#f59e0b,color:#fffbeb,stroke-width:1px
  classDef state fill:#3b1d3b,stroke:#f472b6,color:#fdf2f8,stroke-width:1px

  class U,CLI interface
  class H,A,T runtime
  class I,P,PE intelligence
  class BT,EX tools
  class S state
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

Full instructions, including Android/Termux: [docs/INSTALLATION.md](docs/INSTALLATION.md).

**From a GitHub release** (Linux and Termux; needs `curl` or `wget`, `sha256sum` and `tar`):

```sh
curl -fsSLO https://raw.githubusercontent.com/nnn308964-cpu/nexdra/main/scripts/get-nexdra.sh
sh get-nexdra.sh                 # or: sh get-nexdra.sh --version X.Y.Z --dir ~/nexdra
```

The script downloads the release archive and `SHA256SUMS` from this repository's Releases page, refuses the archive if its checksum does
not match, and unpacks it without running anything. Read the script before you run it; it is short. Then start Nexdra:

```sh
cd ~/nexdra-<version> && sh START-NEXDRA-UNIX.sh   # builds on first use, then starts
```

**How each kind of install is updated:** use the same `nexdra update` command (or `/update` inside Nexdra) for a release install,
portable copy, or Git checkout. The updater detects the installation and selects its snapshot or Git engine. Git updates require a clean
branch with a configured HTTPS upstream and use verified fast-forwards only; dirty, detached, or diverged checkouts are refused without
overwriting local work. See [docs/UPDATES.md](docs/UPDATES.md) for the full behavior and recovery commands.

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

On Termux, `pkg install git` (and `pkg install gh` for the third way). A clone is a Git checkout; the same `nexdra update` command routes it
through the Git engine (see [docs/UPDATES.md](docs/UPDATES.md)).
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
| [Installation](docs/INSTALLATION.md) · [User guide](docs/USER_GUIDE.md) · [Learning guide](docs/LEARNING_GUIDE.md) | [Architecture](ARCHITECTURE.md) · [Extending Nexdra](docs/EXTENDING_NEXDRA.md) · [MCP, skills, tools, hooks](docs/CREATING_EXTENSIONS.md) · [Updating](docs/UPDATES.md) · [Contributing](CONTRIBUTING.md) · [Rules for AI assistants](AGENTS.md) · [Developer handoff](docs/HANDOFF.md) |
| [Commands](docs/COMMANDS.md) · [Modes](docs/MODES.md) · [Configuration](docs/CONFIGURATION.md) | [Decisions](DECISIONS.md) · [Contracts](docs/contracts/README.md) · [Coding standards](docs/development/CODING_STANDARDS.md) |
| [Features and status](docs/FEATURES.md) · [Troubleshooting](docs/TROUBLESHOOTING.md) | [Security model](SECURITY.md) · [Test report](TEST_REPORT.md) · [Roadmap](ROADMAP.md) |

## Current limitations

- Only Linux and Android 32-bit/Termux have been exercised; Windows and macOS have not been tested (the updater and the command-line interface were run on Windows during development, which is not a platform verification).
- The most recent releases (0.15.x) were compiled for Linux and, as a compile check, for ARM by GitHub's automated checks; they were not run on an Android device by the maintainers. See [TEST_REPORT.md](TEST_REPORT.md) for exactly what was and was not run.
- Nexdra is not a sandbox. Approved commands and extensions run with your user's rights.
- Only some providers have been run against the live service by the maintainers; the others are tested against local
  mock servers. See [docs/FEATURES.md](docs/FEATURES.md).
- No adapters for external resources (mail, repositories, APIs) ship in this release.
- No signed packages: the release archive is unsigned; `get-nexdra.sh` verifies it against the published `SHA256SUMS` only.

The full list is in [ALPHA_RELEASE_NOTES.md](ALPHA_RELEASE_NOTES.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report security issues as described in [SECURITY.md](SECURITY.md).

## License

This project is licensed under the [GNU General Public License v3.0](LICENSE). See [NOTICE](NOTICE) for project and
repository attribution requirements.
