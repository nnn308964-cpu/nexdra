# Web workspace: what is implemented, what is not

Environment of the checks below: Linux sandbox, Node with type stripping, Chromium through Playwright, the real `nexdra-host` binary behind the
bridge. Run by the AI assistant that made this change; no CI result is claimed. Windows, macOS and real Android devices were not tested.

## Summary
The web interface is now a three-region workspace (navigation, conversation, inspector) with a dark violet/cyan design system, a designed light
theme, Arabic/English with right-to-left layout, and a live execution view. The page still talks only to the bridge API; no second protocol was
added. Everything shown about a run comes from messages the host sent.

## Architecture changes
- `protocols/sdk/web/run.js`: `blocks` (text and tool groups in arrival order), `timeline` (bounded), per-tool `category` and `waiting`, and
  `narrate()` which derives one present-tense line from the events received so far. Still pure, no DOM.
- `protocols/sdk/web/app.js`: assistant turn rendered from `run.blocks`; execution cards; resizable five-tab inspector; navigation with collapsible
  rail; model chip and system status from real calls (`/model`, `/version` through `POST /v1/commands/execute`); online/offline/bridge-unreachable
  state; activity strip above the composer.
- `protocols/sdk/web/style.css`, `index.html`, `i18n.js` (English and Arabic keys kept in parity), `icons.js`.
- Earlier in the same work: shared command catalog (`nexdra_commands.ts`), bridge routes `GET /v1/commands`, `GET /v1/commands/completion`,
  `POST /v1/commands/execute` (fixed read-only host calls only; everything else is refused with 403 and never reaches the host), shared redaction.

## Working (tested here)
- Streaming text interleaved with execution cards (stream, tool, result, stream, tool, final) without resetting; a model restart removes only the
  current text.
- Tool cards: name, description from the tool registry, category (only when a permission decision named it, otherwise "Not reported by the host"),
  state (Queued, Running, Waiting for approval, Completed, Failed, Cancelled, No end reported), duration (host value; a browser-measured elapsed time
  while running), error class, expandable details with call id, start/end times (time the browser received the event) and permission decisions.
- Concurrent tools, approvals and questions, cancellation, failed tool, failed model request with Retry, expired replay window, reconnecting, offline.
- Inspector: Overview, Tools, Execution (timeline, tool list, sub-agent tasks, notices), Context (token counts from the final result), Details.
  Resizable by pointer and keyboard (width remembered in this browser).
- Slash palette and Ctrl/Cmd+K palette with availability labels taken from the catalog (Web, Host read, Terminal only, Not exposed).
- Mobile: drawer, inspector as bottom sheet, sticky composer, safe areas; no horizontal scroll at 320 and 360 px.
- Tests: `web_ui.test.ts` (6 tests), catalog parity in `complete.test.ts`, routes in `bridge.test.ts`; Playwright scenarios for live, finished, tool
  failure, model failure, cancelled (desktop English, 360 px Arabic, 320 px English), plus offline, collapsed rail, light theme, slash palette.

## Added in the second pass
- Attachments: attach button, drag and drop and paste in the composer; `POST /v1/attachments` saves the text in the state folder (the terminal's own
  attachments folder) and the request carries the names; the host's `read_attachment` tool reads them.
- Settings through `nexdra_settings.ts`, each one fixed host call built from validated fields and needing `confirm: true`:
  select a model, add or remove a provider, store or revoke a secret, list providers and secret aliases. Reached from Settings > Connections,
  the model chip, `/model provider/id`, `/provider` and `/secrets`. A key or secret is typed in a masked field and sent once, to the host on
  standard input (the same route the terminal uses); it is never returned, put in an argument, stored by the page or shown. Commands that grant
  authority have no route.
- Host fix: deleting a conversation was refused whenever the host that serves the bridge was alive, because the host judged "a request is running"
  from the process id in the lock file instead of from the lock. `lock::is_held` now asks the lock itself (unit test added).
- Tests: bridge routes for settings and attachments, the page and the bridge agree on validation, the lock test; the previously failing
  bridge test now passes.

## Added in the third pass
- Memory manager (Memory in the navigation, `/memory`, `/memory search <q>`): saved facts with search, scope filter, add, edit and forget; persistent memory
  on/off; the host's read-only reports (stats, search, recent, retrieved, inspect, sources, health; no model call); export as a JSON download; import from
  a file (optionally replacing the current memory); clear all (the word CLEAR must be typed). Bridge routes `/v1/settings/memory/*` run the host's own
  `usermem` and `memory` commands through `nexdra_settings.ts`; every change needs confirmation, ids and queries are validated, and an import goes through a
  private temporary file that is deleted afterwards. Checked in a browser against the real host: add, edit, filter, report, export, clear, import.
- Branding: the Nexdra mark (sidebar, assistant avatar, browser tab icon) and the banner on the welcome screen, served as static PNG/JPEG files.

## Not implemented / limits (not faked)
- Tool inputs and outputs: the host does not send them, so cards say so and show only what was sent.
- Per-plan-step status, a Testing stage signal, model-authored progress text, a context-window limit or percentage, CPU/RAM: not provided by the
  host, not shown. No percentage is ever drawn.
- Attachments are text only (no size limit; binary files and images are refused), saved exactly as sent. Model discovery from a provider is not offered in the web dialog: type the model id.
- Memory shows what the host stores; whether the model uses a fact in a given request is the host's decision (see the Retrieved report).
- Other state-changing commands (rules, trust, allow, modes, MCP and so on) stay terminal-only on purpose: they grant authority, which only the person at the host decides. Natural-language control of settings and the Rust-side control-plane work are not implemented.
- Command descriptions come from the catalog in English only.
- Real streaming against a live model was not run here (no model is configured in the sandbox); streaming and reconnect behaviour were checked
  with canned server-sent events through the real page code.

## Visual makeover

The web interface was restyled without changing what it does. Surfaces are flat and ruled instead of glowing cards; corners are small; the primary colour is a single signal blue, and violet is used only for the live thread of a running request. Each assistant turn is drawn as a vertical trace rail, and every tool call is a hexagon marker on that rail (grey queued, violet running, green completed, red failed), the hexagon being the brand mark's shape. User messages are a ruled transcript block, not a bubble. Section labels are sentence case. The welcome screen shows the mark, one line and two actions (the banner image file is still shipped but no longer shown).

Type is IBM Plex Sans, Plex Sans Arabic and Plex Mono (SIL Open Font License; the licence text is the `fonts-OFL-*.txt` files in the web folder), served from the same origin as `.woff2` files, so the content-security policy is unchanged. The bridge now serves `.woff2` as `font/woff2`.

What was checked: the unit and bridge tests (including the font MIME type), and browser screenshots of the welcome screen, a live run, a finished run, a tool failure, dark and light themes, Arabic right-to-left at 360 px, and 320 px. No console errors.

## Second makeover pass: identity, windows, artifacts, long text, legal pages

- **Identity.** Colours follow the identity brief: ink #0B0C12, surface #151722, primary teal #25D9D0, accent violet #9B83FF (violet only for the live part of a run). Light theme uses a darker teal so text stays readable. An automated accessibility check (axe-core, run in a browser against the dark and light themes, the settings dialog and the windows) reports no violations.
- **Window manager** (`wm.js`). Floating windows with a title bar you can drag, eight resize handles, minimise, maximise, close, snapping to the left half, right half or full screen at the screen edge, a taskbar along the bottom that lists open windows, and remembered position and size per window (local storage, geometry only). Keyboard: arrow keys move the focused title bar, Shift with arrows resizes, Enter maximises, Escape closes. On a phone every window is full screen and the taskbar switches between them. It is only a frame; it holds no application logic.
- **Artifacts** (`artifacts.js`). The Artifacts item in the sidebar lists the larger code blocks, pages and documents in the conversation (a one-line snippet stays in the message). Each opens in its own window with Preview and Source tabs, Copy and Download. Pages are previewed in a sandboxed frame with no scripts and no network. A file opened from the Files view can also be opened in a window. This is a view over text already on the page; it adds no endpoint and no tool, and is not the core's `artifact` tool (stored tool output).
- **Long text becomes an attachment.** Pasting more than 1,000 characters (the same as the terminal's default) attaches it as a file instead of filling the box; sending a message longer than that does the same and sends a short sentence that points to the attachment. The agent reads it with `read_attachment`.
- **Also.** Starter prompts and a plain statement of what Nexdra can and cannot do on the welcome screen, a Copy button on code blocks, a Jump to latest button, and an About, privacy and licences window (what the page stores, what leaves the computer, licences, accessibility). `NOTICE`, `DEPENDENCIES.md` and `docs/SBOM.json` now list the three bundled font families. The About text is a plain summary and not legal advice; have a lawyer review it before you rely on it.
- **Tools.** `docs/ADDING_TOOLS.md` explains how tools are added and what exists today for sharing files. No tool was added.

Checked: unit and bridge tests, and browser runs of the window manager (open, drag, snap, maximise, minimise, restore, Escape), the Artifacts list and viewers, the long-paste attachment, and a phone-width window. Not checked: Safari and Firefox; touch dragging on a real phone.
