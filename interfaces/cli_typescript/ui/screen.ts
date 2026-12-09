// Screen ownership and terminal lifecycle for the full-screen workspace: alternate screen, hidden cursor, bracketed
// paste, resize, and cleanup that runs on every exit path. Nothing here decides what is drawn (see frame.ts) or what
// a key means (see keys.ts / the controller).

import { CellBuffer } from "./cell_buffer.ts";

export type ScreenOut = NodeJS.WritableStream & { columns?: number; rows?: number; isTTY?: boolean; on?: (e: string, f: () => void) => unknown; off?: (e: string, f: () => void) => unknown };

export type Env = Record<string, string | undefined>;

/** Full-screen rendering is allowed only on an interactive, capable terminal and never in JSON mode. */
export function fullScreenSupported(out: ScreenOut, env: Env, json = false): { ok: boolean; reason?: string } {
  if (json) return { ok: false, reason: "JSON mode keeps its plain output" };
  if (!out.isTTY) return { ok: false, reason: "output is not a terminal" };
  if ((env.TERM ?? "") === "dumb") return { ok: false, reason: "TERM=dumb" };
  if (env.TERM === undefined && process.platform !== "win32") return { ok: false, reason: "TERM is not set" };
  return { ok: true };
}

export function colorEnabled(env: Env): boolean {
  return env.NO_COLOR === undefined && (env.TERM ?? "") !== "dumb";
}

// ?1007l: the terminal must not translate wheel or touch scrolling into Up/Down arrows on the alternate screen (they would
// recall command history into the input line). It is set back before leaving.
const ENTER = "\x1b[?1049h\x1b[?1007l\x1b[?25l\x1b[?2004h\x1b[2J";
const LEAVE = "\x1b[0m\x1b[?2004l\x1b[?25h\x1b[?1007h\x1b[?1049l";
// Mouse wheel reporting. Elsewhere it is opt-in (NEXDRA_MOUSE=1): while a terminal reports the mouse, selecting text to copy it needs Shift.
// On Termux it is ON by default, because it is the only thing that makes touch scrolling safe: on the alternate screen Termux turns every
// row of a finger swipe into an Up/Down ARROW KEY unless the application asked for mouse reporting (read from Termux's TerminalView.doScroll;
// it ignores DECSET 1007), and arrow keys recall command history. With mouse reporting on, a swipe becomes wheel events (SGR button 64/65),
// which this interface turns into scrolling. NEXDRA_MOUSE=0 turns it off again.
export function isTermux(env: Env): boolean {
  return env.TERMUX_VERSION !== undefined || (env.PREFIX ?? "").includes("com.termux");
}
export function mouseWanted(env: Env): boolean {
  return env.NEXDRA_MOUSE === "1" || (env.NEXDRA_MOUSE !== "0" && isTermux(env));
}
const MOUSE_ON = "\x1b[?1000h\x1b[?1006h";
const MOUSE_OFF = "\x1b[?1006l\x1b[?1000l";

export class Screen {
  private prev: CellBuffer | null = null;
  private active = false;
  private onResize: (() => void) | null = null;
  readonly color: boolean;
  readonly mouse: boolean;

  private out: ScreenOut;

  constructor(out: ScreenOut, env: Env = process.env) {
    this.out = out;
    this.color = colorEnabled(env);
    this.mouse = mouseWanted(env);
  }

  get isActive(): boolean {
    return this.active;
  }

  size(): { cols: number; rows: number } {
    return { cols: Math.max(1, this.out.columns ?? 80), rows: Math.max(1, this.out.rows ?? 24) };
  }

  /** Takes over the terminal. `onResize` is called after the new size has been recorded; the caller redraws. */
  enter(onResize: () => void): void {
    if (this.active) return;
    this.active = true;
    this.prev = null;
    this.out.write(ENTER + (this.mouse ? MOUSE_ON : ""));
    this.onResize = () => {
      this.prev = null; // a resized terminal may have reflowed: repaint everything
      this.out.write("\x1b[2J");
      onResize();
    };
    this.out.on?.("resize", this.onResize);
  }

  /** Draws a frame (changed rows only) and places the cursor, or hides it when `cursor` is null. */
  draw(buf: CellBuffer, cursor: { x: number; y: number } | null): void {
    if (!this.active) return;
    const body = buf.diff(this.prev, this.color);
    this.prev = buf;
    const cur = cursor ? `\x1b[${cursor.y + 1};${cursor.x + 1}H\x1b[?25h` : "\x1b[?25l";
    this.out.write("\x1b[?2026h" + body + cur + "\x1b[?2026l");
  }

  /** Restores the terminal. Safe to call any number of times, from any exit path. */
  leave(): void {
    if (!this.active) return;
    this.active = false;
    if (this.onResize) this.out.off?.("resize", this.onResize);
    this.onResize = null;
    this.out.write((this.mouse ? MOUSE_OFF : "") + LEAVE);
  }

  /** Runs `fn` with the screen owned and guarantees cleanup: normal return, exception, or process signal. */
  async run<T>(onResize: () => void, fn: () => Promise<T>): Promise<T> {
    const bail = () => this.leave();
    // A signal handler replaces the default "terminate", so it must restore the terminal and then exit itself.
    const onTerm = () => {
      this.leave();
      process.exit(143);
    };
    const onHup = () => {
      this.leave();
      process.exit(129);
    };
    process.once("exit", bail);
    process.once("SIGTERM", onTerm);
    process.once("SIGHUP", onHup);
    try {
      this.enter(onResize);
      return await fn();
    } finally {
      this.leave();
      process.off("exit", bail);
      process.off("SIGTERM", onTerm);
      process.off("SIGHUP", onHup);
    }
  }
}
