// Terminal geometry and responsive layout. One implementation for every size: the layout is computed from the real
// columns and rows, never from a device name. Pure functions (no I/O), so they are tested at the whole size matrix.

export type Mode = "minimal" | "compact" | "standard" | "wide";

export type Rect = { x: number; y: number; w: number; h: number };

export type Layout = {
  cols: number;
  rows: number;
  mode: Mode;
  /** Header region (h = 0 when hidden). */
  header: Rect;
  /** Scrollable conversation viewport. */
  viewport: Rect;
  /** Persistent bottom composer (always present when rows >= 2). */
  composer: Rect;
  /** One-line status bar (h = 0 when hidden). */
  status: Rect;
  /** Optional execution sidebar (null unless the terminal is wide enough). */
  sidebar: Rect | null;
  /** Width available to message containers inside the viewport. */
  contentWidth: number;
  /** Maximum widths of a user / assistant container. */
  userMax: number;
  assistantMax: number;
  /** Boxed composer/header (3 rows) or single-line (1 row). */
  boxed: boolean;
};

export const MIN_COLS = 20;
export const MIN_ROWS = 2;
export const MINIMAL_ROWS = 14; // below this many rows: minimal density
export const COMPACT_BELOW = 60; // cols below this: compact (the spec's size table puts 50 columns in compact)
export const WIDE_FROM = 90;
export const SIDEBAR_FROM = 110;
export const SIDEBAR_WIDTH = 30;
export const READING_WIDTH = 100; // comfortable maximum for message text in wide mode

/** Mode from the real size. Height wins: a short terminal is minimal whatever its width. */
export function modeFor(cols: number, rows: number): Mode {
  if (rows < MINIMAL_ROWS) return "minimal";
  if (cols < COMPACT_BELOW) return "compact";
  if (cols < WIDE_FROM) return "standard";
  return "wide";
}

const clampInt = (n: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, Math.floor(Number.isFinite(n) ? n : lo)));

/** Computes every region so that nothing overlaps and nothing lies outside cols x rows. */
export function computeLayout(colsIn: number, rowsIn: number, opts: { sidebar?: boolean } = {}): Layout {
  const cols = clampInt(colsIn, 1, 10000);
  const rows = clampInt(rowsIn, 1, 10000);
  const mode = modeFor(cols, rows);
  const boxed = (mode === "standard" || mode === "wide") && rows >= 20;
  const headerH = mode === "minimal" ? 0 : boxed ? 4 : 1; // boxed: border, title and status, the tab row, border
  const composerH = rows < MIN_ROWS ? rows : boxed ? 3 : 1;
  const statusH = mode === "minimal" || rows < 18 ? 0 : 1;
  let used = headerH + composerH + statusH;
  // Never let the fixed regions eat the viewport: drop the header, then the status, until at least one row remains.
  let hh = headerH;
  let sh = statusH;
  while (rows - used < 1 && (hh > 0 || sh > 0)) {
    if (hh > 0) hh = 0;
    else sh = 0;
    used = hh + composerH + sh;
  }
  const vh = Math.max(0, rows - used);
  const wantSidebar = (opts.sidebar ?? true) && mode === "wide" && cols >= SIDEBAR_FROM && vh >= 6;
  const sbW = wantSidebar ? SIDEBAR_WIDTH : 0;
  const mainW = cols - sbW;
  // Wide mode centers a reading column; narrower modes use the whole width.
  const content = mode === "wide" ? Math.min(mainW, READING_WIDTH) : mainW;
  const x0 = mode === "wide" ? Math.floor((mainW - content) / 2) : 0;
  const userMax = mode === "compact" || mode === "minimal" ? content : Math.max(10, Math.floor(content * 0.7));
  const assistantMax = mode === "wide" ? content : content;
  return {
    cols,
    rows,
    mode,
    header: { x: 0, y: 0, w: cols, h: hh },
    viewport: { x: x0, y: hh, w: content, h: vh },
    status: { x: 0, y: hh + vh, w: cols, h: sh },
    composer: { x: 0, y: hh + vh + sh, w: cols, h: composerH },
    sidebar: wantSidebar ? { x: mainW, y: hh, w: sbW, h: vh } : null,
    contentWidth: content,
    userMax,
    assistantMax,
    boxed,
  };
}

/** True when two rectangles share at least one cell (empty rectangles never overlap). */
export function overlaps(a: Rect, b: Rect): boolean {
  if (a.w <= 0 || a.h <= 0 || b.w <= 0 || b.h <= 0) return false;
  return a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
}

export function inside(r: Rect, cols: number, rows: number): boolean {
  return r.x >= 0 && r.y >= 0 && r.x + r.w <= cols && r.y + r.h <= rows;
}
