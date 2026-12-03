// Conversation compaction, interface side. The host does the work (`nexdra-host compact`: local, deterministic, no model call).
// This file decides WHEN: on the person's command (/compact) and automatically before a request when the saved conversation has
// reached a share of the selected model's context window (95% by default), so the context never fills up by surprise.
// Each compaction is announced once, in one line. The person controls it: /compact auto <percent>|off|on, or the environment.

import type { HostReply } from "./host.ts";

/** Share of the selected model's context window at which a conversation is compacted by itself. */
export const DEFAULT_PERCENT = 95;
/** Used only when the model's window is not known (not in the registry). */
export const FALLBACK_TOKENS = 16000;
/** How many of the latest exchanges stay word for word. */
export const DEFAULT_KEEP = 2;

/** The automatic rule, or null when it is off. Strongest first: NEXDRA_COMPACT_AT_TOKENS (an exact number; 0 = off), NEXDRA_COMPACT_PERCENT (1-100; 0 = off), the saved choice, 95%. */
export type Policy = { percent: number; tokens?: number };

export function compactPolicy(env: NodeJS.ProcessEnv = process.env, saved?: number): Policy | null {
  const num = (v: string | undefined): number | null => (v === undefined || v.trim() === "" || !Number.isFinite(Number(v)) || Number(v) < 0 ? null : Number(v));
  const abs = num(env.NEXDRA_COMPACT_AT_TOKENS);
  if (abs !== null) return abs === 0 ? null : { percent: 0, tokens: Math.max(2000, Math.floor(abs)) };
  const pct = num(env.NEXDRA_COMPACT_PERCENT) ?? (typeof saved === "number" && saved >= 0 ? saved : DEFAULT_PERCENT);
  return pct === 0 ? null : { percent: Math.min(100, Math.max(1, Math.floor(pct))) };
}

export type CompactTarget = { resume?: string; state?: string; config?: string; prefs?: { compact?: number }; /** Called with the session the conversation continues from after a compaction (the model's summary request makes a new one). */ setResume?: (id: string) => void };
type Call = (args: string[]) => HostReply | Promise<HostReply>;

const n = (v: unknown): string => Number(v ?? 0).toLocaleString("en-US");

function doneLine(l: Record<string, unknown>): string {
  const why = l.window_tokens ? ` at ${n(l.limit_tokens)} tokens, the limit set for a ${n(l.window_tokens)}-token window` : "";
  const how = l.method === "model" ? "summarized by the model in a separate request" : `summarized mechanically because the model could not do it${l.fallback_reason ? ` (${String(l.fallback_reason).slice(0, 160)})` : ""}`;
  return `Conversation compacted${why}: about ${n(l.tokens_before)} -> ${n(l.tokens_after)} tokens (${n(l.exchanges_summarized)} older exchange(s) ${how}; the latest ones, your memory and your files are unchanged).`;
}

/** What /compact auto says. */
export function policyText(p: Policy | null): string {
  if (!p) return "Automatic compaction is off. /compact still works; /compact auto on turns it back on.";
  if (p.tokens) return `Automatic compaction: when the saved conversation reaches about ${n(p.tokens)} tokens (NEXDRA_COMPACT_AT_TOKENS).`;
  return `Automatic compaction: when the saved conversation reaches ${p.percent}% of the selected model's context window (${n(FALLBACK_TOKENS)} tokens when the window is not known). Change it: /compact auto <1-100> | off | on.`;
}

/** Compacts the conversation the next request continues. `force` is the /compact command; otherwise only at the automatic limit. Returns the one line to show, or null. */
export async function compactNow(t: CompactTarget, call: Call, force: boolean, env: NodeJS.ProcessEnv = process.env): Promise<string | null> {
  if (!t.resume) return force ? "There is no conversation to compact yet." : null;
  const policy = compactPolicy(env, t.prefs?.compact);
  if (!force && !policy) return null;
  const limit = force || !policy ? [] : policy.tokens ? ["--if-over", String(policy.tokens)] : ["--percent", String(policy.percent), "--fallback", String(FALLBACK_TOKENS)];
  // `--summarize`: the summary is written by the model in one separate request (no tools, no memory work); the host falls back to a mechanical
  // summary, and says so, when that request fails.
  const args = ["compact", "--resume", t.resume, "--keep", String(DEFAULT_KEEP), "--summarize", ...limit, ...(t.state ? ["--state", t.state] : []), ...(t.config ? ["--config", t.config] : [])];
  const r = await call(args);
  if (!r.ok || !r.line) return force ? `Could not compact: ${String(r.error || "the host did not answer")}` : null; // automatic: never in the way of the request
  if (r.line.compacted === true) {
    if (typeof r.line.session_id === "string" && r.line.session_id) t.setResume?.(r.line.session_id);
    return doneLine(r.line);
  }
  return force ? `Nothing to compact: ${String(r.line.reason ?? "the conversation is already short")} (about ${n(r.line.tokens_before)} tokens).` : null;
}

/** /compact auto [<1-100>|on|off]: shows or sets the saved choice. Returns the text and the new saved percent (undefined: unchanged). */
export function autoCommand(arg: string, env: NodeJS.ProcessEnv, saved?: number): { text: string; set?: number } {
  const a = arg.trim().toLowerCase();
  if (a === "") return { text: policyText(compactPolicy(env, saved)) };
  const v = a === "off" ? 0 : a === "on" ? DEFAULT_PERCENT : /^\d{1,3}$/.test(a.replace("%", "")) ? Number(a.replace("%", "")) : NaN;
  if (!Number.isFinite(v) || v > 100) return { text: "Usage: /compact auto | /compact auto <1-100> | /compact auto off | /compact auto on" };
  const envSet = ["NEXDRA_COMPACT_AT_TOKENS", "NEXDRA_COMPACT_PERCENT"].some((k) => (env[k] ?? "").trim() !== "");
  const envNote = envSet ? " (an environment variable is set and still overrides this choice)" : "";
  return { text: policyText(compactPolicy({}, v)) + envNote, set: v };
}
