# Nexdra User Guide

Applies to Nexdra (Alpha). Command details are in [COMMANDS.md](COMMANDS.md); permission modes in [MODES.md](MODES.md);
settings and file locations in [CONFIGURATION.md](CONFIGURATION.md). Alpha software: keep your work under version control.

## 1. The idea in one minute

You open Nexdra inside a folder (the *workspace*), describe what you want, and a language model works on that folder through
tools. Nexdra, not the model, decides what is allowed: reading is easy to allow, writing and running commands are asked
about or limited by your policy, and secrets and the configuration are always off limits to tools.

## 2. Starting

```sh
cd /path/to/project
nexdra            # full-screen workspace on a capable terminal; classic line interface otherwise
nexdra classic    # force the classic interface
```

Type `/` for the command menu. Anything else is a request to the agent. Consecutive requests continue one conversation until
`/new`. `Ctrl-C` cancels the running request; `/exit` or `Ctrl-D` quits.

## 3. First-time setup

1. `/provider` and follow the wizard (type, name, URL, key). The key is typed hidden and stored in an owner-only file, or
   you give the name of an environment variable instead (`--key-env` on the command line).
2. `/models` to list the provider's models, pick one (or `/model provider/id`).
3. Ask for something small: `Read README.md and summarise it.`

If the model cannot use tools, mark it with `nexdra model select --provider P --model ID --no-tools`.

## 4. Working with requests

- **Plan first.** By default the agent submits a short plan before changing anything. `--no-plan` removes that rule; use it
  only with a model you trust.
- **Approvals.** When an action needs your decision you see what, why, the risk tier (GREEN/YELLOW/RED/CRITICAL) and the
  options: decline, approve once, or approve a missing category for the session.
- **Seeing what happened.** `/diff` shows the last request's file changes; `/thinking` summarises what the agent did from
  recorded events; `/activity` shows live activity; `/context` shows where the context budget goes.
- **Undoing.** `/rollback preview` then `/rollback` undoes the last request's changes made with the write tool and by shell commands (the workspace is copied before each command; very large, secret-named and excluded files are listed as "cannot"). A file you changed afterwards is left alone.
- **Long conversations.** `/compact` replaces everything older than the last two exchanges by a summary that the model writes in one separate
  request (it costs tokens like any request; if it fails, a mechanical summary is used and you are told). Nexdra does this by itself when the saved conversation reaches 95% of the selected model's context window and tells you in one
  line; change the percentage with `/compact auto <1-100>` or turn it off with `/compact auto off`. A summary keeps the main points, not every detail, and a model can
  get a detail wrong; your memory and files are never touched.
- **Updating.** `/update` checks and asks before installing. If GitHub rate-limits the check it tells you how long to wait (`/update status`,
  `/update retry`; see [UPDATES.md](UPDATES.md)).
- **Resuming.** `/conversations` and `/resume` continue an earlier conversation; `nexdra run --resume SESSION` does so from
  the command line.

## 5. Permissions in practice

Pick a mode per agent ([MODES.md](MODES.md)):

| Mode | When to use it |
|---|---|
| ACS | Default for new setups: read baseline plus temporary, revocable grants within your policy |
| Traditional `ask` | Untrusted projects: every non-read action asks |
| Traditional `dynamic` | Trusted projects: reads, and writes and build/test commands inside the workspace, without questions (each logged) |
| Traditional `read` | Look-but-don't-touch |
| Hybrid | Both systems must allow |

Change with `/permission acs -- reason` (reason required). Preview what a task would need, without granting anything:
`/capabilities refactor the parser and run the tests`. Add rules with `/rules allow|prompt|deny CATEGORY PATTERN -- reason`.
A matching deny always wins. Nexdra is not a sandbox; see [SECURITY.md](../SECURITY.md).

## 6. Providers and models

Supported adapter kinds: `gemini`, `openrouter`, `openai` (OpenAI-compatible), `anthropic`, `groq`, `ollama-cloud`,
`cloudflare`, `custom`. Only some have been run against the live service; see [FEATURES.md](FEATURES.md). `/models` has
`card`, `compare`, `free`, `economical`, `local`, `benchmark`. The router can fall back to another model when one fails.
Network behaviour (timeouts, retries, continuing a cut-off answer) is set with `nexdra network` ([CONFIGURATION.md](CONFIGURATION.md)).

## 7. Skills, workflows, agents, features

These are plain files you can add yourself or install as feature packages: see [EXTENDING_NEXDRA.md](EXTENDING_NEXDRA.md).
`nexdra features list` shows what is installed. Installing a package never grants permissions.

## 8. Extensions, hooks and MCP

Tools and hooks can come from external processes: `nexdra run ... --extensions DIR`. `nexdra hooks list` shows hooks and
their order; hooks can only veto. MCP support exists but has been tested only against a mock server.

## 9. Data on disk

Configuration (providers, keys, rules, policy, history) lives in the config directory; sessions, conversations, snapshots and
events live in the state directory (`./.nexdra` by default). Keys are plaintext in an owner-only file; state is not
encrypted. Do not paste secrets into prompts. Paths and details: [CONFIGURATION.md](CONFIGURATION.md).

## 10. When something goes wrong

`nexdra recover` repairs state; `nexdra config repair` restores a damaged configuration file; the Bootstrap has
`--diagnose` and `--verify`. See [TROUBLESHOOTING.md](TROUBLESHOOTING.md). Learn step by step with the
[Learning Guide](LEARNING_GUIDE.md).
