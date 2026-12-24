// Pure presentation helpers: turn host JSON lines into short human-readable lines. No I/O here.

import { brief } from "./readable.ts";

export type HostLine = { type: string; [k: string]: unknown };

// Nested values become a short readable summary ("a, b, +2" or "k=v k=v"), never JSON.
const str = (v: unknown): string => (typeof v === "string" ? v : v === undefined || v === null ? "" : brief(v));

/** One line per interesting event; null for events that are not shown. Events never carry content. */
/** Standard (default): what a person needs to follow the work. Developer: adds engine detail (model replies, tokens, trims,
 * refusals). Chosen with NEXDRA_VIEW=developer or the --developer flag; the data shown is the same host events either way. */
export type ViewMode = "standard" | "developer";
export function viewMode(env: Record<string, string | undefined> = process.env): ViewMode {
  return String(env.NEXDRA_VIEW ?? "").toLowerCase() === "developer" ? "developer" : "standard";
}

export function renderEvent(line: HostLine, view: ViewMode = viewMode()): string | null {
  if (line.type !== "event") return null;
  const t = str(line.event_type);
  const p = (line.payload ?? {}) as Record<string, unknown>;
  switch (t) {
    case "session.started":
    {
      const cats = (p.categories as string[] | undefined)?.join(", ") || "none";
      // In ACS mode this list is the starting baseline, not a limit: more is requested and shown when the task needs it.
      const acs = p.permission_mode === "acs" ? "; starting baseline, more is requested when needed and shown here" : p.permission_mode ? `; mode ${str(p.permission_mode)}` : "";
      return `session ${str(p.session_id)} started (permissions: ${cats}${acs})`;
    }
    case "agent.step.started":
      return `  step ${str(p.step)}`;
    case "tool.execution.started":
      return `  tool ${str(p.tool_id)} ...`;
    case "tool.execution.completed":
      return `  tool ${str(p.tool_id)} ok`;
    case "tool.execution.failed":
      return `  tool ${str(p.tool_id)} FAILED${p.error ? `: ${str(p.error)}` : ""}`;
    case "task.created":
      return `  task ${str(p.task_id)} created (depth ${str(p.depth)})`;
    case "task.started":
      return p.agent ? `  [${str(p.agent)}] task ${str(p.task_id)} started` : null;
    case "task.finished":
      return `  task ${str(p.task_id)}${p.agent ? ` [${str(p.agent)}]` : ""} ${str(p.state)}`;
    case "agent.message":
      // A specialist that is allowed to speak (its card says may_speak_to_user) is shown under its own name.
      return p.awaiting_reply === true ? `[${str(p.speaker)}] asks: ${str(p.text)}\n  (reply in your next message; it is passed back to ${str(p.speaker)})` : `[${str(p.speaker)}] ${str(p.text)}`;
    case "permission.decided":
      return p.decision === "deny" ? `  denied ${str(p.category)} for ${str(p.principal)}: ${str(p.reason)}` : null;
    case "permission.auto_granted":
      return `  rule ${str(p.rule_id)} approved ${str(p.category)} [${str(p.risk)}]: ${str(p.target).slice(0, 120)}\n    why: ${str(p.reason)}`;
    case "agent.plan.required":
      return `  refused ${str(p.tool)}: no plan yet (the agent must plan before it changes anything)`;
    case "agent.plan.rejected":
      return `  plan rejected (incomplete); the agent must fix it before it may act`;
    case "extension.loaded":
      return `  extension ${str(p.module_id)} loaded`;
    case "extension.load_failed":
      return `  extension ${str(p.module_id)} not loaded: ${str(p.error)}`;
    case "agent.model.failed":
      return `  model call failed`;
    case "agent.final.synthesized":
      return `  the model gave no final answer (${str(p.outcome)}); a notice written by Nexdra is shown instead`;
    case "agent.final.gated":
      return `  the model tried to finish with plan steps unverified; it was sent back (attempt ${str(p.attempt)})`;
    default:
      if (view !== "developer") return null;
      switch (t) {
        case "agent.model.responded":
          return `  [dev] model reply: step ${str(p.step)}, finish=${str(p.finish_reason)}, tools=${Array.isArray(p.tool_names) ? (p.tool_names as unknown[]).join(",") || "none" : "none"}, usage_reported=${str(p.usage_reported)}`;
        case "agent.model.empty_reply":
          return `  [dev] empty model reply #${str(p.count)} at step ${str(p.step)}`;
        case "agent.context.trimmed":
          return `  [dev] context trimmed`;
        case "agent.tool.not_loaded":
        case "agent.tool.repeat_blocked":
        case "agent.causality.refused":
          return `  [dev] ${t.slice("agent.".length)}: ${str(p.tool_id ?? p.tool)}`;
        default:
          return null;
      }
  }
}

export function renderApproval(line: HostLine): string {
  const risk = line.risk ? ` [risk ${str(line.risk)}]` : "";
  return `Approval needed${risk}: ${str(line.principal)} wants ${str(line.category)} on:\n  ${str(line.target)}\n  why you are asked: ${str(line.reason)}`;
}

/** The plan the agent committed to before acting: objective, steps with their reasons, and how it will know it is done. */
export function renderPlan(line: HostLine): string {
  const plan = (line.plan ?? {}) as Record<string, unknown>;
  const steps = Array.isArray(plan.steps) ? (plan.steps as Record<string, unknown>[]) : [];
  const out = [line.revised ? "Plan (revised):" : "Plan:", `  objective: ${str(plan.objective)}`];
  if (line.revised && plan.revision_reason) out.push(`  changed because: ${str(plan.revision_reason)}`);
  steps.forEach((st, i) => out.push(`  ${i + 1}. ${str(st.action)}${st.tool ? ` [${str(st.tool)}]` : ""}\n       why: ${str(st.why)}\n       expect: ${str(st.expected_result)}`));
  out.push(`  done when: ${str(plan.completion_criteria)}`);
  return out.join("\n");
}

/**
 * Completion guard (presentation side): the part of the host's final answer that the person has NOT already seen.
 * "" when everything was shown. Streamed text is only a preview: the result's final_text is authoritative, so any text
 * the stream did not carry (a harness notice, a synthesized ending, a different final step) is returned here.
 */
export function missingFinal(shown: string, final: string): string {
  const f = final.trim();
  if (!f) return "";
  const s = shown.trim();
  if (!s) return final;
  if (s === f || s.endsWith(f)) return "";
  if (f.startsWith(s)) return f.slice(s.length).replace(/^\s+/, "\n");
  return "\n" + final;
}

/**
 * One error format for every user-facing failure: what happened, what was affected, whether anything was completed,
 * what is unfinished, how to recover. Only facts the caller passes are shown; nothing is guessed.
 */
export function formatError(e: { what: string; affected?: string; why?: string; done?: string | null; unfinished?: string; next?: string; code?: string }): string {
  const out = [`error: ${e.what}${e.code ? ` [${e.code}]` : ""}`];
  if (e.affected) out.push(`  affected:   ${e.affected}`);
  if (e.why) out.push(`  why:        ${e.why}`);
  if (e.done !== null) out.push(`  completed:  ${e.done ?? "unknown (nothing was reported as completed)"}`);
  if (e.unfinished) out.push(`  unfinished: ${e.unfinished}`);
  if (e.next) out.push(`  next:       ${e.next}`);
  return out.join("\n");
}

/** A message that is already in the one error layout (it came from this CLI, not from the host) is shown as it is: formatting it again doubled "error:" and added a wrong code. */
export function alreadyFormatted(m: string): boolean {
  return /^error: .*\[[A-Z]+-[A-Z0-9]+\]/.test(m.split("\n")[0] ?? "");
}

/** An error from a command (not a model request) in the one error layout. No "completed" line: a command either did its one job or it did not. */
export function renderCommandError(message: string): string {
  const m = message.trim() || "unknown error";
  if (alreadyFormatted(m)) return m;
  const [first, ...rest] = m.split("\n");
  const rules: [RegExp, string, string][] = [
    [/api[ _-]?key|unauthori[sz]ed|\b401\b|\b403\b|forbidden/i, "CMD-AUTH", "check the provider key with `nexdra provider`"],
    [/timed? ?out|timeout|connection|network|dns|unreachable|refused/i, "CMD-NETWORK", "check the connection and retry"],
    [/unknown command '/i, "CMD-VERSION", "the nexdra-host program does not know this command: it is probably older than this CLI. Rebuild it with `cargo build --release -p nexdra-host` (or set NEXDRA_HOST_BIN to the right file)"],
    [/not found|no such|unknown/i, "CMD-NOTFOUND", "check the name or id and retry; `nexdra help` lists commands"],
  ];
  const hit = /^usage:/i.test(m) ? undefined : rules.find(([re]) => re.test(m));
  return formatError({ what: first, code: hit?.[1] ?? "CMD-ERR", why: rest.length ? rest.join(" ").trim() : undefined, done: null, next: hit?.[2] });
}

/** An error line the host sent during a request, in the one error layout. Hints come only from what the message itself says. */
export function renderHostError(message: string): string {
  const m = message.trim() || "unknown error";
  if (alreadyFormatted(m)) return m;
  const [first, ...rest] = m.split("\n");
  const rules: [RegExp, string, string][] = [
    [/api[ _-]?key|unauthori[sz]ed|\b401\b|\b403\b|forbidden/i, "ERR-AUTH", "check the provider key with /provider, then retry"],
    [/rate.?limit|\b429\b|quota/i, "ERR-LIMIT", "wait a little and retry, or choose another model with /models"],
    [/timed? ?out|timeout|connection|network|dns|unreachable|refused/i, "ERR-NETWORK", "check the connection and retry"],
    [/no model|model (is )?not selected|select a model/i, "ERR-MODEL", "choose a model with /models"],
  ];
  const hit = rules.find(([re]) => re.test(m));
  return formatError({
    what: first,
    code: hit?.[1] ?? "ERR-RUN",
    why: rest.length ? rest.join(" ").trim() : undefined,
    done: "unknown: the request did not report a result; anything shown above as finished did run",
    next: hit?.[2] ?? "retry; if it repeats, run `nexdra --diagnose`",
  });
}

/** The runtime stopped without sending its result line (crash, kill, broken pipe): the person still gets a truthful ending. */
export function missingResultError(exitCode: number, hostStderr = "", problem = ""): string {
  const tail = hostStderr.trim().split("\n").slice(-3).join(" | ");
  return formatError({
    what: "the runtime ended without sending a result",
    code: "RUN-001",
    affected: "this request",
    why: `the runtime process exited with code ${exitCode}${tail ? ` and said: ${tail}` : ""}`,
    done: "unknown: anything the activity lines above show as finished did run; nothing was verified afterwards",
    unfinished: "the request cannot be assumed to be complete",
    next: problem ? `${problem}` : "run the request again; if it repeats, run `nexdra --diagnose` and check the log",
  });
}

/** The change viewer text for a `diff` host reply. Only what the host reported; a change without a diff says why. */
export function renderDiff(line: HostLine): string {
  const changes = Array.isArray(line.changes) ? (line.changes as HostLine[]) : [];
  if (!changes.length) return "No file changes were recorded for this conversation's last request.";
  const out: string[] = [`${changes.length} change(s) made by the Write tool:`];
  for (const c of changes) {
    const head = `${c.created ? "created" : "changed"}  ${String(c.path)}`;
    if (typeof c.diff === "string") out.push(`${head}  (+${Number(c.added ?? 0)} -${Number(c.removed ?? 0)})`, c.diff as string || "(no textual difference)", ...(c.truncated ? ["... (diff cut at its display limit)"] : []));
    else out.push(`${head}\n  no diff: ${String(c.no_diff_reason ?? "not available")}`);
  }
  out.push(String(line.note ?? ""), "Undo with /rollback (preview first with /rollback preview).");
  return out.join("\n");
}

export function renderResult(line: HostLine): string {
  const head = `session ${str(line.session_id)}: ${str(line.outcome)} after ${str(line.steps)} step(s), ${str(line.tokens)} tokens`;
  const detail = line.detail ? `\n  detail: ${str(line.detail)}` : "";
  // The honest end state (COMPLETED_VERIFIED, COMPLETED_UNVERIFIED, PARTIALLY_COMPLETED, FAILED, CANCELLED): "done" is never shown without it.
  const state = line.completion_state ? `\n  state: ${str(line.completion_state)}` : "";
  return `${head}${state}${detail}\n\n${str(line.final_text)}`;
}

export function parseLine(raw: string): HostLine | null {
  try {
    const v = JSON.parse(raw);
    return v && typeof v === "object" && typeof v.type === "string" ? (v as HostLine) : null;
  } catch {
    return null;
  }
}
