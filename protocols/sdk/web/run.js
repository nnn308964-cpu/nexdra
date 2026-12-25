// The state of one request, built ONLY from what the host actually sent (serve protocol v2). Pure: no DOM, no network, no clock except the
// timestamps the caller passes in. Nothing here is guessed or simulated: an operation exists because a `tool.requested` / `tool.execution.*`
// event arrived for it, a plan exists because a `plan` message arrived, a step is "verified" only if the host's result says so.
//
// Replay safety: every message carries the bridge's sequence number; a message whose number is not newer than the last one applied is ignored,
// so a reconnect that replays what was already shown cannot duplicate a row.

export const MAX_OPS = 400;
export const MAX_NOTES = 60;
export const MAX_TEXT = 400_000;
const DISCOVERY_TOOL = "discover_capabilities";

const str = (v) => (typeof v === "string" ? v : v === undefined || v === null ? "" : String(v));
const num = (v) => (typeof v === "number" && Number.isFinite(v) ? v : null);

export function newRun(id, now = 0) {
  return {
    id, startedMs: now, endedMs: null, lastSeq: 0,
    text: "", blocks: [], timeline: [], lastDeltaMs: 0, plans: [], ops: [], permissions: [], approvals: new Map(), questions: new Map(), tasks: new Map(), notes: [],
    step: 0, unverified: null, planRequired: 0, planRejected: 0, planDeviations: 0, modelFailures: 0, sessionStarted: false,
    result: null, error: null, done: false, cancelled: false, connection: "live", dropped: 0,
  };
}

function findOp(run, call) {
  for (let i = run.ops.length - 1; i >= 0; i--) if (run.ops[i].call === call) return run.ops[i];
  return null;
}
function lastOpen(run, toolId, states) {
  for (let i = run.ops.length - 1; i >= 0; i--) if (run.ops[i].toolId === toolId && states.includes(run.ops[i].state)) return run.ops[i];
  return null;
}
function addOp(run, op) {
  if (run.ops.length >= MAX_OPS) { run.dropped++; return op; } // bounded: further operations are counted, not stored
  run.ops.push(op);
  opsBlock(run).ops.push(op);
  mark(run, op.requestedMs, "tool_queued", { tool: op.toolId, call: op.call, discovery: op.discovery });
  return op;
}
/** The ordered stream of what happened, in arrival order: text and groups of tool calls interleave exactly as the host sent them. */
function textBlock(run) {
  const last = run.blocks[run.blocks.length - 1];
  if (last && last.type === "text") return last;
  const b = { type: "text", text: "" }; run.blocks.push(b); return b;
}
function opsBlock(run) {
  const last = run.blocks[run.blocks.length - 1];
  if (last && last.type === "ops") return last;
  const b = { type: "ops", ops: [] }; run.blocks.push(b); return b;
}
function mark(run, now, kind, vars) {
  if (run.timeline.length >= MAX_TL) run.timeline.shift();
  run.timeline.push({ t: now, kind, ...vars });
}
export const MAX_TL = 300;
function note(run, kind, text) {
  if (run.notes.length >= MAX_NOTES) run.notes.shift();
  run.notes.push({ kind, text: str(text).slice(0, 2000) });
}

/** Applies one host message. Returns true when something visible changed. `seq` is the bridge's number for the message (omit for local ones). */
export function ingest(run, m, seq, now = 0) {
  if (!m || typeof m !== "object") return false;
  if (typeof seq === "number") {
    if (seq <= run.lastSeq) return false; // already applied (a replay after a reconnect)
    run.lastSeq = seq;
  }
  switch (m.type) {
    case "delta":
      if (run.text.length < MAX_TEXT) { run.text += str(m.text); textBlock(run).text += str(m.text); }
      run.lastDeltaMs = now;
      return true;
    case "delta_reset": {
      // the model restarted its answer: only the text since the last reset is discarded, earlier tool groups stay
      run.text = run.blocks.filter((b) => b.type === "text").slice(0, -1).map((b) => b.text).join("");
      const last = run.blocks[run.blocks.length - 1];
      if (last && last.type === "text") run.blocks.pop();
      return true;
    }
    case "plan": {
      const p = m.plan && typeof m.plan === "object" ? m.plan : null;
      if (!p) return false;
      run.plans.push({ revised: m.revised === true, plan: p, atOps: run.ops.length });
      mark(run, now, m.revised === true ? "plan_revised" : "plan");
      return true;
    }
    case "event":
      return event(run, m, now);
    case "approval_request": {
      const id = m.id;
      run.approvals.set(id, { id, category: str(m.category), principal: str(m.principal), target: str(m.target), reason: str(m.reason), risk: str(m.risk), question: str(m.question), state: "waiting" });
      // the approval names no call; the newest operation that has not started yet is the one that is waiting (shown as "waiting", never as running)
      for (let i = run.ops.length - 1; i >= 0; i--) if (run.ops[i].state === "REQUESTED") { run.ops[i].waiting = true; break; }
      mark(run, now, "approval", { category: str(m.category) });
      return true;
    }
    case "approval_notice": {
      // the host did not take the typed words as an answer; the question is still open
      for (const a of run.approvals.values()) if (a.state === "answering") a.state = "waiting";
      if (m.kind !== "reply") note(run, "notice", m.message); // a reply is shown as the assistant's own message
      return true;
    }
    case "approval_settled": {
      const a = run.approvals.get(m.id);
      if (a) a.state = m.approved ? "approved" : "declined";
      break;
    }
    case "approval_withdrawn":
    case "approval_expired": {
      const a = run.approvals.get(m.id);
      if (a) a.state = "expired";
      return true;
    }
    case "question_request":
      run.questions.set(m.id, { id: m.id, question: str(m.question), options: Array.isArray(m.options) ? m.options : [], state: "waiting" });
      return true;
    case "notice": note(run, "notice", m.text); return true;
    case "warning": note(run, "warning", m.text); return true;
    case "notification": note(run, "notification", [m.title, m.body].filter(Boolean).join(": ")); return true;
    case "cancel_ack": run.cancelled = true; return true;
    case "error": run.error = str(m.message) || "the request failed"; return true;
    case "result": return finish(run, m, now);
    case "request_done": return close(run, now);
    default:
      return false; // progress heartbeats, accepted, stale and any type this version does not know: ignored, never an error
  }
}

function event(run, m, now) {
  const t = str(m.event_type), p = m.payload && typeof m.payload === "object" ? m.payload : {}, call = str(m.correlation_id);
  switch (t) {
    case "session.started": run.sessionStarted = true; mark(run, now, "session"); return true;
    case "agent.step.started": run.step = Math.max(run.step, num(p.step) ?? run.step + 1); mark(run, now, "step", { n: run.step }); return true;
    case "tool.requested": {
      const toolId = str(p.tool_id);
      addOp(run, { call: call || `${toolId}#${run.ops.length + 1}`, toolId, state: "REQUESTED", discovery: toolId === DISCOVERY_TOOL, step: run.step, requestedMs: now, startedMs: null, endedMs: null, durationMs: null, errorClass: "", category: "", waiting: false, permissions: [] });
      return true;
    }
    case "tool.execution.started": {
      const toolId = str(p.tool_id);
      let op = call ? findOp(run, call) : null;
      op = op || lastOpen(run, toolId, ["REQUESTED"]);
      if (!op) op = addOp(run, { call: call || `${toolId}#${run.ops.length + 1}`, toolId, state: "REQUESTED", discovery: toolId === DISCOVERY_TOOL, step: run.step, requestedMs: now, startedMs: null, endedMs: null, durationMs: null, errorClass: "", category: "", waiting: false, permissions: [] });
      op.state = "RUNNING"; op.startedMs = now; op.waiting = false; mark(run, now, "tool_started", { tool: op.toolId, call: op.call, discovery: op.discovery });
      return true;
    }
    case "tool.execution.completed":
    case "tool.execution.failed": {
      const toolId = str(p.tool_id);
      let op = call ? findOp(run, call) : null;
      op = op || lastOpen(run, toolId, ["RUNNING", "REQUESTED"]);
      if (!op) op = addOp(run, { call: call || `${toolId}#${run.ops.length + 1}`, toolId, state: "REQUESTED", discovery: toolId === DISCOVERY_TOOL, step: run.step, requestedMs: now, startedMs: null, endedMs: null, durationMs: null, errorClass: "", category: "", waiting: false, permissions: [] });
      op.state = t.endsWith("failed") ? "FAILED" : "COMPLETED";
      op.endedMs = now; op.durationMs = num(p.duration_ms); op.errorClass = str(p.error_class); op.waiting = false; mark(run, now, op.state === "FAILED" ? "tool_failed" : "tool_done", { tool: op.toolId, call: op.call, discovery: op.discovery });
      return true;
    }
    case "permission.decided":
    case "permission.auto_granted": {
      const d = { category: str(p.category), target: str(p.target), decision: t === "permission.auto_granted" ? "allow" : str(p.decision), reason: str(p.reason), risk: str(p.risk), byUser: p.approved_by_user === true, rule: str(p.rule_id), tool: str(p.tool), call };
      run.permissions.push(d);
      if (run.permissions.length > 200) run.permissions.shift();
      const op = call ? findOp(run, call) : null;
      if (op) { op.permissions.push(d); if (!op.category && d.category) op.category = d.category; }
      return true;
    }
    case "agent.plan.state": run.unverified = num(p.unverified); return true;
    case "agent.plan.required": run.planRequired++; return true;
    case "agent.plan.rejected": run.planRejected++; return true;
    case "agent.plan.deviation": run.planDeviations++; return true;
    case "agent.model.failed": run.modelFailures++; mark(run, now, "model_failed"); return true;
    case "task.created": case "task.started": case "task.finished": {
      const id = str(p.task_id) || call;
      const cur = run.tasks.get(id) || { id, agent: "", state: "QUEUED" };
      if (p.agent) cur.agent = str(p.agent);
      if (t === "task.started") cur.state = "RUNNING";
      if (t === "task.finished") { const s = str(p.state).toLowerCase(); cur.state = s.startsWith("fail") ? "FAILED" : s.startsWith("cancel") ? "CANCELLED" : "COMPLETED"; }
      run.tasks.set(id, cur);
      return true;
    }
    default:
      return false;
  }
}

function finish(run, m, now) {
  run.result = {
    outcome: str(m.outcome), state: str(m.completion_state), detail: str(m.detail), steps: num(m.steps), tokens: typeof m.tokens === "number" ? m.tokens : null,
    inputTokens: num(m.input_tokens), outputTokens: num(m.output_tokens), planRevisions: num(m.plan_revisions),
    unverifiedSteps: Array.isArray(m.unverified_steps) ? m.unverified_steps.map(str) : [], plan: m.plan && typeof m.plan === "object" ? m.plan : null,
    suspended: m.suspended === true, sessionId: str(m.session_id), conversationId: str(m.conversation_id), title: str(m.conversation_title), projectPath: str(m.project_path),
  };
  if (m.final_text && !run.text) { run.text = str(m.final_text); textBlock(run).text = run.text; }
  run.endedMs = now;
  mark(run, now, "result", { state: run.result.state });
  return true;
}

/** The host says nothing more will come. Operations that never reported an end are marked so, not completed. */
function close(run, now) {
  run.done = true;
  if (run.endedMs === null) run.endedMs = now;
  for (const op of run.ops) {
    if (op.state === "REQUESTED" || op.state === "RUNNING") op.state = run.cancelled || /CANCELLED/.test(run.result?.state || "") ? "CANCELLED" : "NO_END_EVENT";
  }
  for (const op of run.ops) op.waiting = false;
  for (const a of run.approvals.values()) if (a.state === "waiting") a.state = "ended";
  for (const q of run.questions.values()) if (q.state === "waiting") q.state = "ended";
  return true;
}

/** The connection dropped before the host said the request was done: the run is neither completed nor failed, it is unknown until replay answers. */
export function setConnection(run, state) { run.connection = state; }

/** The five stages of the workflow, each with the evidence the host has given for it. `state`: waiting, active, done, not_used, not_reported. */
export function stages(run) {
  const anyPlan = run.plans.length > 0;
  const execOps = run.ops.filter((o) => !o.discovery);
  const disc = run.ops.filter((o) => o.discovery);
  const ended = run.done || run.result !== null;
  const started = run.sessionStarted || run.ops.length > 0 || anyPlan || run.text.length > 0;
  return [
    { id: "understanding", state: !started ? "active" : "done", evidence: started ? "request accepted by the host" : "" },
    { id: "planning", state: anyPlan ? "done" : ended ? "not_used" : started && run.ops.length === 0 ? "active" : run.ops.length > 0 ? "not_used" : "waiting", evidence: anyPlan ? `${run.plans.length} plan message(s)` : "" },
    { id: "execution", state: execOps.length || disc.length ? (execOps.some((o) => o.state === "RUNNING" || o.state === "REQUESTED") || disc.some((o) => o.state === "RUNNING" || o.state === "REQUESTED") ? "active" : "done") : ended ? "not_used" : "waiting", evidence: `${disc.length} discovery call(s), ${execOps.length} tool call(s)` },
    { id: "testing", state: "not_reported", evidence: "" },
    { id: "verification", state: run.result ? "done" : ended ? "not_reported" : "waiting", evidence: run.result ? run.result.state : "" },
  ];
}

/** True when the run must still be shown as live (not finished, and the host has not said it is done). */
export const isLive = (run) => !run.done;

/** The final outcome label key: never "completed" unless the host's own completion_state says so. */
export function outcomeKind(run) {
  const s = run.result?.state || "";
  if (run.error && !run.result) return "failed";
  if (!run.result) return run.connection === "expired" || run.connection === "lost" ? "disconnected" : run.done ? "unknown" : "running";
  if (s === "COMPLETED_VERIFIED") return "verified";
  if (s === "COMPLETED_UNVERIFIED") return "unverified";
  if (s === "PARTIALLY_COMPLETED") return "partial";
  if (s === "CANCELLED") return "cancelled";
  if (s === "FAILED") return "failed";
  return "unknown";
}

const VERBS = { read: "reading", write: "writing", edit: "editing", shell: "command", search: "searching", fetch: "fetching", grep: "searching", glob: "searching" };
/**
 * One short, present-tense line about what is happening NOW, derived from the events received (never ahead of them, never private reasoning).
 * Returns {key, vars}; the interface translates it.
 */
export function narrate(run, now = 0) {
  if (run.done) return { key: "nar_done", vars: {} };
  const open = run.ops.filter((o) => o.state === "RUNNING"), queued = run.ops.filter((o) => o.state === "REQUESTED");
  const waiting = [...run.approvals.values()].some((a) => a.state === "waiting") || run.questions.size && [...run.questions.values()].some((q) => q.state === "waiting");
  if (waiting) return { key: "nar_waiting_you", vars: {} };
  if (open.length > 1) return { key: "nar_many", vars: { n: open.length } };
  if (open.length === 1) { const o = open[0]; return o.discovery ? { key: "nar_discovering", vars: {} } : { key: "nar_running_" + (VERBS[o.toolId] || "tool"), vars: { tool: o.toolId } }; }
  if (queued.length) return { key: "nar_queued", vars: { tool: queued[queued.length - 1].toolId } };
  if (run.lastDeltaMs && now - run.lastDeltaMs < 2500) return { key: "nar_writing", vars: {} };
  if (run.ops.length) return { key: "nar_after_tool", vars: {} };
  if (run.plans.length) return { key: "nar_planned", vars: {} };
  if (run.sessionStarted || run.text) return { key: "nar_started", vars: {} };
  return { key: "nar_accepted", vars: {} };
}
