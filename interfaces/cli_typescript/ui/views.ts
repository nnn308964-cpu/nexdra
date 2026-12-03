// Pure builders for the scrollable views of the workspace (diff, help, details, home) and small formatting helpers. No I/O.

import type { Style } from "./cell_buffer.ts";
import type { HostLine } from "../render.ts";

export type StyledLine = { text: string; style: Style };
export type ViewerLine = string | StyledLine;

export const TABS = ["Home", "Agents", "Settings", "Help"] as const;

const s = (v: unknown): string => (v === undefined || v === null ? "" : String(v));

/** "2m ago", "3h ago", "1d ago" from an ISO or epoch time; "" when the time cannot be read. */
export function relTime(value: unknown, now: number = Date.now()): string {
  const t = typeof value === "number" ? (value < 1e12 ? value * 1000 : value) : Date.parse(s(value));
  if (!Number.isFinite(t)) return "";
  const sec = Math.max(0, Math.floor((now - t) / 1000));
  if (sec < 60) return "now";
  if (sec < 3600) return `${Math.floor(sec / 60)}m ago`;
  if (sec < 86400) return `${Math.floor(sec / 3600)}h ago`;
  return `${Math.floor(sec / 86400)}d ago`;
}

/** The lines of one unified diff with real line numbers taken from its `@@ -a,b +c,d @@` headers: context dim, `-` red, `+` green. */
export function diffBody(diff: string): StyledLine[] {
  const out: StyledLine[] = [];
  let oldN = 0;
  let newN = 0;
  for (const raw of diff.replace(/\r\n/g, "\n").split("\n")) {
    const h = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(raw);
    if (h) {
      oldN = Number(h[1]);
      newN = Number(h[2]);
      out.push({ text: raw, style: "accent" });
    } else if (raw.startsWith("+++") || raw.startsWith("---")) out.push({ text: raw, style: "dim" });
    else if (raw.startsWith("+")) out.push({ text: `${String(newN++).padStart(5)} + ${raw.slice(1)}`, style: "ok" });
    else if (raw.startsWith("-")) out.push({ text: `${String(oldN++).padStart(5)} - ${raw.slice(1)}`, style: "err" });
    else if (raw === "" && out.length === 0) continue;
    else {
      const n = newN || oldN || 0;
      out.push({ text: `${n ? String(n).padStart(5) : "     "}   ${raw.startsWith(" ") ? raw.slice(1) : raw}`, style: "dim" });
      if (oldN) oldN++;
      if (newN) newN++;
    }
  }
  return out;
}

/** The diff viewer: a summary line, then each changed file with its +/- counts and its numbered, coloured lines. */
export function diffViewerLines(line: HostLine): ViewerLine[] {
  const changes = Array.isArray(line.changes) ? (line.changes as HostLine[]) : [];
  if (!changes.length) return ["No file changes were recorded for this conversation's last request."];
  const out: ViewerLine[] = [{ text: `Nexdra \u2014 ${changes.length} file${changes.length === 1 ? "" : "s"} changed`, style: "bold" }, ""];
  for (const c of changes) {
    const plus = Number(c.added ?? 0);
    const minus = Number(c.removed ?? 0);
    out.push({ text: `${c.created ? "created" : "changed"}  ${s(c.path)}   +${plus} -${minus}`, style: "accent" });
    if (typeof c.diff === "string" && c.diff) out.push(...diffBody(c.diff));
    else out.push({ text: `  no diff: ${s(c.no_diff_reason ?? (typeof c.diff === "string" ? "no textual difference" : "not available"))}`, style: "dim" });
    out.push("");
  }
  out.push({ text: "Undo with [R] (previews first) or /rollback.", style: "dim" });
  return out;
}

export function helpViewerLines(commands: { name: string; description: string }[]): ViewerLine[] {
  const w = Math.max(...commands.map((c) => c.name.length)) + 2;
  return [
    { text: "Commands", style: "bold" },
    ...commands.map((c) => `${c.name.padEnd(w)}${c.description}`),
    "",
    { text: "Keys", style: "bold" },
    "1-4            switch tab (when the input line is empty)",
    "Up/Down        scroll a view; PageUp/PageDown, Home/End jump",
    "PageUp/Down    scroll the conversation; End goes to the newest",
    "Tab            complete a command    /   opens the command menu",
    "Ctrl-C         cancel a running request    Ctrl-D   quit",
    "Esc            close a view or menu",
  ];
}

export type PlanStep = { title: string; state: "done" | "current" | "pending" };

/** Plan steps with their state from what the Host reported: the first `total - unverified` steps are verified, the next one is current. */
export function planSteps(plan: HostLine | null | undefined, unverified: number | null): PlanStep[] {
  const steps = Array.isArray(plan?.steps) ? (plan!.steps as HostLine[]) : [];
  const done = unverified === null ? 0 : Math.max(0, steps.length - unverified);
  return steps.map((st, i) => ({ title: s(st.action ?? st.title ?? st.id) || `step ${i + 1}`, state: i < done ? "done" : i === done ? "current" : "pending" }));
}

export function progressPercent(steps: PlanStep[]): number | null {
  if (!steps.length) return null;
  return Math.round((100 * steps.filter((x) => x.state === "done").length) / steps.length);
}

export type DetailsInput = { steps: PlanStep[]; events: { kind: string; label: string; ms?: number }[]; model?: string; unicode: boolean };

/** The execution-details panel (side panel when wide, `/details` otherwise): progress, a checklist, tools used and recent tool events. */
export function detailsLines(d: DetailsInput): StyledLine[] {
  const out: StyledLine[] = [];
  const pct = progressPercent(d.steps);
  out.push({ text: pct === null ? "Execution Details" : `Execution Progress  ${pct}%`, style: "bold" });
  if (pct !== null) {
    const n = 20;
    const f = Math.round((n * pct) / 100);
    out.push({ text: `[${"#".repeat(f)}${"-".repeat(n - f)}]`, style: "accent" });
  }
  out.push({ text: "", style: "" });
  const icon = d.unicode ? { done: "\u2713", current: "\u2192", pending: "\u25cb" } : { done: "+", current: ">", pending: "o" };
  for (const st of d.steps) out.push({ text: `${icon[st.state]} ${st.title}`, style: st.state === "done" ? "ok" : st.state === "current" ? "accent" : "dim" });
  if (!d.steps.length) out.push({ text: "No plan yet", style: "dim" });
  const tools = [...new Set(d.events.filter((e) => e.kind !== "info").map((e) => e.label))];
  out.push({ text: "", style: "" });
  out.push({ text: "Tools used", style: "bold" });
  out.push({ text: tools.length ? tools.join(", ") : "none yet", style: tools.length ? "" : "dim" });
  const recent = d.events.filter((e) => e.kind !== "info").slice(-5);
  if (recent.length) {
    out.push({ text: "", style: "" });
    out.push({ text: "Recent", style: "bold" });
    for (const e of recent) {
      const t = e.ms !== undefined ? ` ${e.ms < 1000 ? e.ms + "ms" : (e.ms / 1000).toFixed(1) + "s"}` : "";
      out.push({ text: `${e.kind === "tool_failed" ? "x" : e.kind === "tool_completed" ? (d.unicode ? "\u2713" : "+") : "*"} ${e.label}${t}`, style: e.kind === "tool_failed" ? "err" : e.kind === "tool_completed" ? "ok" : "accent" });
    }
  }
  if (d.model) {
    out.push({ text: "", style: "" });
    out.push({ text: `Model: ${d.model}`, style: "dim" });
  }
  return out;
}

/** A conversation row of the home list: title, then what happened, with a relative time and an unread-style dot for the newest. */
export function inboxEntry(c: HostLine, selected: boolean, now: number = Date.now()): string[] {
  const title = s(c.title) || s(c.conversation_id);
  const when = relTime(c.updated_at, now);
  const second = `${s(c.requests ?? 1)} request${Number(c.requests ?? 1) === 1 ? "" : "s"}${c.outcome ? " \u00b7 " + s(c.outcome) : ""}`;
  return [`${selected ? ">" : " "} ${title}${when ? "   " + when : ""}`, `    ${second}`];
}
