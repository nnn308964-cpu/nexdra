# The context fills up and tokens run out

**The problem.** Long conversations exceed the model's context window, and every request costs tokens you may not have budgeted for.

**What Nexdra does.** `/compact` turns older messages into a short summary written by the model (a mechanical summary is the fallback) and
keeps the latest messages as they are. Nexdra compacts by itself at 95% of the selected model's window (`/compact auto <1-100>|off`).
`/tokens` shows what the last request used, as the provider reported it; `/budget` sets an optional hard limit per request.

**Try it.**

```text
/context usage
/compact
/budget configure 50000
```

**Limits.**

- Sizes used for budgeting are **estimates** (about four characters per token); there is no real tokenizer. Provider-reported counts in
  `/tokens` are exact only when the provider reports them.
- Model assistance (ranking capability search results and understanding requests) is on by default and adds short model calls; turn it off
  with `NEXDRA_MODEL_ASSIST=0`.
