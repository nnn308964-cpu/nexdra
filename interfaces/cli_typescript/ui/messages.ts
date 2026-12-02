// Structured chat messages -> display rows. Pure presentation: `content` is never modified (the text shown is a
// sanitized, wrapped COPY); alignment (right for the user, left for the assistant) is independent of text direction,
// so an Arabic message in a user box is still shaped and ordered by the terminal, not reversed here.

import type { Layout } from "./geometry.ts";
import type { Style } from "./cell_buffer.ts";
import { highlightLine, wrapSpans, type LexState, type Span } from "./highlight.ts";
import { padEnd, sanitize, takeCells, textWidth, wrap, graphemes, graphemeWidth } from "./text_layout.ts";

export type ChatMessage = {
  id: string;
  role: "user" | "assistant" | "system";
  content: string;
  status: "streaming" | "completed" | "failed" | "cancelled";
  /** For system messages: how to color it. */
  level?: "info" | "warn" | "error";
  /** "diff": lines starting with + / - / @@ are colored (green / red / accent). */
  format?: "diff";
};

/** Line-level color for diff text and code in a ```diff block; comment lines in other code are dimmed. No tokenizer. */
export function diffStyle(line: string): Style {
  if (line.startsWith("@@")) return "accent";
  if (line.startsWith("+") && !line.startsWith("+++")) return "ok";
  if (line.startsWith("-") && !line.startsWith("---")) return "err";
  return "";
}
const isDiffLang = (lang: string) => /^(diff|patch)$/i.test(lang);

export type Part = { text: string; style: Style };
export type Row = { indent: number; parts: Part[] };

export type Glyphs = { tl: string; tr: string; bl: string; br: string; h: string; v: string; bar: string };

export const UNICODE_GLYPHS: Glyphs = { tl: "╭", tr: "╮", bl: "╰", br: "╯", h: "─", v: "│", bar: "│" };
export const ASCII_GLYPHS: Glyphs = { tl: "+", tr: "+", bl: "+", br: "+", h: "-", v: "|", bar: "|" };

const row = (indent: number, ...parts: Part[]): Row => ({ indent, parts });

/** Hard wrap for code: breaks at the width without regard to words, never inside a grapheme. */
function hardWrap(line: string, width: number): string[] {
  const out: string[] = [];
  let cur = "";
  let w = 0;
  for (const g of graphemes(line)) {
    const gw = graphemeWidth(g);
    if (w + gw > width && cur !== "") {
      out.push(cur);
      cur = "";
      w = 0;
    }
    cur += g;
    w += gw;
  }
  out.push(cur);
  return out;
}

type Block = { text: string; style: Style; spans?: Span[] };

/** The parts of one block row: its highlighted spans (padded to `pad` cells when asked) or its single style. */
function blockParts(b: Block, pad?: number): Part[] {
  if (!b.spans) return [{ text: pad === undefined ? b.text : padEnd(b.text, pad), style: b.style }];
  const parts = b.spans.map((sp) => ({ text: sp.text, style: sp.style }));
  if (pad !== undefined && textWidth(b.text) < pad) parts.push({ text: " ".repeat(pad - textWidth(b.text)), style: "" });
  return parts;
}

/** Markdown-style blocks: fenced code, headings, everything else as prose. Inline code is left as typed (the
 * backticks stay visible: copy-friendly plain text). */
export function blocks(content: string, width: number): Block[] {
  const out: Block[] = [];
  let inCode = false;
  let lang = "";
  let lex: LexState = { block: false };
  for (const raw of sanitize(content).split("\n")) {
    const fence = /^\s*```(.*)$/.exec(raw);
    if (fence) {
      if (!inCode) {
        inCode = true;
        lang = fence[1].trim();
        lex = { block: false };
        out.push({ text: lang ? `code · ${lang}` : "code", style: "dim" });
      } else inCode = false;
      continue;
    }
    if (inCode) {
      if (isDiffLang(lang)) {
        for (const l of hardWrap(raw, width)) out.push({ text: l, style: diffStyle(raw) });
        continue;
      }
      for (const row of wrapSpans(highlightLine(lang, raw, lex), width, graphemes, graphemeWidth)) out.push({ text: row.map((x) => x.text).join(""), style: "", spans: row });
      continue;
    }
    const h = /^(#{1,6})\s+(.*)$/.exec(raw);
    if (h) {
      for (const l of wrap(h[2], width)) out.push({ text: l, style: "bold" });
      continue;
    }
    for (const l of wrap(raw, width)) out.push({ text: l, style: "" });
  }
  return out.length ? out : [{ text: "", style: "" }];
}

function label(m: ChatMessage): string {
  switch (m.status) {
    case "streaming":
      return " · working";
    case "failed":
      return " · failed";
    case "cancelled":
      return " · cancelled";
    default:
      return "";
  }
}

/** Display rows for one message in the given layout. Every row fits in `layout.contentWidth` cells. */
export function renderMessage(m: ChatMessage, layout: Layout, unicode: boolean): Row[] {
  const g = unicode ? UNICODE_GLYPHS : ASCII_GLYPHS;
  const W = layout.contentWidth;
  const boxed = layout.mode === "standard" || layout.mode === "wide";
  if (m.role === "system") {
    const style: Style = m.level === "error" ? "err" : m.level === "warn" ? "warn" : "dim";
    const mark = m.level === "error" ? "✗ " : m.level === "warn" ? "! " : "· ";
    const pre = unicode ? mark : m.level === "error" ? "x " : m.level === "warn" ? "! " : "- ";
    if (m.format === "diff") {
      const rows: Row[] = [];
      m.content.split("\n").forEach((raw, k) => {
        const st = diffStyle(raw) || style;
        hardWrap(sanitize(raw), Math.max(1, W - 2)).forEach((l, i) => rows.push(row(0, { text: k === 0 && i === 0 ? pre : "  ", style }, { text: l, style: st })));
      });
      return rows;
    }
    return wrap(m.content, Math.max(1, W - 2)).map((l, i) => row(0, { text: i === 0 ? pre : "  ", style }, { text: l, style }));
  }
  if (m.role === "user") {
    if (boxed) {
      const maxInner = Math.max(1, Math.min(layout.userMax, W) - 4);
      const lines = blocks(m.content, maxInner).map((b) => b.text);
      const inner = Math.max(1, ...lines.map(textWidth));
      const bw = inner + 4;
      const ind = Math.max(0, W - bw);
      const rows: Row[] = [row(ind, { text: g.tl + g.h.repeat(bw - 2) + g.tr, style: "user" })];
      for (const l of lines) rows.push(row(ind, { text: g.v + " ", style: "user" }, { text: padEnd(l, inner), style: "" }, { text: " " + g.v, style: "user" }));
      rows.push(row(ind, { text: g.bl + g.h.repeat(bw - 2) + g.br, style: "user" }));
      return rows;
    }
    const lines = blocks(m.content, Math.max(1, W - 2));
    return lines.map((b) => {
      const w = textWidth(b.text);
      return row(Math.max(0, W - w - 2), { text: b.text, style: b.style }, { text: " " + g.bar, style: "user" });
    });
  }
  // assistant
  const title = "NEXDRA" + label(m);
  if (boxed) {
    const bw = Math.max(8, Math.min(layout.assistantMax, W));
    const inner = bw - 4;
    const lines = blocks(m.content, inner);
    const head = g.tl + g.h + " " + takeCells(title, Math.max(0, bw - 6)) + " ";
    const rows: Row[] = [row(0, { text: head + g.h.repeat(Math.max(0, bw - textWidth(head) - 1)) + g.tr, style: m.status === "failed" ? "err" : "assistant" })];
    const edge: Style = m.status === "failed" ? "err" : "assistant";
    for (const b of lines) rows.push(row(0, { text: g.v + " ", style: edge }, ...blockParts(b, inner), { text: " " + g.v, style: edge }));
    rows.push(row(0, { text: g.bl + g.h.repeat(bw - 2) + g.br, style: edge }));
    return rows;
  }
  const lines = blocks(m.content, Math.max(1, W - 2));
  const rows: Row[] = [];
  if (layout.mode !== "minimal") rows.push(row(0, { text: takeCells(title, W), style: m.status === "failed" ? "err" : "assistant" }));
  for (const b of lines) rows.push(row(0, { text: g.bar + " ", style: "assistant" }, ...blockParts(b)));
  return rows;
}

/** Row cache so a long conversation is not re-wrapped for every frame. A message is re-laid-out only when its
 * content length, status or the layout width/mode changes (a streamed delta changes only the last message). */
export class RowCache {
  private map = new Map<string, { sig: string; rows: Row[] }>();
  static readonly LIMIT = 2000;

  rows(m: ChatMessage, layout: Layout, unicode: boolean): Row[] {
    const key = `${m.id}|${layout.contentWidth}|${layout.mode}|${unicode ? 1 : 0}`;
    const sig = `${m.content.length}|${m.status}|${m.level ?? ""}|${m.content.slice(-16)}`;
    const hit = this.map.get(key);
    if (hit && hit.sig === sig) return hit.rows;
    const rows = renderMessage(m, layout, unicode);
    if (this.map.size >= RowCache.LIMIT) this.map.clear(); // bounded memory; a cleared cache is rebuilt on demand
    this.map.set(key, { sig, rows });
    return rows;
  }

  get size(): number {
    return this.map.size;
  }
}
