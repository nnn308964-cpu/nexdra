# Being tied to one model provider

**The problem.** One provider's outage, price change or model retirement stops your work.

**What Nexdra does.** Providers (Gemini, OpenRouter, OpenAI-compatible endpoints, Anthropic, Groq, Ollama Cloud, Cloudflare Workers AI)
sit behind one interface. You can discover and compare models, switch with `/model`, and fall back to another model when one fails.

**Try it.**

```text
/provider
/models
/models compare <a> <b>
```

**Limits.**

- Most providers are tested against a local mock server only; which ones were run against the live service is listed in
  [docs/FEATURES.md](../FEATURES.md) and [TEST_REPORT.md](../../TEST_REPORT.md).
