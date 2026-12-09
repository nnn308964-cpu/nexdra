// A minimal terminal emulator for tests: enough of the ANSI/VT behaviour that the widgets use (printing with
// deferred wrap, CR, LF, BS, cursor up/down/forward/back, erase in line/display, SGR ignored). It lets the tests
// assert what a user would SEE after a sequence of key presses, including that nothing is left behind.
import { PassThrough, Writable } from "node:stream";
import type { TermIn, TermOut } from "../tui.ts";

export class Screen {
  rows: string[][] = [[]];
  r = 0;
  c = 0;
  wrap = false;
  readonly cols: number;

  constructor(cols: number) {
    this.cols = cols;
  }

  private row(): string[] {
    while (this.rows.length <= this.r) this.rows.push([]);
    return this.rows[this.r];
  }

  private put(ch: string) {
    if (this.wrap) {
      this.r++;
      this.c = 0;
      this.wrap = false;
    }
    const row = this.row();
    while (row.length < this.c) row.push(" ");
    row[this.c] = ch;
    if (this.c === this.cols - 1) this.wrap = true;
    else this.c++;
  }

  write(s: string) {
    const cs = Array.from(s);
    for (let i = 0; i < cs.length; i++) {
      const ch = cs[i];
      if (ch === "\x1b" && cs[i + 1] === "[") {
        let j = i + 2;
        let params = "";
        while (j < cs.length && !/[\x40-\x7e]/.test(cs[j])) params += cs[j++];
        const fin = cs[j];
        const n = params === "" ? 1 : parseInt(params, 10) || 0;
        this.wrap = false;
        if (fin === "A") this.r = Math.max(0, this.r - n);
        else if (fin === "B") this.r += n;
        else if (fin === "C") this.c = Math.min(this.cols - 1, this.c + n);
        else if (fin === "D") this.c = Math.max(0, this.c - n);
        else if (fin === "K") this.row().length = Math.min(this.row().length, this.c);
        else if (fin === "J") {
          this.row().length = Math.min(this.row().length, this.c);
          this.rows.length = Math.min(this.rows.length, this.r + 1);
        }
        i = j;
      } else if (ch === "\r") {
        this.c = 0;
        this.wrap = false;
      } else if (ch === "\n") {
        this.r++;
        this.wrap = false;
      } else if (ch === "\b") {
        this.c = Math.max(0, this.c - 1);
        this.wrap = false;
      } else this.put(ch);
    }
  }

  /** Visible text, right-trimmed, without trailing blank rows. */
  lines(): string[] {
    const l = this.rows.map((r) => r.join("").replace(/\s+$/, ""));
    while (l.length > 0 && l[l.length - 1] === "") l.pop();
    return l;
  }
}

export function fakeTerminal(cols = 60) {
  const screen = new Screen(cols);
  const raw: string[] = [];
  const input = new PassThrough() as unknown as TermIn & { rawModes: boolean[] };
  input.rawModes = [];
  (input as { isTTY: boolean }).isTTY = true;
  (input as { setRawMode: (b: boolean) => void }).setRawMode = (b) => {
    input.rawModes.push(b);
  };
  const output = new Writable({
    write(chunk, _enc, cb) {
      const s = chunk.toString();
      raw.push(s);
      screen.write(s);
      cb();
    },
  }) as unknown as TermOut;
  (output as { columns: number }).columns = cols;
  const type = async (s: string) => {
    // A person's Enter is its own key press. Text followed by Enter in one string is typed as text, then Enter, as on a real
    // terminal (one read holding text and a newline is a paste, which is never submitted). Strings with several lines or
    // escape sequences are written as they are.
    const m = /^([^\r\n\x1b]{2,})([\r\n]+)$/.exec(s);
    if (m) {
      (input as unknown as PassThrough).write(m[1]);
      await new Promise((r) => setImmediate(r));
      await new Promise((r) => setImmediate(r));
      s = m[2];
    }
    (input as unknown as PassThrough).write(s);
    await new Promise((r) => setImmediate(r));
    await new Promise((r) => setImmediate(r));
    // A lone Escape is only recognised after a short wait for the rest of a possible escape sequence, as on a real terminal.
    if (/\x1b$/.test(s)) await new Promise((r) => setTimeout(r, 80));
  };
  return { screen, input, output, type, raw };
}
