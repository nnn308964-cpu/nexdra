// Slash-command menu logic. Pure: filtering, ranking, windowing and the text of each menu line.

export type Command = { name: string; description: string; takesArgs?: boolean };

/** Commands whose name matches what was typed after the "/". Exact match first, then prefix, then substring
 * (so "/mod" offers /model and /models before anything that merely contains "mod"). Stable within a rank. */
export function filterCommands(all: Command[], typed: string): Command[] {
  const q = typed.replace(/^\//, "").toLowerCase();
  const rank = (c: Command): number => {
    const n = c.name.replace(/^\//, "").toLowerCase();
    if (n === q) return 0;
    if (n.startsWith(q)) return 1;
    if (n.includes(q)) return 2;
    return 3;
  };
  return all.map((c, i) => ({ c, i, r: rank(c) })).filter((x) => x.r < 3).sort((a, b) => a.r - b.r || a.i - b.i).map((x) => x.c);
}

/** The menu is shown while the line is "/" followed by non-space characters (the command word being typed). */
export function menuActive(buffer: string): boolean {
  return /^\/[^\s]*$/.test(buffer);
}

/** Window of at most `max` items that keeps `index` visible. */
export function windowOf(total: number, index: number, max: number): { start: number; end: number } {
  if (total <= max) return { start: 0, end: total };
  let start = Math.min(Math.max(0, index - Math.floor(max / 2)), total - max);
  return { start, end: start + max };
}

/** Plain text of one row (no styling), cut to `width` so it never wraps. */
export function rowText(marker: boolean, name: string, description: string, nameWidth: number, width: number): string {
  const s = `${marker ? ">" : " "} ${name.padEnd(nameWidth)}  ${description}`;
  if (displayWidth(s) <= width) return s;
  let out = "";
  let w = 0;
  for (const ch of s) {
    const cw = cellWidth(ch);
    if (w + cw > Math.max(0, width - 1)) break;
    out += ch;
    w += cw;
  }
  return out + "…";
}

/** Terminal columns taken by one character: 0 for combining marks, 2 for East Asian wide characters and emoji, else 1.
 * An approximation of wcwidth for common ranges; it is not the full Unicode table. */
export function cellWidth(ch: string): number {
  const c = ch.codePointAt(0) ?? 0;
  if (c === 0) return 0;
  if ((c >= 0x300 && c <= 0x36f) || (c >= 0x200b && c <= 0x200f) || (c >= 0xfe00 && c <= 0xfe0f) || (c >= 0x20d0 && c <= 0x20ff) || (c >= 0x610 && c <= 0x61a) || (c >= 0x64b && c <= 0x65f) || c === 0x670 || (c >= 0x6d6 && c <= 0x6dc) || (c >= 0x6df && c <= 0x6e4) || (c >= 0x6e7 && c <= 0x6e8) || (c >= 0x6ea && c <= 0x6ed)) return 0;
  if (
    (c >= 0x1100 && c <= 0x115f) || (c >= 0x2e80 && c <= 0xa4cf) || (c >= 0xac00 && c <= 0xd7a3) || (c >= 0xf900 && c <= 0xfaff) ||
    (c >= 0xfe30 && c <= 0xfe6f) || (c >= 0xff00 && c <= 0xff60) || (c >= 0xffe0 && c <= 0xffe6) || (c >= 0x1f300 && c <= 0x1f64f) ||
    (c >= 0x1f900 && c <= 0x1f9ff) || (c >= 0x20000 && c <= 0x3fffd)
  ) return 2;
  return 1;
}

export function displayWidth(s: string): number {
  let w = 0;
  for (const ch of s) w += cellWidth(ch);
  return w;
}
