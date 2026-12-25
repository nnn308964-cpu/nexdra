// The full-screen workspace controller: owns the screen, reads keys, keeps presentation state, and runs requests through
// the SAME session layer as the classic REPL (runSession / chatHostArgs). It never grants a permission itself: an
// approval request is shown and answered by the person; any other input (Esc, Ctrl-C, Enter, end of input) declines.
// Presentation state here is NOT the conversation store: the host keeps the real conversation, this is what is drawn.

import { Writable } from "node:stream";
import { newParseState, parseKeys, normalizePaste, type Key } from "../keys.ts";
import { menuActive, menuEntries, rowText, windowOf, type MenuEntry } from "../menu.ts";
import { computeLayout } from "./geometry.ts";
import { ActivityMonitor } from "../activity.ts";
import { MAX_RERUNS, nextArgs, offerFor } from "../offers.ts";
import { missingFinal, renderCommandError, renderEvent, renderPlan, type HostLine } from "../render.ts";
import { updateModeStatus, updateModeNotice, updateScreenLines } from "../updater.ts";
import { compactNow } from "../compact.ts";
import { COMMANDS, completionSource, asyncCall, capabilityPlanText, chatHostArgs, compactTarget, handleLine, hasModel, longPasteHook, delegationRequest, adoptRunResult, monitorOf, planPreviewEnabled, prefsOf, tokenLine, type Deps, type ReplState } from "../repl.ts";
import { labelBefore } from "../attachments.ts";
import { recognizeDelegation } from "../delegation.ts";
import { Scroller } from "./scroll.ts";
import { ScrollProbe } from "./scrollprobe.ts";
import { arrowsScroll, isTermux } from "./screen.ts";
import { existsSync } from "node:fs";
import { RowCache, type ChatMessage } from "./messages.ts";
import { renderFrame, type ExecEvent, type ViewState } from "./frame.ts";
import { Screen, fullScreenSupported, type Env, type ScreenOut } from "./screen.ts";
import { graphemes } from "./text_layout.ts";
import { TABS, diffViewerLines, helpViewerLines, planSteps, type ViewerLine, type PlanStep } from "./views.ts";
import type { TermIn } from "../tui.ts";

export type WorkspaceIO = { input: TermIn; output: ScreenOut; env: Env; version?: string };

const NO_MODEL = "No model is selected yet. Add a provider with /provider, then choose a model with /models (or set NEXDRA_PROVIDER, NEXDRA_API_KEY and NEXDRA_MODEL).";
const NATIVE = new Set(["/scroll", "/exit", "/quit", "/new", "/clear", "/help", "/conversations", "/resume", "/diff"]);

const sinkStream = () => new Writable({ write: (_c, _e, cb) => cb() });
const str = (v: unknown) => (v === undefined || v === null ? "" : String(v));

/** Visible rows of the slash-command menu. */
const MENU_ROWS = 6;

export class Workspace {
  readonly view: ViewState;
  private s: ReplState;
  private d: Deps;
  private io: WorkspaceIO;
  private screen: Screen;
  private cache = new RowCache();
  private buf: string[] = []; // input as grapheme clusters
  private busy = false;
  /** Sends the person's words to the running request, when there is one. */
  private say: ((text: string) => void) | null = null;
  private talking = false;
  private approvalId: number | undefined;
  private closedApprovals = new Set<number>(); // ids the host settled or withdrew
  private approvalCard: Workspace["view"]["overlay"];
  private seq = 0;
  private lastMax = 0;
  private histIdx = -1;
  private draft = "";
  private interrupts = 0;
  private approval: ((v: boolean | "session" | "gone") => void) | null = null;
  /** A pending question from the agent (ask_user). Answered with digits (options) or typed text; Esc means "no answer". */
  /** The conversation list (home/inbox): type to filter, Up/Down choose, Enter opens, Esc closes. Data comes from the host only. */
  private inbox: { items: HostLine[]; filter: string[]; sel: number } | null = null;
  private qstate: { options: string[]; multi: boolean; chosen: Set<number>; text: string[]; question: string; resolve: (a: string[]) => void } | null = null;
  private current: ChatMessage | null = null;
  private drawTimer: ReturnType<typeof setTimeout> | null = null;
  private done: ((code: number) => void) | null = null;
  private detach: (() => void) | null = null;
  private suggestIdx = 0;
  /** True after Esc or after Enter inserted a command: the menu stays closed until the line is edited again. */
  private menuClosed = false;
  /** An update is running in another process: its phase and progress bar are shown as an overlay until it ends. */
  private updating = false;
  private modeTimer: ReturnType<typeof setInterval> | undefined;
  /** The single in-place activity line of the compact view, and whether the monitor feeds it yet. */
  private activityMsg: ChatMessage | null = null;
  private narrationHooked = false;
  /** A full-height scrollable page (diff, help, agents, settings); keys scroll it and Esc closes it. */
  private viewer: { title: string; lines: ViewerLine[]; scroll: number; hint?: string; kind: string } | null = null;
  private planLine: HostLine | null = null;
  /** Smooth scrolling: wheel events, swipes and page keys move a target and the view eases toward it (ui/scroll.ts). */
  private scroller!: Scroller;
  private viewerScroller!: Scroller;
  private overlayMax = 0;
  /** `/scroll test`: what the terminal sends while the person swipes, counted from the raw input. */
  private probe: { end: number; p: ScrollProbe } | null = null;
  private unverified: number | null = null;

  constructor(s: ReplState, d: Deps, io: WorkspaceIO) {
    this.s = s;
    this.d = d;
    this.io = io;
    this.screen = new Screen(io.output, io.env);
    s.releaseTerminal = () => this.screen.leave();
    const unicode = !/^(C|POSIX)$/.test(io.env.LC_ALL || io.env.LANG || "") && io.env.TERM !== "linux" && !(process.platform === "win32" && !io.env.WT_SESSION);
    this.view = { messages: [], input: "", cursor: 0, scroll: 0, generating: false, header: { version: io.version }, events: [], unicode };
    this.scroller = new Scroller({ get: () => this.view.scroll, set: (n) => void (this.view.scroll = n), max: () => this.lastMax, draw: () => this.requestDraw() });
    this.viewerScroller = new Scroller({ get: () => this.viewer?.scroll ?? 0, set: (n) => void (this.viewer && (this.viewer.scroll = n)), max: () => this.overlayMax, draw: () => this.requestDraw() });
  }

  /** Lines per wheel event: one per event on Termux (a swipe sends one event per row, so the text follows the finger), three for a wheel notch. */
  private wheelStep(): number {
    return isTermux(this.io.env) ? 1 : 3;
  }

  // ---- state helpers -------------------------------------------------------------------------------------------
  private id(): string {
    return "m" + ++this.seq;
  }

  private add(role: ChatMessage["role"], content: string, status: ChatMessage["status"] = "completed", level?: ChatMessage["level"]): ChatMessage {
    const m: ChatMessage = { id: this.id(), role, content, status, level };
    this.view.messages.push(m);
    this.requestDraw();
    return m;
  }

  /** A notice that repeats the previous one (a second "still running", a second Ctrl-C) is not added again: it is shown once, and says how many times it was repeated. */
  private system(text: string, level: ChatMessage["level"] = "info"): void {
    const last = this.view.messages[this.view.messages.length - 1];
    const base = last && last.role === "system" ? last.content.replace(/ \(x\d+\)$/, "") : "";
    if (last && last.role === "system" && base === text) {
      const n = Number(/ \(x(\d+)\)$/.exec(last.content)?.[1] ?? 1) + 1;
      last.content = `${text} (x${n})`;
      this.requestDraw();
      return;
    }
    this.add("system", text, "completed", level);
  }

  private syncInput(cursor?: number): void {
    this.view.input = this.buf.join("");
    this.view.cursor = Math.max(0, Math.min(cursor ?? this.view.cursor, this.buf.length));
    this.suggestIdx = 0;
    this.menuClosed = false;
    this.updateSuggestions();
    this.requestDraw();
  }

  /** The menu rows for the input: commands while the command word is typed, then the items that command offers after the
   * space (argument completion; local and deterministic, see complete.ts). */
  private matches(): MenuEntry[] {
    const t = this.view.input;
    if (this.menuClosed || t.includes("\n")) return [];
    return menuEntries(COMMANDS, t, completionSource(this.s, this.d)) ?? [];
  }

  private updateSuggestions(): void {
    if (this.approval || this.qstate || this.inbox) return;
    const entries = this.matches();
    if (!entries.length || this.busy) {
      this.view.overlay = undefined;
      return;
    }
    // Every matching command is reachable: a window of rows that fits the screen follows the selection, so the list
    // scrolls with Up/Down instead of stopping after the first few.
    const { cols, rows } = this.screen.size();
    const L = computeLayout(cols, rows, { sidebar: this.view.sidebar });
    const max = Math.min(MENU_ROWS, entries.length, Math.max(1, L.viewport.h - 3));
    const sel = this.suggestIdx % entries.length;
    const { start, end } = windowOf(entries.length, sel, max);
    const nameW = Math.max(...entries.map((n) => n.name.length));
    const width = Math.max(10, L.viewport.w - 4);
    const lines = entries.slice(start, end).map((n, i) => rowText(start + i === sel, n.name, n.description, nameW, width));
    const label = menuActive(this.view.input) ? "COMMANDS" : "ITEMS";
    this.view.overlay = { title: `${label} ${start + 1}-${end} / ${entries.length} (Up/Down navigate, Enter select, Tab complete, Esc close)`, lines, style: "accent" };
  }

  requestDraw(): void {
    if (this.drawTimer || !this.screen.isActive) return;
    this.drawTimer = setTimeout(() => {
      this.drawTimer = null;
      this.draw();
    }, 16);
  }

  draw(): void {
    if (!this.screen.isActive) return;
    const { cols, rows } = this.screen.size();
    const v = this.viewer;
    if (v && !this.approval && !this.qstate && !this.inbox && !this.updating) {
      this.view.overlay = { title: v.title, lines: v.lines, style: "accent", scroll: v.scroll, hint: v.hint, scrollable: true };
    }
    this.view.plan = planSteps(this.planLine, this.unverified);
    this.view.tab = v ? Math.max(0, TABS.findIndex((t) => t.toLowerCase() === v.kind)) : 0;
    this.view.footer = { permissions: this.approval ? "asking" : "ask first", session: this.s.resume ? String(this.s.resume).slice(0, 8) : undefined };
    let f = renderFrame(this.view, cols, rows, this.cache);
    if (v && this.view.overlay?.scrollable) v.scroll = Math.max(0, Math.min(v.scroll, f.overlayMax));
    // Keep the reader's place: when they scrolled up and new rows arrive at the bottom, the view must not slide.
    if (this.view.scroll > 0 && f.maxScroll > this.lastMax) {
      this.view.scroll += f.maxScroll - this.lastMax;
      f = renderFrame(this.view, cols, rows, this.cache);
    }
    this.lastMax = f.maxScroll;
    this.overlayMax = f.overlayMax;
    this.view.scroll = f.shownScroll;
    this.screen.draw(f.buffer, f.cursor);
  }

  // ---- lifecycle -----------------------------------------------------------------------------------------------
  /** Runs until the person exits. Returns the process exit code. The terminal is restored on every path. */
  async run(): Promise<number> {
    const ok = fullScreenSupported(this.io.output, this.io.env);
    if (!ok.ok) throw new Error(`the full-screen workspace needs an interactive terminal (${ok.reason}); use the classic interface`);
    this.loadHeader();
    return this.screen.run(
      () => this.draw(),
      () =>
        new Promise<number>((resolve) => {
          this.done = resolve;
          this.attach();
          this.draw();
        }).finally(() => this.detach?.()),
    );
  }

  private loadHeader(): void {
    try {
      const v = this.d.hostCall(["version"]);
      this.view.header.connected = v.ok;
      const m = this.d.hostCall(["model", "show", ...(this.s.config ? ["--config", this.s.config] : [])]);
      const model = m.ok ? str(m.line?.model) : "";
      if (model) this.view.header.model = model; // only a model the host actually reports
    } catch {
      /* header stays without the unknown parts */
    }
  }

  private attach(): void {
    const inp = this.io.input;
    const wasRaw = (inp as { isRaw?: boolean }).isRaw === true;
    const ps = newParseState();
    let hold: ReturnType<typeof setTimeout> | undefined;
    const onData = (d: Buffer | string, final = false) => {
      if (hold) clearTimeout(hold);
      const text = typeof d === "string" ? d : d.toString("utf8");
      if (this.probe && Date.now() < this.probe.end && text) this.probe.p.feed(text);
      const keys = parseKeys(text, ps, final);
      void this.keys(keys).catch((e) => this.system(renderCommandError(String(e instanceof Error ? e.message : String(e))), "error"));
      if (ps.pending && !ps.inPaste) hold = setTimeout(() => onData("", true), 60);
    };
    const onEnd = () => this.finish(0);
    inp.setRawMode?.(true);
    inp.setEncoding?.("utf8");
    inp.on("data", onData);
    inp.on("end", onEnd);
    inp.resume();
    this.modeTimer = setInterval(() => this.pollUpdateMode(), 700);
    this.modeTimer.unref?.();
    this.detach = () => {
      if (this.modeTimer) clearInterval(this.modeTimer);
      if (hold) clearTimeout(hold);
      inp.off("data", onData);
      inp.off("end", onEnd);
      try {
        inp.setRawMode?.(wasRaw);
      } catch {
        /* terminal gone */
      }
    };
  }

  /** Shows the update screen (phase and progress bar) while another process is updating this install, and says when it ended. It never
   * replaces an approval or a question that is waiting for the person. */
  private pollUpdateMode(): void {
    const st = updateModeStatus();
    if (st) {
      if (this.approval || this.qstate || this.inbox) return;
      const { cols } = this.screen.size();
      this.updating = true;
      this.view.overlay = { title: "UPDATE MODE", lines: updateScreenLines(st, cols - 8), style: "warn" };
      this.requestDraw();
    } else if (this.updating) {
      this.updating = false;
      this.view.overlay = undefined;
      this.system("The update has ended. Restart Nexdra to use the new version (a rebuild may be needed: see `nexdra update status`).", "info");
      this.requestDraw();
    }
  }

  private finish(code: number): void {
    if (this.approval) this.answer(false); // end of input is never an approval
    if (this.qstate) this.answerQuestion([]);
    this.inbox = null;
    this.done?.(code);
    this.done = null;
  }

  // ---- viewers -------------------------------------------------------------------------------------------------
  private openViewer(kind: string, title: string, lines: ViewerLine[], hint?: string): void {
    this.viewer = { title, lines, scroll: 0, hint, kind };
    this.requestDraw();
  }

  private closeViewer(): void {
    this.viewer = null;
    this.view.overlay = undefined;
    this.requestDraw();
  }

  /** Home/Agents/Settings/Help: the tab row of the header. Home is the conversation. */
  private openTab(n: number): void {
    if (n === 1) return this.closeViewer();
    const hint = "Up/Down PgUp/PgDn Home/End scroll | Esc close";
    if (n === 4) return this.openViewer("help", "HELP", helpViewerLines(COMMANDS), hint);
    const lines: ViewerLine[] =
      n === 2
        ? ["Agents: sub-agents the main agent starts appear in the Execution Details panel while they work.", "", "/mcp, /skills and /extensions manage what the agent can use."]
        : ["Settings: /provider (providers and keys), /models (choose a model), /permissions, /update, /extensions.", "", "Everything is stored in your configuration folder; nothing is changed from this page."];
    this.openViewer(TABS[n - 1].toLowerCase(), TABS[n - 1].toUpperCase(), lines, "Esc close");
  }

  private viewerKey(k: Key): void {
    const v = this.viewer!;
    const page = Math.max(1, (this.screen.size().rows - 8) || 1);
    switch (k.name) {
      case "up": this.viewerScroller.nudge(-1, false); break;
      case "down": this.viewerScroller.nudge(1, false); break;
      case "wheelup": this.viewerScroller.nudge(-this.wheelStep()); break;
      case "wheeldown": this.viewerScroller.nudge(this.wheelStep()); break;
      case "pageup": this.viewerScroller.nudge(-page, false); break;
      case "pagedown": this.viewerScroller.nudge(page, false); break;
      case "home": this.viewerScroller.jump(0); break;
      case "end": this.viewerScroller.jump(1e9); break;
      case "escape": return this.closeViewer();
      case "char": {
        const c = (k.text ?? "").toLowerCase();
        if (c === "q") return this.closeViewer();
        if (c === "r" && v.kind === "diff") {
          this.closeViewer();
          this.buf = graphemes("/rollback preview");
          this.syncInput(this.buf.length);
          return;
        }
        if (/^[1-4]$/.test(c)) return this.openTab(Number(c));
        break;
      }
      default: break;
    }
    this.requestDraw();
  }

  // ---- input ---------------------------------------------------------------------------------------------------
  /** Handles decoded keys. Exposed for tests. */
  async keys(keys: Key[]): Promise<void> {
    for (const k of keys) {
      if (this.approval && !this.talking) {
        this.approvalKey(k);
        continue;
      }
      if (this.talking && k.name === "escape") {
        this.talking = false;
        this.view.overlay = this.approvalCard;
        this.requestDraw();
        continue;
      }
      if (this.qstate) {
        this.questionKey(k);
        continue;
      }
      if (this.inbox) {
        this.inboxKey(k);
        continue;
      }
      if (this.viewer) {
        this.viewerKey(k);
        continue;
      }
      const v = this.view;
      if (k.name === "char" && this.buf.length === 0 && !this.busy && /^[1-4]$/.test(k.text ?? "")) {
        this.openTab(Number(k.text));
        continue;
      }
      const page = Math.max(1, (this.screen.size().rows >> 1) || 1);
      switch (k.name) {
        case "char":
          this.buf.splice(v.cursor, 0, ...graphemes(k.text ?? ""));
          this.syncInput(v.cursor + graphemes(k.text ?? "").length);
          break;
        case "paste": {
          // A very long paste becomes an attachment: a short label goes into the input, the text is saved untouched.
          const long = longPasteHook(this.s)(normalizePaste(k.text ?? ""));
          const g = graphemes(long ? long.value : normalizePaste(k.text ?? ""));
          this.buf.splice(v.cursor, 0, ...g);
          this.syncInput(v.cursor + g.length);
          break;
        }
        case "backspace": {
          // An attachment label is removed whole, so a half-deleted label never reaches the message.
          const whole = labelBefore(this.buf, v.cursor);
          if (whole > 0) {
            this.buf.splice(v.cursor - whole, whole);
            this.syncInput(v.cursor - whole);
          } else if (v.cursor > 0) {
            this.buf.splice(v.cursor - 1, 1);
            this.syncInput(v.cursor - 1);
          }
          break;
        }
        case "delete":
          if (v.cursor < this.buf.length) {
            this.buf.splice(v.cursor, 1);
            this.syncInput(v.cursor);
          }
          break;
        case "left":
          this.syncInput(v.cursor - 1);
          break;
        case "right":
          this.syncInput(v.cursor + 1);
          break;
        case "home":
        case "ctrl-a":
          this.syncInput(0);
          break;
        case "end":
        case "ctrl-e":
          if (k.name === "end" && this.buf.length === 0) {
            v.scroll = 0;
            this.requestDraw();
          } else this.syncInput(this.buf.length);
          break;
        case "ctrl-u":
          this.buf = [];
          this.syncInput(0);
          break;
        case "ctrl-w": {
          let i = v.cursor;
          while (i > 0 && this.buf[i - 1] === " ") i--;
          while (i > 0 && this.buf[i - 1] !== " ") i--;
          this.buf.splice(i, v.cursor - i);
          this.syncInput(i);
          break;
        }
        case "wheelup":
          this.scroller.nudge(this.wheelStep());
          break;
        case "wheeldown":
          this.scroller.nudge(-this.wheelStep());
          break;
        case "pageup":
          this.scroller.nudge(page, false);
          break;
        case "pagedown":
          this.scroller.nudge(-page, false);
          break;
        case "up":
        case "down":
          if (this.matches().length > 1) {
            this.suggestIdx += k.name === "down" ? 1 : this.matches().length - 1;
            this.updateSuggestions();
            this.requestDraw();
          } else if (arrowsScroll(this.io.env)) {
            // A swipe on Termux's alternate screen IS a stream of arrow keys, so here they scroll (fast ones gain speed); history is Ctrl+P / Ctrl+N.
            this.scroller.nudge(k.name === "up" ? this.wheelStep() : -this.wheelStep());
          } else this.history(k.name === "up" ? -1 : 1);
          break;
        case "ctrl-p":
          this.history(-1);
          break;
        case "ctrl-n":
          this.history(1);
          break;
        case "tab": {
          const entries = this.matches();
          if (entries.length) {
            this.buf = graphemes(entries[this.suggestIdx % entries.length].insert);
            this.syncInput(this.buf.length);
          }
          break;
        }
        case "escape":
          v.scroll = 0;
          v.overlay = undefined;
          this.menuClosed = true;
          this.requestDraw();
          break;
        case "ctrl-d":
          if (this.buf.length === 0 && !this.busy) return this.finish(0);
          break;
        case "ctrl-c":
          if (this.busy) {
            // The same cancellation path as the classic REPL: the session layer listens for SIGINT.
            process.emit("SIGINT");
            this.system("Cancelling... (Ctrl-C again to stop waiting)", "warn");
          } else if (this.buf.length) {
            this.buf = [];
            this.syncInput(0);
          } else if (++this.interrupts >= 2) return this.finish(0);
          else this.system("Press Ctrl-C again or Ctrl-D to quit.", "info");
          break;
        case "enter": {
          // First Enter on an open menu only inserts the highlighted command; the next Enter submits it.
          const entries = this.matches();
          const pick = entries.length && !this.busy ? entries[this.suggestIdx % entries.length] : null;
          const insert = pick ? pick.insert : "";
          // When the line already is exactly that command there is nothing to insert: Enter submits it.
          if (pick && insert !== this.view.input) {
            this.buf = graphemes(insert);
            this.syncInput(this.buf.length);
            this.menuClosed = true;
            this.updateSuggestions();
            break;
          }
          await this.submit();
          break;
        }
      }
      if (k.name !== "ctrl-c") this.interrupts = 0;
    }
  }

  private history(dir: -1 | 1): void {
    const h = this.s.history;
    if (!h.length) return;
    if (this.histIdx === -1) {
      if (dir === 1) return;
      this.draft = this.view.input;
      this.histIdx = h.length;
    }
    this.histIdx = Math.max(0, Math.min(h.length, this.histIdx + dir));
    const text = this.histIdx === h.length ? this.draft : h[this.histIdx];
    if (this.histIdx === h.length) this.histIdx = -1;
    this.buf = graphemes(text);
    this.syncInput(this.buf.length);
  }

  private async submit(): Promise<void> {
    const text = this.view.input.trim();
    if (!text) return;
    if (this.busy && this.say && !text.startsWith("/") && !text.startsWith("!")) {
      // A message to the running request: the host reads it, answers it, and nothing is approved unless it is a plain yes.
      this.buf = [];
      this.syncInput(0);
      this.add("user", text);
      this.say(text);
      if (this.talking) {
        this.talking = false;
        if (this.approval) this.view.overlay = this.approvalCard;
      }
      this.requestDraw();
      return;
    }
    if (this.busy) {
      // The runtime runs one request at a time and nothing is queued: say so instead of pretending.
      this.system("A request is still running. Wait for it, or press Ctrl-C to cancel it. Nothing is queued.", "warn");
      return;
    }
    this.buf = [];
    this.histIdx = -1;
    this.view.scroll = 0;
    this.view.overlay = undefined;
    this.syncInput(0);
    this.s.history.push(text);
    if (this.s.accepting && !this.s.accepting() && !/^\/(exit|quit)\b/.test(text)) {
      this.system("This Nexdra is draining or in maintenance (set by the Bootloader): new requests are not accepted. /exit leaves.", "warn");
      return;
    }
    // "!command" is the explicit shell route: it runs through the same hand-over as the other REPL commands (see terminal_cmd.ts). "!!text" is a message.
    if (text.startsWith("/") || (text.startsWith("!") && !text.startsWith("!!"))) await this.command(text);
    else {
      // "you may edit files for the whole session, don't ask me": recognised on the person's own line by fixed rules (no model involved),
      // shown exactly and applied only after a yes.
      const delegation = recognizeDelegation(text);
      if (delegation) {
        this.add("user", text);
        await delegationRequest(this.s, delegation, (lines) => this.askApproval({ type: "approval_request", category: "SESSION DELEGATION", principal: "you", target: lines.join(" | "), reason: "You asked for this in your own words. It is your decision, not the model's." } as HostLine).then((v) => v !== false));
        return;
      }
      await this.request(text.startsWith("!!") ? text.slice(1) : text);
    }
  }

  // ---- commands ------------------------------------------------------------------------------------------------
  private async command(line: string): Promise<void> {
    const cmd = line.split(/\s+/)[0];
    if (NATIVE.has(cmd)) {
      switch (cmd) {
        case "/scroll": {
          const sub = line.split(/\s+/).slice(1);
          if (sub[0] === "mouse") {
            if (sub[1] !== "on" && sub[1] !== "off") return this.system(`Mouse reporting is ${this.screen.mouse ? "on" : "off"}. /scroll mouse on|off changes it for this session (NEXDRA_MOUSE=1 or 0 sets it for every start). On: swipes and the wheel scroll the conversation, and selecting text may need a different gesture.`);
            this.screen.setMouse(sub[1] === "on");
            return this.system(`Mouse reporting is now ${sub[1]}. ${sub[1] === "on" ? "Swipe up and down to scroll." : "Your terminal handles scrolling itself again."}`);
          }
          // Shows what the terminal sends for a swipe (nothing is changed); the keys still work while it listens.
          const secs = 8;
          this.probe = { end: Date.now() + secs * 1000, p: new ScrollProbe() };
          this.system(`Scroll test: for ${secs} seconds, swipe up and down on the conversation (and try the Page keys). The result opens when the time is up.`);
          const t = setTimeout(() => {
            const p = this.probe;
            this.probe = null;
            if (p) this.openViewer("scroll", "SCROLL TEST", p.p.report(this.screen.mouse, isTermux(this.io.env)), "Esc close");
          }, secs * 1000 + 100);
          t.unref?.();
          return;
        }
        case "/exit":
        case "/quit":
          return this.finish(0);
        case "/new":
          this.s.resume = undefined;
          this.s.convId = undefined;
          this.s.convTitle = undefined;
          this.view.messages = [];
          this.view.events = [];
          this.system("Started a new conversation.");
          return;
        case "/clear":
          this.view.messages = [];
          this.requestDraw();
          return;
        case "/conversations":
        case "/resume":
          return this.openInbox();
        case "/diff": {
          if (!this.s.resume) return this.system("Nothing to show yet: no request has run in this conversation.");
          const r = this.d.hostCall(["diff", "--session", this.s.resume, ...(this.s.state ? ["--state", this.s.state] : [])]);
          if (!(r.ok && r.line)) return this.system(renderCommandError(String(r.error)), "error");
          this.openViewer("diff", "DIFF", diffViewerLines(r.line as HostLine), "Up/Down PgUp/PgDn scroll | [R] Revert preview | [Esc] Close");
          return;
        }
        case "/help":
          return this.openTab(4);
      }
    }
    // Every other command is the existing REPL command, run unchanged. Many are interactive (pickers, prompts), so the
    // workspace hands the terminal over for the duration and takes it back afterwards.
    const before = this.s.resume;
    this.detach?.();
    this.screen.leave();
    let again = true;
    try {
      this.io.output.write("\n");
      again = await handleLine(this.s, this.d, line);
      if (again) {
        this.io.output.write("\n[Press Enter to return to the workspace]");
        await new Promise<void>((resolve) => {
          const inp = this.io.input;
          inp.setRawMode?.(true);
          inp.resume();
          inp.once("data", () => resolve());
        });
      }
    } catch (e) {
      this.system(renderCommandError(String(e instanceof Error ? e.message : String(e))), "error");
    }
    this.screen.enter(() => this.draw());
    this.attach();
    if (!again) return this.finish(0);
    if (this.s.resume && this.s.resume !== before) this.loadConversation();
    this.draw();
  }

  /** Shows the real saved transcript of the conversation that was just opened (host data; nothing is invented). */
  private loadConversation(): void {
    const st = this.s.state ? ["--state", this.s.state] : [];
    const r = this.d.hostCall(["conversations", ...st]);
    if (!r.ok) return;
    const conv = (Array.isArray(r.line?.conversations) ? (r.line?.conversations as HostLine[]) : []).find((c) => str(c.last_session_id) === this.s.resume);
    if (!conv) return;
    const o = this.d.hostCall(["conversations", "--open", str(conv.conversation_id), ...st]);
    if (!o.ok || !o.line) return;
    this.view.messages = [];
    for (const m of Array.isArray(o.line.messages) ? (o.line.messages as HostLine[]) : []) this.add(m.role === "user" ? "user" : "assistant", str(m.text));
    this.system(`Opened "${str(o.line.title ?? conv.conversation_id)}". Your next request continues it. /new starts a fresh one.`);
  }

  // ---- requests ------------------------------------------------------------------------------------------------
  private async request(prompt: string): Promise<void> {
    const updating = updateModeNotice();
    if (updating) return this.system(updating, "warn");
    if (!(await hasModel(this.s, this.d))) return this.system(NO_MODEL, "warn");
    this.add("user", prompt);
    this.current = null;
    this.busy = true;
    this.view.generating = true;
    this.view.overlay = undefined;
    this.s.onBusy?.(true);
    const mon = monitorOf(this.s);
    this.activityMsg = null;
    if (!this.narrationHooked) {
      this.narrationHooked = true;
      // Real activity changes become narration. The compact view keeps ONE line that is rewritten in place; normal and
      // detailed append lines. What each view shows is decided by the monitor (same rules as the classic interface).
      mon.onChange((c) => {
        const t = mon.format(c);
        if (t === null) return;
        if (mon.view === "compact") {
          if (this.activityMsg) this.activityMsg.content = t;
          else this.activityMsg = this.add("system", t, "completed", "info");
        } else this.system(t);
        this.requestDraw();
      });
    }
    const sink = sinkStream();
    try {
      const run = (hostArgs: string[]) =>
        this.d.runSession({
          hostArgs,
          json: false,
          yes: false,
          ask: (line) => this.askApproval(line),
          question: (line) => this.askQuestion(line),
          stdout: sink,
          stderr: sink,
          monitor: mon,
          requestId: mon.newRequestId(),
          serve: this.d.serve?.(this.s),
          onLine: (l) => this.onLine(l),
          onSay: (say) => (this.say = say),
        });
      if (planPreviewEnabled(this.io.env)) this.system(capabilityPlanText(this.s, this.d, prompt).text);
      const compacted = await compactNow(compactTarget(this.s), asyncCall(this.d), false);
      if (compacted) this.system(compacted);
      let args = chatHostArgs(this.s, prompt);
      let out = await run(args);
      // A failure may come with a workaround (no plan, no streaming, continue). The person chooses; nothing is applied on
      // their behalf, the choice lasts for this request only, and the number of re-runs is capped.
      const used: string[] = [];
      for (let round = 0; round < MAX_RERUNS; round++) {
        const offer = offerFor(out.result, used);
        if (!offer) break;
        const id0 = out.result?.session_id;
        if (typeof id0 === "string" && id0) this.s.resume = id0;
        this.system(offer.notice, "warn");
        this.current = null;
        const labels = ["No, leave it", ...offer.choices.map((c) => c.label + (c.description ? ` (${c.description})` : ""))];
        const got = await this.askQuestion({ type: "question_request", question: offer.question, options: labels } as HostLine);
        const idx = got.length ? labels.indexOf(got[0]) : 0;
        if (idx <= 0) break;
        const picked = offer.choices[idx - 1];
        used.push(...picked.extra);
        args = nextArgs(args, picked, out.result);
        this.add("system", "Trying again as you chose.", "completed", "info");
        out = await run(args);
      }
      const id = out.result?.session_id;
      if (typeof id === "string" && id) this.s.resume = id;
      adoptRunResult(this.s, out.result, (t) => this.system(t));
      if (out.code !== 0 && out.code !== 3 && !this.current?.content) this.system(`(exit status ${out.code})`, "warn");
    } catch (e) {
      this.system(renderCommandError(String(e instanceof Error ? e.message : String(e))), "error");
    } finally {
      // A request never stays "working" after it is over, whatever happened.
      if (this.current && this.current.status === "streaming") this.current.status = "failed";
      this.current = null;
      this.busy = false;
      this.say = null;
      this.closedApprovals.clear(); // ids start again with every request
      this.talking = false;
      this.approval = null;
      this.view.generating = false;
      this.s.onBusy?.(false);
      this.updateSuggestions();
      this.requestDraw();
    }
  }

  private assistant(): ChatMessage {
    if (!this.current) this.current = this.add("assistant", "", "streaming");
    return this.current;
  }

  /** One host line -> presentation state. Only what the host reported is shown. */
  private onLine(line: HostLine): void {
    switch (line.type) {
      case "delta": {
        const t = str(line.text);
        if (t) this.assistant().content += t;
        break;
      }
      case "delta_reset":
        if (this.current) this.current.content = "";
        this.system("The provider restarted its answer; the text above was replaced.", "info");
        this.current = null;
        break;
      case "approval_notice":
        if (line.kind === "reply") {
          this.add("assistant", str(line.message));
          this.current = null;
        } else this.system(str(line.message), "warn");
        break;
      case "approval_settled":
      case "approval_withdrawn":
      case "approval_expired": {
        const id = Number(line.id);
        this.closedApprovals.add(id);
        if (this.approval && this.approvalId !== id) break; // another request's card stays
        const open = this.approval;
        this.approval = null;
        this.talking = false;
        this.view.overlay = undefined;
        this.system(line.type !== "approval_settled" ? "That permission request is closed; nothing was approved by it." : line.approved ? "Approved once." : "Declined.");
        open?.("gone");
        break;
      }
      case "notice":
        this.system(str(line.text));
        break;
      case "warning":
        this.system(`warning: ${str(line.message)}`, "warn");
        break;
      case "error":
        this.system(renderCommandError(String(str(line.message))), "error");
        if (this.current) this.current.status = "failed";
        break;
      case "notification":
        this.system(`${str(line.title)}${line.body ? " - " + str(line.body) : ""}`);
        break;
      case "plan":
        this.planLine = line;
        this.unverified = null;
        this.system(renderPlan(line));
        break;
      case "result": {
        this.activityMsg = null;
        this.s.lastRun = line as Record<string, unknown>;
        if (typeof line.tool_memory === "string" && line.tool_memory) this.s.lastToolMemory = line.tool_memory;
        if (typeof line.conversation_id === "string") this.s.conversation = line.conversation_id;
        const outcome = str(line.outcome);
        const text = str(line.final_text);
        const m = this.current ?? (text ? this.assistant() : null);
        if (m) {
          const extra = missingFinal(m.content, text); // the final answer is authoritative; the stream is a preview
          if (extra) m.content = m.content ? m.content.replace(/\s+$/, "") + (extra.startsWith("\n") ? extra : "\n" + extra) : extra;
        }
        if (outcome === "completed") {
          if (m) m.status = "completed";
          if (!m || !m.content) this.system("The request finished but no answer text was returned.", "warn");
        } else {
          if (m) m.status = outcome === "cancelled" ? "cancelled" : "failed";
          this.system(`Request ${outcome || "ended"}${line.detail ? ": " + str(line.detail) : ""} (${str(line.steps)} step(s)).`, outcome === "cancelled" ? "info" : "warn");
        }
        if (prefsOf(this.s).tokens) this.system(tokenLine(line as Record<string, unknown>));
        if (line.suspended === true) this.system("The task is not finished. The work done so far is kept. Type /execution resume to continue it; this also works after restarting Nexdra.", "warn");
        break;
      }
      case "event":
        this.onEvent(line);
        break;
      default:
        break; // unknown host lines are ignored, never shown as if they were results
    }
    this.requestDraw();
  }

  private onEvent(line: HostLine): void {
    const t = str(line.event_type);
    const p = (line.payload ?? {}) as Record<string, unknown>;
    const push = (e: ExecEvent) => {
      this.view.events.push(e);
      if (this.view.events.length > 200) this.view.events.splice(0, this.view.events.length - 200);
    };
    const ms = typeof p.duration_ms === "number" ? p.duration_ms : undefined;
    if (t === "agent.plan.state" && typeof p.unverified === "number") this.unverified = p.unverified;
    if (t === "tool.execution.started") push({ kind: "tool_started", label: str(p.tool_id) });
    else if (t === "tool.execution.completed") push({ kind: "tool_completed", label: str(p.tool_id), ms });
    else if (t === "tool.execution.failed") push({ kind: "tool_failed", label: str(p.tool_id) });
    else if (t === "permission.decided" || t === "permission.auto_granted") {
      const r = renderEvent(line);
      if (r) push({ kind: "info", label: r.trim().split("\n")[0].slice(0, 100) });
    }
  }

  // ---- conversation list (home/inbox) --------------------------------------------------------------------------
  private openInbox(): void {
    const st = this.s.state ? ["--state", this.s.state] : [];
    const r = this.d.hostCall(["conversations", ...st]);
    if (!r.ok) return this.system(renderCommandError(String(r.error)), "error");
    const items = Array.isArray(r.line?.conversations) ? (r.line?.conversations as HostLine[]) : [];
    if (!items.length) return this.system("No conversations in this state folder yet.");
    this.inbox = { items, filter: [], sel: 0 };
    this.drawInbox();
  }

  private inboxVisible(): HostLine[] {
    const f = this.inbox!.filter.join("").toLowerCase();
    return this.inbox!.items.filter((c) => !f || `${str(c.title)} ${str(c.conversation_id)} ${str(c.outcome)}`.toLowerCase().includes(f));
  }

  private drawInbox(): void {
    const ib = this.inbox;
    if (!ib) return;
    const vis = this.inboxVisible();
    ib.sel = Math.max(0, Math.min(ib.sel, vis.length - 1));
    const start = Math.max(0, Math.min(ib.sel - 3, vis.length - 8));
    const lines = [`Filter: ${ib.filter.join("")}\u2588   (${vis.length} of ${ib.items.length})`, ""];
    if (!vis.length) lines.push("No conversation matches.");
    vis.slice(start, start + 8).forEach((c, i) => lines.push(`${start + i === ib.sel ? ">" : " "} ${str(c.title) || str(c.conversation_id)}  ${str(c.updated_at)}  ${str(c.requests ?? 1)} request(s)  ${str(c.outcome)}`));
    lines.push("", "Type to filter, Up/Down choose, Enter opens, Esc closes");
    this.view.overlay = { title: "CONVERSATIONS", lines, style: "accent" };
    this.requestDraw();
  }

  private inboxKey(k: Key): void {
    const ib = this.inbox;
    if (!ib) return;
    if (k.name === "escape" || k.name === "ctrl-c" || k.name === "ctrl-d") {
      this.inbox = null;
      this.view.overlay = undefined;
      return this.requestDraw();
    }
    if (k.name === "up") ib.sel--;
    else if (k.name === "down") ib.sel++;
    else if (k.name === "backspace") ib.filter.pop();
    else if (k.name === "char") {
      ib.filter.push(...graphemes(k.text ?? ""));
      ib.sel = 0;
    } else if (k.name === "enter") {
      const c = this.inboxVisible()[ib.sel];
      if (!c) return;
      this.inbox = null;
      this.view.overlay = undefined;
      const st = this.s.state ? ["--state", this.s.state] : [];
      const o = this.d.hostCall(["conversations", "--open", str(c.conversation_id), ...st]);
      if (!o.ok || !o.line) return this.system(renderCommandError(String(o.error || "could not open the conversation")), "error");
      this.view.messages = [];
      for (const m of Array.isArray(o.line.messages) ? (o.line.messages as HostLine[]) : []) this.add(m.role === "user" ? "user" : "assistant", str(m.text));
      this.s.resume = str(o.line.last_session_id);
      this.s.convId = str(o.line.conversation_id ?? c.conversation_id);
      this.s.convTitle = str(o.line.title ?? "");
      const own = typeof o.line.project_path === "string" ? o.line.project_path : "";
      if (own && existsSync(own)) this.s.workspace = own;
      this.system(`Opened "${str(o.line.title ?? c.conversation_id)}". Your next request continues it. /new starts a fresh one.`);
      return;
    }
    this.drawInbox();
  }

  // ---- questions from the agent (ask_user) -------------------------------------------------------------------------
  private askQuestion(line: HostLine): Promise<string[]> {
    const options = Array.isArray(line.options) ? (line.options as unknown[]).map(String).slice(0, 9) : [];
    const multi = line.multi_select === true && options.length > 0;
    return new Promise((resolve) => {
      this.qstate = { options, multi, chosen: new Set(), text: [], question: str(line.question), resolve };
      this.drawQuestion();
    });
  }

  private drawQuestion(): void {
    const q = this.qstate;
    if (!q) return;
    const lines = [q.question, ""];
    if (q.options.length) {
      q.options.forEach((o, i) => lines.push(`${q.multi ? (q.chosen.has(i) ? "[x]" : "[ ]") : " "} ${i + 1}. ${o}`));
      lines.push("", q.multi ? "Press numbers to toggle, Enter to send, Esc for no answer" : "Press a number to answer, Esc for no answer");
    } else {
      lines.push(`Answer: ${q.text.join("")}\u2588`, "", "Type your answer, Enter to send, Esc for no answer");
    }
    this.view.overlay = { title: "THE AGENT ASKS", lines, style: "accent" };
    this.view.scroll = 0;
    this.requestDraw();
  }

  private questionKey(k: Key): void {
    const q = this.qstate;
    if (!q) return;
    if (k.name === "escape" || k.name === "ctrl-c" || k.name === "ctrl-d") return this.answerQuestion([]);
    if (q.options.length) {
      const n = k.name === "char" && /^[1-9]$/.test(k.text ?? "") ? Number(k.text) - 1 : -1;
      if (n >= 0 && n < q.options.length) {
        if (!q.multi) return this.answerQuestion([q.options[n]]);
        if (q.chosen.has(n)) q.chosen.delete(n);
        else q.chosen.add(n);
        this.drawQuestion();
      } else if (k.name === "enter" && q.multi && q.chosen.size) {
        this.answerQuestion([...q.chosen].sort((a, b) => a - b).map((i) => q.options[i]));
      }
      return; // any other key is ignored: nothing is chosen by accident
    }
    if (k.name === "char") q.text.push(...graphemes(k.text ?? ""));
    else if (k.name === "paste") q.text.push(...graphemes((k.text ?? "").replace(/\s*\n\s*/g, " ")));
    else if (k.name === "backspace") q.text.pop();
    else if (k.name === "enter") {
      const a = q.text.join("").trim();
      if (a) return this.answerQuestion([a]);
    }
    this.drawQuestion();
  }

  private answerQuestion(answers: string[]): void {
    const q = this.qstate;
    this.qstate = null;
    this.view.overlay = undefined;
    this.system(answers.length ? `You answered: ${answers.join(", ")}` : "No answer given; the agent was told nobody replied.", answers.length ? "info" : "warn");
    q?.resolve(answers);
  }

  // ---- permission requests -------------------------------------------------------------------------------------
  private askApproval(line: HostLine): Promise<boolean | "session" | "gone"> {
    const offerSession = str(line.reason).includes("not in this session's permissions");
    this.approvalId = typeof line.id === "number" ? line.id : undefined;
    if (this.approvalId !== undefined && this.closedApprovals.has(this.approvalId)) return Promise.resolve("gone");
    const lines = [
      `Permission: ${str(line.category)}`,
      `Requested by: ${str(line.principal)}`,
      `Target: ${str(line.target)}`,
      `Why you are asked: ${str(line.reason)}`,
      ...(line.risk ? [`Risk: ${str(line.risk)}`] : []),
      "",
      `[A] Allow once   ${offerSession ? "[S] Allow for this session   " : ""}[D] Deny   (Esc also denies)`,
      ...(this.say ? ["[T] Type a message instead (the request stays open)"] : []),
    ];
    this.approvalCard = { title: "PERMISSION REQUIRED", lines, style: "warn" };
    this.view.overlay = this.approvalCard;
    this.view.scroll = 0;
    this.requestDraw();
    return new Promise((resolve) => {
      this.approval = (v) => {
        if (v === "session" && !offerSession) v = true; // never offer more than the host supports
        resolve(v);
      };
    });
  }

  private approvalKey(k: Key): void {
    const c = (k.text ?? "").toLowerCase();
    if (k.name === "char" && c === "t" && this.say) {
      this.talking = true;
      this.view.overlay = undefined;
      this.system("Type your message and press Enter. The permission request stays open. Esc returns to it.");
      this.requestDraw();
    } else if (k.name === "char" && c === "a") this.answer(true);
    else if (k.name === "char" && c === "s") this.answer("session");
    else if ((k.name === "char" && c === "d") || k.name === "escape" || k.name === "ctrl-c" || k.name === "enter" || k.name === "ctrl-d") this.answer(false);
    // any other key is ignored: a stray key is never an approval
  }

  private answer(v: boolean | "session"): void {
    const f = this.approval;
    this.approval = null;
    this.view.overlay = undefined;
    this.system(v === "session" ? "Approved for this session." : v ? "Approved once." : "Declined.", v ? "info" : "warn");
    f?.(v);
  }
}

export async function runWorkspace(s: ReplState, d: Deps, io: WorkspaceIO): Promise<number> {
  return new Workspace(s, d, io).run();
}
