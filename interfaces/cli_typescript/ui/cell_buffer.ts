// A bounded grid of terminal cells. Drawing is clipped to the grid, so a component can never write outside the
// terminal viewport. Rows are compared with the previous frame and only changed rows are sent, so a streamed token
// does not repaint the screen. Colors are optional: with color off the output contains no escape sequences except
// cursor positioning.

import { graphemes, graphemeWidth } from "./text_layout.ts";

export type Style = "" | "dim" | "bold" | "accent" | "ok" | "warn" | "err" | "user" | "assistant" | "inverse";

// BEGIN GENERATED TOKENS (design/tokens.json; run scripts/gen_tokens.py)
const SGR: Record<Style, string> = {
  "": "",
  dim: "\x1b[2m",
  bold: "\x1b[1m",
  accent: "\x1b[36m",
  ok: "\x1b[32m",
  warn: "\x1b[33m",
  err: "\x1b[31m",
  user: "\x1b[34;1m",
  assistant: "\x1b[36;1m",
  inverse: "\x1b[7m",
};
// END GENERATED TOKENS

type Cell = { ch: string; style: Style };

export class CellBuffer {
  readonly cols: number;
  readonly rows: number;
  private cells: Cell[][];

  constructor(cols: number, rows: number) {
    this.cols = Math.max(1, Math.floor(cols));
    this.rows = Math.max(1, Math.floor(rows));
    this.cells = Array.from({ length: this.rows }, () => Array.from({ length: this.cols }, () => ({ ch: " ", style: "" as Style })));
  }

  /** Writes `text` starting at (x, y), clipped to the grid. Wide characters occupy two cells; a wide character that
   * would straddle the right edge is not drawn. Returns the number of cells advanced. */
  put(x: number, y: number, text: string, style: Style = "", maxWidth = Infinity): number {
    if (y < 0 || y >= this.rows) return 0;
    let cx = Math.floor(x);
    const limit = Math.min(this.cols, Number.isFinite(maxWidth) ? cx + maxWidth : this.cols);
    let n = 0;
    for (const g of graphemes(text)) {
      const w = graphemeWidth(g);
      if (w === 0) {
        // a lone combining mark attaches to the previous cell
        if (cx > 0 && cx - 1 < this.cols && cx - 1 >= 0) this.cells[y][cx - 1].ch += g;
        continue;
      }
      if (cx + w > limit) break;
      if (cx >= 0) {
        this.cells[y][cx] = { ch: g, style };
        if (w === 2) this.cells[y][cx + 1] = { ch: "", style };
      }
      cx += w;
      n += w;
    }
    return n;
  }

  fill(x: number, y: number, w: number, h: number, ch = " ", style: Style = ""): void {
    for (let r = y; r < y + h; r++) for (let c = x; c < x + w; c++) if (r >= 0 && r < this.rows && c >= 0 && c < this.cols) this.cells[r][c] = { ch, style };
  }

  /** Plain text of one row (continuation cells of wide characters contribute nothing). Trailing blanks are kept so
   * tests can see exact alignment. */
  rowText(y: number): string {
    return this.cells[y].map((c) => c.ch).join("");
  }

  lines(): string[] {
    return Array.from({ length: this.rows }, (_, y) => this.rowText(y));
  }

  /** The escape-sequence text for one row. */
  private rowAnsi(y: number, color: boolean): string {
    if (!color) return this.rowText(y);
    let out = "";
    let cur: Style = "";
    for (const c of this.cells[y]) {
      if (c.ch === "") continue;
      if (c.style !== cur) {
        out += "\x1b[0m" + SGR[c.style];
        cur = c.style;
      }
      out += c.ch;
    }
    return out + (cur ? "\x1b[0m" : "");
  }

  /** Output that turns `prev` (what the terminal currently shows) into this frame: changed rows only. With no
   * `prev`, every row is written. Each row is positioned absolutely and erased to its end, so no stale text remains. */
  diff(prev: CellBuffer | null, color: boolean): string {
    let out = "";
    for (let y = 0; y < this.rows; y++) {
      const a = this.rowAnsi(y, color);
      if (prev && prev.cols === this.cols && prev.rows === this.rows && prev.rowAnsi(y, color) === a) continue;
      out += `\x1b[${y + 1};1H${a}${color ? "\x1b[0m" : ""}\x1b[K`;
    }
    return out;
  }
}
