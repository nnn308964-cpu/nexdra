# Contracts

What other programs may rely on. Everything here is checked by tests in this repository; where it is not, it says so.

## Module protocol, events, permission decisions, manifests
Specified in `protocols/` (`module-protocol.v1.md`, `event-envelope.v1.md`, `permission-decision.v1.md`, `module-manifest.v1.md`).
Shared test vectors: `protocols/conformance/messages.v1.jsonl`, run against the Rust, Python and TypeScript decoders by
`tests/contracts/run_conformance.py`, `run_conformance.ts` and `kernel/tests/protocol.rs`. Decoders are also fuzzed
(`kernel/tests/fuzz.rs`, `intelligence/tests/test_fuzz.py`), which finds crashes, not semantic disagreements.

## Host command line (`nexdra-host`)
All output is JSON Lines on stdout, one object per line, always with a string `type`. Errors go to a line of type `error`
(`{"type":"error","message":...}`) and a non-zero exit code. Secrets never appear in any line (tested for provider keys).

`nexdra-host run --prompt TEXT --workspace DIR [options]` emits, in order of occurrence:

| `type` | Meaning | Fields |
|---|---|---|
| `event` | A durable audit/progress event | `event_type` (string), `payload` (object). Unknown `event_type` values must be ignored by readers. |
| `delta`, `delta_reset` | Streamed model text, never stored | `delta` has `text`. `delta_reset` has no fields and means "discard the deltas shown for this model call". |
| `plan` | The agent's accepted plan (first or revised), shown before it acts | `revised` (bool), `plan` {`objective`, `steps`[{`id`,`action`,`why`,`tool`?,`expected_result`}], `completion_criteria`, `risks`, `revision_reason`?} |
| `approval_request` | The host needs a yes/no | `id`, `principal`, `category`, `target`, `reason` (a rule's reason is prefixed `rule <id>:`), `risk` (GREEN/YELLOW/RED/CRITICAL). A reader may offer "for this session" only when `reason` contains `is not in this session's permissions` (the host ignores `scope:"session"` otherwise) |
| `warning` | Something the person should know, not fatal | `message` |
| `result` | Always the last line of a finished run | `session_id`, `conversation_id`, `outcome`, `detail`, `final_text`, `steps`, `tokens`, `plan` (last accepted plan or null), `plan_revisions` |

stdin (only while `run` is going): `{"type":"approval_response","id":...,"approve":bool,"scope":"session"?}` `{"type":"approval_reply","id":N?,"text":"..."}` (the person's typed answer to the `question` on an `approval_request`; the host decides whether it means yes or no and answers `approval_notice {message}` when it does not approve anything) and `{"type":"cancel"}`.
`scope:"session"` is honoured only for that missing-permission reason; otherwise it counts as a plain approve.
Options of note: `--mode dynamic|ask|read` (default dynamic), `--allow CATS`, `--ask CATS`, `--resume SESSION`,
`--context-tokens N` (or env `NEXDRA_CONTEXT_TOKENS`, minimum 500), `--max-steps N`, `--deadline SECONDS`, `--state DIR`, `--no-plan` (removes plan-before-acting; on by default).

Rules (`nexdra-host rules <list|add|edit|delete|enable|disable|validate|reload|audit>`): one JSON line per call (`rules`, `rules_changed`, `rules_validated`, `rules_reloaded`, `rules_audit`); rules live in `<config>/rules.json` (schema version 1), the last valid copy in `rules.lastgood.json`, changes in `rules.audit.jsonl`. Decision events gain `risk` and, when a rule decided, `rule_id`, `rule_action`, `rule_reason`; `permission.auto_granted` carries `rule_id`, `risk`, `reason`. Plan events (`agent.plan.created|revised|rejected|required`) are content-free.
Exit codes of `nexdra-host`: 0 whenever a run finished and wrote a `result` (read `outcome`: `completed`, `model_failed`, `cancelled`, ... to learn how it went); 1 for usage or startup errors (an `error` line). The TypeScript `nexdra run` wrapper exits 0 only for outcome `completed` and 3 otherwise.

Other commands: `version`, `sessions`, `conversations [--open ID]`, `inspect`, `provider add|remove|list`, `models`, `model select|show`.
Their single result object has `type` = `version`, `sessions`, `conversations`/`conversation`, `inspect`, `providers`, `models`, `model`, `model_selected`.

Stability: this is a 0.x project. Field additions are expected; removals or renames will be listed in `CHANGELOG.md`.
Not covered by any test: that third-party readers cope with new fields, and non-Linux behaviour.

## Saved data
`<state>/` holds snapshots (`session-<id>`: `session_id`, `conversation_id`, `resumed_from`, `prompt`, `outcome`, `final_text`,
`transcript`), the event log, and `model_registry.json`. Snapshots contain the full conversation text on purpose and are
plain files readable by your user; events never contain conversation content. Older snapshots lacking `conversation_id`
are treated as one-request conversations.
`<config>/` (`NEXDRA_CONFIG_DIR`, else `$XDG_CONFIG_HOME/nexdra`, else `~/.config/nexdra`) holds `providers.json`, the selected
model, API keys (mode 0600) and `history` (REPL line history, mode 0600).
