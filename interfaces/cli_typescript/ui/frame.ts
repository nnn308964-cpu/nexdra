// One frame of the conversation workspace: header, scrollable viewport, optional execution sidebar, status line and
// the persistent bottom composer, drawn into a bounded CellBuffer. Pure: state in, buffer out.
// Only information that exists is shown: no model, connection state or timing is displayed unless supplied.

import { CellBuffer, type Style } from "./cell_buffer.ts";
import { computeLayout, type Layout } from "./geometry.ts";
import { RowCache, ASCII_GLYPHS, UNICODE_GLYPHS, type ChatMessage, type Row } from "./messages.ts";
import { fit, graphemes, graphemeWidth, padEnd, takeCells, textWidth, wrap } from "./text_layout.ts";
import { TABS, detailsLines, type PlanStep, type StyledLine, type ViewerLine } from "./views.ts";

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
  /** The active tab of the header (0 Home, 1 Agents, 2 Settings, 3 Help). */
  tab?: number;
  /** What the footer shows besides the header facts; only what is known. */
  footer?: { permissions?: string; session?: string };
  /** The current plan with each step's state, for the execution-details panel. */
  plan?: PlanStep[];
  /** A box drawn over the viewport. Short ones sit at the bottom (a permission request, command suggestions). A `scrollable` one fills the
   * viewport and shows `scroll` rows down (a diff, help, the update notes), with a position marker and a key hint. */
  overlay?: { title: string; lines: ViewerLine[]; style: Style; scroll?: number; hint?: string; scrollable?: boolean };
};

export type Frame = { buffer: CellBuffer; layout: Layout; cursor: { x: number; y: number } | null; maxScroll: number; shownScroll: number; overlayMax: number };

const ICON = { tool_started: "◉", tool_completed: "✓", tool_failed: "✗", info: "·" } as const;
const ICON_ASCII = { tool_started: "*", tool_completed: "+", tool_failed: "x", info: "-" } as const;

function drawRow(buf: CellBuffer, x: number, y: number, maxW: number, r: Row): void {
  let cx = x + r.indent;
  for (const p of r.parts) cx += buf.put(cx, y, p.text, p.style, x + maxW - cx);
}

function header(buf: CellBuffer, L: Layout, h: HeaderInfo, unicode: boolean, tab?: number): void {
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
    if (L.header.h >= 4) {
      buf.put(0, y0 + 2, g.v + " ", "accent");
      let tx = 2;
      for (const [i, t] of TABS.entries()) {
        const label = `[${i + 1}] ${t}`;
        if (tx + textWidth(label) > L.cols - 2) break;
        buf.put(tx, y0 + 2, label, i === (tab ?? 0) ? "accent" : "dim", L.cols - 2 - tx);
        tx += textWidth(label) + 2;
      }
      buf.put(L.cols - 2, y0 + 2, " " + g.v, "accent");
      buf.put(0, y0 + 3, g.bl + g.h.repeat(L.cols - 2) + g.br, "accent");
    } else {
      buf.put(0, y0 + 2, g.bl + g.h.repeat(L.cols - 2) + g.br, "accent");
    }
  } else {
    buf.put(0, y0, line, "bold", L.cols);
  }
}

function status(buf: CellBuffer, L: Layout, s: ViewState, maxScroll: number, shown: number): void {
  if (L.status.h === 0) return;
  void maxScroll;
  const h = s.header;
  const left = shown > 0 ? `\u2191 ${shown} rows up \u00b7 End: latest` : "";
  // Left to right by importance; the least important are dropped first when the line is too narrow.
  const facts: { text: string; keep: number }[] = [];
  if (h.version) facts.push({ text: `Nexdra v${h.version}`, keep: 4 });
  if (h.connected !== undefined) facts.push({ text: h.connected ? (s.unicode ? "\u25cf Connected" : "Connected") : (s.unicode ? "\u25cb Offline" : "Offline"), keep: 6 });
  if (h.model) facts.push({ text: `Model: ${h.model}`, keep: 5 });
  if (s.footer?.permissions) facts.push({ text: `Permissions: ${s.footer.permissions}`, keep: 3 });
  if (s.footer?.session) facts.push({ text: `Session: ${s.footer.session}`, keep: 2 });
  const tools = s.events.filter((e) => e.kind !== "info").length;
  const work = [s.generating ? "working" : "", tools ? `${tools} tool event${tools === 1 ? "" : "s"}` : ""].filter(Boolean).join(" \u00b7 ");
  const keys = [{ text: "? Help  / Commands  Esc Exit", keep: 7 }];
  let all = [...facts, ...(work ? [{ text: work, keep: 8 }] : []), ...keys];
  const width = (xs: { text: string }[]) => xs.reduce((a, x) => a + textWidth(x.text) + 3, 0) - 3 + (left ? textWidth(left) + 3 : 0);
  while (all.length > 1 && width(all) > L.cols) {
    const drop = all.reduce((m, x) => (x.keep < m.keep ? x : m));
    all = all.filter((x) => x !== drop);
  }
  const line = [left, ...all.map((x) => x.text)].filter(Boolean).join(" | ");
  buf.put(0, L.status.y, fit(line, L.cols), "dim", L.cols);
}

function sidebar(buf: CellBuffer, L: Layout, s: ViewState): void {
  const r = L.sidebar;
  if (!r) return;
  const g = s.unicode ? UNICODE_GLYPHS : ASCII_GLYPHS;
  for (let y = r.y; y < r.y + r.h; y++) buf.put(r.x, y, g.v, "dim");
  const lines = detailsLines({ steps: s.plan ?? [], events: s.events, model: s.header.model, unicode: s.unicode });
  for (const [i, l] of lines.slice(0, r.h).entries()) buf.put(r.x + 2, r.y + i, fit(l.text, r.w - 3), l.style, r.w - 3);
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

function overlay(buf: CellBuffer, L: Layout, s: ViewState): number {
  const o = s.overlay;
  if (!o || L.viewport.h < 3) return 0;
  const g = s.unicode ? UNICODE_GLYPHS : ASCII_GLYPHS;
  const W = Math.max(8, L.viewport.w);
  const inner = W - 4;
  const body: StyledLine[] = o.lines.flatMap((l) => {
    const sl: StyledLine = typeof l === "string" ? { text: l, style: "" } : l;
    return wrap(sl.text, inner).map((t) => ({ text: t, style: sl.style }));
  });
  const scrollable = o.scrollable === true;
  const hintRow = scrollable || o.hint ? 1 : 0;
  const h = scrollable ? L.viewport.h : Math.min(L.viewport.h, body.length + 2 + hintRow);
  const room = Math.max(0, h - 2 - hintRow);
  const maxScroll = Math.max(0, body.length - room);
  const start = scrollable ? Math.max(0, Math.min(o.scroll ?? 0, maxScroll)) : Math.max(0, body.length - room);
  const shown = body.slice(start, start + room);
  const x = L.viewport.x;
  const y = L.viewport.y + L.viewport.h - h;
  buf.fill(x, y, W, h);
  const pos = scrollable && body.length > room ? `  ${start + 1}-${Math.min(start + room, body.length)}/${body.length}` : "";
  const head = g.tl + g.h + " " + takeCells(o.title + pos, Math.max(0, W - 6)) + " ";
  buf.put(x, y, head + g.h.repeat(Math.max(0, W - textWidth(head) - 1)) + g.tr, o.style, W);
  for (const [i, l] of shown.entries()) {
    buf.put(x, y + 1 + i, g.v + " ", o.style, W);
    buf.put(x + 2, y + 1 + i, padEnd(l.text, inner), l.style, inner);
    buf.put(x + W - 2, y + 1 + i, " " + g.v, o.style, 2);
  }
  for (let i = shown.length; i < room; i++) {
    buf.put(x, y + 1 + i, g.v + " ", o.style, W);
    buf.put(x + W - 2, y + 1 + i, " " + g.v, o.style, 2);
  }
  if (hintRow) {
    const up = scrollable && start > 0 ? "\u2191" : " ";
    const dn = scrollable && start < maxScroll ? "\u2193" : " ";
    const hint = (o.hint ?? "Up/Down scroll \u00b7 PageUp/PageDown \u00b7 Esc close");
    buf.put(x, y + h - 2, g.v + " ", o.style, W);
    buf.put(x + 2, y + h - 2, padEnd(fit(`${scrollable ? up + dn + " " : ""}${hint}`, inner), inner), "dim", inner);
    buf.put(x + W - 2, y + h - 2, " " + g.v, o.style, 2);
  }
  buf.put(x, y + h - 1, g.bl + g.h.repeat(W - 2) + g.br, o.style, W);
  return scrollable ? maxScroll : 0;
}

export function renderFrame(s: ViewState, cols: number, rows: number, cache: RowCache = new RowCache()): Frame {
  const L = computeLayout(cols, rows, { sidebar: s.sidebar });
  const buf = new CellBuffer(L.cols, L.rows);
  header(buf, L, s.header, s.unicode, s.tab);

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
  const overlayMax = overlay(buf, L, s);
  sidebar(buf, L, s);
  status(buf, L, s, maxScroll, shown);
  const cursor = composer(buf, L, s);
  return { buffer: buf, layout: L, cursor, maxScroll, shownScroll: shown, overlayMax };
}

export { takeCells };
