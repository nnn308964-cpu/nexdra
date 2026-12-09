// Terminal key decoding. Pure: bytes (as a string) in, key events out. No I/O.

export type KeyName =
  | "up" | "down" | "left" | "right" | "home" | "end" | "delete"
  | "enter" | "tab" | "escape" | "backspace" | "pageup" | "pagedown"
  | "wheelup" | "wheeldown" | "ctrl-c" | "ctrl-d" | "ctrl-u" | "ctrl-w" | "ctrl-a" | "ctrl-e" | "ctrl-p" | "ctrl-n" | "char" | "paste";

export type Key = { name: KeyName; text?: string };

const CSI_FINAL: Record<string, KeyName> = { A: "up", B: "down", C: "right", D: "left", H: "home", F: "end" };

/** Carries a bracketed paste across chunks: a large paste arrives in several reads. */
export type ParseState = { inPaste: boolean; paste: string; pending: string };
export const newParseState = (): ParseState => ({ inPaste: false, paste: "", pending: "" });

const PASTE_START = "\x1b[200~";
const PASTE_END = "\x1b[201~";

/** Pasted text with line endings normalised to \n and one trailing newline dropped (a paste of "a\nb\n" is two lines). */
export function normalizePaste(t: string): string {
  return t.replace(/\r\n?/g, "\n").replace(/\n$/, "");
}

/** Decodes one chunk of terminal input. A lone ESC at the end of a chunk is the Escape key (terminals send
 * escape sequences in one write); an unrecognised escape sequence is dropped whole rather than leaking
 * its bytes into the text. */
export function parseKeys(chunk: string, st?: ParseState, final = st === undefined): Key[] {
  st ??= newParseState();
  const out: Key[] = [];
  // Inside a bracketed paste everything up to the end marker is text, whatever it contains.
  // A pty may split an escape sequence between two reads (slow terminals, Android/Termux): the unfinished tail is
  // held back and joined to the next read, otherwise "\x1b" | "[200~" would be read as the Escape key followed by the
  // text "[200~", which for a secret means a cancelled prompt or a corrupted key. `final` (a short timeout in the
  // terminal layer) releases a held tail that really was a lone Escape.
  let rest = st.pending + chunk;
  st.pending = "";
  if (!final) {
    // A split mouse report is held back too: "\x1b[<6" | "4;10;5M" would otherwise type "4;10;5M" into the input line.
    const tail = st.inPaste ? partialTail(rest, PASTE_END) : /\x1b(?:\[M[^]{0,2}|\[[0-?]*|O)?$/.exec(rest)?.[0] ?? "";
    if (tail.length > 0) {
      st.pending = tail;
      rest = rest.slice(0, rest.length - tail.length);
    }
  }
  while (rest.length > 0) {
    if (st.inPaste) {
      const end = rest.indexOf(PASTE_END);
      if (end < 0) {
        st.paste += rest;
        rest = "";
      } else {
        st.paste += rest.slice(0, end);
        out.push({ name: "paste", text: normalizePaste(st.paste) });
        st.inPaste = false;
        st.paste = "";
        rest = rest.slice(end + PASTE_END.length);
      }
      continue;
    }
    const start = rest.indexOf(PASTE_START);
    const head = start < 0 ? rest : rest.slice(0, start);
    if (head.length > 0) out.push(...decode(head));
    if (start < 0) break;
    st.inPaste = true;
    rest = rest.slice(start + PASTE_START.length);
  }
  return out;
}

/** The longest proper prefix of `marker` that `text` ends with ("" if none). */
function partialTail(text: string, marker: string): string {
  for (let n = Math.min(marker.length - 1, text.length); n > 0; n--) if (text.endsWith(marker.slice(0, n))) return marker.slice(0, n);
  return "";
}

/** Without bracketed paste (a terminal that ignores the request) pasted text is still recognised: a typed Enter is its own key
 * press, so a read that holds two or more characters of text together with a newline (before it, after it, or both, as in
 * "text\n") is a paste. It is inserted into the input and NEVER submitted: pasting is input, not consent to send. */
function decode(chunk: string): Key[] {
  const nl = chunk.search(/[\r\n]/);
  const onlyText = /^[\x20-\u{10ffff}\r\n\t]*$/u.test(chunk) && !/\x7f/.test(chunk);
  if (nl >= 0 && onlyText && Array.from(chunk.replace(/[\r\n]/g, "")).length >= 2) return [{ name: "paste", text: normalizePaste(chunk) }];
  return scrollBursts(decodeKeys(chunk));
}

/** Touch scrolling is viewport navigation, not command input. Some terminals (Termux among them) turn a finger swipe on the
 * alternate screen into a burst of Up/Down arrow sequences ("alternate scroll"); a person pressing a key never produces
 * three of them in one read (key repeat arrives one per read). A run of three or more identical Up or Down keys in one read is
 * therefore a scroll gesture and becomes wheel events, which never touch the input line or the history. The terminal is also
 * asked not to translate scrolling at all (screen.ts, DECSET 1007), so this only covers terminals that ignore that request. */
export const SCROLL_BURST = 3;
export function scrollBursts(keys: Key[]): Key[] {
  const out: Key[] = [];
  for (let i = 0; i < keys.length; ) {
    const k = keys[i];
    if (k.name === "up" || k.name === "down") {
      let j = i;
      while (j < keys.length && keys[j].name === k.name) j++;
      const wheel: KeyName = k.name === "up" ? "wheelup" : "wheeldown";
      for (let n = i; n < j; n++) out.push(j - i >= SCROLL_BURST ? { name: wheel } : keys[n]);
      i = j;
    } else out.push(keys[i++]);
  }
  return out;
}

function decodeKeys(chunk: string): Key[] {
  const out: Key[] = [];
  const cs = Array.from(chunk);
  for (let i = 0; i < cs.length; i++) {
    const c = cs[i];
    if (c === "\x1b") {
      const n = cs[i + 1];
      if (n === undefined) {
        out.push({ name: "escape" });
      } else if (n === "[" || n === "O") {
        let j = i + 2;
        let params = "";
        while (j < cs.length && !/[\x40-\x7e]/.test(cs[j])) params += cs[j++];
        const fin = cs[j] ?? "";
        i = j;
        if (fin === "~") {
          if (params === "3") out.push({ name: "delete" });
          else if (params === "1" || params === "7") out.push({ name: "home" });
          else if (params === "4" || params === "8") out.push({ name: "end" });
          else if (params === "5") out.push({ name: "pageup" });
          else if (params === "6") out.push({ name: "pagedown" });
        } else if (fin === "M" && params === "" && cs.length - j > 3) {
          // X10 mouse report: ESC [ M then three bytes (button+32, column+32, row+32). Only the wheel (64/65) is used.
          const b = (cs[j + 1].codePointAt(0) ?? 32) - 32;
          if (b === 64) out.push({ name: "wheelup" });
          else if (b === 65) out.push({ name: "wheeldown" });
          i = j + 3;
        } else if (fin === "M" && /^[0-9]+;[0-9]+;[0-9]+$/.test(params)) {
          // urxvt-style mouse report (DECSET 1015): ESC [ button ; column ; row M, button = 32 + 64 (up) or 32 + 65 (down).
          const b = Number(params.split(";")[0]);
          if (b === 96) out.push({ name: "wheelup" });
          else if (b === 97) out.push({ name: "wheeldown" });
        } else if (params.startsWith("<") && (fin === "M" || fin === "m")) {
          // SGR mouse report (requested on Termux by default and elsewhere with NEXDRA_MOUSE=1): only the wheel is used; clicks and moves are ignored.
          const b = Number(params.slice(1).split(";")[0]);
          if (fin === "M" && b === 64) out.push({ name: "wheelup" });
          else if (fin === "M" && b === 65) out.push({ name: "wheeldown" });
        } else if (CSI_FINAL[fin]) out.push({ name: CSI_FINAL[fin] });
      } else {
        i += 1; // Alt+key: ignore
      }
    } else if (c === "\r" || c === "\n") {
      if (c === "\r" && cs[i + 1] === "\n") i++;
      out.push({ name: "enter" });
    } else if (c === "\t") out.push({ name: "tab" });
    else if (c === "\x7f" || c === "\b") out.push({ name: "backspace" });
    else if (c === "\x03") out.push({ name: "ctrl-c" });
    else if (c === "\x04") out.push({ name: "ctrl-d" });
    else if (c === "\x15") out.push({ name: "ctrl-u" });
    else if (c === "\x17") out.push({ name: "ctrl-w" });
    else if (c === "\x01") out.push({ name: "ctrl-a" });
    else if (c === "\x05") out.push({ name: "ctrl-e" });
    else if (c === "\x10") out.push({ name: "ctrl-p" });
    else if (c === "\x0e") out.push({ name: "ctrl-n" });
    else if (c < " ") continue; // other control characters are ignored
    else out.push({ name: "char", text: c });
  }
  return out;
}
