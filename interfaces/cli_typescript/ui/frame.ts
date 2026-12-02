// One frame of the conversation workspace: header, scrollable viewport, optional execution sidebar, status line and
// the persistent bottom composer, drawn into a bounded CellBuffer. Pure: state in, buffer out.
// Only information that exists is shown: no model, connection state or timing is displayed unless supplied.

import { CellBuffer, type Style } from "./cell_buffer.ts";
import { computeLayout, type Layout } from "./geometry.ts";
import { RowCache, ASCII_GLYPHS, UNICODE_GLYPHS, type ChatMessage, type Row } from "./messages.ts";
import { fit, graphemes, graphemeWidth, padEnd, takeCells, textWidth, wrap } from "./text_layout.ts";

/** A real Host event, reduced to what is displayed. `ms` only when the Host measured it. */
export type ExecEvent = { kind: "tool_started" | "tool_completed" | "tool_failed" | "info"; label: string; ms?: number };

export type HeaderInfo = { version?: string; connected?: boolean; model?: string; title?: string };

export type ViewState = {
  messages: ChatMessage[];
  input: string;
  /** Cursor position as a grapheme index into `input`. */
  cursor: number;
  /** Rows scrolled up from the bottom (0 = following the newest). */
  scroll: number;
  generating: boolean;
  header: HeaderInfo;
  events: ExecEvent[];
  unicode: boolean;
  sidebar?: boolean;
  /** A modal box drawn at the bottom of the viewport (a permission request, command suggestions). */
  overlay?: { title: string; lines: string[]; style: Style };
};

export type Frame = { buffer: CellBuffer; layout: Layout; cursor: { x: number; y: number } | null; maxScroll: number; shownScroll: number };

const ICON = { tool_started: "◉", tool_completed: "✓", tool_failed: "✗", info: "·" } as const;
const ICON_ASCII = { tool_started: "*", tool_completed: "+", tool_failed: "x", info: "-" } as const;

function drawRow(buf: CellBuffer, x: number, y: number, maxW: number, r: Row): void {
  let cx = x + r.indent;
  for (const p of r.parts) cx += buf.put(cx, y, p.text, p.style, x + maxW - cx);
}

function header(buf: CellBuffer, L: Layout, h: HeaderInfo, unicode: boolean): void {
  if (L.header.h === 0) return;
  const g = unicode ? UNICODE_GLYPHS : ASCII_GLYPHS;
  const left = "NEXDRA" + (h.version ? ` v${h.version}` : "");
  const parts: string[] = [];
  if (h.connected !== undefined) parts.push(h.connected ? (unicode ? "● Connected" : "Connected") : (unicode ? "○ Offline" : "Offline"));
  if (h.model) parts.push(`Model: ${h.model}`);
  const right = parts.join("  ");
  const inner = L.cols - (L.boxed ? 4 : 0);
  const gap = Math.max(1, inner - textWidth(left) - textWidth(right));
  let line = left + " ".repeat(gap) + right;
  if (textWidth(line) > inner) line = fit(left, inner);
  const y0 = L.header.y;
  if (L.boxed) {
    buf.put(0, y0, g.tl + g.h.repeat(L.cols - 2) + g.tr, "accent");
    buf.put(0, y0 + 1, g.v + " ", "accent");
    buf.put(2, y0 + 1, line, "bold", inner);
    buf.put(L.cols - 2, y0 + 1, " " + g.v, "accent");
    buf.put(0, y0 + 2, g.bl + g.h.repeat(L.cols - 2) + g.br, "accent");
  } else {
    buf.put(0, y0, line, "bold", L.cols);
  }
}

function status(buf: CellBuffer, L: Layout, s: ViewState, maxScroll: number, shown: number): void {
  if (L.status.h === 0) return;
  const left = shown > 0 ? `↑ ${shown} rows up · End: latest` : "PgUp/PgDn scroll · / commands";
  const bits: string[] = [];
  if (s.generating) bits.push("working");
  const tools = s.events.filter((e) => e.kind !== "info").length;
  if (tools) bits.push(`${tools} tool event${tools === 1 ? "" : "s"}`);
  void maxScroll;
  const right = bits.join(" · ");
  const gap = Math.max(1, L.cols - textWidth(left) - textWidth(right));
  buf.put(0, L.status.y, fit(left + " ".repeat(gap) + right, L.cols), "dim", L.cols);
}

function sidebar(buf: CellBuffer, L: Layout, s: ViewState): void {
  const r = L.sidebar;
  if (!r) return;
  const g = s.unicode ? UNICODE_GLYPHS : ASCII_GLYPHS;
  for (let y = r.y; y < r.y + r.h; y++) buf.put(r.x, y, g.v, "dim");
  buf.put(r.x + 2, r.y, "Execution", "bold", r.w - 3);
  if (s.events.length === 0) {
    buf.put(r.x + 2, r.y + 2, "No tool activity yet", "dim", r.w - 3);
    return;
  }
  const icons = s.unicode ? ICON : ICON_ASCII;
  const room = r.h - 2;
  for (const [i, e] of s.events.slice(-room).entries()) {
    const t = e.ms !== undefined ? ` ${e.ms < 1000 ? e.ms + "ms" : (e.ms / 1000).toFixed(1) + "s"}` : "";
    const style = e.kind === "tool_failed" ? "err" : e.kind === "tool_completed" ? "ok" : e.kind === "tool_started" ? "accent" : "dim";
    buf.put(r.x + 2, r.y + 2 + i, fit(`${icons[e.kind]} ${e.label}${t}`, r.w - 3), style, r.w - 3);
  }
}

/** The visible part of the composer's single text line plus the cursor column inside it. Newlines show as ⏎ so a
 * pasted multi-line input stays on one row (the full text is still what is submitted). */
export function composerLine(input: string, cursor: number, width: number, unicode: boolean): { text: string; col: number } {
  const nl = unicode ? "⏎" : "\\";
  const gs = graphemes(input).map((x) => (x === "\n" || x === "\r" ? nl : x));
  const cur = Math.max(0, Math.min(cursor, gs.length));
  const widths = gs.map((x) => Math.max(0, graphemeWidth(x)));
  const before = widths.slice(0, cur).reduce((a, b) => a + b, 0);
  const total = widths.reduce((a, b) => a + b, 0);
  const avail = Math.max(1, width - 1); // keep one cell for the cursor at the end
  if (total + 1 <= width) return { text: gs.join(""), col: before };
  // scroll horizontally so the cursor stays visible
  let start = 0;
  let w = before;
  while (w > avail - 1 && start < cur) {
    w -= widths[start];
    start++;
  }
  let out = "";
  let ow = 0;
  for (let i = start; i < gs.length; i++) {
    if (ow + widths[i] > avail) break;
    out += gs[i];
    ow += widths[i];
  }
  return { text: out, col: w };
}

function composer(buf: CellBuffer, L: Layout, s: ViewState): { x: number; y: number } | null {
  const c = L.composer;
  if (c.h === 0) return null;
  const g = s.unicode ? UNICODE_GLYPHS : ASCII_GLYPHS;
  const prompt = "> ";
  const pw = textWidth(prompt);
  const place = s.generating ? "Request running. Ctrl-C cancels it." : "Ask Nexdra anything...";
  if (c.h >= 3) {
    buf.put(0, c.y, g.tl + g.h.repeat(c.w - 2) + g.tr, "dim");
    buf.put(0, c.y + 1, g.v, "dim");
    buf.put(c.w - 1, c.y + 1, g.v, "dim");
    buf.put(0, c.y + 2, g.bl + g.h.repeat(c.w - 2) + g.br, "dim");
  }
  const x0 = c.h >= 3 ? 2 : 0;
  const y = c.h >= 3 ? c.y + 1 : c.y;
  const avail = c.w - x0 - (c.h >= 3 ? 2 : 0) - pw;
  buf.put(x0, y, prompt, s.generating ? "dim" : "accent");
  if (s.input === "") {
    buf.put(x0 + pw, y, fit(place, Math.max(0, avail)), "dim", Math.max(0, avail));
    return s.generating ? null : { x: x0 + pw, y };
  }
  const { text, col } = composerLine(s.input, s.cursor, Math.max(1, avail), s.unicode);
  buf.put(x0 + pw, y, text, "", Math.max(0, avail));
  return { x: x0 + pw + col, y };
}

function overlay(buf: CellBuffer, L: Layout, s: ViewState): void {
  const o = s.overlay;
  if (!o || L.viewport.h < 3) return;
  const g = s.unicode ? UNICODE_GLYPHS : ASCII_GLYPHS;
  const W = Math.max(8, L.viewport.w);
  const inner = W - 4;
  const body = o.lines.flatMap((l) => wrap(l, inner));
  const h = Math.min(L.viewport.h, body.length + 2);
  const shown = body.slice(Math.max(0, body.length - (h - 2)));
  const x = L.viewport.x;
  const y = L.viewport.y + L.viewport.h - h;
  buf.fill(x, y, W, h);
  const head = g.tl + g.h + " " + takeCells(o.title, Math.max(0, W - 6)) + " ";
  buf.put(x, y, head + g.h.repeat(Math.max(0, W - textWidth(head) - 1)) + g.tr, o.style, W);
  for (const [i, l] of shown.entries()) {
    buf.put(x, y + 1 + i, g.v + " ", o.style, W);
    buf.put(x + 2, y + 1 + i, padEnd(l, inner), "", inner);
    buf.put(x + W - 2, y + 1 + i, " " + g.v, o.style, 2);
  }
  buf.put(x, y + h - 1, g.bl + g.h.repeat(W - 2) + g.br, o.style, W);
}

export function renderFrame(s: ViewState, cols: number, rows: number, cache: RowCache = new RowCache()): Frame {
  const L = computeLayout(cols, rows, { sidebar: s.sidebar });
  const buf = new CellBuffer(L.cols, L.rows);
  header(buf, L, s.header, s.unicode);

  // viewport rows, newest at the bottom; one blank row between messages when there is room
  const gap = L.mode === "minimal" || L.viewport.h < 8 ? 0 : 1;
  const per: Row[][] = s.messages.map((m) => cache.rows(m, L, s.unicode));
  let total = 0;
  for (const [i, r] of per.entries()) total += r.length + (i > 0 ? gap : 0);
  const vh = L.viewport.h;
  const maxScroll = Math.max(0, total - vh);
  const shown = Math.max(0, Math.min(s.scroll, maxScroll));
  const endRow = total - shown; // exclusive
  const startRow = Math.max(0, endRow - vh);
  // walk messages once, drawing only the rows that fall inside [startRow, endRow)
  let pos = 0;
  for (const [i, r] of per.entries()) {
    if (i > 0) pos += gap;
    for (const line of r) {
      if (pos >= startRow && pos < endRow && pos - startRow < vh) drawRow(buf, L.viewport.x, L.viewport.y + (pos - startRow), L.viewport.w, line);
      pos++;
    }
  }
  overlay(buf, L, s);
  sidebar(buf, L, s);
  status(buf, L, s, maxScroll, shown);
  const cursor = composer(buf, L, s);
  return { buffer: buf, layout: L, cursor, maxScroll, shownScroll: shown };
}

export { takeCells };
