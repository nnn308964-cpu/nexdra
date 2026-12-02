# Full-screen workspace (`nexdra ui`)

Status: **the default on a terminal, TESTED on an emulated terminal and a pseudo-terminal only.** Real terminals (Linux terminal emulators, Android Termux, ARM32, Windows Terminal) are **UNVERIFIED**, so the classic interface is one switch away: `nexdra classic`, `nexdra --classic`, `NEXDRA_UI=0` or `NEXDRA_CLASSIC=1`. `nexdra ui` forces the workspace. It falls back to the classic interface, with the reason printed, when the output is not a terminal, `TERM=dumb`, or `TERM` is unset. `--json` and `nexdra run` never use it.

## What it is
A conversation-first screen on the alternate terminal screen: header, scrollable conversation, persistent bottom composer, one-line status bar, and (wide terminals only) an execution sidebar. It is a presentation layer over the same session code as the classic REPL (`runSession`, `chatHostArgs`): same host arguments, same permission semantics, same JSONL protocol (unchanged). It owns no conversation data; the host keeps the real conversation.

## Layout (one implementation, computed from the real size)
| Mode | When | Behaviour |
|---|---|---|
| minimal | fewer than 14 rows | no header/status/sidebar, one-line composer |
| compact | fewer than 60 columns | single column, left-bar messages, one-line header and composer |
| standard | 60–89 columns | boxed messages, boxed header/composer when 20+ rows |
| wide | 90+ columns | centered reading column (max 100), execution sidebar from 110 columns |
The specification's text puts 50 columns in "standard" but its test matrix lists 50x24 as "Compact"; the matrix is followed (threshold 60). Rows are drawn into a bounded cell grid: nothing can be drawn outside the terminal; resize recomputes the layout and keeps the draft and scroll position.

## Messages
User messages are right-aligned, assistant messages left-aligned; system lines (notices, warnings, errors, cancellations) are marked. Fenced code and `#` headings get simple styling; the displayed text is a sanitized, wrapped copy: stored/sent content is never altered. Only real host data is shown: the header shows "Connected" and the model only when the host reports them; the sidebar lists real tool events and shows a duration only when the host measured one; there are no progress percentages.

## Keys
Enter submit · Tab complete a `/command` (Up/Down choose among suggestions) · Up/Down history · PageUp/PageDown scroll · End (empty input) latest · Esc latest/close · Ctrl-C cancel the running request (a second press stops waiting), or clear the draft, or (twice) quit · Ctrl-D quit on empty input · Ctrl-U/Ctrl-W/Ctrl-A/Ctrl-E editing · bracketed paste (multi-line paste is one request).
One request runs at a time. A second Enter while one runs is refused with a message; nothing is queued.

## Permissions
A request is shown in a box with the real permission, requester, target and reason. **A** allows once; **S** allows for the session only when the host's own reason says that is possible; **D**, Esc, Enter, Ctrl-C, Ctrl-D and end of input all decline; any other key is ignored. The workspace never grants anything itself.

## Slash commands
`/exit /new /clear /help` are handled in the workspace. Every other command (`/provider`, `/models`, `/rules`, `/conversations`, …) is the existing REPL command: the workspace leaves the alternate screen, runs it unchanged, waits for Enter, and returns. `/conversations` then shows the real saved transcript.

## Arabic, RTL and Unicode
Widths are terminal cells (grapheme clusters via `Intl.Segmenter`; combining marks, ZWJ emoji and wide CJK handled; the width table is an approximation of wcwidth). Text is never reordered or reversed: shaping and bidirectional ordering are the terminal's job, and alignment (right/left) is independent of text direction. Terminal emulators differ widely here; **no rendering claim is made for Termux or any specific emulator** until tested there. Fallback: use the classic interface (`nexdra`), or `LANG=C` for an ASCII-only drawing set; `NO_COLOR` removes colors.

## Not in this version (see docs/FEATURES.md)
Home/inbox screen, in-workspace answers to `ask_user` questions, workarounds offered after a failure (the classic interface offers them), diff viewer (no verified before/after file-change source was found), syntax highlighting beyond a flat code style, mouse support, collapsible per-message execution details (the sidebar and status counts exist).


## Questions and conversations inside the workspace
- `ask_user`: the agent's question opens a "THE AGENT ASKS" box. Press a number to choose an option (multi-select: numbers toggle, Enter sends), or type a free answer and press Enter. Esc, Ctrl-C or Ctrl-D give no answer and the agent is told nobody replied.
- `/conversations` (or `/resume`): a "CONVERSATIONS" list from the host's saved conversations. Type to filter, Up/Down to choose, Enter opens the saved transcript and the next request continues it, Esc closes.
- Both are tested on an emulated screen only.
