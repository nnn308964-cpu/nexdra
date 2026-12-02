// Small lexical highlighter for code blocks: comments, strings, numbers and keywords. It is a lexer, not a parser: it never
// changes the text, only splits a line into styled spans, and anything it does not recognise stays plain. Multi-line
// constructs other than /* ... */ comments are not tracked (a string that spans lines is coloured per line).

import type { Style } from "./cell_buffer.ts";

export type Span = { text: string; style: Style };
export type LexState = { block: boolean };

const KW: Record<string, Set<string>> = {
  c: new Set("if else for while do switch case break continue return goto sizeof struct enum union typedef static const volatile extern inline void int char long short float double unsigned signed bool true false null nullptr class public private protected virtual new delete this try catch throw namespace using template typename auto fn let mut pub impl trait use mod crate self Self match loop as in ref move async await dyn where type func package import var go defer chan select range interface map def lambda from with pass yield del global nonlocal and or not is None True False elif except finally raise assert function export default of typeof instanceof undefined extends super static readonly abstract final override interface implements void string number boolean any unknown never".split(" ")),
  sh: new Set("if then else elif fi for while until do done case esac in function select time return exit break continue local export readonly unset shift set echo cd test source".split(" ")),
  sql: new Set("select from where and or not insert into values update set delete create table drop alter add index join left right inner outer on group by order having limit offset as distinct union null is in like between primary key foreign references default".split(" ")),
  data: new Set(["true", "false", "null"]),
};

function family(lang: string): { kw: Set<string>; line: string[]; block: boolean; sqlCase: boolean } {
  const l = lang.toLowerCase().split(/[\s{]/)[0];
  if (/^(sh|bash|zsh|shell|console|fish|dash)$/.test(l)) return { kw: KW.sh, line: ["#"], block: false, sqlCase: false };
  if (/^(py|python|rb|ruby|yaml|yml|toml|ini|conf|make|makefile|dockerfile|r|pl|perl)$/.test(l)) return { kw: l === "yaml" || l === "yml" || l === "toml" ? KW.data : KW.c, line: ["#"], block: false, sqlCase: false };
  if (/^(sql|psql|mysql|sqlite)$/.test(l)) return { kw: KW.sql, line: ["--"], block: true, sqlCase: true };
  if (/^(json|jsonc|json5)$/.test(l)) return { kw: KW.data, line: ["//"], block: true, sqlCase: false };
  if (/^(html|xml|svg|md|markdown|text|txt|plain|)$/.test(l)) return { kw: new Set(), line: [], block: false, sqlCase: false };
  return { kw: KW.c, line: ["//"], block: true, sqlCase: false };
}

const isWord = (c: string) => /[A-Za-z0-9_$]/.test(c);

/** Splits one line of `lang` code into spans. `state` carries an open /* comment from one line to the next. */
export function highlightLine(lang: string, line: string, state: LexState): Span[] {
  const f = family(lang);
  const out: Span[] = [];
  const push = (text: string, style: Style) => {
    if (!text) return;
    const last = out[out.length - 1];
    if (last && last.style === style) last.text += text;
    else out.push({ text, style });
  };
  let i = 0;
  const n = line.length;
  while (i < n) {
    if (state.block) {
      const e = line.indexOf("*/", i);
      if (e < 0) return push(line.slice(i), "dim"), out;
      push(line.slice(i, e + 2), "dim");
      i = e + 2;
      state.block = false;
      continue;
    }
    const rest = line.slice(i);
    if (f.block && rest.startsWith("/*")) {
      state.block = true;
      push("/*", "dim");
      i += 2;
      continue;
    }
    if (f.line.some((p) => rest.startsWith(p) && !(p === "#" && i > 0 && line[i - 1] === "$"))) {
      push(rest, "dim");
      return out;
    }
    const c = line[i];
    if (c === '"' || c === "'" || c === "`") {
      let j = i + 1;
      while (j < n && line[j] !== c) j += line[j] === "\\" ? 2 : 1;
      j = Math.min(n, j + 1);
      push(line.slice(i, j), "ok");
      i = j;
      continue;
    }
    if (/[0-9]/.test(c) && (i === 0 || !isWord(line[i - 1]))) {
      let j = i + 1;
      while (j < n && /[0-9A-Za-z_.]/.test(line[j])) j++;
      push(line.slice(i, j), "warn");
      i = j;
      continue;
    }
    if (isWord(c)) {
      let j = i + 1;
      while (j < n && isWord(line[j])) j++;
      const w = line.slice(i, j);
      push(w, f.kw.has(f.sqlCase ? w.toLowerCase() : w) ? "accent" : "");
      i = j;
      continue;
    }
    push(c, "");
    i++;
  }
  return out;
}

/** Cuts spans into rows of at most `width` cells, never inside a grapheme. `cellWidth` and `split` come from text_layout. */
export function wrapSpans(spans: Span[], width: number, graphemes: (s: string) => string[], gw: (g: string) => number): Span[][] {
  const rows: Span[][] = [[]];
  let w = 0;
  for (const sp of spans) {
    for (const g of graphemes(sp.text)) {
      const cw = gw(g);
      if (w + cw > width && w > 0) {
        rows.push([]);
        w = 0;
      }
      const cur = rows[rows.length - 1];
      const last = cur[cur.length - 1];
      if (last && last.style === sp.style) last.text += g;
      else cur.push({ text: g, style: sp.style });
      w += cw;
    }
  }
  return rows;
}
