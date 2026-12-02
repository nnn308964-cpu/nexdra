# grep (tool version 1.x)

`grep` searches file contents with a regular expression. It never changes anything.

## Use it for
- Finding where a symbol, string or pattern is used, with line numbers and surrounding lines.

## Not for
- Finding files by name (use `glob`). Binary files and files over `max_file_bytes` (default 2 MiB) are skipped and counted.

## Input
- `pattern` (required): regular expression. Supported: `. [a-z] [^x] \d \w \s \b ^ $ ( ) (?: ) | * + ? {n,m}`, lazy forms (`*?`), and `(?i)`. Not supported (an error, not a silent mismatch): backreferences, lookaround. Use `fixed_string: true` for literal text, `whole_word`, `case_insensitive`.
- `path` (default `.`), `glob` (only files whose path matches), `output_mode`: `files_with_matches` (default), `content` (`path:line:text`, context lines use `-`), `count`.
- `before`, `after`, `context` (0..20 lines), `head_limit` (default 250), `offset` for paging.

## Output
`results`, `matching_lines`, `truncated`, `files_searched`, and how many files were skipped (binary, too large, unreadable). Lines are cut at 500 characters.

## Errors
An invalid or too-expensive pattern is refused; the message says what to change.
