# nexdra_help (tool version 1.x)

`nexdra_help` reads a short page that explains how a Nexdra feature works. It never changes anything and needs no permission.

## Use it for
- Learning how a feature behaves before you rely on it: the sandbox, folder access, stored secrets, rollback, storage, limits, and so on.
- Finding out what to tell the person when something is refused (each page says what the person can do).

## Not for
- Reading project files (use `read`), or changing settings (only the person can).

## Input
- `topic` (optional, string): a page name such as `sandbox` or `secrets`. Without it the tool lists the available topics and returns the index.
- Example: `{"topic":"access"}`.

## Output
`status` is `ok` with `page` (or `index` and `topics`), `unknown_topic` with the list of valid topics, or `unavailable` when no pages are installed.

## Permissions and risk
No category, no side effects. A page is at most 8 KiB.

## Errors
An unknown topic returns the valid ones; use one of those. Do not retry the same unknown name.
