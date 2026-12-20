// Interactive terminal widgets over raw-mode input: a line editor with a live slash-command menu, a filterable
// picker and hidden input. All drawing goes through `Painter`, which redraws from the start of its block on
// every key (move to the block's first row, clear to the end of the screen, repaint), so nothing is left behind.
// Assumption (documented in docs/FEATURES.md): every character is one terminal column wide.

import type { Readable, Writable } from "node:stream";
import { newParseState, parseKeys, type Key } from "./keys.ts";
import { diag } from "./diag.ts";
import { cellWidth, displayWidth, menuActive, menuEntries, rowText, windowOf, type ArgItem, type Command, type MenuEntry } from "./menu.ts";

export type TermIn = Readable & { isTTY?: boolean; setRawMode?: (on: boolean) => unknown };
export type TermOut = Writable & { columns?: number; isTTY?: boolean };

export type LineResult = { kind: "line"; text: string } | { kind: "eof" } | { kind: "interrupt" };

const ESC = "\x1b";
const REVERSE = `${ESC}[7m`;
const DIM = `${ESC}[2m`;
const BOLD = `${ESC}[1m`;
const RESET = `${ESC}[0m`;
const MAX_MENU_ROWS = 6;

export class Terminal {
  readonly input: TermIn;
  readonly output: TermOut;
  readonly color: boolean;
  /** Set while a line is being edited: lets other output appear above the prompt (see output.ts). */
  promptHooks: { clear(): void; redraw(): void } | null = null;

  constructor(input: TermIn, output: TermOut, color: boolean = false) {
    this.input = input;
    this.output = output;
    this.color = color;
  }

  get cols(): number {
    return Math.max(20, this.output.columns ?? 80);
  }

  write(s: string): void {
    this.output.write(s);
  }

  style(code: string, s: string): string {
    return this.color ? `${code}${s}${RESET}` : s;
  }

  /** Runs `onKey` for every key until it returns a value. Raw mode is always restored, including on errors. */
  interact<T>(eof: T, onKey: (k: Key) => { value: T } | null, render: () => void): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      const inp = this.input;
      const wasRaw = (inp as { isRaw?: boolean }).isRaw === true;
      let finished = false;
      const pst = newParseState();
      let holdTimer: ReturnType<typeof setTimeout> | undefined;
      const cleanup = () => {
        if (inp.isTTY) this.output.write(`${ESC}[?2004l`);
        if (holdTimer) clearTimeout(holdTimer);
        inp.off("data", onData);
        inp.off("end", onEnd);
        try {
          inp.setRawMode?.(wasRaw);
        } catch {
          /* terminal already gone */
        }
        inp.pause();
        diag("interact-end", { restoredRaw: wasRaw });
      };
      const done = (v: T) => {
        if (finished) return;
        finished = true;
        cleanup();
        resolve(v);
      };
      const onEnd = () => done(eof);
      const onData = (d: Buffer | string, final = false) => {
        try {
          if (holdTimer) clearTimeout(holdTimer);
          const text = typeof d === "string" ? d : d.toString("utf8");
          diag("input", { chunk: describeChunk(text) });
          for (const k of parseKeys(text, pst, final)) {
            const r = onKey(k);
            if (r) return done(r.value);
          }
          // An unfinished escape sequence is waiting for its rest; if nothing arrives it was the Escape key.
          if (pst.pending && !pst.inPaste) holdTimer = setTimeout(() => onData("", true), 60);
          render();
        } catch (e) {
          if (!finished) {
            finished = true;
            cleanup();
            reject(e);
          }
        }
      };
      diag("interact-start", { tty: inp.isTTY === true, wasRaw, cols: this.cols });
      inp.setRawMode?.(true);
      if (inp.isTTY) this.output.write(`${ESC}[?2004h`); // ask the terminal to mark pasted text
      inp.setEncoding?.("utf8");
      inp.on("data", onData);
      inp.on("end", onEnd);
      inp.resume();
      render();
    });
  }
}

/** What arrived, without its content: only the number of printable characters and the exact control bytes. Used by
 * NEXDRA_INPUT_DEBUG so a terminal's paste behaviour can be diagnosed without ever writing a typed secret anywhere. */
export function describeChunk(text: string): string {
  const out: string[] = [];
  let printable = 0;
  for (const c of text) {
    const cp = c.codePointAt(0) as number;
    if (cp < 0x20 || cp === 0x7f) {
      if (printable) out.push(`text*${printable}`), (printable = 0);
      out.push(`0x${cp.toString(16).padStart(2, "0")}`);
    } else printable++;
  }
  if (printable) out.push(`text*${printable}`);
  return `${Array.from(text).length} chars: ${out.join(" ")}`;
}

/** Draws one block (a head line that may wrap, then extra rows) and repaints it in place. */
export class Painter {
  private cursorRow = 0;
  private t: Terminal;

  constructor(t: Terminal) {
    this.t = t;
  }

  /** `headPlainLen` is the visible length of `head`; `cursorIdx` is the cursor's offset within the head. Rows must
   * be shorter than the terminal width so they never wrap. */
  draw(head: string, headPlainLen: number, cursorIdx: number, rows: string[]): void {
    const cols = this.t.cols;
    let out = "";
    if (this.cursorRow > 0) out += `${ESC}[${this.cursorRow}A`;
    out += `\r${ESC}[J${head}`;
    if (headPlainLen > 0 && headPlainLen % cols === 0) out += " \r"; // settle the pending wrap so rows match the maths
    for (const r of rows) out += `\r\n${r}`;
    const endRow = Math.floor(headPlainLen / cols) + rows.length;
    const targetRow = Math.floor(cursorIdx / cols);
    const targetCol = cursorIdx % cols;
    out += "\r";
    if (endRow - targetRow > 0) out += `${ESC}[${endRow - targetRow}A`;
    if (targetCol > 0) out += `${ESC}[${targetCol}C`;
    this.cursorRow = targetRow;
    this.t.write(out);
  }

  /** Erases the block (the cursor ends where it started); the next `draw` repaints it. */
  clear(): void {
    let out = "";
    if (this.cursorRow > 0) out += `${ESC}[${this.cursorRow}A`;
    out += `\r${ESC}[J`;
    this.cursorRow = 0;
    this.t.write(out);
  }

  /** Removes the block and leaves `finalLine` (plain text, may be empty) followed by a newline. */
  finish(finalLine: string): void {
    let out = "";
    if (this.cursorRow > 0) out += `${ESC}[${this.cursorRow}A`;
    out += `\r${ESC}[J${finalLine}\r\n`;
    this.cursorRow = 0;
    this.t.write(out);
  }
}

function menuRows(t: Terminal, matches: MenuEntry[], sel: number, label: string): string[] {
  const width = t.cols - 1;
  if (matches.length === 0) return [t.style(DIM, rowText(false, "", label === "COMMANDS" ? "no matching command" : "nothing starts with that", 0, width))];
  const nameWidth = Math.max(...matches.map((c) => c.name.length));
  const { start, end } = windowOf(matches.length, sel, MAX_MENU_ROWS);
  const rows: string[] = [];
  for (let i = start; i < end; i++) {
    const text = rowText(i === sel, matches[i].name, matches[i].description, nameWidth, width);
    rows.push(i === sel ? t.style(REVERSE, text) : text);
  }
  rows.push(t.style(DIM, rowText(false, "", `${label} ${start + 1}-${end} / ${matches.length}  Up/Down navigate, Enter select, Tab complete, Esc close`, 0, width)));
  return rows;
}

export type ReadLineOptions = {
  prompt: string;
  commands: Command[];
  history?: string[];
  /** The items a command offers after its name (argument completion); null or unset: none. */
  args?: (command: string, words: string[]) => ArgItem[] | null;
  /** A paste long enough to become an attachment: the label to show and submit instead of the text (null: insert it normally). */
  longPaste?: (text: string) => { value: string; shown: string } | null;
};

/** One unit of the edit buffer: a typed character, or a whole multi-line paste shown as a short label. Editing keys
 * move and delete whole units, so a paste is never half-deleted and its newlines never submit the line. */
type Atom = { value: string; shown: string; width: number };

const charAtom = (ch: string): Atom => ({ value: ch, shown: ch, width: cellWidth(ch) });

function pasteAtom(text: string): Atom {
  const lines = text.split("\n").length;
  const shown = `[pasted ${lines} lines, ${Array.from(text).length} characters]`;
  return { value: text, shown, width: shown.length };
}

/** Atoms for text that is inserted or recalled: multi-line text stays one unit. */
function atomsOf(text: string): Atom[] {
  return text.includes("\n") ? [pasteAtom(text)] : Array.from(text).map(charAtom);
}

/** Reads one line (which may hold a multi-line paste). While the line is "/word" a filterable command menu is shown
 * under it; Enter inserts the highlighted command into the line (a second Enter submits it; commands that take
 * arguments get a trailing space so the arguments can be typed). */
export async function readLine(t: Terminal, o: ReadLineOptions): Promise<LineResult> {
  const history = o.history ?? [];
  let buf: Atom[] = [];
  let cur = 0;
  let sel = 0;
  let hidden = false;
  let hist = history.length;
  let draft = "";
  const p = new Painter(t);
  const text = () => buf.map((a) => a.value).join("");
  const shown = () => buf.map((a) => a.shown).join("");
  const promptWidth = displayWidth(o.prompt);
  const menuOn = o.commands.length > 0;
  const matches = () => (menuOn && !hidden ? menuEntries(o.commands, text(), o.args ?? (() => null)) : null);
  const edited = () => {
    sel = 0;
    hidden = false;
  };
  const set = (s: string) => {
    buf = atomsOf(s);
    cur = buf.length;
  };
  const prompt = t.style(BOLD, o.prompt);
  // False after a repaint that threw. Enter then submits the text as typed instead of running a highlighted command
  // from a menu the user may never have seen, so a rendering failure cannot run anything unintended.
  let menuVisible = true;

  const render = () => {
    const m = matches();
    if (m && sel >= m.length) sel = Math.max(0, m.length - 1);
    const total = promptWidth + buf.reduce((n, a) => n + a.width, 0);
    const at = promptWidth + buf.slice(0, cur).reduce((n, a) => n + a.width, 0);
    try {
      p.draw(prompt + shown(), total, at, m ? menuRows(t, m, sel, menuActive(text()) ? "COMMANDS" : "ITEMS") : []);
      menuVisible = true;
    } catch (e) {
      menuVisible = false;
      diag("render-failed", { error: e instanceof Error ? e.name : "error" });
      return;
    }
    diag("render", { menu: m !== null && m.length > 0, rows: m ? m.length : 0, units: buf.length });
  };

  const onKey = (k: Key): { value: LineResult } | null => {
    const m = matches();
    switch (k.name) {
      case "char":
        buf.splice(cur++, 0, charAtom(k.text!));
        edited();
        break;
      case "paste": {
        const long = o.longPaste?.(k.text ?? "");
        const atoms = long ? [{ value: long.value, shown: long.shown, width: displayWidth(long.shown) }] : atomsOf(k.text ?? "");
        buf.splice(cur, 0, ...atoms);
        cur += atoms.length;
        edited();
        break;
      }
      case "backspace":
        if (cur > 0) buf.splice(--cur, 1);
        edited();
        break;
      case "delete":
        buf.splice(cur, 1);
        edited();
        break;
      case "left":
        cur = Math.max(0, cur - 1);
        break;
      case "right":
        cur = Math.min(buf.length, cur + 1);
        break;
      case "home":
      case "ctrl-a":
        cur = 0;
        break;
      case "end":
      case "ctrl-e":
        cur = buf.length;
        break;
      case "ctrl-u":
        buf.splice(0, cur);
        cur = 0;
        edited();
        break;
      case "ctrl-w": {
        let i = cur;
        while (i > 0 && buf[i - 1].value === " ") i--;
        while (i > 0 && buf[i - 1].value !== " ") i--;
        buf.splice(i, cur - i);
        cur = i;
        edited();
        break;
      }
      case "up":
      case "down": {
        if (m && m.length > 0) {
          sel = (sel + (k.name === "down" ? 1 : m.length - 1)) % m.length;
        } else if (history.length > 0) {
          if (hist === history.length) draft = text();
          hist = k.name === "up" ? Math.max(0, hist - 1) : Math.min(history.length, hist + 1);
          set(hist === history.length ? draft : history[hist]);
          edited();
        }
        break;
      }
      case "tab":
        if (m && m.length > 0) {
          set(m[sel].insert);
          edited();
        }
        break;
      case "escape":
        if (m) hidden = true;
        break;
      case "enter": {
        if (m && m.length > 0 && menuVisible) {
          // First Enter only inserts the highlighted command so it can be inspected or edited; the menu closes
          // because the line is no longer a bare "/word" when it has a trailing space, and otherwise the next Enter
          // submits it. Commands that take arguments get a trailing space.
          // When the line already is exactly that command, there is nothing to insert: Enter submits it.
          const insert = m[sel].insert;
          if (insert !== text()) {
            set(insert);
            edited();
            hidden = true;
            break;
          }
        }
        const line = text();
        p.finish(o.prompt + shown());
        return { value: { kind: "line", text: line } };
      }
      case "ctrl-c":
        if (buf.length > 0) {
          set("");
          edited();
          break;
        }
        p.finish(o.prompt);
        return { value: { kind: "interrupt" } };
      case "ctrl-d":
        if (buf.length === 0) {
          p.finish(o.prompt);
          return { value: { kind: "eof" } };
        }
        buf.splice(cur, 1);
        edited();
        break;
    }
    return null;
  };
  t.promptHooks = { clear: () => p.clear(), redraw: render };
  try {
    return await t.interact<LineResult>({ kind: "eof" }, onKey, render);
  } finally {
    t.promptHooks = null;
  }
}

export type PickItem<T> = { label: string; description?: string; value: T };

/** A filterable list: type to narrow, Up/Down to move, Enter to choose, Esc to cancel (returns null). */
export async function pick<T>(t: Terminal, title: string, items: PickItem<T>[]): Promise<T | null> {
  let filter = "";
  let sel = 0;
  const p = new Painter(t);
  const head = `${title} `;
  const visible = () => {
    const words = filter.toLowerCase().split(/\s+/).filter(Boolean);
    return items.filter((i) => words.every((w) => `${i.label} ${i.description ?? ""}`.toLowerCase().includes(w)));
  };
  const render = () => {
    const v = visible();
    if (sel >= v.length) sel = Math.max(0, v.length - 1);
    const width = t.cols - 1;
    const rows: string[] = [];
    if (v.length === 0) rows.push(t.style(DIM, rowText(false, "", "nothing matches", 0, width)));
    else {
      const nameWidth = Math.min(48, Math.max(...v.map((i) => i.label.length)));
      const { start, end } = windowOf(v.length, sel, 10);
      for (let i = start; i < end; i++) {
        const text = rowText(i === sel, v[i].label, v[i].description ?? "", nameWidth, width);
        rows.push(i === sel ? t.style(REVERSE, text) : text);
      }
    }
    rows.push(t.style(DIM, rowText(false, "", `${v.length}/${items.length}  type to filter, Up/Down, Enter choose, Esc cancel`, 0, width)));
    p.draw(t.style(BOLD, head) + filter, displayWidth(head + filter), displayWidth(head + filter), rows);
  };
  const onKey = (k: Key): { value: T | null } | null => {
    const v = visible();
    switch (k.name) {
      case "char":
        filter += k.text;
        sel = 0;
        break;
      case "paste":
        filter += (k.text ?? "").replace(/\s+/g, " ").trim();
        sel = 0;
        break;
      case "backspace":
        filter = Array.from(filter).slice(0, -1).join("");
        sel = 0;
        break;
      case "ctrl-u":
        filter = "";
        sel = 0;
        break;
      case "up":
      case "down":
        if (v.length > 0) sel = (sel + (k.name === "down" ? 1 : v.length - 1)) % v.length;
        break;
      case "enter":
        if (v.length > 0) {
          p.finish(`${head}${v[sel].label}`);
          return { value: v[sel].value };
        }
        break;
      case "escape":
      case "ctrl-c":
      case "ctrl-d":
        p.finish(`${head}(cancelled)`);
        return { value: null };
    }
    return null;
  };
  return t.interact<T | null>(null, onKey, render);
}

/** Reads text without echoing it (for API keys). Esc or Ctrl-C cancels (null).
 *
 * The prompt is written once, on its own line. Only a short status line below it is repainted ("12 characters"),
 * and that line is always shorter than the narrowest terminal we draw for, so it can never wrap: repainting a line
 * that wraps with "\r" leaves the earlier rows behind, which on a phone-width terminal stacks one line per
 * keystroke. A paste delivered one character per read therefore changes one line, not the screen. */
export async function readSecret(t: Terminal, prompt: string): Promise<string | null> {
  let buf = "";
  let started = false;
  const status = () => (buf.length === 0 ? "" : `[${buf.length} characters]`.slice(0, Math.max(8, t.cols - 1)));
  const draw = () => {
    if (!started) {
      started = true;
      t.write(`${prompt}\r\n`);
    }
    t.write(`\r${ESC}[K${status()}`);
  };
  const end = (note: string) => t.write(`\r${ESC}[K${note}\r\n`);
  const onKey = (k: Key): { value: string | null } | null => {
    switch (k.name) {
      case "char":
        buf += k.text;
        break;
      case "paste":
        buf += (k.text ?? "").replace(/[\r\n]+/g, ""); // a key is one line; stray line breaks from copying are dropped
        break;
      case "backspace":
        buf = Array.from(buf).slice(0, -1).join("");
        break;
      case "ctrl-u":
        buf = "";
        break;
      case "enter":
        end(`(hidden, ${Array.from(buf).length} characters received)`);
        return { value: buf };
      case "escape":
      case "ctrl-c":
      case "ctrl-d":
        end("(cancelled)");
        return { value: null };
    }
    return null;
  };
  return t.interact<string | null>(null, onKey, draw);
}
