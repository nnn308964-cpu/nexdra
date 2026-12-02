//! Workarounds the runtime can suggest after a failure. They are asked about, never applied silently: each changes
//! what the agent may do (no plan first) or how it talks to the model (no streaming), so the person decides, per
//! request. The runtime only names the kind of failure (`offer` in the result line); what each choice does is here.
import type { HostLine } from "./render.ts";

export type Choice = { label: string; description?: string; extra: string[]; /** Continue the FAILED session (its tool results stay in the conversation) instead of starting the request again. */ resume?: boolean };
export type Offer = { notice: string; question: string; choices: Choice[] };

/** At most this many re-runs of one request, so a person who keeps saying yes cannot loop forever by accident. */
export const MAX_RERUNS = 3;

export function offerFor(result: HostLine | null, used: string[]): Offer | null {
  const kind = result?.offer;
  if (typeof kind !== "string") return null;
  const detail = String(result?.detail ?? "");
  switch (kind) {
    case "no_plan":
      if (used.includes("--no-plan")) return null;
      return {
        notice: "The model never made a plan, so nothing was changed.",
        question: "Run it again without the plan requirement?",
        choices: [{ label: "Yes, once (--no-plan)", description: "changes will not be planned first; permissions, rules and approvals still apply", extra: ["--no-plan"] }],
      };
    case "network": {
      // Continuing keeps what the agent already learned (tool results, files read); starting over would lose it.
      const choices: Choice[] = [{ label: "Continue where it stopped", description: "keeps the tool results already gathered; the model is told the connection dropped", extra: [], resume: true }];
      if (!used.includes("--no-stream")) choices.push({ label: "Continue without streaming (--no-stream)", description: "the reply arrives all at once; more tolerant of a weak connection", extra: ["--no-stream"], resume: true });
      return { notice: `The connection to the model failed even after retries: ${detail.slice(0, 200)}`, question: "What now?", choices };
    }
    case "empty_reply":
      return { notice: "The model returned nothing several times.", question: "Try again?", choices: [{ label: "Continue where it stopped", description: "or stop and choose another model with /model", extra: [], resume: true }] };
    default:
      return null;
  }
}

/** Said to the model when a request continues a session that was cut off. It must not repeat finished work. */
export const CONTINUE_PROMPT = "Your previous attempt at the request above was interrupted by a connection problem. Continue from where you stopped. Do not redo steps whose results are already above.";

function setValue(args: string[], flag: string, value: string): string[] {
  const out = [...args];
  const i = out.lastIndexOf(flag);
  if (i >= 0 && i + 1 < out.length) out[i + 1] = value;
  else out.push(flag, value);
  return out;
}

/** The arguments for the next round after the person picked `c`: its extra flags, and (for "continue") the failed
 * session as the one to resume with the continue prompt, so tool results are not lost. */
export function nextArgs(args: string[], c: Choice, result: HostLine | null): string[] {
  let out = [...args];
  for (const e of c.extra) if (!out.includes(e)) out.push(e);
  const id = result?.session_id;
  if (c.resume && typeof id === "string" && id) {
    out = setValue(out, "--resume", id);
    out = setValue(out, "--prompt", CONTINUE_PROMPT);
  }
  return out;
}
