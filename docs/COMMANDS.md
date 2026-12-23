# Command reference

Nexdra has three command surfaces:

1. the **`nexdra` command line** (TypeScript CLI) — section 1;
2. **slash commands** typed inside the interactive interface — section 2;
3. the lower-level **`nexdra-host`** machine interface, and the Bootstrap/Bootloader scripts — sections 3 and 4.

`nexdra help` prints the authoritative usage text of your build. Output conventions: commands print readable text (tables, `key: value` lines, a short follow-up hint) and never
raw JSON on their own; machine-readable JSON only with an explicit `--json`; errors use the layout `error: <what> [CODE]` with optional `why:` and `next:` lines and exit non-zero.

## 1. `nexdra` command line

### Starting

| Command | Purpose |
|---|---|
| `nexdra` | Interactive mode. Opens the full-screen workspace on a terminal that supports it, otherwise the classic interface. Needs a terminal |
| `nexdra ui` | Force the full-screen workspace (falls back to the classic interface, with the reason, when the terminal cannot support it) |
| `nexdra classic` / `nexdra --classic` | The classic line interface. Also `NEXDRA_UI=0` or `NEXDRA_CLASSIC=1` |
| `nexdra version` | Print the version (source: the `VERSION` file) |
| `nexdra update status\|check\|retry\|diff\|apply\|rollback\|recover\|cleanup\|verify\|restore\|source\|detach\|attach\|protect\|history` | Update the harness from GitHub (system files only; your files are never touched). `update cleanup --dry-run` previews safe cache and backup pruning; `update source set owner/name` follows your own fork. Full guide: [UPDATES.md](UPDATES.md) |
| `nexdra help` | Usage text |

Global flags: `--developer` (add engine lines to the output; same as `NEXDRA_VIEW=developer`) and `--standard`.

### `nexdra run <prompt>`

One non-interactive request.

```
nexdra run <prompt> [--permission-mode acs|traditional|hybrid] [--agent NAME]
           [--mode dynamic|ask|read] [--allow READ,WRITE,...] [--workspace DIR] [--state DIR] [--session ID]
           [--max-steps N] [--deadline SECONDS] [--extensions DIR] [--skills DIR] [--agents DIR]
           [--resume SESSION] [--providers FILE] [--register provider/model] [--config DIR]
           [--no-stream] [--no-plan] [--all-tools] [--yes] [--json] [--developer]
           [--context-tokens N] [--no-model-ranking] [--no-model-assist]
```

| Option | Meaning |
|---|---|
| `--permission-mode` | Pin the permission mode for this run only ([MODES.md](MODES.md)) |
| `--mode`, `--allow` | Traditional mode and allowed categories (apply to `traditional` and `hybrid`) |
| `--workspace DIR` | The folder the agent works in (default: current directory) |
| `--state DIR` | State directory (default `./.nexdra`) |
| `--resume SESSION` | Continue the conversation of an earlier session |
| `--no-plan` | Remove the rule that a plan must be submitted before changes. Only for a model you trust |
| `--all-tools` | Offer every tool up front instead of discovery |
| `--no-stream` | The reply arrives all at once |
| `--yes` | Approve every approval request automatically. **Unsafe.** Without a terminal, requests are otherwise declined |
| `--delegate READ,WRITE,DELETE,EXECUTE` | (with `run`) Categories the person delegates for this run: approvals for them inside the workspace are given automatically and logged in `delegation-audit.jsonl`. Network, installs, secrets and administration cannot be delegated and always ask |
| `--allow-system-edit` | (with `run`) Lets the agent change Nexdra's own system files for this run. Without it they can be read but not written, deleted or added to; only the person can pass it (NEXDRA_ALLOW_SYSTEM_EDIT=1 does the same) |
| `--json` | Machine-readable JSON Lines output ([contracts](contracts/README.md)); never uses the workspace |
| `--no-model-ranking` | Do not ask the model to order capability search results. Ranking is **on by default** since 0.16.0 (one short call per new search, at most 20; a failed or slow answer keeps the deterministic order). Also `NEXDRA_MODEL_RANKING=0`. `--model-ranking` is still accepted and forces it on |
| `--no-model-assist` | Turn off both model assists: ranking and the model-backed understanding of requests (also `NEXDRA_MODEL_ASSIST=0`). See [CONFIGURATION.md](CONFIGURATION.md) |

Exit status: 0 only when the outcome is `completed`; 3 otherwise; 1 for usage or startup errors.

```sh
nexdra run "summarise README.md" --workspace . --allow READ
nexdra run "add a test for parse()" --permission-mode acs --json
```

### Providers and models

| Command | Purpose |
|---|---|
| `nexdra provider add --name N --kind gemini\|openrouter\|openai\|anthropic\|groq\|ollama-cloud\|cloudflare\|custom [--account-id ID] [--base-url URL] [--key-env VAR \| --key-stdin] [--config DIR]` | Add a provider. `--account-id` is for Cloudflare. `--key-env` stores only a variable name; `--key-stdin` reads the key from standard input |
| `nexdra provider list` / `remove --name N` | List or remove providers (removing also deletes its stored key) |
| `nexdra models --provider N [--cached]` | Discover the models a provider offers |
| `nexdra model select --provider N --model ID [--no-tools]` | Select the model; `--no-tools` marks one that cannot use tools |
| `nexdra model show` | Show the selection |
| `nexdra network [show]` / `set KEY VALUE` / `reset` | Timeouts, retries and continuation (`network.json`). Keys: `idle_timeout_s` (5–600), `total_factor` (1–60), `max_stream_s` (30–3600), `retries_same` (0–5), `continue_min_chars` (50–100000), `status_after_s` (1–60), `stream_fallback`, `partial_continue` (true/false) |
| `nexdra limits [show]` / `set KEY VALUE` / `reset` | Request limits (`limits.json`): how many model requests may run per minute and at once, overall and per provider; nothing is limited until you set a limit. Keys: `max_wait_s` (0–3600), `global.requests_per_minute` (1–100000), `global.max_concurrent` (1–1000), `provider.NAME.requests_per_minute`, `provider.NAME.max_concurrent`; the value `off` removes a limit. See [CONFIGURATION.md](CONFIGURATION.md) §3a |
| `nexdra doctor [--config DIR] [--state DIR]` | Read-only health check of the running system, with the command that fixes each problem: state directory writable, size and retention, credential-like text in saved conversations, providers (key available, endpoint usable, plain-http-with-key refused), Python, Node, OpenSSL, the optional sandbox, request limits. Local: no provider is contacted and no key is printed, so `ok` for a provider means its key is available, not that it answers. `/doctor` is the same command. The Bootloader's `doctor` checks the build environment before start |
| `nexdra sandbox` | Whether the optional sandbox for the `sh` shell tool is on and usable on this machine (Linux: Bubblewrap; macOS: Seatbelt, verified on a CI runner only; Windows and Android/Termux: none), and why not when it is not. Turn it on with `NEXDRA_SANDBOX=auto` (network: `NEXDRA_SANDBOX_NET=1`; extra paths: `NEXDRA_SANDBOX_READABLE`, `NEXDRA_SANDBOX_WRITABLE`). Off by default; see [SECURITY.md](../SECURITY.md) |
| `nexdra create scaffold DRAFT_FOLDER --id ID [--description TEXT]` / `check DRAFT_FOLDER` | Draft a data-only SKILL package: `scaffold` writes a valid skeleton into a new or empty folder (never over existing files); the model edits `SKILL.md`; `check` runs the same strict validation as every installed feature and installs nothing. Installing stays yours: `nexdra features install --path DIR` (disabled), then `nexdra features enable --id ID`. Skills only; no code |
| `nexdra install-github OWNER/NAME [--commit SHA] [--confirm]` | Install a FEATURE PACKAGE (data only: skills, workflows, agents) from a GitHub repository you trust (`nexdra trust add`; nothing is downloaded from any other). The first run fetches it into a quarantine folder, validates it and reports the exact commit and files, installing nothing. Installing needs `--commit SHA --confirm`, fetches that commit, and installs it DISABLED; enable it with `nexdra features enable --id ID`; update, rollback and removal are `nexdra features upgrade\|rollback\|remove`. Needs `git` |
| `nexdra pending [list]` / `approve ID` / `reject ID` / `clear` | Requests the agent made (`request_access`) while nobody could be asked, waiting for you. Nothing takes effect until you approve one; each is decided by itself (there is no approve-all); a request expires after 24 hours, at most 20 wait, and the path is checked again when you approve. `/pending` is the same command; `nexdra doctor` and the start of a session tell you when some are waiting |
| `nexdra help-files [show]` / `on` / `off` | Whether the agent gets the `nexdra_help` tool, which reads short pages from `docs/explain/` that explain a feature (sandbox, access, secrets, storage, ...) only when it asks. On by default when the pages are installed; `NEXDRA_HELP_FILES=0` turns it off for one run. `show` lists each page with its estimated size in tokens. `/help-files` is the same command |
| `nexdra preset [show]` / `set acs\|traditional\|hybrid` / `clear` | The permission mode the project in the current folder starts in, used when no `--permission-mode` is given (order: the flag, the project preset, the agent's stored mode, the default). Stored with your settings in `presets.json`, never inside the project, so a repository cannot loosen the mode of whoever opens it. `/preset` is the same command |
| `nexdra web [--port N] [--no-open] [--state DIR]` | The web interface (plain HTML, CSS, JavaScript; English and Arabic; phone and desktop) on 127.0.0.1 only; prints an address whose part after `#` is the access key. In the terminal interface `/web` starts it and opens your browser (`/web no-open` only prints the address), and `/web stop` closes it. It uses the same Core and permissions |
| `nexdra bridge [--port N] [--state DIR]` | Starts an HTTP + Server-Sent Events interface to the same Core, on 127.0.0.1 only, behind a random bearer token printed in the URL (`#token=...`): `POST /v1/requests`, `GET /v1/requests/ID/events` (replays what a reconnecting client missed), `POST .../approval`, `/answer`, `/cancel`; a small reference web page at `/`. Flags that grant authority are refused; the host still asks the person. No TLS: not for networks |
| `nexdra compression [show\|stats]` / `on` / `off` | NACL: whether tool results over the size limit are kept whole (fetchable with `retrieve_output`) and command output shortened with every error line kept; totals in bytes (no tokens are counted). `NEXDRA_COMPRESSION=0` turns it off for one run |
| `nexdra behavior [list]` / `add TEXT [--scope global\|project\|task] [--task-type KIND] [--topic T] [--priority N]` / `edit ID [TEXT]` / `enable\|disable\|delete ID` / `undo` / `show` | Persistent behavioral rules: how you want the agent to work in future conversations (global, per project, or per kind of task), with precedence, conflict detection and undo. Not memory and not permissions: they guide, never grant. The agent can propose a rule when you ask in ordinary language; it is stored only after your yes |
| `nexdra workspace [status]` / `list` / `files` / `explain PATH` / `clean [--apply] [--older-than-hours N]` `[--workspace DIR]` | The Workspace Manager: the folder the agent works in (stable id, type, status, file counts), every workspace Nexdra has worked in, and the files the agent created or changed with their owner. Records identity and ownership; boundaries are enforced by the permission engine and the sandbox. Nexdra's own folders can never be a workspace |
| `nexdra trust [list]` / `add OWNER/NAME [--note TEXT]` / `remove OWNER/NAME` / `check OWNER/NAME` | The GitHub repositories Nexdra may install or update from. Default: only the official repository named in `release.conf` (always trusted, cannot be removed). Anything else is untrusted until you add it; only github.com. Trusting a source means you allow it, not that its code is safe. `nexdra install-github` consults it (nothing is downloaded from an untrusted repository); `nexdra update` keeps its own official-source check. `/trust` is the same command |
| `nexdra access [list]` / `grant PATH [--write] [--for 30m\|2h\|7d \| --forever] [--reason TEXT]` / `revoke PATH` / `clear` | The folders and files outside the workspace that the sandboxed shell may see. Your own command: nothing is visible until you grant it. Read-only unless `--write`; ends after 24 h unless you say otherwise; never a drive root, your home directory, credential folders or Nexdra's own storage. The agent can ask with the `request_access` tool and you are asked to approve. `/access` is the same command |
| `nexdra storage [show]` / `set KEY DAYS\|off` / `reset` / `prune [--apply]` | What uses the state directory (size, files and age per folder) and an optional retention policy (`<state>/retention.json`). Keys: `snapshots_days`, `journal_days`, `checkpoints_days`, `tasks_days`, `tool_memory_days` (1-3650 days, or `off`). Nothing is ever removed until a policy is set; `prune` is a dry run until `--apply`. Removing a snapshot ends `--resume` for that conversation, removing a journal ends `rollback` for that session. Never pruned: the event log, user memory, the secret vault and keys, and any other folder. `/storage` is the same command |
| `nexdra redact-saved [--apply]` | Find credentials (provider keys, GitHub/cloud tokens, JWTs, `Bearer` tokens, PEM private keys, `password=` assignments, passwords inside URLs) in saved conversations, plan checkpoints and suspended-task records and replace them with `[REDACTED]`. Local, no model. Without `--apply` it only reports what it would change. New snapshots and checkpoints are redacted when they are written. Pattern based: a secret with no recognisable shape is not found, and a key that was already exposed must still be revoked |
| `nexdra config encrypt-credentials [--config DIR]` | Moves the provider keys you stored with Nexdra from the plaintext `credentials.json` into the encrypted `credentials.sealed` (OpenSSL 3 needed). The encrypted copy is read back and compared before the plaintext file and its backup are deleted; later keys are stored encrypted; a changed file is refused rather than guessed. Deleting a file does not wipe it from the disk |
| `nexdra config repair [--config DIR]` | Set aside a damaged config file and restore the last good copy |

### Permissions (`acs`, `rules`)

| Command | Purpose |
|---|---|
| `nexdra acs show [--agent NAME]` | Current mode, policy, active delegations |
| `nexdra acs style [--to NAME --reason TEXT] [--agent NAME]` | Named presets of the permission policy: `standard`, `strict`, `read-only`, `edit`, `review`, `turbo`, `unattended`. Without `--to` it shows the current style (or `custom`) and the list; with it, applies one (audited, like `acs policy`). A style only bundles policy settings: nothing above YELLOW risk is ever automatic, and network, delete, install, secrets and administration always ask. `read-only` does not forbid writing (use `nexdra rules` to forbid); `turbo` warns that commands are not isolated without the sandbox |
| *(typed in the interface)* `switch to strict mode`, `use turbo`, ... | A whole line naming a permission style is recognised by the interface itself, not by the model: it shows what the style means and applies it only after you type `yes`. Nothing is sent to the model; a longer sentence that only mentions a style is an ordinary message |
| `nexdra acs mode --to acs\|traditional\|hybrid --reason TEXT [--agent NAME]` | Change an agent's mode (revokes earlier grants) |
| `nexdra acs new-agent-mode --to MODE --reason TEXT` | Mode given to agents created later |
| `nexdra acs policy --reason TEXT [--auto-delegation on\|off] [--temporary on\|off] [--auto-categories READ,WRITE,..] [--auto-max-risk GREEN\|YELLOW\|RED] [--baseline CATS] [--default-duration S] [--max-duration S] [--max-active N] [--agent NAME]` | Change the ACS policy |
| `nexdra acs plan --task TEXT [--agent NAME]` | Predict the capabilities a task will need and how each would be handled. Grants nothing |
| `nexdra acs revoke --id ID --reason TEXT` / `revoke-all --reason TEXT` | Revoke delegations; a running session notices before its next action |
| `nexdra acs audit [--limit N]` | The audit chain and whether `acs.json` matches it |
| `nexdra acs adopt --reason TEXT` | Accept an `acs.json` edit made outside these commands |
| `nexdra rules list\|validate\|reload\|audit` | Inspect rules |
| `nexdra rules add --action allow\|prompt\|deny --category CAT --pattern GLOB --reason TEXT [--id ID] [--priority N]` | Add a rule (a reason is mandatory) |
| `nexdra rules edit --id ID [--action A] [--category C] [--pattern P] [--priority N] [--reason TEXT]` | Edit a rule |
| `nexdra rules delete\|disable --id ID --reason TEXT` / `enable --id ID` | Delete, disable or enable |

Every permission change needs a reason and is audited. `auto_max_risk` is the highest risk tier ACS may grant by itself
(default YELLOW; CRITICAL can never be automatic).

### Extensibility

| Command | Purpose |
|---|---|
| `nexdra features list` / `recover` | List feature packages; recover after an interrupted operation (damaged features are disabled, not deleted) |
| `nexdra features validate\|install\|upgrade --path DIR` | Validate, install (disabled) or upgrade a package |
| `nexdra features enable\|disable\|rollback\|remove --id ID` | Manage an installed package (`remove` is refused while others depend on it) |
| `nexdra features registry-keygen --path PREFIX` | Create a signing key pair (`PREFIX.key.pem`, `PREFIX.pub.pem`) |
| `nexdra features registry-index --path DIR [--sign-key KEY]` | Write `index.json` for a registry folder |
| `nexdra features registry-add --id NAME --path DIR (--key PUB.pem \| --allow-unsigned)` / `registry-remove --id NAME` / `registry-list` | Manage local registries |
| `nexdra features search --query WORDS` / `get --id ID [--version REQ] [--enable]` | Search and install from registries (checks SHA-256, installs dependencies first, undoes everything on failure) |
| `nexdra hooks list [--extensions DIR]` | Hooks, run order, overlaps |
| `nexdra hooks disable --id EXT:HOOK --reason TEXT --extensions DIR` / `enable --id EXT:HOOK` | Switch a hook off or on (audited; only you can) |

### Conversations, sessions and recovery

| Command | Purpose |
|---|---|
| `nexdra sessions [--state DIR]` | List sessions |
| `nexdra conversations [--open ID] [--state DIR]` | List conversations (title, project folder), or show one as messages |
| `nexdra conversations rename ID NEW TITLE` / `delete ID --yes [--keep-project]` / `projects-dir [PATH]` | Rename (your title is never replaced by an automatic one); delete a conversation with everything kept for it (messages, memory, rollback copies, attachments, the project folder Nexdra made; never a folder you chose); show or change where conversation projects are kept (default `~/nexdra-projects`, never the home folder itself) |
| `nexdra inspect <session> [--state DIR] [--transcript]` | One session's record |
| `nexdra rollback <session> [--path FILE] [--dry-run] [--state DIR]` | Undo the file changes made with the write tool and by shell commands (all, or one file) |
| `nexdra recover [--state DIR]` | Report on and repair durable state |
| `nexdra memory …` / `nexdra thinking …` | Non-interactive forms of `/memory` and `/thinking` (`--state`, `--conversation`, `--lang ar\|en`, `--limit`) |

## 2. Slash commands (interactive)

**Completing a command's items.** After a command name and a space, the menu lists what that command offers, and narrows with every letter
(prefix match, any letter case, alphabetical): `/mcp ge` shows the MCP servers and their tools whose names start with `ge`; `/adapters `
shows the subcommands and the adapters; `/adapters show g` the adapters starting with `g`. Each row shows the item's kind (subcommand,
MCP server, tool, skill, hook, workflow, adapter) and a short description. An item that cannot be used now stays in the list marked
`[blocked: reason]` (a disabled hook, a server missing an environment variable, an adapter that is only a draft, a tool not supported on
this system). Up/Down move, Tab or Enter choose, Esc closes. The lists are read from the real registries each time (cached for five
seconds), so anything added later appears by itself; completion never calls the model. Commands with completion: `/mcp`, `/adapters`,
`/skills`, `/hooks`, `/workflows`, `/tools`, `/permission`, `/mode`, `/view`, `/acs`, `/rules`, `/update`, `/rollback`, `/compact`.
A new command gets completion by registering one source in `interfaces/cli_typescript/complete.ts`.

Type `/` for a filtered menu listing every command, six rows at a time: Up/Down move through all of them (the window scrolls; the title shows the position, e.g. `COMMANDS 1-6 / 40`), the first Enter inserts the highlighted command into the input line (commands that take arguments get a trailing space) so it can be inspected or edited, the next Enter submits it, Tab completes, Esc closes the menu without submitting. Anything that is not a slash command is a
request to the agent. Requests in a row continue one conversation until `/new`.

| Command | Purpose and syntax |
|---|---|
| `/help` | What you can do |
| `/provider` | Wizard: add a provider (type, name, URL, key; Cloudflare asks for the account id) |
| `/providers`, `/remove` | List providers; remove one and its stored key |
| `/models` | Choose a model. Subcommands: `status` (per provider: cached models and last successful refresh), `card <id>`, `compare <a> <b>`, `discover`, `refresh`, `filter`, `free`, `economical`, `local`, `list`, `benchmark <id>`. The list refreshes in the background at start (at most every 15 minutes; `NEXDRA_MODELS_REFRESH_MINUTES=0` turns it off); you are told once about new or no-longer-listed models and your selected model is never changed by a refresh |
| `/model [provider/]id` | Show the selected model, or set it (an unlisted model is unverified until a request succeeds) |
| `/allow [CATS]` | Show or set allowed categories, for example `/allow READ,WRITE` (traditional and hybrid modes) |
| `/mode [dynamic\|ask\|read]` | Show or set the traditional mode |
| `/permission [acs\|traditional\|hybrid -- why]` | Show or change the permission mode; the reason after `--` is required |
| `/rules` | `list`, `allow\|prompt\|deny CATEGORY PATTERN [priority=N] -- reason`, `edit`, `delete`, `enable`, `disable`, `validate`, `reload`, `audit` |
| `/capabilities <task>` | Predict the capabilities a task needs and how each would be handled (grants nothing) |
| `!<command>`, `!&<command>`, `/terminal …` | (terminal only) Run a command yourself. A line is a command only when it starts with `!`: it runs now (30 s limit, Ctrl-C cancels) through the same Shell tool and permission checks as the agent's commands, and asks for approval the same way. `!&` starts it as a background session. A pasted block of several lines is never run. `!!text` sends `!text` to the agent as an ordinary message. `/terminal sessions\|open <command>\|focus <id>\|logs <id>\|wait <id> [pattern] [seconds]\|stop <id>\|status`: list sessions with their state; `open` starts an interactive session on a pseudo-terminal and switches your keys to it (Ctrl-] returns, the session keeps running); `status` shows what this machine can do, with the evidence. Details: `docs/MANAGED_TERMINAL.md` |
| `/scroll test` / `mouse on\|off` | (workspace screen) `test` listens for 8 seconds and shows what the terminal sends when you swipe, with a verdict; `mouse on\|off` switches mouse reporting for this session |
| `/delegation [status\|revoke]` | What you allowed the agent to do without asking for this session. Say it in your own words ("you may edit files in this project for the whole session, don't ask me") and you are shown exactly what it covers before it starts; a new session starts without it |
| `/compression [show\|stats\|on\|off]` | See `nexdra compression` |
| `/behavior [list]` / `add` / `edit` / `enable` / `disable` / `delete` / `undo` / `show` / `session TEXT` | Behavioral rules (see `nexdra behavior`); `session TEXT` sets one for this conversation only and stores nothing |
| `/workspace [status]` / `list` / `files` / `explain PATH` / `clean [--apply]` / `switch PATH` / `PATH` | Show the active workspace, list all, show file ownership, or move to another folder (validated; Nexdra's own folders are refused). `/resume` restores the workspace a conversation used |
| `/new` | New conversation (the agent forgets the current one) |
| `/rename TITLE`, `/delete [ID]`, `/projects [PATH]` | Rename the current conversation; delete one (you type DELETE to confirm); show or change the projects folder |
| `/conversations`, `/resume` | List past conversations; pick one to read and continue |
| `/diff` | Show what the agent changed in the last request (a diff per file, while files still match what the agent wrote) |
| `/rollback [preview]` | Undo the last request's write-tool changes; `preview` lists them first |
| `/deps`, `/deps install <name>`, `/deps verify <name>` | Dependencies and what they enable |
| `/activity [on\|off\|clear]` | What the agent is doing |
| `/narration [on\|off]` | Short sentences describing real events (tool running/finished/failed, approvals, plan). On by default; saved in `ui.json` in the config directory; independent of activity recording. Arabic when `NEXDRA_LANG`/`LANG` starts with `ar` |
| `/view [compact\|normal\|detailed]` | How much is shown while a request runs in the classic interface: compact (default) shows only the narrated sentences, normal adds the other operation lines, detailed shows every state line with the request id. Saved with `/narration`. The full-screen workspace does not use it yet |
| `/compact` | Shrinks the current conversation now: everything older than the last two exchanges is replaced by a summary **written by the model in one separate request** (it sees the whole conversation, has no tools, and does no memory work; it uses tokens of your provider like any request). If that request fails, a mechanical summary (shortened questions and answers) is used instead and the message says so. Memory, files and settings are not touched |
| `/compact auto [<1-100>\|on\|off]` | When Nexdra compacts by itself (with the model's summary, as `/compact`), before a request: at that percentage of the selected model's context window (default 95; 16,000 tokens when the window is not known). Saved in `ui.json`. Environment: `NEXDRA_COMPACT_PERCENT`, or `NEXDRA_COMPACT_AT_TOKENS` for an exact number (`0` = off); an environment variable overrides the saved choice. The size is an estimate of the saved conversation only |
| `/context [all\|usage\|breakdown\|driver\|limits\|cloud\|history\|optimize]` | Where the context budget goes (local, read-only, no model call) |
| `/memory [stats\|search <q>\|recent\|retrieved\|inspect <id>\|sources\|health]` | What Nexdra remembers (local, read-only) |
| `/memory status\|list [scope]\|add <fact>\|update <id> <text>\|forget <id>\|clear confirm\|export [file]\|import <file> [overwrite]\|on\|off` | The persistent memory of facts you asked Nexdra to keep (user, project, episodic). Saved in the state directory, not the working directory. "Remember my name is ..." in a request is saved by the runtime, which reports the real result. `NEXDRA_NO_MEMORY=1` disables it for a run. Passwords, keys and tokens are refused |
| `nexdra update selftest, pending, done` | The update system's own checks; what the last update still asks of you (rebuild, restart); clear that reminder. Update mode and updating the updater: [UPDATES.md](UPDATES.md) |
| `/update` | One step: checks, shows installed and available versions, shows what is new and asks before installing |
| `/update [status\|check\|retry\|diff\|apply\|rollback\|source ...]` | The same as `nexdra update`; `/update apply` shows what will change and asks first. `/update status` also shows a GitHub rate-limit wait, if there is one; `/update retry` checks again once the wait is over (before that it only shows the time left and sends nothing) |
| `/mcp [list\|catalog\|suggest <task>\|add <id>\|add-url <id> <address>\|fetch-catalog <name> <address>\|drop-catalog <name>\|remove <id>\|new <id> <purpose>]` | MCP servers: list yours, browse the catalog, find one for a task, configure one (`add-url` for a server reached over HTTP; `bearer=NAME` names the environment variable holding its token; `fetch-catalog` downloads a catalog only when it matches a SHA-256 or signature you give), create a custom one ([CREATING_EXTENSIONS.md](CREATING_EXTENSIONS.md)) |
| `/extensions [list\|remove <id>\|apps [running] [text]]` | Installed extensions, MCP servers and skills; applications installed on or running on this device (read-only) |
| `/skills [new <name> <description> -- <text>]` | List or create skills |
| `/tokens [on\|off]` | Token usage of the last request: provider-reported input/output, attributed per model; "unavailable" when the provider reported nothing |
| `/budget [show\|configure <tokens>\|configure off]` | Optional hard token ceiling per request (input plus output); unset by default |
| `/execution [status\|resume\|stop]` | Outcome of the last request; `resume` asks the agent to continue it in the same conversation |
| `/tools [list]` | Every registered tool with its description; a tool not supported on this system is marked blocked |
| `/tools memory [clear]` | Session tool reference memory of the last request: ten slots, LFU with LRU tie-break, real counters. Clearing touches only this display
| `/adapters [list\|show <id>\|add\|edit <id>\|remove <id>]` | Adapters (how Nexdra reaches a resource). `list` shows compiled-in adapters (none ships yet) and declared ones with their status; `show` the details (resource types, auth, secret **names**, hosts, operations and effects, last connection test). `add` asks step by step (or takes `--id --description --types --auth --secrets --hosts --operations id:effect,... --timeout-ms`), shows the result and saves only after you confirm and give a reason. `edit <id> --hosts ...` shows the difference first. Declarations are kept in `<config>/adapters/` (yours; updates never touch it); every change goes to `<config>/adapters/audit.jsonl`. **A declared adapter stays DRAFT**: declared adapters have no runtime yet, so a declaration grants nothing, contacts nothing and reads no secret |
| `/workflows` | The workflows in `<config>/workflows/` (a folder with a `workflow.json` each); an invalid one is listed with the reason |
| `/thinking [summary\|plan\|steps\|tools\|context\|tokens\|history]` | What the agent did, from observed events only (local) |
| `/resource [register\|inspect\|usage\|advance\|activate\|disable\|enable\|revoke\|remove\|audit\|rules]` | Resources (no adapter ships; see [FEATURES.md](FEATURES.md)) |
| `/secrets` | Secrets are referenced by alias and never shown. To store one run `nexdra secrets set NAME` in a terminal (the value is typed hidden, never an argument); use it in a shell command as `{{secret:NAME}}` (the command gets it as an environment variable, so write it inside double quotes or unquoted, not single quotes; the value is removed from the command's output) |
| `/intent` | How requests were routed (recorded decisions, no request text) |
| `/acs`, `/network`, `/limits`, `/features`, `/hooks`, `/sessions`, `/inspect`, `/recover`, `/config`, `/version` | Front doors to the command-line commands of the same name (`nexdra acs ...`, `nexdra network ...`, `nexdra limits ...`, ...): same implementation and output, e.g. `/acs plan --task "refactor the parser"`, `/network show`, `/hooks list` |
| `/clear`, `/exit` | Clear the screen; quit (Ctrl-D also quits) |

Interactive behaviour: Enter sends; a multi-line paste arrives as one block; Up/Down recall history (persisted in
`<config>/history`, `NEXDRA_NO_HISTORY=1` disables); Ctrl-C cancels the running request. Approval questions offer: decline,
approve once, or (only when a whole category was missing from the session) approve that category for the session. When a
run fails in a way with a known workaround, Nexdra offers it as a choice (no plan requirement, no streaming, continue where it
stopped, try again). After `/permission`, `/allow`, `/mode` or `/rules` the last capability plan is re-made and compared.
Workspace extras: mouse wheel (`NEXDRA_MOUSE=1`), plan preview before each request (`NEXDRA_PLAN_PREVIEW=1`).

## 3. `nexdra-host`

The machine interface; output is JSON Lines. `nexdra-host run --prompt TEXT --workspace DIR [options]` is what `nexdra run`
calls. Other commands: `version`, `sessions`, `conversations [--open ID]`, `inspect`, `provider`, `models`, `model`, `rules`,
`config`, `features`, `hooks`, `acs`, `adapters`, `complete --kind tools|workflows|hooks|adapters` (the items argument completion offers, as JSON), `deps`, `diff --session ID`, `memory`, `thinking`, `resource`, `secrets`, `intent`, `wos` (the Workspace OS: one JSON request on stdin, run as the person), `wos-serve --bind HOST:PORT` (let another device of yours sync; encrypted), `wos-join --address HOST:PORT` (first sync of a new device; the secret comes from NEXDRA_SYNC_SECRET or one line of stdin, never an argument), `usermem`, `toolmem`, `redact-saved`, `storage`, `sandbox`, `access`, `trust`, `preset`, `help-files`, `pending`, `install-github`, `create`, `doctor`,
`context`, `suspended`, and `compact --resume SESSION [--keep N] [--summarize] [--if-over TOKENS | --percent P [--fallback TOKENS]] [--state DIR] [--config DIR]`
(shrinks the saved conversation that `--resume` continues; with `--summarize` the summary is written by the model in a separate request and the reply names the new session to continue from, `method` is `model` or `mechanical`; without it the mechanical summary is used and no model is called).
`nexdra-recover report|sessions|session <state>` needs only the state folder. The contract is in
[contracts/README.md](contracts/README.md).

## 4. Bootstrap and Bootloader

`sh START-NEXDRA-UNIX.sh [options] [-- Bootloader arguments]`; see [INSTALLATION.md](INSTALLATION.md#21-run-from-the-package-portable-or-installed)
for the option table. Bootloader commands (`--command`): `start`, `menu`, `doctor`, `status`, `build`, `test`, `instances`,
`stop`, `drain`, `resume`, `maintenance`, `maintenance-exit`, `attach`, `recovery`, `restore`, `lkg`, `version`; the menu also
offers `repair` and `rebuild`. The menu lists every command with its description; Up/Down move the `>` marker (only the two rows involved are rewritten), Enter runs, `/` opens the palette, `q` leaves. On a screen too short for the whole list the numbered menu is used.

### Build progress board

`build` (and the first start) shows a board instead of raw Cargo output; the raw output is always kept in the build log. It reports source files detected and changed (counted separately from build units), build units completed and remaining, failed units, warnings and errors, elapsed time, an estimated remaining time and the current activity. Rules: a *build unit* is a Cargo package; the total comes from `cargo tree` and is shown as unknown when Cargo cannot report it (then no percentage is shown); the percentage never reaches 100% before Cargo has exited successfully and the compiled host has been verified; the estimate reads `Calculating...` until there is enough data, and uses `build-history` (earlier successful builds on the same CPU) or the units finished so far. On a terminal that cannot move the cursor (`TERM=dumb`, output redirected, a screen shorter than the board, `NEXDRA_BUILD_UI=plain` or `NEXDRA_NO_LIVE=1`) plain progress lines are printed instead. Details: [TROUBLESHOOTING.md](TROUBLESHOOTING.md).

## 5. Restrictions

- Interactive commands need a terminal; without one questions are declined (`--yes` approves everything).
- Changing permission mode, policy or rules is possible only through these commands; the model cannot do it.
- `nexdra diff` is not a top-level command; use `/diff` or `nexdra-host diff --session ID`.

## profiles

`nexdra-host profiles [--profile read-only|assistant|developer|autonomous]` prints the starting profiles and, per category, whether the AI is allowed, must ask you, is refused or can never have it. Use one with `run --profile NAME`; it fills in only the `--mode`, `--allow` and `--ask` you did not pass.

`nexdra run <prompt> --profile NAME` (terminal) starts a run with that profile's settings; flags you pass yourself win. The web bridge refuses `--profile` from a browser client unless the bridge was created as trusted: picking a broader profile grants authority, so it is not a web request option.

## lockdown and recommend

`nexdra-host lockdown on|off|status --state DIR` switches Emergency Lockdown (only reading is allowed while it is on). Person-only.

`nexdra-host recommend --file catalog.json --query "work with issues"` lists suggestions from a catalogue document. It reads the file only; it installs nothing and uses no network.

## permissions-screen and permissions-cancel

`nexdra-host permissions-screen --state DIR` prints what the web AI Permissions screen shows. `nexdra-host permissions-cancel --id ID --state DIR` withdraws one waiting prepared action for good. `lockdown on` also withdraws all of them.

## Slash commands for permission controls

In the terminal chat: `/lockdown` shows Emergency Lockdown, `/lockdown on` turns it on, `/lockdown off confirm` turns it off. `/waiting` lists approved actions that have not run; `/waiting withdraw <id>` withdraws one for good. `/profiles [name]` shows the starting profiles. Only you can type these; the AI cannot call them.
