# Configuration

## 1. Locations

| What | Location |
|---|---|
| **Config directory** | `$NEXDRA_CONFIG_DIR`, else `$XDG_CONFIG_HOME/nexdra`, else `~/.config/nexdra` (created 0700) |
| **State directory** | `./.nexdra` (relative to where you start Nexdra, normally the workspace); `--state DIR`; `NEXDRA_STATE_DIR`. On limited storage (Android shared storage) the Bootstrap keeps state under `~/.nexdra` |
| Bootstrap state | `~/.local/state/nexdra` (`--state-dir`) |
| Build output on limited storage | `$HOME/.nexdra/build/<project-id>` (`NEXDRA_BUILD_DIR` chooses; `NEXDRA_BUILD_IN_TREE=1` forces the package folder) |
| Repository defaults | `config/` (`features.json`, `identity.json`, `providers.example.json`), `prompts/system/*.md` |

### Files in the config directory

| File | Content |
|---|---|
| `providers.json` | Provider list. **Never contains a key** |
| `selection.json` | Selected provider and model |
| `credentials.json` | Keys you chose to store: **plaintext**, mode 0600 |
| `network.json` | Timeouts, retries, continuation (see §3) |
| `limits.json` | Request limits: requests per minute and at the same time, overall and per provider (see §3a). Absent: nothing is limited |
| `rules.json`, `rules.lastgood.json`, `rules.audit.jsonl` | Policy rules (schema version 1), last valid copy, change log |
| `acs.json`, `acs.lastgood.json`, `acs.audit.jsonl` | Permission mode and ACS policy per agent, last good copy, hash-chained audit |
| `features/`, `features/audit.log` | Installed feature packages and their log |
| `agents/<id>/agent.json`, `skills/<name>/`, `workflows/<id>/workflow.json` | Standalone Agent Cards, skills, workflows |
| `hooks-audit.log` | Hook enable/disable changes |
| `history` | REPL history (owner-only; `NEXDRA_NO_HISTORY=1` turns it off) |
| `logs/` | Logs such as `input-debug.log` |

A damaged `providers.json`, `selection.json`, `credentials.json`, `network.json` or `limits.json` is reported; `nexdra config repair` keeps the
damaged file as `<name>.broken-<time>` and restores the last good copy. A broken `rules.json` leaves the previous rules in force.

### State directory contents

Sessions and conversations, event log segments, snapshots, `model_registry.json` (locked), `diagnostics.log` (credentials
redacted), `journal/` (rollback journal), `intent/<conversation>.jsonl`, `resources/`, `tasks/` and `keys/` (encrypted waiting
sub-agent conversations: do not delete them), `LOCK`, task list, artifacts. Tools cannot read or write the state directory.

## 2. Providers and models

```sh
nexdra provider add --name groq --kind groq --key-env GROQ_API_KEY      # key by environment variable name
echo "$KEY" | nexdra provider add --name gem --kind gemini --key-stdin   # key stored in credentials.json
nexdra models --provider gem
nexdra model select --provider gem --model gemini-2.5-flash
```

| Kind | Endpoint (default) |
|---|---|
| `gemini` | Google Generative Language API |
| `openrouter` | OpenRouter |
| `openai` / `custom` | OpenAI-compatible; `custom` needs `--base-url` (for a local Ollama server: `http://localhost:11434/v1`) |
| `anthropic` | Anthropic Messages API |
| `groq` | `https://api.groq.com/openai/v1` |
| `ollama-cloud` | `https://ollama.com/v1` |
| `cloudflare` | `https://api.cloudflare.com/client/v4/accounts/<account id>/ai/v1` (needs `--account-id`, 32 hex characters; no model-list endpoint, so type the model id) |

Precedence: environment (`NEXDRA_PROVIDER`, `NEXDRA_API_KEY`, `NEXDRA_MODEL`, `NEXDRA_BASE_URL`) over the saved selection over
an explicit `--providers FILE` (legacy/tests). Fallback provider for rate limits and outages: `NEXDRA_FALLBACK_PROVIDER`,
`NEXDRA_FALLBACK_API_KEY`, `NEXDRA_FALLBACK_MODEL`, `NEXDRA_FALLBACK_BASE_URL`. A model that cannot call tools can be
marked with `nexdra model select ... --no-tools`.

## 3. Network settings (`network.json`)

| Key | Default | Range | Meaning |
|---|---|---|---|
| `idle_timeout_s` | 60 | 5–600 | Silence before a request fails |
| `total_factor` | 10 | 1–60 | Multiplier for the longest stream that keeps delivering |
| `max_stream_s` | 900 | 30–3600 | Longest a stream that keeps delivering may run |
| `retries_same` | 1 | 0–5 | Extra retries for a dropped connection |
| `continue_min_chars` | 400 | 50–100000 | Minimum text before a cut stream is continued |
| `status_after_s` | 3 | 1–60 | Seconds of silence before "Waiting for the model…" |
| `stream_fallback` | true | | Try one non-streamed request after a failure |
| `partial_continue` | true | | Continue from partial text instead of starting over |

Change with `nexdra network set KEY VALUE`, restore with `nexdra network reset`. The defaults are estimates; tune them for
your connection.

## 3a. Request limits (`limits.json`)

Nothing is limited until you set a limit. Each model request (the agent's, a delegated agent's, capability ranking, intent interpretation, compaction) first needs a permit; a limit that is reached makes the request wait for a free slot, and if none frees up within `max_wait_s` the request fails and says which limit it hit and when to try again.

| Key | Default | Range | Meaning |
|---|---|---|---|
| `max_wait_s` | 60 | 0–3600 | Longest a request waits for a free slot (0: refuse at once) |
| `global.requests_per_minute` | off | 1–100000 | Model requests per rolling 60 seconds, all providers together |
| `global.max_concurrent` | off | 1–1000 | Model requests at the same time, all providers together |
| `provider.NAME.requests_per_minute` | off | 1–100000 | The same, for the provider called NAME (as in `nexdra provider list`) |
| `provider.NAME.max_concurrent` | off | 1–1000 | The same, for the provider called NAME |

```sh
nexdra limits set provider.openrouter.requests_per_minute 20
nexdra limits set global.max_concurrent 2
nexdra limits set global.max_concurrent off      # remove one limit
nexdra limits show | nexdra limits reset
```

What it does and does not do:
- The unit is one model call. The intelligence module's own retries against the same provider and its fallback to another model happen inside that call and are not counted again.
- The provider is the selected model's provider (or `NEXDRA_PROVIDER`). When no model is selected and the router chooses, only the global limits apply (the provider scope is `auto`).
- Rate windows are remembered between runs (`<state>/requests/admission.json`, no request text), because every terminal request is its own process. Concurrency limits are shared by every host process that uses the same state directory (one OS-locked slot file per allowed request in `<state>/requests/slots/`, released by the OS if a process dies), so two terminal requests running at the same moment count against each other. Where file locks are not supported, only the calls of one process are counted.
- A damaged `limits.json` is reported and ignored for that run (`nexdra config repair` sets it aside). A limit of zero is refused: it would admit nothing for ever.

## 4. Memory and context

| Setting | Default | Meaning |
|---|---|---|
| `--context-tokens N` / `NEXDRA_CONTEXT_TOKENS` | 24000 (minimum 500) | Estimated-token budget of the conversation sent to the model |
| `NEXDRA_MEMORY_AUTONOMY` | on | `supervised` turns autonomous memory writing off |
| `NEXDRA_MEMORY_CURATOR` | on | `off` disables the memory curator step |

## 5. Permissions

Mode, policy and rules are changed only with `nexdra acs …`, `nexdra rules …` or the matching slash commands; see
[MODES.md](MODES.md). Defaults: new agents start in `acs`; agents that existed before ACS keep `traditional`; traditional
mode `dynamic`; ACS policy `auto_categories` READ, WRITE, EXECUTE, `auto_max_risk` YELLOW, durations 900 s default and 3600 s
maximum, 64 active delegations. Built-in rules (for example `default-write-workspace`) can be listed with `nexdra rules list`.

## 6. Environment variables

| Variable | Effect |
|---|---|
| `NEXDRA_CONFIG_DIR`, `NEXDRA_STATE_DIR` | Directories (see §1) |
| `NEXDRA_PROVIDER`, `NEXDRA_API_KEY`, `NEXDRA_MODEL`, `NEXDRA_BASE_URL` | Provider selection by environment (wins over saved choices) |
| `NEXDRA_ALLOW_PRIVATE_HOSTS` | Comma-separated host NAMES (for example `ollama.lan,box.local`) allowed to resolve to a loopback or private address; by default a provider host name that does is refused (network guard, see SECURITY.md). A literal address such as `http://192.168.1.5:11434` needs no entry |
| `NEXDRA_FALLBACK_PROVIDER`, `_API_KEY`, `_MODEL`, `_BASE_URL` | Fallback provider |
| `NEXDRA_CONTEXT_TOKENS` | Context budget |
| `NEXDRA_ALL_TOOLS=1` | Offer every tool up front |
| `NEXDRA_MODEL_ASSIST=0` | Turn off both model assists below (they are on by default since 0.16.0). The first request that uses them shows a one-time notice |
| `NEXDRA_MODEL_RANKING=0` | Turn off model-assisted ranking of capability search results (on by default; one short call per new search, at most 20; a failed answer or one slower than 10 seconds keeps the deterministic order). Capability summaries are sent to your model provider; this can add cost and latency |
| `NEXDRA_ACS_AUTO_ACQUIRE=0` | Strict ACS: the model must call `request_capability` itself |
| `NEXDRA_INTENT_MODEL=0` | Turn off model-backed intent proposals (on by default, Experimental; one extra short model call per request that has candidates, none otherwise; it only proposes, and a failed answer or one slower than 8 seconds falls back to the deterministic routing) |
| `NEXDRA_PLAN_PREVIEW=1` | Show the capability plan before each request |
| `NEXDRA_UI=0`, `NEXDRA_CLASSIC=1` | Use the classic interface |
| `NEXDRA_VIEW=developer\|standard` | Output view |
| `NEXDRA_MOUSE=1` | Mouse-wheel reporting in the workspace (off by default: it makes selecting text need Shift, and on Termux it stops a tap from bringing up the keyboard). Also `/scroll mouse on` for one session |
| `NEXDRA_ARROWS=scroll\|history` | Whether Up/Down scroll the conversation or walk the command history in the workspace. Default: scroll on Termux (a swipe there is a stream of arrow keys), history elsewhere. With scrolling, history is Ctrl+P / Ctrl+N |
| `NEXDRA_NO_HISTORY=1` | Do not persist REPL history |
| `NEXDRA_NO_SERVE=1` | One host process per request in the REPL |
| `NEXDRA_LANG=en\|ar` | Interface language for Bootstrap and reports |
| `NEXDRA_QUIET=1` | Hide progress notes |
| `NEXDRA_INPUT_DEBUG=1` | Input-category log (never typed text) |
| `NEXDRA_START_DIRECT=1` | Skip the Bootloader menu on a plain terminal run |
| `NEXDRA_MENU=plain` | Numbered Bootloader menu |
| `NEXDRA_OPENSSL` | OpenSSL binary to use |
| `NEXDRA_HOST_BIN`, `NEXDRA_TARGET_DIR`, `CARGO_TARGET_DIR` | Locate the host binary |
| `NEXDRA_DIAG_LOG` | Diagnostics log path (intelligence module) |
| `NEXDRA_PRICING_TTL_S`, `NEXDRA_AVAILABILITY_TTL_S` | Cache lifetimes of model price and availability data (defaults 86400 and 900 seconds) |
| `NEXDRA_BIN_DIR` | Where the Bootstrap creates the global command |
| `NO_COLOR`, `TERM=dumb` | Disable colour / force the classic interface |

Other `NEXDRA_*` variables are internal to the Bootstrap, Bootloader and tests and are not a supported interface.

## 7. Defaults for new installations

Provider: none (add one). Model: none. Permission mode: `acs`. Traditional mode: `dynamic`. Interface: workspace on a
terminal. Context budget: 24000 tokens. Streaming: on. Plan-before-acting: on. Discovery: the agent starts with
`discover_capabilities` and `plan` only.
