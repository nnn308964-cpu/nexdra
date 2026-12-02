# `/memory` and `/thinking` (also `nexdra memory …`, `nexdra thinking …`)

Both are **local, read-only reports**. They start no model, make no network request, and print to the terminal only: nothing they
show is added to what the model sees. Language: `--lang ar|en` (default from `NEXDRA_LANG`/`LANG`).

## Where the data comes from (nothing is reconstructed or guessed)
| Report | Source |
|---|---|
| `/memory` overview, stats, search, recent, inspect, sources, health | the existing Memory Engine and lifecycle API (`memory2/`), opened by `nexdra-host memory` |
| `/memory retrieved` | `trace/memory-retrievals.jsonl`, written by the memory tool at each real `search` / `get` / `context` call: ids **returned to the model**, ids **found but cut by the budget** (not given to it) |
| `/thinking` overview, steps, tools, plan, summary | `trace/<conversation>.jsonl`: agent events from the Event Bus (`agent.step.started`, `agent.model.responded`, `agent.tool.result`, plan events, refusals) |
| `/thinking tokens`, `context` | provider usage from `agent.model.responded` (provider-reported) next to `context/<conversation>.jsonl` telemetry (Nexdra's **estimate**, marked `~`) |

## Accuracy rules the code follows
* Provider-reported tokens and Nexdra estimates are different columns; a step whose provider reported no usage prints `n/a`.
* Planned ≠ executed: `/thinking plan` shows the plan as submitted and, per step, whether its tool ran at least once. It does not claim the step's goal was met.
* Retrieved ≠ used: "returned" means placed in the model's context as a tool result. Whether the model relied on it is not observable and is not claimed.
* **No raw chain of thought.** Nexdra does not collect it. `/thinking summary` shows a reasoning summary only when the provider supplied one (field `reasoning_summary`, capped at 600 characters); otherwise it says so and shows the observed decision trace (which tools the model asked for, refusals).
* Missing data is stated (`unavailable`, `n/a`, "No plan was recorded…", "No memory was retrieved…"), never filled in.
* Retention: execution traces are bounded (600 lines / 600 KB per conversation), pruned after 14 days and past 40 conversations; the retrieval log keeps the last 300 records. Search queries are truncated to 120 characters and secrets are redacted.

## Known limits (see docs/FEATURES.md)
* No provider adapter extracts a reasoning summary from a real API yet; only the scripted test provider supplies one. Real Anthropic/OpenAI/Gemini summaries are **unverified/unsupported**.
* Reasoning tokens are not broken out; tool durations and arguments are not recorded.
* A running session holds the memory store's lock, so `/memory` reports "in use" until the request ends.
* Retrieval is logged only for model-initiated memory tool calls; there is no automatic memory injection to report.
