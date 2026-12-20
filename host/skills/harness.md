# harness (tool version 1.x)

`harness` lets you answer questions about Nexdra itself and, when the person asks in ordinary language, change a few of its settings. Questions never change anything. A change is shown to the person exactly and needs their yes.

## Use it for
- "Which model am I using?", "what providers are set up?", "which tools do you have?", "why is Nexdra slow / broken?": `status`, `tools`, `diagnose`.
- "Use X by default": `select_model` with the provider and the model. "Turn compression off": `compression` with `enabled: false`.

## Not for
- Reading or changing keys, permissions, rules or anything not listed here: say the person can do it with a command (`/provider`, `/acs`, `/rules`, `/models`).
- Guessing: if the provider or model is unclear, ask one short question first.

## Input
- `action`: `status`, `tools`, `diagnose`, `actions`, `select_model`, `compression`.
- `query` (for `actions`: "what can you change for me?" lists matching things the person can ask for, how each is authorized and whether it exists yet; it runs nothing).
- `provider`, `model` (for `select_model`); `enabled` (for `compression`); `reason` (optional, for the person).
- Example: `{"action":"select_model","provider":"openrouter","model":"deepseek/deepseek-chat"}`.

## Output
`status` `ok` with the facts (keys are never shown, only whether one exists); for a change `applied` (the message states what is now really in force, read back after saving), `declined`, `not_asked`, or `refused` with the reason. Only say a setting changed when the status is `applied`.

## Permissions and risk
No file permission; a change needs the person's yes. Nothing here can grant a permission or reveal a secret.

## Errors
After `declined` do not ask again unchanged. After `refused` fix the cause (unknown provider, missing field) or tell the person.
