/**
 * Readable text for what the host returns, so a person never sees raw JSON.
 *
 * The host speaks JSON Lines (the contract in contracts/README.md does not change); this layer turns one host line into text:
 * `key: value` lines for an object, a table for a list of objects, "(none)" for an empty list, and a short note for the follow-up.
 * It is the generic fallback for EVERY command: a command without a special renderer, or with an unexpected reply shape, still
 * comes out as text, never as braces and quotes. `--json` (typed by the person) bypasses it. Secrets are never printed: a value under
 * a key that looks like a credential, and anything shaped like a known key, is shown as [hidden].
 */

type Json = unknown;

const SECRET_KEY = /(key|secret|token|password|passwd|credential|authorization)/i;
const SECRET_SHAPE = /(sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]*|Bearer\s+[A-Za-z0-9._~+/=-]{16,})/g;
// Keys that name a credential but only carry a label or a count are shown (an alias, a variable name, "stored").
const SAFE_SECRET_KEYS = /^(key_env|key_status|key|key_source|keys|stored_key|secret_name|secret_names|aliases|token_budget|tokens|max_tokens|input_tokens|output_tokens|key_available)$/i;

/** One scalar as text. Never JSON; strings are cut to `max` characters. */
export function scalar(v: Json, key = "", max = 120): string {
  if (v === null || v === undefined) return "-";
  if (typeof v === "boolean") return v ? "yes" : "no";
  if (typeof v === "number") return Number.isInteger(v) ? String(v) : String(Math.round(v * 1000) / 1000);
  let s = String(v);
  if (SECRET_KEY.test(key) && !SAFE_SECRET_KEYS.test(key) && s.length > 0) return "[hidden]";
  s = s.replace(SECRET_SHAPE, "[hidden]").replace(/[\r\n\t]+/g, " ");
  return s.length > max ? s.slice(0, max - 1) + "…" : s;
}

/** A value inside a table cell or an event line: short, one line, no braces. */
export function brief(v: Json, key = "", max = 60): string {
  if (Array.isArray(v)) {
    const parts = v.slice(0, 4).map((x) => (x !== null && typeof x === "object" ? brief(x, key, 24) : scalar(x, key, 24)));
    return (v.length === 0 ? "-" : parts.join(", ") + (v.length > 4 ? `, +${v.length - 4}` : "")).slice(0, max);
  }
  if (v !== null && typeof v === "object") {
    const parts = Object.entries(v as Record<string, Json>)
      .filter(([, x]) => x === null || typeof x !== "object")
      .slice(0, 3)
      .map(([k, x]) => `${k}=${scalar(x, k, 20)}`);
    return (parts.length ? parts.join(" ") : "…").slice(0, max);
  }
  return scalar(v, key, max);
}

function isRecord(v: Json): v is Record<string, Json> {
  return v !== null && typeof v === "object" && !Array.isArray(v);
}

const HIDDEN_KEYS = new Set(["type", "note", "next", "file"]);

/** The columns worth showing for the lists the commands return, in reading order. Any other list falls back to the keys it has. */
const LIST_COLUMNS: Record<string, string[]> = {
  rules: ["id", "action", "category", "pattern", "priority", "enabled"],
  sessions: ["session_id", "state", "outcome", "started_at"],
  conversations: ["conversation_id", "title", "requests", "outcome", "updated_at"],
  features: ["id", "version", "enabled"],
  hooks: ["id", "event", "disabled"],
  pending: ["id", "mode", "path", "duration_seconds"],
  grants: ["path", "mode", "expires"],
  sources: ["repo", "trust", "note"],
  providers: ["id", "kind", "model", "key_status"],
  models: ["id", "provider", "context", "price"],
  adapters: ["id", "status", "description"],
  behavior_rules: ["id", "scope", "enabled", "text", "priority", "task_type"],
  workspaces: ["workspace_id", "workspace_type", "status", "root_path"],
  files: ["path", "owner", "agent_edits", "exists"],
};

/** A list of objects as a table that fits `width` columns (columns are cut, never wrapped). `name` picks the preferred columns. */
export function table(rows: Record<string, Json>[], width: number, name = ""): string[] {
  const cols: string[] = [];
  const preferred = (LIST_COLUMNS[name] ?? []).filter((c) => rows.some((r) => r[c] !== undefined));
  if (preferred.length) cols.push(...preferred);
  else for (const r of rows) for (const k of Object.keys(r)) if (!cols.includes(k) && !HIDDEN_KEYS.has(k)) cols.push(k);
  // Prefer scalar columns, keep the order of first appearance, and never more than fits.
  const scalarCols = cols.filter((c) => rows.some((r) => r[c] !== null && typeof r[c] !== "object"));
  const chosen = (scalarCols.length ? scalarCols : cols).slice(0, 8);
  const cell = (r: Record<string, Json>, c: string) => brief(r[c], c, 40);
  const widths = chosen.map((c) => Math.min(Math.max(c.length, ...rows.map((r) => cell(r, c).length)), 40));
  let total = widths.reduce((a, b) => a + b, 0) + 2 * (widths.length - 1) + 2;
  while (widths.length > 1 && total > width) {
    widths.pop();
    chosen.pop();
    total = widths.reduce((a, b) => a + b, 0) + 2 * (widths.length - 1) + 2;
  }
  const pad = (s: string, w: number) => (s.length > w ? s.slice(0, Math.max(1, w - 1)) + "…" : s.padEnd(w));
  const line = (vals: string[]) => "  " + vals.map((v, i) => pad(v, widths[i])).join("  ").trimEnd();
  return [line(chosen.map((c) => c.toUpperCase().replace(/_/g, " "))), ...rows.map((r) => line(chosen.map((c) => cell(r, c))))];
}

function renderValue(v: Json, indent: string, width: number, out: string[], name = ""): void {
  if (Array.isArray(v)) {
    if (v.length === 0) return void out.push(`${indent}(none)`);
    if (v.every(isRecord)) return void out.push(...table(v as Record<string, Json>[], width - indent.length, name).map((l) => indent + l.slice(2)));
    return void out.push(`${indent}${v.map((x) => brief(x, "", 80)).join(", ")}`);
  }
  if (!isRecord(v)) return void out.push(`${indent}${scalar(v)}`);
  const entries = Object.entries(v).filter(([k]) => !HIDDEN_KEYS.has(k));
  const keyW = Math.min(Math.max(0, ...entries.map(([k]) => k.length)), 22);
  for (const [k, x] of entries) {
    const label = k; // the exact name, so it can be typed back (`/limits set max_wait_s 30`)
    if (Array.isArray(x) && x.length > 0 && x.every(isRecord)) {
      out.push(`${indent}${label} (${x.length}):`);
      renderValue(x, indent + "  ", width, out, k);
    } else if (isRecord(x)) {
      out.push(`${indent}${label}:`);
      renderValue(x, indent + "  ", width, out);
    } else if (Array.isArray(x)) {
      out.push(`${indent}${(label + ":").padEnd(keyW + 2)} ${x.length === 0 ? "(none)" : x.map((y) => scalar(y, k, 40)).join(", ")}`);
    } else {
      out.push(`${indent}${(label + ":").padEnd(keyW + 2)} ${scalar(x, k, 200)}`);
    }
  }
}

// ---- commands with their own layout (the generic renderer below handles every other reply) --------------------------------
const list = (v: Json): string[] => (Array.isArray(v) ? v.map((x) => scalar(x, "", 40)) : []);
const rec = (v: Json): Record<string, Json> => (isRecord(v) ? v : {});
const minutes = (secs: Json): string => (typeof secs === "number" ? `${Math.round(secs / 60)} min` : "-");
const yn = (v: Json) => (v === true ? "yes" : v === false ? "no" : "-");

/** `nexdra acs show`: who, which permission system, what is granted automatically, and how to change it. */
export function renderAcsSettings(l: Record<string, Json>): string[] {
  const p = rec(l.policy);
  const out = [`Agent ${scalar(l.agent)}: ${scalar(l.mode_label)} (${scalar(l.mode)})${l.stored === false ? ", not run yet" : ""}`];
  if (l.migrated_from_earlier_version === true) out.push("  kept the Traditional system from an earlier version until you change it");
  out.push("", "Automatically granted (no question asked):");
  out.push(`  categories:       ${list(p.auto_categories).join(", ") || "none"}`);
  out.push(`  up to risk:       ${scalar(p.auto_max_risk)}`);
  out.push(`  always allowed:   ${list(p.baseline).join(", ") || "none"}`);
  out.push("", "Rules of the engine:");
  out.push(`  automatic delegation:    ${yn(p.auto_delegation)}`);
  out.push(`  temporary capabilities:  ${yn(p.temporary_capabilities)} (default ${minutes(p.default_duration_secs)}, longest ${minutes(p.max_duration_secs)})`);
  out.push(`  explicit deny wins:      ${yn(p.explicit_deny_protection)}`);
  out.push(`  grants at once, max:     ${scalar(p.max_active_per_principal)}`);
  const warns = list(l.warnings);
  if (warns.length) out.push("", "Warnings:", ...warns.map((w) => `  ! ${w}`));
  out.push("", "Change the system:  /acs mode acs|traditional|hybrid -- reason     See the log:  /acs audit");
  return out;
}

/** `nexdra inspect SESSION`: the outcome, the prompt and answer, what the run did (counts, never content) and how to see more. */
export function renderInspect(l: Record<string, Json>): string[] {
  const snap = rec(l.snapshot);
  const events = Array.isArray(l.events) ? (l.events as Record<string, Json>[]) : [];
  const out = [`Session ${scalar(l.session_id)}: ${scalar(snap.outcome ?? "no result saved")}`];
  if (snap.prompt) out.push(`  asked:   ${scalar(snap.prompt, "", 100)}`);
  if (snap.final_text) out.push(`  answer:  ${scalar(snap.final_text, "", 100)}`);
  const steps = rec(snap.plan).steps;
  if (Array.isArray(steps)) out.push(`  plan:    ${steps.length} step${steps.length === 1 ? "" : "s"}`);
  if (snap.resumed_from) out.push(`  resumed from: ${scalar(snap.resumed_from)}`);
  if (events.length) {
    const count = (f: (e: Record<string, Json>) => string | null) => {
      const m = new Map<string, number>();
      for (const e of events) { const k = f(e); if (k) m.set(k, (m.get(k) ?? 0) + 1); }
      return [...m.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6).map(([k, n]) => `${k} x${n}`).join(", ");
    };
    out.push("", `Events: ${events.length} (${scalar(events[0].time)} to ${scalar(events[events.length - 1].time)})`);
    const tools = count((e) => (e.type === "tool.execution.completed" ? scalar(rec(e.payload).tool_id) : null));
    if (tools) out.push(`  tools used:   ${tools}`);
    const denied = events.filter((e) => e.type === "permission.decided" && rec(e.payload).decision === "deny").length;
    out.push(`  denied:       ${denied}`);
    out.push(`  most common:  ${count((e) => scalar(e.type))}`);
  }
  if (Array.isArray(snap.transcript)) {
    out.push("", `Transcript (${snap.transcript.length} messages):`);
    for (const m of snap.transcript as Json[]) out.push(`  ${isRecord(m) ? `${scalar(m.role)}: ${scalar(m.content ?? m.text ?? "", "", 90)}` : scalar(m, "", 90)}`);
  } else if (snap.outcome !== undefined) out.push("", "The conversation text is not shown here; add --transcript to see it.");
  return out;
}

const when = (ms: Json): string => (typeof ms === "number" && ms > 0 ? new Date(ms).toISOString().replace("T", " ").slice(0, 16) + " UTC" : "-");

/** `nexdra workspace`: where the agent works, what it owns there and how to see more. */
export function renderWorkspace(l: Record<string, Json>): string[] {
  const row = (k: string, v: string) => `  ${k.padEnd(14)} ${v}`;
  const convs = Array.isArray(l.conversation_ids) ? l.conversation_ids.length : 0;
  return [
    "WORKSPACE",
    row("Type", scalar(l.workspace_type)),
    row("Status", scalar(l.status)),
    row("Id", scalar(l.workspace_id)),
    row("Root", scalar(l.root_path, "", 200)),
    "",
    row("Files", `${scalar(l.files_total)}${l.files_total_capped === true ? "+ (counting stopped at the limit)" : ""}`),
    row("Created", `${scalar(l.created_by_agent)} by the agent`),
    row("Edited", `${scalar(l.yours_edited_by_agent)} of your files changed by the agent`),
    row("Conversations", String(convs)),
    ...(l.system_files !== undefined ? [row("System files", scalar(l.system_files))] : []),
    row("Last used", when(l.updated_at)),
    "",
    "See the files:  /workspace files     All workspaces:  /workspace list     Move:  /workspace switch PATH",
  ];
}

/** `nexdra workspace explain PATH`: owner and whether the agent may change it. */
export function renderExplain(l: Record<string, Json>): string[] {
  return [`${scalar(l.path, "", 200)}`, `  owner:       ${scalar(l.owner)}`, `  may modify:  ${yn(l.may_modify)}`, `  why:         ${scalar(l.reason, "", 300)}`];
}

/** `nexdra behavior show`: exactly what the model is told, line by line. */
export function renderBehaviorPrompt(l: Record<string, Json>): string[] {
  const text = typeof l.text === "string" ? l.text.trimEnd() : "";
  return text ? text.split(String.fromCharCode(10)) : ["No behavioral rules apply here: the model is told nothing extra."];
}

const CUSTOM: Record<string, (l: Record<string, Json>) => string[]> = { behavior_prompt: renderBehaviorPrompt, acs_settings: renderAcsSettings, inspect: renderInspect, workspace: renderWorkspace, workspace_explain: renderExplain };

/** The readable text of one host reply. Never throws and never returns JSON. */
export function readable(line: Json, width = 80): string {
  try {
    const out: string[] = [];
    if (isRecord(line)) {
      if (line.type === "error") return `error: ${scalar(line.message, "message", 300)}`;
      const custom = typeof line.type === "string" ? CUSTOM[line.type] : undefined;
      if (custom) {
        try {
          return custom(line).join("\n").trimEnd();
        } catch {
          /* an unexpected shape: the generic layout below */
        }
      }
      renderValue(line, "", Math.max(40, width), out);
      const tail = [line.note, line.next].filter((x) => typeof x === "string" && x) as string[];
      if (out.length === 0) out.push("Done.");
      for (const t of tail) out.push("", scalar(t, "", 400));
    } else {
      renderValue(line, "", Math.max(40, width), out);
    }
    const text = out.join("\n").trimEnd();
    return text || "Done.";
  } catch {
    return "Done.";
  }
}
