// The one place the interactive CLI writes to the screen. It adds no policy: it decides *how* text is shown, not what.
//
//  * Every line has a category (chat, terminal.stdout, terminal.stderr, status, activity, approval, system, diagnostic).
//  * Text that comes from a command (terminal.*) is data: control sequences are removed (a program cannot move the cursor,
//    retitle the window or clear the screen through this path), colours are kept only when colour is on.
//  * Output that arrives while the person is typing is printed above the prompt, which is then redrawn (never into the
//    middle of what they are typing).
//  * Output that arrives while a request is streaming an answer is held (status and activity lines only) and shown when it ends,
//    so it can never cut a sentence in half.
// Focus mode (an interactive terminal session) bypasses sanitising on purpose: that is a real terminal, and the person asked for it.

export type Category = "chat" | "terminal.stdout" | "terminal.stderr" | "status" | "activity" | "approval" | "system" | "diagnostic";

/** What the coordinator needs from a terminal: raw writes, the width, colour, and (when a prompt is being edited) a way to clear and redraw it. */
export interface Sink {
  write(text: string): void;
  columns?: number;
  color: boolean;
  promptHooks?: { clear(): void; redraw(): void } | null;
}

const SGR = /\x1b\[[0-9;]*m/g;

/** Command output made safe to show: no escape sequences other than colour (and none at all when colour is off), no control
 * characters other than newline and tab; carriage returns become line breaks (progress bars still read in order). */
export function sanitize(text: string, keepColor: boolean): string {
  let t = text.replace(/[\u0000\u0001]/g, "").replace(/\r\n/g, "\n");
  const colours: string[] = [];
  if (keepColor) t = t.replace(SGR, (m) => `\u0000${colours.push(m) - 1}\u0001`);
  t = t
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?/g, "") // operating-system commands (window title, hyperlinks)
    .replace(/\x1b[PX^_][^\x1b]*(?:\x1b\\)?/g, "") // device control, SOS, PM, APC strings
    .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "") // control sequences (cursor, erase, ...)
    .replace(/\x1b[@-Z\\-_]/g, "") // two-character escapes
    .replace(/\x1b/g, "")
    .replace(/\r/g, "\n")
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/g, (c) => (c === "\u0000" || c === "\u0001" ? c : ""));
  if (keepColor) t = t.replace(/\u0000(\d+)\u0001/g, (_m, i) => colours[Number(i)] ?? "");
  else t = t.replace(/[\u0000\u0001]/g, "");
  return t;
}

const HELD: Category[] = ["status", "activity"];

export class OutputCoordinator {
  private held: string[] = [];
  private busy = false;
  private sink: Sink;
  constructor(sink: Sink) {
    this.sink = sink;
  }

  get columns(): number {
    return Math.max(20, this.sink.columns ?? 80);
  }
  get color(): boolean {
    return this.sink.color;
  }

  /** Shows `text` (a trailing newline is added when missing). */
  write(category: Category, text: string): void {
    const clean = category.startsWith("terminal.") ? sanitize(text, this.sink.color) : this.sink.color ? text : text.replace(SGR, "");
    const body = clean.endsWith("\n") ? clean : clean + "\n";
    if (this.busy && HELD.includes(category)) {
      this.held.push(body);
      return;
    }
    this.show(body);
  }

  /** Text from a stream write (answers, notices): shown as given, but never in the middle of a prompt being edited. */
  stream(text: string): void {
    this.show(text, false);
  }

  /** Shows text exactly as given (focus mode and streamed model text). */
  raw(text: string): void {
    this.sink.write(text);
  }

  /** While a request streams, status and activity lines wait; they are shown when it ends. */
  setBusy(busy: boolean): void {
    this.busy = busy;
    if (!busy && this.held.length > 0) {
      const all = this.held.join("");
      this.held = [];
      this.show(all);
    }
  }

  private show(body: string, lines = true): void {
    const h = this.sink.promptHooks;
    const text = h && lines ? body.replace(/\n/g, "\r\n") : body;
    if (h) {
      h.clear();
      this.sink.write(text);
      h.redraw();
    } else {
      this.sink.write(text);
    }
  }
}

/**
 * A stream whose every write goes through the coordinator (so the rest of the CLI, which writes to "its output stream", has no way
 * around the single writer). Everything else (columns, isTTY, events) is the real stream's.
 */
export function through<T extends object>(real: T, co: OutputCoordinator): T {
  return new Proxy(real, {
    get(target, key) {
      if (key === "write") {
        return (chunk: unknown, enc?: unknown, cb?: unknown) => {
          co.stream(typeof chunk === "string" ? chunk : Buffer.from(chunk as Uint8Array).toString("utf8"));
          const done = typeof enc === "function" ? enc : typeof cb === "function" ? cb : undefined;
          (done as (() => void) | undefined)?.();
          return true;
        };
      }
      const v = Reflect.get(target, key, target);
      return typeof v === "function" ? v.bind(target) : v;
    },
  });
}
