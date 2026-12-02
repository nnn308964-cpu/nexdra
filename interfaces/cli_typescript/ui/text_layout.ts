// Text layout in terminal CELLS, not UTF-16 units. Widths come from menu.ts (the one width table in the project);
// this module adds grapheme-cluster handling (Intl.Segmenter, built into Node: no dependency) so combining marks,
// variation selectors and ZWJ emoji sequences are never split. Text is never reordered or reversed: bidirectional
// shaping is the terminal's job (see docs/TUI.md for the limits).

import { cellWidth } from "../menu.ts";

const seg = new Intl.Segmenter(undefined, { granularity: "grapheme" });

export function graphemes(s: string): string[] {
  const out: string[] = [];
  for (const { segment } of seg.segment(s)) out.push(segment);
  return out;
}

/** Cells taken by one grapheme cluster: the widest of its code points, 2 for an emoji presentation / ZWJ sequence. */
export function graphemeWidth(g: string): number {
  let w = 0;
  let emoji = false;
  for (const ch of g) {
    const c = ch.codePointAt(0) ?? 0;
    if (c === 0xfe0f || c === 0x200d) emoji = true;
    w = Math.max(w, cellWidth(ch));
  }
  if (emoji && w < 2) w = 2;
  if (w === 0 && g.length > 0 && cellWidth(g[0]) === 0) return 0; // a lone combining mark
  return w;
}

export function textWidth(s: string): number {
  let w = 0;
  for (const g of graphemes(s)) w += graphemeWidth(g);
  return w;
}

/** Control characters are never sent to the terminal from message content (they could move the cursor or restyle it). */
export function sanitize(s: string): string {
  // keep \n and \t (expanded); drop ESC and other C0/C1 controls
  return s.replace(/\r\n?/g, "\n").replace(/\t/g, "  ").replace(/[\u0000-\u0009\u000b-\u001f\u007f-\u009f]/g, "");
}

/** Cuts `s` to at most `width` cells, adding an ellipsis when something was removed. */
export function fit(s: string, width: number, ellipsis = "…"): string {
  if (width <= 0) return "";
  if (textWidth(s) <= width) return s;
  const ew = textWidth(ellipsis);
  if (width <= ew) return takeCells(s, width);
  return takeCells(s, width - ew) + ellipsis;
}

export function takeCells(s: string, width: number): string {
  let out = "";
  let w = 0;
  for (const g of graphemes(s)) {
    const gw = graphemeWidth(g);
    if (w + gw > width) break;
    out += g;
    w += gw;
  }
  return out;
}

export function padEnd(s: string, width: number): string {
  const w = textWidth(s);
  return w >= width ? s : s + " ".repeat(width - w);
}

export function padStart(s: string, width: number): string {
  const w = textWidth(s);
  return w >= width ? s : " ".repeat(width - w) + s;
}

/** Wraps text to `width` cells. Explicit newlines are kept (blank lines too); words are kept whole when they fit;
 * longer words are broken at grapheme boundaries. A grapheme wider than the width is dropped to `?` so progress is
 * always made. Every returned line is at most `width` cells. */
export function wrap(text: string, widthIn: number): string[] {
  const width = Math.max(1, Math.floor(widthIn));
  const lines: string[] = [];
  for (const para of sanitize(text).split("\n")) {
    if (para === "") {
      lines.push("");
      continue;
    }
    let line = "";
    let lw = 0;
    const flush = () => {
      lines.push(line.replace(/\s+$/, ""));
      line = "";
      lw = 0;
    };
    for (const token of para.split(/( +)/)) {
      if (token === "") continue;
      const tw = textWidth(token);
      if (/^ +$/.test(token)) {
        if (lw > 0 && lw + tw <= width) {
          line += token;
          lw += tw;
        } else if (lw > 0) flush();
        continue;
      }
      if (lw + tw <= width) {
        line += token;
        lw += tw;
        continue;
      }
      if (lw > 0) flush();
      if (tw <= width) {
        line = token;
        lw = tw;
        continue;
      }
      for (const g of graphemes(token)) {
        let gw = graphemeWidth(g);
        let gg = g;
        if (gw > width) {
          gg = "?";
          gw = 1;
        }
        if (lw + gw > width) flush();
        line += gg;
        lw += gw;
      }
    }
    if (line !== "" || lines.length === 0) flush();
  }
  return lines.length ? lines : [""];
}
