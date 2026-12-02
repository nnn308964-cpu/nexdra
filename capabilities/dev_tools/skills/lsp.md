# lsp (tool version 1.x)

Asks a language server about code, like an editor: compile errors and warnings, where something is defined, who uses it, its type, the symbols in a file.

- `lsp {action, path, line?, character?, server?, root?, timeout_ms?}`. `action`: `diagnostics`, `definition`, `references`, `hover`, `symbols`. `line` and `character` are 1-based (as editors show them) and required for definition, references and hover.
- Output positions are 1-based too. `diagnostics` returns `count`, `errors` and each item's severity, position, message, source and code.
- Servers come from `<state dir>/lsp.json`: `{"servers": {"rust": {"command": ["rust-analyzer"], "extensions": ["rs"], "language": "rust"}}}`. The server is chosen by file extension, or by `server`. Each call starts the server, asks, stops it: nothing stays running, but a big project can take a while to index (raise `timeout_ms`, up to 120000).
- Starting a server needs permission to run that command, with `root` (or the working directory) as its folder.
- If a server publishes no diagnostics in time the tool says so; it never reports "no errors" without an answer.
