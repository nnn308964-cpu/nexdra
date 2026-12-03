// Live Activity Monitor: a per-request record of what the host actually reported. It is fed only by real host lines
// (events, plan, approval requests, result); an operation exists only because such a line arrived, so nothing is
// simulated and nothing is guessed. Events carry no request or model content (D-037/D-055), so neither does this.
//
// Each request has its own id, operations, state and timing, so several requests can be recorded side by side; the
// monitor only does in-memory bookkeeping and never waits on anything, so it cannot slow a request down.

import type { HostLine } from "./render.ts";
import { formatChange, langFromEnv, type Lang } from "./narration.ts";
import type { View } from "./prefs.ts";

export type OpState = "QUEUED" | "RUNNING" | "WAITING_APPROVAL" | "COMPLETED" | "FAILED" | "CANCELLED" | "SKIPPED";
export type Group = "Request" | "Intelligence" | "Agents" | "Tools" | "Verification";

export type Op = { key: string; group: Group; label: string; state: OpState; startedMs: number; endedMs?: number };
export type Req = { id: string; state: OpState; startedMs: number; endedMs?: number; ops: Map<string, Op>; order: string[]; counters: Map<string, number> };

const TERMINAL: OpState[] = ["COMPLETED", "FAILED", "CANCELLED", "SKIPPED"];
const isTerminal = (s: OpState) => TERMINAL.includes(s);
const MAX_REQUESTS = 20;
const MAX_OPS = 200;
const str = (v: unknown): string => (typeof v === "string" ? v : v === undefined || v === null ? "" : String(v));

export type Change = { requestId: string; op: Op; previous: OpState | null };

export class ActivityMonitor {
  enabled = true;
  /** When true the terminal shows each state change as it happens (instead of the plain event lines). */
  live = false;
  /** Narration (natural sentences) and the terminal view decide how a live change is worded. */
  narration = false;
  view: View = "detailed";
  lang: Lang = langFromEnv();
  private reqs = new Map<string, Req>();
  private listeners: ((c: Change) => void)[] = [];
  private pending: Change[] = [];
  private seq = 0;
  readonly now: () => number;

  constructor(now: () => number = Date.now) {
    this.now = now;
  }

  onChange(fn: (c: Change) => void): void {
    this.listeners.push(fn);
  }

  /** A new request id; the caller passes it to every later call for that request. */
  newRequestId(): string {
    return `ureq_${(++this.seq).toString().padStart(4, "0")}`;
  }

  /** Changes since the last call (recorded only while `live`), for the terminal to print between other output. */
  takeChanges(): Change[] {
    const c = this.pending;
    this.pending = [];
    return c;
  }

  requests(): Req[] {
    return [...this.reqs.values()];
  }

  clear(): void {
    this.reqs.clear();
  }

  private req(id: string): Req | null {
    return this.enabled ? (this.reqs.get(id) ?? null) : null;
  }

  private set(r: Req, key: string, group: Group, label: string, state: OpState): Op {
    let op = r.ops.get(key);
    const previous = op ? op.state : null;
    if (op) {
      if (previous === state || isTerminal(previous as OpState)) return op; // no duplicate entry, no reopening
      op.state = state;
    } else {
      if (r.ops.size >= MAX_OPS) return { key, group, label, state, startedMs: this.now() }; // bounded: extra ops are dropped, not stored
      op = { key, group, label, state, startedMs: this.now() };
      r.ops.set(key, op);
      r.order.push(key);
    }
    if (isTerminal(state)) op.endedMs = this.now();
    const change = { requestId: r.id, op: { ...op }, previous };
    if (this.live && this.pending.length < 1000) this.pending.push(change);
    for (const l of this.listeners) l(change);
    return op;
  }

  private nth(r: Req, name: string): number {
    const n = (r.counters.get(name) ?? 0) + 1;
    r.counters.set(name, n);
    return n;
  }

  /** The request exists (the person submitted it). It is QUEUED until the host reports the session start. */
  begin(id: string): void {
    if (!this.enabled || this.reqs.has(id)) return;
    if (this.reqs.size >= MAX_REQUESTS) this.reqs.delete(this.reqs.keys().next().value as string);
    const r: Req = { id, state: "QUEUED", startedMs: this.now(), ops: new Map(), order: [], counters: new Map() };
    this.reqs.set(id, r);
    this.set(r, "received", "Request", "request received", "COMPLETED");
    this.set(r, "dispatch", "Request", "request dispatched", "QUEUED");
  }

  /** Feeds one real host line. Unknown line types are ignored: only what is understood is shown. */
  ingest(id: string, line: HostLine): void {
    const r = this.req(id);
    if (!r) return;
    if (line.type === "plan") {
      this.set(r, `plan#${this.nth(r, "plan")}`, "Intelligence", line.revised ? "plan revised" : "plan committed", "COMPLETED");
      return;
    }
    if (line.type !== "event") return;
    const t = str(line.event_type);
    const p = (line.payload ?? {}) as Record<string, unknown>;
    switch (t) {
      case "session.started":
        this.set(r, "dispatch", "Request", "request dispatched", "COMPLETED");
        r.state = "RUNNING";
        break;
      case "agent.step.started": {
        this.closeOpen(r, "step:");
        this.set(r, `step:${str(p.step)}`, "Intelligence", `agent step ${str(p.step)}`, "RUNNING");
        break;
      }
      case "tool.requested":
        this.set(r, `tool:${str(p.tool_id)}#${this.nth(r, `req:${str(p.tool_id)}`)}`, "Tools", `tool ${str(p.tool_id)} selected`, "COMPLETED");
        break;
      case "tool.execution.started":
        this.set(r, `exec:${str(p.tool_id)}#${this.nth(r, `start:${str(p.tool_id)}`)}`, "Tools", `tool ${str(p.tool_id)} executing`, "RUNNING");
        break;
      case "tool.execution.completed":
      case "tool.execution.failed": {
        const k = this.lastOpen(r, `exec:${str(p.tool_id)}#`);
        if (k) r.ops.get(k) && this.set(r, k, "Tools", (r.ops.get(k) as Op).label, t.endsWith("failed") ? "FAILED" : "COMPLETED");
        break;
      }
      case "permission.decided":
        if (p.decision === "deny") this.set(r, `perm#${this.nth(r, "perm")}`, "Tools", `permission denied: ${str(p.category)}`, "FAILED");
        break;
      case "permission.auto_granted":
        this.set(r, `perm#${this.nth(r, "perm")}`, "Tools", `permission granted by rule: ${str(p.category)}`, "COMPLETED");
        break;
      case "agent.plan.required":
        this.set(r, `skip#${this.nth(r, "skip")}`, "Tools", `${str(p.tool)} refused: no plan yet`, "SKIPPED");
        break;
      case "agent.model.failed":
        this.set(r, `model#${this.nth(r, "model")}`, "Intelligence", "model call", "FAILED");
        break;
      case "task.created":
        this.set(r, `task:${str(p.task_id)}`, "Agents", `sub-agent task ${str(p.task_id)} delegated`, "QUEUED");
        break;
      case "task.started":
        this.set(r, `task:${str(p.task_id)}`, "Agents", `sub-agent task ${str(p.task_id)}${p.agent ? ` [${str(p.agent)}]` : ""}`, "RUNNING");
        break;
      case "task.finished": {
        const s = str(p.state).toLowerCase();
        this.set(r, `task:${str(p.task_id)}`, "Agents", `sub-agent task ${str(p.task_id)}${p.agent ? ` [${str(p.agent)}]` : ""}`, s.startsWith("fail") ? "FAILED" : s.startsWith("cancel") ? "CANCELLED" : "COMPLETED");
        break;
      }
    }
  }

  private lastOpen(r: Req, prefix: string): string | null {
    for (let i = r.order.length - 1; i >= 0; i--) {
      const o = r.ops.get(r.order[i]);
      if (o && o.key.startsWith(prefix) && !isTerminal(o.state)) return o.key;
    }
    return null;
  }

  private closeOpen(r: Req, prefix: string): void {
    for (const k of r.order) {
      const o = r.ops.get(k);
      if (o && o.key.startsWith(prefix) && !isTerminal(o.state)) this.set(r, k, o.group, o.label, "COMPLETED");
    }
  }

  /** The host asked the person to approve something. */
  approvalAsked(id: string, line: HostLine): void {
    const r = this.req(id);
    if (r) this.set(r, `approval#${str(line.id) || this.nth(r, "approval")}`, "Tools", `approval requested: ${str(line.category)}`, "WAITING_APPROVAL");
  }

  approvalAnswered(id: string, line: HostLine, approved: boolean): void {
    const r = this.req(id);
    if (!r) return;
    const k = `approval#${str(line.id) || this.lastOpen(r, "approval#")?.slice(9)}`;
    if (r.ops.has(k)) this.set(r, k, "Tools", (r.ops.get(k) as Op).label, approved ? "COMPLETED" : "CANCELLED");
  }

  /** The request ended. Operations still open end with it: completed when the request completed, otherwise cancelled
   * or failed, so the record never shows something running after the request is over. */
  finish(id: string, outcome: "completed" | "failed" | "cancelled"): void {
    const r = this.req(id);
    if (!r) return;
    const to: OpState = outcome === "completed" ? "COMPLETED" : outcome === "cancelled" ? "CANCELLED" : "FAILED";
    for (const k of [...r.order]) {
      const o = r.ops.get(k) as Op;
      if (!isTerminal(o.state)) this.set(r, k, o.group, o.label, o.state === "QUEUED" && k === "dispatch" ? "CANCELLED" : to);
    }
    r.state = to;
    r.endedMs = this.now();
  }

  /** Text for /activity. */
  render(): string[] {
    if (!this.enabled) return ["Activity monitor is off (/activity on to record again)."];
    if (this.reqs.size === 0) return ["No activity recorded yet."];
    const out: string[] = [];
    for (const r of this.reqs.values()) {
      const dur = ((r.endedMs ?? this.now()) - r.startedMs) / 1000;
      out.push(`${r.id}  ${r.state}  ${dur.toFixed(1)}s`);
      for (const k of r.order) {
        const o = r.ops.get(k) as Op;
        out.push(`  ${o.state.padEnd(16)} ${o.group.padEnd(12)} ${o.label}`);
      }
    }
    return out;
  }

  /** The text for a live change under the current view, or null when that view shows nothing for it. */
  format(c: Change): string | null {
    return formatChange(c, this.view, this.narration, this.lang);
  }

  /** One line for a live change. */
  static liveLine(c: Change): string {
    return `  [${c.requestId}] ${c.op.state} ${c.op.label}`;
  }
}
