// Live Execution Narration: one short sentence per meaningful real event, built only from what the activity monitor
// recorded (tool names and states, never arguments, results or model reasoning). Secrets are redacted defensively.

import type { Change } from "./activity.ts";
import type { View } from "./prefs.ts";
import { redactSecrets } from "../../protocols/sdk/typescript/nexdra_commands.ts";

const SECRET = /\b(sk-[A-Za-z0-9_-]{8,}|AIza[0-9A-Za-z_-]{10,}|Bearer\s+[A-Za-z0-9._-]{8,}|(?:api[_-]?key|token|password|secret)\s*[=:]\s*\S+)/gi;
// One redaction for every interface: this terminal pattern plus the shared SDK patterns (tokens, keys, private keys) the web interface uses.
export const redact = (s: string): string => redactSecrets(s.replace(SECRET, "[redacted]"));

export type Lang = "en" | "ar";
export const langFromEnv = (env: NodeJS.ProcessEnv = process.env): Lang => (/^ar/i.test(env.NEXDRA_LANG ?? env.LC_ALL ?? env.LANG ?? "") ? "ar" : "en");

const T = {
  en: {
    step: (n: string) => `Working on step ${n}.`,
    running: (t: string) => `Running ${t}...`,
    done: (t: string) => `${t} finished.`,
    failed: (t: string) => `${t} failed.`,
    wait: (c: string) => `Waiting for your approval: ${c}.`,
    approved: (c: string) => `Approved: ${c}.`,
    declined: (c: string) => `Not approved: ${c}.`,
    denied: (c: string) => `Permission denied: ${c}.`,
    plan: "The plan is set.",
    revised: "The plan was revised.",
    end: (s: string) => (s === "COMPLETED" ? "The request finished." : s === "CANCELLED" ? "The request was cancelled." : "The request failed."),
  },
  ar: {
    step: (n: string) => `أعمل على الخطوة ${n}.`,
    running: (t: string) => `أشغّل ${t}...`,
    done: (t: string) => `انتهى ${t}.`,
    failed: (t: string) => `فشل ${t}.`,
    wait: (c: string) => `بانتظار موافقتك: ${c}.`,
    approved: (c: string) => `تمت الموافقة: ${c}.`,
    declined: (c: string) => `لم تتم الموافقة: ${c}.`,
    denied: (c: string) => `تم رفض الإذن: ${c}.`,
    plan: "تم وضع الخطة.",
    revised: "تم تعديل الخطة.",
    end: (s: string) => (s === "COMPLETED" ? "اكتمل الطلب." : s === "CANCELLED" ? "أُلغي الطلب." : "فشل الطلب."),
  },
};

const tail = (label: string, re: RegExp) => label.replace(re, "").trim();

/** The sentence for one real state change, or null when the change is not worth a line (bookkeeping, repeats). */
export function narrate(c: Change, lang: Lang = "en"): string | null {
  const t = T[lang];
  const { op } = c;
  const k = op.key;
  if (k === "received" || k === "dispatch") return null;
  let s: string | null = null;
  if (k.startsWith("step:")) s = op.state === "RUNNING" ? t.step(k.slice(5)) : null;
  else if (k.startsWith("exec:")) {
    const tool = k.slice(5).replace(/#\d+$/, "");
    s = op.state === "RUNNING" ? t.running(tool) : op.state === "COMPLETED" ? t.done(tool) : op.state === "FAILED" ? t.failed(tool) : null;
  } else if (k.startsWith("approval#")) {
    const cat = tail(op.label, /^approval requested:\s*/);
    s = op.state === "WAITING_APPROVAL" ? t.wait(cat) : op.state === "COMPLETED" ? t.approved(cat) : op.state === "CANCELLED" ? t.declined(cat) : null;
  } else if (k.startsWith("perm#") && op.state === "FAILED") s = t.denied(tail(op.label, /^permission denied:\s*/));
  else if (k.startsWith("plan#")) s = op.label.includes("revised") ? t.revised : t.plan;
  return s === null ? null : redact(s);
}

/** What one live change looks like in a view: compact = narrated sentences only; normal = narration plus every
 * operation; detailed = the operation lines with request id and state, plus the sentence. */
export function formatChange(c: Change, view: View, narration: boolean, lang: Lang = "en"): string | null {
  const line = redact(`  [${c.requestId}] ${c.op.state} ${c.op.label}`);
  const said = narrate(c, lang);
  if (view === "detailed") return narration && said ? `${line}\n  ${said}` : line;
  if (view === "normal") return narration && said ? said : c.op.key === "received" ? null : line;
  if (narration) return said; // compact
  return said === null ? null : line; // narration off: only the meaningful operations, as plain state lines
}
