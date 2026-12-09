// Long pasted text becomes an attachment instead of filling the message.
//
// When a paste is longer than the threshold (default 8,000 characters, NEXDRA_ATTACH_THRESHOLD changes it, "off" disables it) the
// interface saves it, exactly as pasted, as a file in the state folder (`<state>/attachments/`, outside the installation and the
// project) and puts a short label in the input line. Nothing is sent by pasting. When the person sends the message the label is
// replaced by a line that names the attachment, and the run is told about it (`--attachments`); the agent then reads it on demand with
// `read_attachment`, in pieces. Deleting the label before sending removes the attachment from the message (the file stays on disk
// until the person removes it). The text is never truncated, never converted, and a file is never overwritten.

import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const DEFAULT_THRESHOLD = 8000;

/** The paste length (in characters) above which a paste becomes an attachment; 0 means never. */
export function attachThreshold(env: Record<string, string | undefined> = process.env): number {
  const v = (env.NEXDRA_ATTACH_THRESHOLD ?? "").trim().toLowerCase();
  if (v === "off" || v === "0") return 0;
  const n = Number(v);
  return v !== "" && Number.isInteger(n) && n >= 100 ? n : DEFAULT_THRESHOLD;
}

export type Attachment = { name: string; path: string; chars: number; bytes: number; label: string };

/** Registered labels not yet sent: label -> attachment. */
const pending = new Map<string, Attachment>();

const kb = (n: number) => (n < 1024 ? `${n} B` : `${(n / 1024).toFixed(1)} KB`);
const num = (n: number) => n.toLocaleString("en-US");

/** The text shown in the input line for an attachment (plain characters, no emoji: narrow terminals draw them badly). */
export function labelFor(name: string, chars: number, bytes: number): string {
  return `[attached ${name}, ${num(chars)} chars, ${kb(bytes)}]`;
}

/** Saves `text` as the next `pasted-content-NNN.txt` of the attachments folder. Exclusive create: an existing file is never overwritten.
 * The same text pasted twice reuses the first file. */
export function saveAttachment(stateDir: string, text: string, source = "clipboard_paste"): Attachment {
  const dir = join(stateDir, "attachments");
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const hash = createHash("sha256").update(text, "utf8").digest("hex");
  const taken = new Set(readdirSync(dir));
  for (const f of taken) {
    if (!f.endsWith(".meta.json")) continue;
    try {
      const m = JSON.parse(readFileSync(join(dir, f), "utf8"));
      const name = f.slice(0, -".meta.json".length);
      if (m.sha256 === hash && taken.has(name)) return describe(dir, name, text);
    } catch {
      /* an unreadable meta file is ignored */
    }
  }
  for (let i = 1; i < 100000; i++) {
    const name = `pasted-content-${String(i).padStart(3, "0")}.txt`;
    if (taken.has(name)) continue;
    try {
      writeFileSync(join(dir, name), text, { encoding: "utf8", flag: "wx", mode: 0o600 });
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code === "EEXIST") continue;
      throw e;
    }
    const bytes = Buffer.byteLength(text, "utf8");
    const chars = Array.from(text).length;
    writeFileSync(join(dir, `${name}.meta.json`), JSON.stringify({ filename: name, content_type: "text/plain; charset=utf-8", size_bytes: bytes, character_count: chars, source, sha256: hash, created_at: new Date().toISOString() }, null, 2) + "\n", { mode: 0o600 });
    return describe(dir, name, text);
  }
  throw new Error("too many attachments in the attachments folder");
}

function describe(dir: string, name: string, text: string): Attachment {
  const bytes = Buffer.byteLength(text, "utf8");
  const chars = Array.from(text).length;
  return { name, path: join(dir, name), chars, bytes, label: labelFor(name, chars, bytes) };
}

/** If `text` is long enough, saves it and returns the label for the input line (registered until the message is sent); else null.
 * A failure to save returns null: the text is then inserted normally rather than lost. */
export function longPaste(stateDir: string | undefined, text: string, env: Record<string, string | undefined> = process.env): { value: string; shown: string } | null {
  const limit = attachThreshold(env);
  if (!stateDir || limit === 0 || Array.from(text).length <= limit) return null;
  try {
    const a = saveAttachment(stateDir, text);
    pending.set(a.label, a);
    return { value: a.label, shown: a.label };
  } catch {
    return null;
  }
}

/** The label that ends exactly at `cursor` in `text`, so Backspace can remove a whole attachment at once. */
export function labelBefore(text: string[], cursor: number): number {
  const upto = text.slice(0, cursor).join("");
  for (const label of pending.keys()) if (upto.endsWith(label)) return Array.from(label).length;
  return 0;
}

/** Replaces the labels in a message about to be sent by a sentence naming each attachment, and lists the attachments to send with
 * the run. Labels the person deleted are simply not there. */
export function expandAttachments(prompt: string): { prompt: string; names: string[] } {
  const names: string[] = [];
  let out = prompt;
  for (const [label, a] of pending) {
    if (!out.includes(label)) continue;
    out = out.split(label).join(`[Attachment ${a.name}: ${num(a.chars)} characters, not read yet. Read it with the read_attachment tool.]`);
    if (!names.includes(a.name)) names.push(a.name);
    pending.delete(label);
  }
  return { prompt: out, names };
}

export const attachmentsExist = (stateDir: string): boolean => existsSync(join(stateDir, "attachments"));
