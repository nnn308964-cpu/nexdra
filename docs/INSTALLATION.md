# Installation

Applies to Nexdra (Alpha). Only the procedures below are supported. Platform status: Linux and Android 32-bit/Termux
are reported tested; Windows and macOS are **Not Tested** (see [TEST_REPORT.md](../TEST_REPORT.md)).

## 1. Requirements

| Requirement | Needed for | Notes |
|---|---|---|
| POSIX `sh` | Bootstrap, Bootloader, `nexdra` launcher | Tested with `dash` and `bash` |
| Rust toolchain with `cargo` | Building `nexdra-host` | Checked with 1.97.0 (`TESTED_RUST_VERSION`); other versions work but may add clippy lints |
| Python 3.10+ | Model providers (intelligence module) | Standard library only |
| Node.js 22+ | Command-line interface (native TypeScript type stripping) | Older Node cannot run it |
| A SHA-256 tool (`sha256sum`, `shasum` or `openssl`) | Distribution verification | One of them |
| OpenSSL 3 command-line tool | *Optional*: encrypted waiting sub-agent conversations, signed registries | Termux: `pkg install openssl-tool` |
| `git` | *Optional*: the `worktree_*` tools | |
| A provider API key | Talking to a model | Or a local OpenAI-compatible server |

No Nexdra component downloads anything on its own. The one exception is the update command, which downloads only when you run it (see [UPDATES.md](UPDATES.md)). See [DEPENDENCIES.md](../DEPENDENCIES.md).

**Keeping it up to date:** `nexdra update check`, then `nexdra update apply`. Do not edit the installed system files (put your own files in `local/`); see [UPDATES.md](UPDATES.md) for the rule, forks and rollback.

## 2. Linux

### 2.1 Run from the package (portable or installed)

```sh
unzip nexdra-<version>-alpha.zip
cd nexdra-<version>
sh START-NEXDRA-UNIX.sh          # equivalent shorter form: sh nexdra
```

The first start asks whether to run **portable** (state stays with the package) or **installed** (a `nexdra` command is
created for your user). The first start also builds `nexdra-host` with `cargo` (several minutes). Useful Bootstrap options:

| Option | Effect |
|---|---|
| `--diagnose` | Print what was detected (platform, storage, mode, build state); change nothing |
| `--verify` | Verify every file against `manifests/files.sha256` |
| `--mode installed\|portable` | Approve the mode without a prompt (needed when not interactive) |
| `--no-prompt` | Never ask anything |
| `--quiet` | Hide progress notes (also `NEXDRA_QUIET=1`) |
| `--lang en\|ar` | Interface language (also `NEXDRA_LANG`) |
| `--command CMD` | Bootloader command: `start` (default), `menu`, `doctor`, `status`, `build`, `test`, `instances`, `stop`, `drain`, `resume`, `maintenance`, `maintenance-exit`, `attach`, `recovery`, `restore`, `lkg`, `version` |
| `--repair`, `--uninstall-launcher`, `--add-path` | Manage the global command |

### 2.2 Install from a source tree

```sh
cd nexdra-<version>
scripts/install.sh --prefix ~/.local         # builds, then copies to PREFIX/bin and PREFIX/share/nexdra
export PATH="$HOME/.local/bin:$PATH"         # if it is not already on PATH
nexdra-host version
```

`scripts/install.sh --no-build` installs an existing release build. Running directly from the folder without installing also
works: `node interfaces/cli_typescript/nexdra.ts`.

### 2.3 Build only

```sh
cargo build --release -p nexdra-host
```

## 3. Android with Termux (32-bit)

Install the tools in Termux:

```sh
pkg update
pkg install rust python nodejs git openssl-tool
```

If `node` reports a missing library such as `libicui18n.so.<n>`, run `pkg upgrade` (Termux's Node and its libraries are out of
step; this is not a Nexdra fault).

### 3.1 Where to unpack

Android's shared storage (`/sdcard`, `/storage/emulated/0`, `~/storage/...`) is mounted *noexec*, has no `chmod`, no symlinks
and no file locks. Prefer unpacking into Termux's private home:

```sh
cd ~ && unzip /sdcard/Download/nexdra-<version>-alpha.zip && cd nexdra-<version>
sh nexdra
```

If you do start it from shared storage, Nexdra detects the limited location and:

- builds into `$HOME/.nexdra/build/<project-id>` instead of the package folder;
- keeps chats, memory and state in your home directory and warns that portable state on shared storage is skipped;
- recommends **installed** mode ("Install on this device"); afterwards plain `nexdra` works (the command is created in
  `$PREFIX/bin`).

`sh nexdra --diagnose` shows `location` (normal, or limited with the reason) and `dist-storage` (`internal` or `shared storage
(limited)`).

Notes:

- The archive unpacks into a folder named `nexdra-<version>`. If you extract into a folder that already has that name you get
  `nexdra-<version>/nexdra-<version>`; `cd` into the inner one that contains `START-NEXDRA-UNIX.sh`.
- Before installation no bare `nexdra` command exists; use `sh nexdra` from the package folder.
- Compiling on a phone is slow. Stop and resume is safe; the Bootloader records the build state.
- `NEXDRA_QUIET=1` hides progress notes; `touch ~/.hushlogin` hides Termux's own login banner (Nexdra never edits your Termux
  configuration). `NEXDRA_INPUT_DEBUG=1` records input categories only (never typed text) to `<config>/logs/input-debug.log`.
- Shell commands run by the agent get a minimal environment (see [SECURITY.md](../SECURITY.md)).

## 4. Windows and macOS (Not Tested)

`START-NEXDRA-WINDOWS.cmd`, `START-NEXDRA-WINDOWS.ps1` and `START-NEXDRA-BASH.sh` are included, but this release has **not**
been tested on Windows or macOS. That does not mean they fail; it means nothing is claimed. Reports are welcome.

## 5. First-run setup

```sh
cd /path/to/your/workspace
nexdra                    # type / for the command menu
```

1. `/provider` — choose the provider type, a name, and provide the key (hidden input) or an environment-variable name.
2. `/models` — pick a model (or `/model provider/id`).
3. Optional: `/permission` (default for new agents is `acs`), `/mode`, `/rules`.

Non-interactive equivalent:

```sh
echo "$KEY" | nexdra provider add --name gem --kind gemini --key-stdin
nexdra models --provider gem
nexdra model select --provider gem --model gemini-2.5-flash
```

## 6. Verifying the installation

```sh
nexdra version                          # prints the version of the VERSION file
sh START-NEXDRA-UNIX.sh --verify        # [OK] every listed file matches manifests/files.sha256
sh START-NEXDRA-UNIX.sh --diagnose      # detected platform, storage, build state
sh START-NEXDRA-UNIX.sh --command status   # build-state: ok after a successful build
python3 scripts/sbom.py --check         # confirms there are still no third-party dependencies
scripts/check.sh                        # full automated suite (slow; needs cargo, python3, node)
```

`build-state` values: `not-built`, `corrupted`, `incompatible`, `stale`, `changed`, `unverified`, `ok`. See
[TROUBLESHOOTING.md](TROUBLESHOOTING.md).

## 7. Common installation problems

See [TROUBLESHOOTING.md](TROUBLESHOOTING.md): `BOOT-005` damaged distribution, `Permission denied` on shared storage, missing
Node libraries, Node older than 22, missing `cargo`.

## 8. Uninstallation

- Source installation: `scripts/install.sh --uninstall --prefix ~/.local` (removes the program and commands; your settings,
  keys and conversations are not touched).
- Bootstrap-created command: `sh START-NEXDRA-UNIX.sh --uninstall-launcher` (removes only a command Nexdra created).
- User data: configuration (`~/.config/nexdra`, contains keys), state (`./.nexdra` or `~/.nexdra`), the Bootstrap's state
  directory (`~/.local/state/nexdra`) and build output (`~/.nexdra/build/`). Delete them by hand if you want them gone.
