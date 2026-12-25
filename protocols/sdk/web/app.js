// Nexdra web workspace: plain JavaScript (ES modules), no framework, no build step. It only talks to the bridge API (/v1/...); it has no model,
// tool or permission logic of its own. Everything shown about a run comes from messages the host sent (see run.js); nothing is simulated.
// The access token comes from the page address (#token=...) and stays in memory / sessionStorage for the tab only.
import { createWM } from "./wm.js";
import { openArtifacts, openText } from "./artifacts.js";
import { createAbout } from "./about.js";
import { t, pickLanguage, isRtl, LANGS } from "./i18n.js";
import { renderMarkdown, escapeHtml } from "./md.js";
import { icon } from "./icons.js";
import { el, iconButton, openDialog, confirmDialog, createSelect, toast, badge, emptyState } from "./ui.js";
import { newRun, ingest, outcomeKind, setConnection, narrate, MAX_OPS } from "./run.js";
import { paletteActive, filterCommands, groupByCategory, parseSlash, argContext, filterArgs, runnable } from "./palette.js";
import { redact } from "./redact.js";
import { createConnect, createAttachments, splitModel, isLongText } from "./connect.js";
import { createMemory } from "./memory.js";
import { createPermissions } from "./permissions.js";
import { createWorkspace } from "./workspace.js";

const $ = (id) => document.getElementById(id);
const hash = new URLSearchParams(location.hash.slice(1));
const token = hash.get("token") || safeGet(sessionStorage, "nexdra_token") || "";
if (token) safeSet(sessionStorage, "nexdra_token", token);
history.replaceState(null, "", location.pathname); // the token is no longer in the address bar

function safeGet(store, k) { try { return store.getItem(k); } catch { return null; } }
function safeSet(store, k, v) { try { store.setItem(k, v); } catch { /* storage unavailable: the preference lasts for this page only */ } }

// Browser-local preferences only (language, theme, run detail). Never a token, key or message text.
const S = {
  lang: "en", theme: "dark", detail: "normal", convs: [], conv: null, resume: undefined, busy: false, abort: null,
  run: null, runView: null, selectedOp: null, inspectorTab: "overview", inspectorOpen: false, collapsed: false, net: "online", model: undefined, version: "", inspW: 420, lastPrompt: "", catalog: null, tools: null, toolsErr: "", toolsLoading: false,
  pal: { open: false, mode: "inline", items: [], sel: 0, args: [], argCtx: null },
};
const L = (k, v) => t(S.lang, k, v);

async function api(path, body, method) {
  let r;
  try { r = await fetch(path, { method: method || (body ? "POST" : "GET"), headers: { Authorization: "Bearer " + token, ...(body ? { "content-type": "application/json" } : {}) }, body: body ? JSON.stringify(body) : undefined }); }
  catch { setNet(navigator.onLine === false ? "offline" : "bridge"); throw new Error(L("offline")); }
  setNet("online");
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw Object.assign(new Error(r.status === 401 ? L("unauthorized") : redact(j.error || "HTTP " + r.status)), { status: r.status });
  return j;
}

// ---------- language, theme, static labels ----------
function paintStatic() {
  const set = (id, key, ic) => { const n = $(id); n.textContent = ""; if (ic) n.append(icon(ic, 16)); n.append(el("span", { class: "lbl", text: L(key) })); n.setAttribute("aria-label", L(key)); n.title = L(key); };
  set("newChat", "newChat", "plus"); { const n = $("aboutBtn"); n.textContent = L("aboutBtn"); } set("filesBtn", "files", "folder"); set("renameBtn", "rename", "edit"); set("deleteBtn", "delete", "trash"); set("inspectorBtn", "inspector", "panel"); set("paletteBtn", "paletteTitle", "command");
  { const ab = $("attachBtn"); ab.textContent = ""; ab.append(icon("files", 18)); ab.setAttribute("aria-label", L("attach")); ab.title = L("attach") + " — " + L("attachHint"); }
  $("sendBtn").textContent = ""; $("sendBtn").append(icon("send", 18), el("span", { class: "lbl", text: L("send") }));
  $("stopBtn").textContent = ""; $("stopBtn").append(icon("stop", 16), el("span", { class: "lbl", text: L("stop") }));
  for (const [id, ic] of [["closeSide", "close"], ["openSide", "menu"], ["closeInspector", "close"]]) { const n = $(id); n.textContent = ""; n.append(icon(ic)); }
  $("searchIcon").textContent = ""; $("searchIcon").append(icon("search", 16));
  $("tagline").textContent = L("tagline"); $("recentLabel").textContent = L("recent");
  const mac = /Mac|iPhone|iPad/.test(navigator.platform || "");
  const items = [["workspace", "folder", () => (S.conv ? filesDialog() : toast(L("needConversation"), "error")), null], ["agents", "agents", () => setInspector(true, "execution"), null], ["tools", "tools", () => setInspector(true, "tools"), null],
    ["artifacts", "files", () => openArtifacts({ wm, L, toast, root: $("messages") }), null], ["wos", "folder", () => wos.open(), null], ["memory", "memory", () => mem.open(), null], ["permissions", "shield", () => perms.open(), null], ["commands", "command", () => openPalette("modal"), mac ? "⌘K" : "Ctrl K"], ["settings", "settings", () => settingsDialog(), null]];
  const nav = $("nav"); nav.textContent = "";
  for (const [k, ic, fn, kbd] of items) nav.append(el("button", { type: "button", class: "nav-btn", title: L("nav_" + k), onclick: () => { closeDrawer(); fn(); } }, icon(ic, 18), el("span", { text: L("nav_" + k) }), kbd ? el("span", { class: "kbd", text: kbd }) : null));
  const cb = $("collapseBtn"); cb.textContent = ""; cb.append(icon("chevron", 16)); cb.setAttribute("aria-label", L(S.collapsed ? "expand" : "collapse")); cb.title = L(S.collapsed ? "expand" : "collapse"); cb.setAttribute("aria-expanded", String(!S.collapsed));
  for (const e of document.querySelectorAll("[data-i18n-ph]")) e.placeholder = L(e.dataset.i18nPh);
  for (const e of document.querySelectorAll("[data-i18n-aria]")) e.setAttribute("aria-label", L(e.dataset.i18nAria));
  paintHint(); renderSys(); renderNet(); renderModel(); renderLive();
  if ($("inspResize").getAttribute("aria-label") !== null) $("inspResize").setAttribute("aria-label", L("resizeInspector"));
}
function paintHint() {
  const usable = S.tools ? S.tools.filter((x) => !x.blocked).length : null, blocked = S.tools ? S.tools.length - usable : 0;
  $("hint").textContent = L("hintEnter") + " · " + L("sc_slash") + (usable !== null ? " · " + L("toolsUsable", { n: usable }) + (blocked ? " · " + L("toolsBlockedN", { n: blocked }) : "") : "");
}
function applyCollapse(v, save) {
  S.collapsed = v; $("app").dataset.collapsed = String(v); if (save) safeSet(localStorage, "nexdra_collapsed", v ? "1" : "0");
  const cb = $("collapseBtn"); cb.setAttribute("aria-expanded", String(!v)); cb.setAttribute("aria-label", L(v ? "expand" : "collapse")); cb.title = L(v ? "expand" : "collapse");
}
function syncScrim() {
  const side = $("sidebar").classList.contains("open"), modal = S.pal.open && S.pal.mode === "modal", insp = S.inspectorOpen && window.matchMedia("(max-width:1180px)").matches;
  $("scrim").hidden = !(side || modal || insp);
}
function applyLanguage(lang) {
  S.lang = lang; safeSet(localStorage, "nexdra_lang", lang);
  document.documentElement.lang = lang; document.documentElement.dir = isRtl(lang) ? "rtl" : "ltr";
  paintStatic(); renderList(); renderHeader(); renderInspector(); if (S.runView) renderRun();
  if ($("messages").querySelector(".welcome")) renderWelcome();
}
function applyTheme(v) {
  S.theme = ["dark", "light", "auto"].includes(v) ? v : "dark"; safeSet(localStorage, "nexdra_theme", S.theme);
  document.documentElement.dataset.theme = S.theme;
}

// ---------- conversation list and header ----------
async function loadList() {
  try { S.convs = (await api("/v1/conversations")).conversations || []; } catch (e) { toast(L("loadFailed") + ": " + e.message, "error"); S.convs = []; }
  renderList();
}
function renderList() {
  const q = $("search").value.trim().toLowerCase(), box = $("convList"); box.textContent = "";
  const items = S.convs.filter((c) => !q || String(c.title || "").toLowerCase().includes(q));
  if (!items.length) return void box.append(emptyState(L("noConversations")));
  for (const c of items) {
    const active = S.conv && S.conv.conversation_id === c.conversation_id;
    box.append(el("button", { type: "button", class: "conv" + (active ? " active" : ""), "aria-current": active ? "true" : null, onclick: () => openConversation(c.conversation_id) },
      el("span", { class: "t", dir: "auto", text: c.title || L("untitled") }), el("span", { class: "s", text: String(c.updated_at || "").replace("T", " ").slice(0, 16) })));
  }
}
function renderHeader() {
  const c = S.conv;
  $("chatTitle").textContent = c ? c.title || L("untitled") : L("appName"); $("chatTitle").dir = "auto";
  for (const id of ["renameBtn", "deleteBtn", "filesBtn"]) $(id).hidden = !c;
  const f = $("folderBtn"); f.hidden = !(c && c.project_path); f.textContent = c && c.project_path ? c.project_path : ""; f.title = L("copy");
}
function renderWelcome() {
  const m = $("messages"); m.textContent = "";
  const starters = ["st1", "st2", "st3", "st4"].map((k) => el("button", { type: "button", class: "starter", onclick: () => { const i = $("input"); i.value = L(k); i.dispatchEvent(new Event("input", { bubbles: true })); i.focus(); } }, L(k)));
  m.append(el("div", { class: "welcome" }, el("span", { class: "mark-lg", "aria-hidden": "true" }), el("h2", { text: L("appName") }), el("p", { text: L("empty") }), el("p", { class: "cap", text: L("capLine") }),
    el("div", { class: "starters", role: "group", "aria-label": L("starterH") }, ...starters),
    el("div", { class: "tips" }, el("button", { type: "button", class: "btn", onclick: () => openPalette("modal") }, icon("command", 16), L("paletteTitle")), el("button", { type: "button", class: "btn", onclick: () => setInspector(true, "tools") }, icon("list", 16), L("controlTitle")))));
}
function addMessage(role, text) {
  const b = el("div", { class: "bubble" });
  if (role === "user") { b.textContent = text; b.dir = "auto"; } else b.innerHTML = renderMarkdown(redact(text));
  $("messages").append(el("div", { class: "msg " + role }, el("div", { class: "who", text: role === "user" ? L("you") : L("assistant") }), b)); scrollDown(); return b;
}
function scrollDown(force) { const c = $("chat"); if (force || c.scrollHeight - c.scrollTop - c.clientHeight < 180) c.scrollTop = c.scrollHeight; }

async function openConversation(id) {
  if (S.busy) return;
  try {
    const o = await api("/v1/conversations/" + encodeURIComponent(id));
    S.conv = { conversation_id: o.conversation_id || id, title: o.title, project_path: o.project_path }; S.resume = o.last_session_id;
    $("messages").textContent = ""; S.runView = null; S.run = null; S.selectedOp = null;
    for (const m of o.messages || []) addMessage(m.role === "user" ? "user" : "assistant", String(m.text || ""));
    if (!(o.messages || []).length) renderWelcome();
    scrollDown(true); closeDrawer(); renderHeader(); renderList(); renderInspector();
  } catch (e) { toast(L("loadFailed") + ": " + e.message, "error"); }
}
function newChat() {
  if (S.busy) return;
  S.conv = null; S.resume = undefined; S.run = null; S.runView = null; S.selectedOp = null; renderHeader(); renderList(); renderWelcome(); renderInspector(); closeDrawer(); $("input").focus();
}

// ---------- sending a request and following its stream ----------
function startTurn(text) {
  if (!S.conv && !$("messages").querySelector(".msg, .turn, .cmdcard")) $("messages").textContent = "";
  addMessage("user", text);
  const run = newRun("pending", Date.now());
  S.run = run; S.selectedOp = null; S.lastPrompt = text;
  const box = el("div", { class: "turn", "aria-label": L("run") });
  S.runView = { box, open: new Set(), groups: new Map(), cache: new Map(), closed: new Set(), raf: 0, timer: 0 };
  $("messages").append(box);
  renderRun(); scrollDown(true);
}
async function send(text, names = []) {
  if (S.busy || !text.trim()) return;
  if (navigator.onLine === false) return void toast(L("netOffline"), "error");
  S.lastAttach = names; startTurn(text); setBusy(true);
  const run = S.run;
  try {
    const j = await api("/v1/requests", { prompt: text, workspace: "auto", ...(S.resume ? { resume: S.resume } : {}), ...(names.length ? { attachments: names } : {}) });
    run.id = j.id; S.reqId = j.id; await follow(run);
  } catch (e) { run.error = e.message; run.done = true; }
  setBusy(false); finishTurn(run); $("input").focus();
}
// Send stays visible while a request runs: the person can always say something.
function setBusy(b) { S.busy = b; $("sendBtn").hidden = false; $("stopBtn").hidden = !b; $("stopBtn").disabled = false; renderSys(); renderLive(); }
async function follow(run) {
  // fetch (not EventSource) because the token travels in a header; after a dropped connection it asks only for what it missed (Last-Event-ID)
  let failures = 0;
  while (!run.done) {
    let r;
    try { r = await fetch("/v1/requests/" + run.id + "/events", { headers: { Authorization: "Bearer " + token, "Last-Event-ID": String(run.lastSeq) } }); }
    catch { r = null; setNet(navigator.onLine === false ? "offline" : "bridge"); }
    if (r && r.status === 404) { setConnection(run, "expired"); scheduleRender(); return; } // the bridge no longer holds this request
    if (r && !r.ok) throw new Error("HTTP " + r.status);
    if (r) {
      setConnection(run, "live"); setNet("online"); failures = 0; scheduleRender();
      const reader = r.body.getReader(), dec = new TextDecoder(); let buf = "";
      try {
        for (;;) {
          const { value, done } = await reader.read(); if (done) break;
          buf += dec.decode(value, { stream: true });
          let i;
          while ((i = buf.indexOf("\n\n")) >= 0) {
            const block = buf.slice(0, i); buf = buf.slice(i + 2);
            const idl = /^id: (\d+)$/m.exec(block), data = /^data: (.*)$/m.exec(block);
            if (!data) continue;
            let m; try { m = JSON.parse(data[1]); } catch { continue; } // a malformed line is skipped, never fatal
            if (ingest(run, m, idl ? Number(idl[1]) : undefined, Date.now())) onMessage(run, m);
          }
        }
      } catch { /* connection dropped mid-stream: resume below */ }
      if (run.done) return;
    }
    if (++failures > 8) { setConnection(run, "lost"); scheduleRender(); return; }
    setConnection(run, "reconnecting"); scheduleRender();
    await new Promise((ok) => setTimeout(ok, Math.min(400 * failures, 3000)));
  }
}
function onMessage(run, m) {
  if (m.type === "approval_request") askApproval(run, run.approvals.get(m.id));
  else if (m.type === "question_request") askQuestion(run, run.questions.get(m.id));
  else if (m.type === "approval_notice" && m.kind === "reply") addMessage("assistant", String(m.message || ""));
  else if (m.type === "approval_withdrawn" && !waitingApproval(run)) $("input").placeholder = L("placeholder");
  scheduleRender();
}
function finishTurn(run) {
  if (run.result) {
    S.resume = run.result.sessionId || S.resume;
    S.conv = { conversation_id: run.result.conversationId || (S.conv && S.conv.conversation_id), title: run.result.title || (S.conv && S.conv.title), project_path: run.result.projectPath || (S.conv && S.conv.project_path) };
    renderHeader(); loadList();
  }
  for (const a of document.querySelectorAll("#asks .ask")) a.remove();
  // Messages exchanged while it ran come first; the finished answer follows them, so the chat reads in order.
  if (S.runView && S.runView.box.nextElementSibling) $("messages").append(S.runView.box);
  renderRun(); renderInspector(); loadModel();
}

// ---------- the assistant turn: streamed text and execution groups, in the order the host sent them ----------
function scheduleRender() {
  const v = S.runView; if (!v || v.raf) return;
  v.raf = requestAnimationFrame(() => { v.raf = 0; renderRun(); if (S.inspectorOpen) renderInspector(); });
}
const toolInfo = (id) => (S.tools || []).find((x) => x.name === id);
const dur = (ms) => (ms === null || ms === undefined || Number.isNaN(ms) ? "" : ms < 1000 ? Math.round(ms) + " ms" : (ms / 1000).toFixed(1) + " s");
const clock = (ms) => (ms ? new Date(ms).toLocaleTimeString(S.lang === "ar" ? "ar" : undefined, { hour12: false }) : "");
const OPKIND = { REQUESTED: "wait", WAITING: "warn", RUNNING: "run", COMPLETED: "ok", FAILED: "bad", CANCELLED: "stop", NO_END_EVENT: "warn" };
const OPCLS = { REQUESTED: "queued", WAITING: "waiting", RUNNING: "running", COMPLETED: "completed", FAILED: "failed", CANCELLED: "cancelled", NO_END_EVENT: "noend" };
const OPICON = { REQUESTED: "clock", WAITING: "shield", RUNNING: "loader", COMPLETED: "check", FAILED: "alert", CANCELLED: "ban", NO_END_EVENT: "alert" };
const OUTKIND = { verified: "ok", unverified: "warn", partial: "warn", failed: "bad", cancelled: "stop", unknown: "warn", running: "run", disconnected: "warn" };
const opState = (op) => (op.state === "REQUESTED" && op.waiting ? "WAITING" : op.state);
const isWaiting = (run) => [...run.approvals.values()].some((a) => a.state === "waiting") || [...run.questions.values()].some((q) => q.state === "waiting");
const spin = (ic) => { ic.classList.add("spin"); return ic; };

function section(key, title, count, body, defaultOpen) {
  const v = S.runView;
  const open = v.open.has(key) || (defaultOpen && !v.closed.has(key));
  const chev = icon("chevron", 14); chev.classList.add("chev");
  const toggle = () => { if (open) { v.open.delete(key); v.closed.add(key); } else { v.open.add(key); v.closed.delete(key); } renderRun(); };
  const h = el("button", { type: "button", class: "sec-h", "aria-expanded": String(open), onclick: toggle }, chev, title, count !== null ? el("span", { class: "cnt", text: String(count) }) : null);
  return el("div", { class: "sec" + (open ? " open" : "") }, h, el("div", { class: "sec-b" }, open ? body() : null));
}
function textHtml(v, i, text) {
  const c = v.cache.get(i); if (c && c.t === text) return c.h;
  const h = renderMarkdown(redact(text)); v.cache.set(i, { t: text, h }); return h;
}
function toolDetail(op) {
  const info = toolInfo(op.toolId), d = el("div", { class: "tool-detail" });
  if (op.state === "FAILED") d.append(el("div", { class: "tool-err", text: L("op_FAILED") + (op.errorClass ? " · " + L("errorClass") + ": " + op.errorClass : "") }));
  if (op.state === "NO_END_EVENT") d.append(el("p", { class: "note", text: L("opNoEndHint") }));
  d.append(el("dl", { class: "kv" },
    el("dt", { text: L("category") }), el("dd", { text: op.category || L("st_not_reported") }),
    el("dt", { text: L("description") }), el("dd", { dir: "auto", text: op.discovery ? L("discovery") : info && info.description ? redact(info.description) : L("noDescription") }),
    el("dt", { text: L("callId") }), el("dd", { class: "mono", text: op.call }),
    op.startedMs ? [el("dt", { text: L("startedAt") }), el("dd", { text: clock(op.startedMs) })] : null,
    op.endedMs ? [el("dt", { text: L("endedAt") }), el("dd", { text: clock(op.endedMs) })] : null,
    op.durationMs !== null ? [el("dt", { text: L("duration") }), el("dd", { text: dur(op.durationMs) })] : null,
    op.errorClass ? [el("dt", { text: L("errorClass") }), el("dd", { class: "mono", text: op.errorClass })] : null,
    info && info.blocked ? [el("dt", { text: L("toolBlocked") }), el("dd", { text: redact(info.blocked) })] : null));
  if (op.permissions.length) d.append(el("div", { class: "cat-h", text: L("permissionsTitle") }), ...op.permissions.map(permRow));
  d.append(el("p", { class: "note", text: L("inputsNote") }), el("p", { class: "note", text: L("timeNote") }));
  return d;
}
function toolRow(op) {
  const v = S.runView, st = opState(op), info = toolInfo(op.toolId), open = v.open.has(op.call);
  const desc = op.discovery ? L("discovery") : info && info.description ? redact(info.description) : op.category ? L("category") + ": " + op.category : "";
  const ic = icon(OPICON[st], 15); if (st === "RUNNING") spin(ic);
  const time = op.state === "RUNNING" && op.startedMs ? el("span", { class: "dur elapsed", dataset: { since: String(op.startedMs) }, text: dur(Date.now() - op.startedMs) }) : op.durationMs !== null ? el("span", { class: "dur", text: dur(op.durationMs) }) : null;
  const row = el("button", { type: "button", class: "tool-row", "aria-expanded": String(open), onclick: () => { if (open) v.open.delete(op.call); else v.open.add(op.call); S.selectedOp = op.call; renderRun(); } },
    el("span", { class: "tool-ic" }, ic),
    el("span", { class: "tool-main" }, el("span", { class: "tool-name", text: op.toolId || "?" }), desc ? el("span", { class: "tool-desc", dir: "auto", text: desc }) : null),
    el("span", { class: "tool-side" }, time, badge(OPKIND[st], L("op_" + st))));
  return el("div", { class: "tool " + OPCLS[st], dataset: { call: op.call } }, row, st === "RUNNING" ? el("div", { class: "tool-run", "aria-hidden": "true" }) : null, open ? toolDetail(op) : null);
}
function execGroup(run, block, gi, last) {
  const v = S.runView, ops = block.ops;
  const active = ops.some((o) => o.state === "RUNNING" || o.state === "REQUESTED"), failed = ops.filter((o) => o.state === "FAILED").length;
  const open = v.groups.has(gi) ? v.groups.get(gi) : active || failed > 0 || S.detail === "detailed";
  const chev = icon("chevron", 14); chev.classList.add("chev");
  const lead = active ? spin(icon("loader", 16)) : icon(failed ? "alert" : "check", 16);
  const head = el("button", { type: "button", class: "exec-h", "aria-expanded": String(open), onclick: () => { v.groups.set(gi, !open); renderRun(); } },
    chev, lead, el("span", { text: active ? L("execRunning") : L("execDone") }),
    el("span", { class: "meta" }, el("span", { text: ops.length === 1 ? L("execStep1") : L("execStepsN", { n: ops.length }) }), failed ? el("span", { class: "tl-bad", text: L("execFailedN", { n: failed }) }) : null));
  const body = el("div", { class: "exec-b" }, ops.map(toolRow), last && run.dropped ? el("p", { class: "note", style: "padding:8px 16px", text: `+${run.dropped} (max ${MAX_OPS} shown)` }) : null);
  return el("div", { class: "exec" + (open ? " open" : "") + (active ? " live" : failed ? " bad" : " done") }, head, open ? body : null);
}
function failCard(run, kind) {
  const text = run.modelFailures ? L("failedModel") : L("outcome_failed");
  const msg = run.error ? ": " + redact(run.error) : "";
  return el("div", { class: "fail-card", role: "alert" }, icon("alert", 20), el("div", { class: "tx", dir: "auto" }, el("b", { text }), msg ? el("span", { text: msg }) : null, el("div", { class: "status-line", text: L("tryAgain") })),
    S.lastPrompt && !S.busy ? el("button", { type: "button", class: "btn", onclick: () => send(S.lastPrompt, S.lastAttach || []) }, icon("loader", 14), L("retryLast")) : null);
  void kind;
}
function renderRun() {
  const v = S.runView, run = S.run; if (!v || !run) return;
  clearTimeout(v.timer);
  const box = v.box; box.textContent = "";
  const kind = outcomeKind(run), now = Date.now();
  box.append(el("div", { class: "turn-head" }, el("span", { class: "avatar", "aria-hidden": "true" }), el("span", { class: "nm", text: L("assistant") })));
  if (run.connection === "reconnecting") box.append(el("div", { class: "net-banner warn", role: "status" }, L("connReconnecting")));
  if (run.connection === "expired") box.append(el("div", { class: "net-banner", role: "status" }, L("connExpired")));
  if (run.connection === "lost") box.append(el("div", { class: "net-banner", role: "status" }, L("connLost")));
  if (!run.done) {
    const n = narrate(run, now);
    box.append(el("div", { class: "narr" }, spin(icon("loader", 14)), el("span", { text: L(n.key, n.vars) })));
    if (run.lastDeltaMs && now - run.lastDeltaMs < 2500) v.timer = setTimeout(scheduleRender, 2600 - (now - run.lastDeltaMs));
  }
  if (run.plans.length && S.detail !== "compact") box.append(section("plan", L("planTitle") + (run.plans.length > 1 ? ` (${run.plans.length})` : ""), null, () => planBody(run, S.detail), !run.done));
  const lastText = run.blocks.map((b) => b.type).lastIndexOf("text");
  run.blocks.forEach((b, i) => {
    if (b.type === "text") { const d = el("div", { class: "bubble" + (!run.done && i === lastText && i === run.blocks.length - 1 ? " stream" : ""), dir: "auto" }); d.innerHTML = textHtml(v, i, b.text); box.append(d); }
    else box.append(execGroup(run, b, i, i === run.blocks.length - 1));
  });
  if (run.notes.length && S.detail !== "compact") box.append(section("notes", L("notesTitle"), run.notes.length, () => el("div", {}, run.notes.map((n) => el("p", { class: "status-line" + (n.kind === "warning" ? " bad" : ""), dir: "auto", text: redact(n.text) }))), false));
  if (run.done && kind === "cancelled") box.append(el("p", { class: "status-line", text: L("stoppedByYou") }));
  if (kind === "failed") box.append(failCard(run, kind));
  if (run.result) box.append(resultBlock(run));
  renderStrip(); renderLive(); renderSys(); scrollDown();
}
function renderStrip() {
  const s = $("activityStrip"), run = S.run;
  if (!run || run.done) { s.hidden = true; return; }
  const running = run.ops.filter((o) => o.state === "RUNNING").length, n = narrate(run, Date.now());
  s.hidden = false; s.textContent = "";
  s.append(spin(icon("loader", 16)), el("span", { class: "t" }, running ? el("span", { class: "n", text: L("stripRunning", { n: running }) + " · " }) : null, L(n.key, n.vars)), icon("chevron", 14));
  s.setAttribute("aria-label", L("stripOpen"));
}
function renderLive() {
  const p = $("livePill"), run = S.run;
  let key = null, cls = "";
  if (S.net !== "online") { key = "pillOffline"; cls = "bad"; }
  else if (run && !run.done) { if (isWaiting(run)) { key = "pillWaiting"; cls = "warn"; } else if (run.connection === "reconnecting") { key = "sysReconnecting"; cls = "warn"; } else { key = "pillWorking"; cls = "live"; } }
  else if (run) { const k = outcomeKind(run); if (k === "failed") { key = "pillFailed"; cls = "bad"; } else if (k === "cancelled") { key = "pillStopped"; cls = "warn"; } else if (k === "verified" || k === "unverified" || k === "partial") { key = "pillDone"; cls = "ok"; } }
  p.hidden = !key; p.className = "live-pill " + cls; p.textContent = key ? L(key) : ""; p.setAttribute("role", "status");
}
function renderSys() {
  const n = $("sysStatus"); n.textContent = "";
  let cls = "ok", label = S.busy ? L("sysBusy") : L("sysOnline");
  if (S.net !== "online") { cls = "bad"; label = L("sysOffline"); }
  else if (S.run && !S.run.done && S.run.connection === "reconnecting") { cls = "warn"; label = L("sysReconnecting"); }
  n.className = "sys " + cls; n.title = label;
  n.append(el("span", { class: "dot", "aria-hidden": "true" }), el("span", { class: "txt" }, el("b", { text: L("nexdraCore") + " · " + label }), el("small", { text: S.version ? "v" + S.version : "" })));
}
function renderNet() {
  const b = $("netBanner"); b.hidden = S.net === "online";
  b.textContent = S.net === "offline" ? L("netOffline") : S.net === "bridge" ? L("netBridge") : "";
}
function setNet(v) { if (S.net === v) return; S.net = v; renderNet(); renderSys(); renderLive(); }
function renderModel() {
  const c = $("modelChip");
  if (S.model === undefined || S.model === null) { c.hidden = true; return; }
  const m = S.model.model, p = S.model.provider;
  c.hidden = false; c.textContent = m ? (p ? p + " / " : "") + m : L("modelNone"); c.title = L("ovModel");
}
async function loadModel() {
  try { const j = await api("/v1/commands/execute", { id: "model", args: [] }); S.model = j.output && typeof j.output === "object" ? j.output : {}; } catch { S.model = null; }
  renderModel(); if (S.inspectorOpen) renderInspector();
}
async function loadVersion() {
  try { const j = await api("/v1/commands/execute", { id: "version", args: [] }); S.version = j.output && typeof j.output.version === "string" ? j.output.version : ""; } catch { /* the footer simply shows no version */ }
  renderSys();
}
function planBody(run, detail) {
  const wrap = el("div", {});
  run.plans.forEach((pl, idx) => {
    const p = pl.plan, latest = idx === run.plans.length - 1;
    const steps = Array.isArray(p.steps) ? p.steps : [];
    const card = el("div", { style: idx ? "margin-top:12px;padding-top:12px;border-top:1px dashed var(--nx-border)" : "" });
    card.append(el("div", { class: "status-line" }, badge(pl.revised ? "warn" : "mute", pl.revised ? L("planRevised") : L("planTitle")), latest && run.plans.length > 1 ? " " + (S.lang === "ar" ? "الأحدث" : "latest") : ""));
    if (p.objective) card.append(el("p", { class: "plan-obj", dir: "auto", text: redact(String(p.objective)) }));
    if (pl.revised && p.revision_reason) card.append(el("p", { class: "note", dir: "auto", text: L("planRevision") + ": " + redact(String(p.revision_reason)) }));
    if (latest || detail !== "compact") {
      const ol = el("ol", { class: "plan-steps" });
      for (const s of steps) {
        const dl = el("dl", {});
        if (detail !== "compact") {
          if (s.why) dl.append(el("div", {}, el("dt", { text: L("planWhy") + ": " }), el("dd", { text: redact(String(s.why)) })));
          if (s.expected_result) dl.append(el("div", {}, el("dt", { text: L("planExpected") + ": " }), el("dd", { text: redact(String(s.expected_result)) })));
          if (s.tool) dl.append(el("div", {}, el("dt", { text: L("planTool") + ": " }), el("dd", { class: "mono", text: String(s.tool) })));
        }
        ol.append(el("li", { class: "plan-step" }, el("div", {}, el("div", { class: "act", dir: "auto", text: redact(String(s.action || s.id || "")) }), dl)));
      }
      card.append(ol);
    }
    if (latest && detail !== "compact") {
      if (Array.isArray(p.completion_criteria) ? p.completion_criteria.length : p.completion_criteria) { card.append(el("div", { class: "plan-sub", text: L("planCriteria") })); card.append(listOf(p.completion_criteria)); }
      if (Array.isArray(p.risks) ? p.risks.length : p.risks) { card.append(el("div", { class: "plan-sub", text: L("planRisks") })); card.append(listOf(p.risks)); }
    }
    wrap.append(card);
  });
  wrap.append(el("p", { class: "note", text: L("planStepNote") }));
  if (run.unverified !== null) wrap.append(el("p", { class: "note", text: L("planUnverified", { n: run.unverified }) }));
  return wrap;
}
function listOf(v) { const items = Array.isArray(v) ? v : [v]; return el("ul", { class: "plan-list" }, items.map((x) => el("li", { dir: "auto", text: redact(typeof x === "string" ? x : JSON.stringify(x)) }))); }
function permRow(d) {
  return el("div", { class: "perm" }, el("div", { class: "status-line" }, badge(d.decision === "allow" || d.decision === "granted" ? "ok" : "bad", d.decision === "allow" || d.decision === "granted" ? L("perm_allow") : L("perm_deny")), " ", d.category, d.risk ? " · " + L("risk") + " " + d.risk : "", d.byUser ? " · " + L("byYou") : d.rule ? " · " + L("byRule") + " " + d.rule : ""),
    d.target ? el("div", { class: "t", text: redact(d.target) }) : null, d.reason ? el("div", { class: "status-line", dir: "auto", text: redact(d.reason) }) : null);
}
function resultBlock(run) {
  const r = run.result, kind = outcomeKind(run);
  const crit = r.plan && r.plan.completion_criteria;
  return el("div", { class: "result" },
    el("div", { class: "headline" }, el("span", { text: L("verifTitle") }), badge(OUTKIND[kind], L("outcome_" + kind))),
    r.detail ? el("div", { dir: "auto", text: redact(r.detail) }) : null,
    r.unverifiedSteps.length ? el("div", {}, el("div", { class: "plan-sub", text: L("unverifiedList") }), listOf(r.unverifiedSteps)) : null,
    crit && (Array.isArray(crit) ? crit.length : true) ? el("div", {}, el("div", { class: "plan-sub", text: L("planCriteria") }), listOf(crit), el("p", { class: "note", text: L("criteriaNote") })) : null,
    r.suspended ? el("div", { class: "status-line", text: L("suspended") }) : null,
    el("div", { class: "facts" }, r.steps !== null ? el("span", { text: L("steps") + ": " + r.steps }) : null, r.tokens !== null ? el("span", { text: L("tokens") + ": " + r.tokens }) : null, r.planRevisions ? el("span", { text: L("planRevised") + ": " + r.planRevisions }) : null));
}


// ---------- approvals and questions: the page only relays the answer; the host enforces it ----------
function askApproval(run, a) {
  if (!a) return;
  // The permission question is a chat message from the assistant; the person answers by typing in the normal message box (host judges the words).
  const text = a.question || (L("approvalTitle") + ": " + (a.target ? redact(a.target) : a.category));
  addMessage("assistant", text);
  $("input").placeholder = L("approvalReplyHint");
  $("input").focus();
}
const waitingApproval = (run) => (run ? [...run.approvals.values()].find((a) => a.state === "waiting") : undefined);
// A message while a request is in progress goes to the host as typed. The host reads it: a plain yes or no settles the waiting
// question, anything else is answered in the chat and approves nothing.
async function sayWhileBusy(run, text) {
  addMessage("user", text);
  const a = waitingApproval(run);
  if (a) a.state = "answering";
  try { await api("/v1/requests/" + run.id + "/approval", a ? { text, id: a.id } : { text }); }
  catch (e) { if (a) a.state = "waiting"; toast(e.message, "error"); }
  if (!waitingApproval(run)) $("input").placeholder = L("placeholder");
  scheduleRender();
}
function askQuestion(run, q) {
  if (!q) return;
  const box = el("div", { class: "ask", role: "group", "aria-label": L("question") });
  const row = el("div", { class: "row" });
  const reply = async (v) => { try { await api("/v1/requests/" + run.id + "/answer", { id: q.id, answers: [String(v)] }); q.state = "answered"; box.remove(); } catch (e) { toast(e.message, "error"); } };
  for (const o of q.options) row.append(el("button", { type: "button", class: "btn", onclick: () => reply(o.label || o) }, String(o.label || o)));
  const inp = el("input", { class: "field", dir: "auto", "aria-label": L("answer"), onkeydown: (e) => { if (e.key === "Enter") { e.preventDefault(); reply(inp.value); } } });
  row.append(inp, el("button", { type: "button", class: "btn primary", onclick: () => reply(inp.value) }, L("questionSubmit")));
  box.append(el("div", { class: "ask-h" }, icon("command", 18), L("question")), el("div", { class: "why", dir: "auto", text: redact(q.question) }), row);
  $("asks").append(box); inp.focus();
}

// ---------- inspector: Overview, Tools, Execution, Context, Details (only what the host really reported) ----------
const INSP_TABS = ["overview", "tools", "execution", "context", "details"];
function setInspector(open, tab) {
  S.inspectorOpen = open; if (tab) S.inspectorTab = INSP_TABS.includes(tab) ? tab : "overview";
  $("app").dataset.inspector = open ? "open" : "closed"; $("inspector").hidden = !open; $("inspectorBtn").setAttribute("aria-expanded", String(open));
  if (open) { renderInspector(); if (S.inspectorTab === "tools") { loadTools(); loadCatalog(); } }
  syncScrim();
}
async function loadTools(force) {
  if (S.toolsLoading || (S.tools && !force)) return;
  S.toolsLoading = true; S.toolsErr = ""; renderInspector();
  try { const j = await api("/v1/commands/completion?command=" + encodeURIComponent("/tools")); S.tools = (j.items || []).filter((i) => i.kind !== "subcommand"); }
  catch (e) { S.toolsErr = e.message; S.tools = null; }
  S.toolsLoading = false; paintHint(); renderInspector(); if (S.runView) renderRun();
}
async function loadCatalog() {
  if (S.catalog) return S.catalog;
  try { S.catalog = await api("/v1/commands"); S.catalogErr = ""; } catch (e) { S.catalogErr = e.message; }
  renderInspector(); return S.catalog;
}
function renderInspector() {
  const tabs = $("inspTabs"); tabs.textContent = "";
  for (const k of INSP_TABS) tabs.append(el("button", { type: "button", role: "tab", class: "tab", id: "tab-" + k, "aria-selected": String(S.inspectorTab === k), onclick: () => setInspector(true, k) }, L("tab_" + k)));
  const b = $("inspBody"); b.textContent = "";
  if (!S.inspectorOpen) return;
  b.setAttribute("aria-labelledby", "tab-" + S.inspectorTab);
  const top = b.scrollTop;
  const fn = { overview: inspOverview, tools: inspTools, execution: inspExecution, context: inspContext, details: inspDetails }[S.inspectorTab];
  b.append(...fn()); b.scrollTop = top;
}
const stat = (n, label) => el("div", { class: "stat" }, el("b", { text: String(n) }), el("span", { text: label }));
function inspOverview() {
  const run = S.run, out = [];
  out.push(el("h3", { class: "insp-h", text: L("ovStatus") }));
  if (!run) out.push(el("p", { class: "note", text: L("noActivity") }));
  else { const k = outcomeKind(run); out.push(el("div", {}, badge(OUTKIND[k], L("outcome_" + k)))); }
  out.push(el("div", { class: "cat-h", text: L("ovModel") }), el("dl", { class: "kv" }, el("dt", { text: L("ovModel") }), el("dd", { class: "mono", text: S.model && S.model.model ? S.model.model : L("modelNone") }), el("dt", { text: L("ovProvider") }), el("dd", { text: S.model && S.model.provider ? S.model.provider : L("ovNotSet") })));
  out.push(el("button", { type: "button", class: "btn", onclick: () => conn.modelDialog("") }, L("changeModel")));
  out.push(el("div", { class: "cat-h", text: L("ovActive") }));
  const running = run ? run.ops.filter((o) => o.state === "RUNNING") : [];
  if (!running.length) out.push(el("p", { class: "note", text: L("ovNoActive") }));
  else for (const o of running) out.push(el("div", { class: "list-card" }, el("span", { class: "nm", text: o.toolId }), el("span", { class: "ds elapsed", dataset: { since: String(o.startedMs) }, text: dur(Date.now() - o.startedMs) })));
  out.push(el("div", { class: "cat-h", text: L("ovPlan") }));
  const pl = run && run.plans.length ? run.plans[run.plans.length - 1].plan : null;
  if (!pl) out.push(el("p", { class: "note", text: L("ovNoPlan") }));
  else { if (pl.objective) out.push(el("p", { dir: "auto", text: redact(String(pl.objective)) })); out.push(el("ol", { class: "plan-mini" }, (Array.isArray(pl.steps) ? pl.steps : []).map((s) => el("li", { dir: "auto", text: redact(String(s.action || s.id || "")) })))); out.push(el("p", { class: "note", text: L("planStepNote") })); }
  if (run) out.push(el("div", { class: "stats" }, stat(run.ops.length, L("tools")), stat(run.ops.filter((o) => o.state === "FAILED").length, L("op_FAILED")), stat(run.step, L("steps"))));
  return out;
}
function inspTools() {
  const out = [el("h3", { class: "insp-h", text: L("toolsTitle") }), el("p", { class: "note", text: L("toolsHint") })];
  const run = S.run;
  if (run && run.ops.length) {
    const used = new Map(); for (const o of run.ops) used.set(o.toolId, (used.get(o.toolId) || 0) + 1);
    out.push(el("div", { class: "cat-h", text: L("activityTitle") }), ...[...used].map(([id, n]) => el("div", { class: "list-card" }, el("span", { class: "nm", text: id }), el("span", { class: "ds", text: "× " + n }))));
  }
  out.push(el("div", { class: "cat-h", text: L("toolsTitle") }));
  if (S.toolsLoading) out.push(el("p", { class: "note", text: L("loading") }));
  else if (S.toolsErr) out.push(el("p", { class: "status-line bad", text: L("toolsFailed") + ": " + S.toolsErr }), el("button", { type: "button", class: "btn", onclick: () => loadTools(true) }, L("retry")));
  else if (!S.tools) { loadTools(); out.push(el("p", { class: "note", text: L("loading") })); }
  else if (!S.tools.length) out.push(emptyState(L("toolsEmpty")));
  else out.push(...S.tools.map((x) => el("div", { class: "list-card" }, el("span", { class: "nm", text: x.name }), x.description ? el("span", { class: "ds", dir: "auto", text: redact(x.description) }) : null, x.blocked ? badge("warn", L("toolBlocked") + ": " + redact(x.blocked)) : null)));
  out.push(...inspCommands());
  return out;
}
function inspExecution() {
  const run = S.run, out = [];
  if (!run) return [emptyState(L("noActivity"))];
  const failed = run.ops.filter((o) => o.state === "FAILED").length, active = run.ops.filter((o) => o.state === "RUNNING").length;
  out.push(el("div", { class: "stats" }, stat(run.ops.length, L("tools")), stat(active, L("op_RUNNING")), stat(failed, L("op_FAILED"))));
  out.push(el("div", { class: "cat-h", text: L("timelineTitle") }));
  const rows = [{ t: run.startedMs, kind: "request" }, ...run.timeline];
  const cls = (k) => ({ tool_done: "ok", tool_failed: "bad", model_failed: "bad", approval: "warn", tool_started: "run", result: "ok" })[k] || "";
  out.push(el("ol", { class: "tl" }, rows.map((e) => el("li", { class: cls(e.kind) }, el("span", { class: "pt" }), el("span", { class: "tx", text: L("tl_" + e.kind, { tool: e.tool || "", n: e.n || "", category: e.category || "", state: e.state || "" }) }), el("time", { text: clock(e.t) })))));
  out.push(el("p", { class: "note", text: L("timeNote") }));
  if (run.ops.length) {
    out.push(el("div", { class: "cat-h", text: L("activityTitle") }));
    out.push(el("div", { class: "exec open" }, el("div", { class: "exec-b" }, run.ops.map(toolRow))));
  }
  out.push(el("div", { class: "cat-h", text: L("agentsTitle") }));
  out.push(run.tasks.size ? el("ul", { class: "ops" }, [...run.tasks.values()].map((k) => el("li", { class: "op", style: "cursor:default" }, el("span", { class: "id", text: (k.agent ? k.agent + " · " : "") + k.id }), badge(OPKIND[k.state === "QUEUED" ? "REQUESTED" : k.state] || "mute", L("op_" + (k.state === "QUEUED" ? "REQUESTED" : k.state)))))) : el("p", { class: "note", text: L("agentsNone") }));
  if (run.notes.length) out.push(el("div", { class: "cat-h", text: L("notesTitle") }), ...run.notes.map((n) => el("p", { class: "status-line" + (n.kind === "warning" ? " bad" : ""), dir: "auto", text: redact(n.text) })));
  return out;
}
function inspContext() {
  const run = S.run, r = run && run.result;
  const out = [el("h3", { class: "insp-h", text: L("ctxTitle") })];
  if (!r) return [...out, el("p", { class: "note", text: L("ctxNone") }), ...(run && run.step ? [el("div", { class: "stats" }, stat(run.step, L("ctxSteps")))] : [])];
  const tiles = [];
  if (r.inputTokens !== null) tiles.push(stat(r.inputTokens, L("ctxInput")));
  if (r.outputTokens !== null) tiles.push(stat(r.outputTokens, L("ctxOutput")));
  if (r.tokens !== null) tiles.push(stat(r.tokens, L("ctxTotal")));
  if (r.steps !== null) tiles.push(stat(r.steps, L("ctxSteps")));
  if (r.planRevisions) tiles.push(stat(r.planRevisions, L("ctxRevisions")));
  out.push(tiles.length ? el("div", { class: "stats" }, tiles) : el("p", { class: "note", text: L("ctxNone") }), el("p", { class: "note", text: L("ctxNoLimit") }));
  return out;
}
function inspDetails() {
  const run = S.run, r = run && run.result, out = [];
  const netLabel = S.net === "online" ? L("sysOnline") : L("sysOffline");
  out.push(el("dl", { class: "kv" },
    el("dt", { text: L("detSession") }), el("dd", { class: "mono", text: (r && r.sessionId) || S.resume || "—" }),
    el("dt", { text: L("detConversation") }), el("dd", { class: "mono", text: (S.conv && S.conv.conversation_id) || "—" }),
    el("dt", { text: L("detProject") }), el("dd", { class: "mono", text: (S.conv && S.conv.project_path) || "—" }),
    el("dt", { text: L("detVersion") }), el("dd", { class: "mono", text: S.version || "—" }),
    el("dt", { text: L("detBridge") }), el("dd", { text: netLabel }),
    el("dt", { text: L("detConn") }), el("dd", { text: run ? run.connection : "—" })));
  out.push(el("div", { class: "cat-h", text: L("detPerms") }));
  out.push(run && run.permissions.length ? el("div", {}, run.permissions.map(permRow)) : el("p", { class: "note", text: L("detNoPerms") }));
  return out;
}
function inspCommands() {
  const out = [el("div", { class: "cat-h", text: L("controlTitle") }), el("p", { class: "note", text: L("controlIntro") }), el("p", { class: "status-line", text: L("controlNL") })];
  if (!S.catalog) { if (S.catalogErr) return [...out, el("p", { class: "status-line bad", text: S.catalogErr }), el("button", { type: "button", class: "btn", onclick: () => { S.catalogErr = ""; loadCatalog(); } }, L("retry"))]; loadCatalog(); return [...out, el("p", { class: "note", text: L("loading") })]; }
  const cmds = S.catalog.commands, can = cmds.filter(runnable).length;
  out.push(el("p", { class: "status-line", text: L("controlCount", { run: can, all: cmds.length }) }));
  for (const g of groupByCategory(cmds, S.catalog.categories)) {
    out.push(el("div", { class: "cat-h", text: g.category }));
    for (const c of g.commands) out.push(el("button", { type: "button", class: "list-card", style: "text-align:start;cursor:pointer", onclick: () => insertCommand(c) }, el("span", { class: "nm", text: c.name }), el("span", { class: "ds", text: c.description }), el("span", {}, badge(c.web.state === "ui" || c.web.state === "host-read" ? "ok" : "mute", L("web_" + c.web.state)))));
  }
  return out;
}
function setInspW(w, save) {
  const max = Math.min(640, Math.round(innerWidth * 0.6)); w = Math.max(300, Math.min(max, Math.round(w))); S.inspW = w;
  $("app").style.setProperty("--insp-w", w + "px");
  const r = $("inspResize"); r.setAttribute("aria-valuemin", "300"); r.setAttribute("aria-valuemax", String(max)); r.setAttribute("aria-valuenow", String(w));
  if (save) safeSet(localStorage, "nexdra_insp_w", String(w));
}
function initResizer() {
  const r = $("inspResize"); r.setAttribute("aria-label", L("resizeInspector"));
  const rtl = () => document.documentElement.dir === "rtl";
  r.addEventListener("pointerdown", (e) => { r.setPointerCapture(e.pointerId); r.classList.add("drag"); });
  r.addEventListener("pointermove", (e) => { if (r.classList.contains("drag")) setInspW(rtl() ? e.clientX : innerWidth - e.clientX, false); });
  const end = () => { if (r.classList.contains("drag")) { r.classList.remove("drag"); setInspW(S.inspW, true); } };
  r.addEventListener("pointerup", end); r.addEventListener("pointercancel", end);
  r.addEventListener("keydown", (e) => {
    const grow = rtl() ? "ArrowRight" : "ArrowLeft", shrink = rtl() ? "ArrowLeft" : "ArrowRight";
    if (e.key === grow) setInspW(S.inspW + 24, true); else if (e.key === shrink) setInspW(S.inspW - 24, true); else if (e.key === "Home") setInspW(300, true); else if (e.key === "End") setInspW(640, true); else return;
    e.preventDefault();
  });
  setInspW(Number(safeGet(localStorage, "nexdra_insp_w")) || 420, false);
}

// ---------- command palette ----------
async function ensureCatalog() { if (!S.catalog) await loadCatalog(); return S.catalog; }
function sortedCommands() { return S.catalog ? S.catalog.commands : []; }
async function openPalette(mode) {
  await ensureCatalog();
  if (!S.catalog) return void toast(S.catalogErr || L("loadFailed"), "error");
  S.pal.mode = mode; S.pal.open = true; S.pal.sel = 0; S.pal.argCtx = null;
  if (mode === "modal") renderPalette(""); else updatePalette();
  if (mode === "modal") $("palette").querySelector("input")?.focus();
}
function closePalette() { S.pal.open = false; S.pal.args = []; const p = $("palette"); p.hidden = true; p.textContent = ""; p.className = "palette"; $("input").setAttribute("data-palette-open", "false"); $("input").removeAttribute("aria-activedescendant"); syncScrim(); }
function updatePalette() {
  const v = $("input").value;
  if (!S.catalog) { if (paletteActive(v)) openPalette("inline"); return; }
  const ctx = argContext(v);
  if (paletteActive(v)) { S.pal.argCtx = null; S.pal.mode = "inline"; S.pal.open = true; renderPalette(v); }
  else if (ctx && S.catalog.commands.some((c) => c.name === ctx.command)) { S.pal.argCtx = ctx; S.pal.mode = "inline"; S.pal.open = true; fetchArgs(ctx); renderPalette(v); }
  else if (S.pal.open && S.pal.mode === "inline") closePalette();
}
let argTimer = 0;
function fetchArgs(ctx) {
  clearTimeout(argTimer);
  argTimer = setTimeout(async () => {
    const key = ctx.command + " " + ctx.words.join(" ");
    try { const j = await api("/v1/commands/completion?command=" + encodeURIComponent(ctx.command) + "&words=" + encodeURIComponent(ctx.words.join(" "))); if (S.pal.argCtx && S.pal.argCtx.command + " " + S.pal.argCtx.words.join(" ") === key) { S.pal.args = j.items || []; renderPalette($("input").value); } }
    catch { S.pal.args = []; /* no suggestions for this command: the palette still shows its description */ }
  }, 120);
}
function renderPalette(typed) {
  const p = $("palette"); p.textContent = ""; p.hidden = false; p.className = "palette" + (S.pal.mode === "modal" ? " modal" : "");
  const modal = S.pal.mode === "modal";
  let q = modal ? (p.dataset.q ?? "") : typed;
  const cats = S.catalog.categories;
  const all = sortedCommands();
  let items;
  if (S.pal.argCtx) { const c = all.find((x) => x.name === S.pal.argCtx.command); items = c ? [c] : []; } else items = filterCommands(all, modal ? q : typed);
  S.pal.items = items; if (S.pal.sel >= items.length) S.pal.sel = Math.max(0, items.length - 1);
  if (modal) {
    const inp = el("input", { class: "field", type: "search", "aria-label": L("paletteSearch"), placeholder: L("paletteSearch"), autocomplete: "off", value: q });
    inp.addEventListener("input", () => { p.dataset.q = inp.value; S.pal.sel = 0; renderPalette(""); p.querySelector("input").focus(); const e = p.querySelector("input"); e.setSelectionRange(e.value.length, e.value.length); });
    inp.addEventListener("keydown", paletteKeys); p.append(el("div", { class: "pal-search" }, inp));
  }
  const list = el("div", { class: "pal-list", role: "listbox", id: "paletteList", "aria-label": L("paletteTitle") });
  if (!items.length) list.append(emptyState(L("paletteEmpty")));
  let idx = 0;
  for (const g of groupByCategory(items, cats)) {
    list.append(el("div", { class: "pal-cat", role: "presentation", text: g.category }));
    for (const c of g.commands) {
      const i = idx++, selected = i === S.pal.sel;
      list.append(el("button", { type: "button", role: "option", id: "pal-o" + i, class: "pal-item" + (runnable(c) ? "" : " dim"), "aria-selected": String(selected), tabindex: "-1", onmousedown: (e) => e.preventDefault(), onclick: () => { S.pal.sel = i; insertCommand(c); }, onmouseenter: () => { if (S.pal.sel !== i) { S.pal.sel = i; refreshSel(); } } },
        el("span", { class: "nm", text: c.name }), badge(c.web.state === "ui" || c.web.state === "host-read" ? "ok" : "mute", L("web_" + c.web.state)), el("span", { class: "ds", text: c.description })));
    }
  }
  const sel = items[S.pal.sel];
  const detail = el("div", { class: "pal-detail" }); fillDetail(detail, sel);
  p.classList.toggle("has-detail", !!sel);
  p.append(list, detail, el("div", { class: "pal-foot", text: L("paletteHint") }));
  $("input").setAttribute("data-palette-open", "true"); if (!modal) $("input").setAttribute("aria-activedescendant", "pal-o" + S.pal.sel);
  if (modal) { $("scrim").hidden = false; }
  list.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
}
function refreshSel() {
  const p = $("palette");
  p.querySelectorAll(".pal-item").forEach((n, i) => n.setAttribute("aria-selected", String(i === S.pal.sel)));
  const d = p.querySelector(".pal-detail"); d.textContent = ""; fillDetail(d, S.pal.items[S.pal.sel]);
  if (S.pal.mode === "inline") $("input").setAttribute("aria-activedescendant", "pal-o" + S.pal.sel);
}
function fillDetail(d, c) {
  if (!c) return;
  d.append(el("h3", { text: c.name }), el("p", { text: c.description }),
    el("dl", {}, el("dt", { text: L("cmdSyntax") }), el("dd", {}, el("code", { text: c.usage })),
      ...c.examples.flatMap((x) => [el("dt", { text: L("cmdExample") }), el("dd", {}, el("code", { text: x.input }), el("span", { class: "note", text: x.explanation }))]),
      el("dt", { text: L("cmdKind") }), el("dd", { text: L("kind_" + c.executionKind) }), el("dt", { text: L("cmdConfirm") }), el("dd", { text: L("confirm_" + c.confirmation) }),
      el("dt", { text: L("cmdSupport") }), el("dd", {}, badge(c.web.state === "ui" || c.web.state === "host-read" ? "ok" : "mute", L("web_" + c.web.state))),
      c.web.note ? [el("dt", { text: L("cmdNote") }), el("dd", { text: c.web.note })] : null));
  if (S.pal.argCtx && S.pal.argCtx.command === c.name) {
    const arr = filterArgs(S.pal.args, S.pal.argCtx.prefix).slice(0, 30);
    if (arr.length) { d.append(el("div", { class: "lbl note", text: L("cmdArgs") }), el("div", { class: "args" }, arr.map((a) => el("button", { type: "button", disabled: a.blocked ? true : null, title: redact(a.description || ""), onmousedown: (e) => e.preventDefault(), onclick: () => insertArg(a) }, a.name)))); }
  }
}
function insertCommand(c) {
  closePalette();
  const i = $("input"); i.value = c.name + " "; i.focus(); i.setSelectionRange(i.value.length, i.value.length); grow(); syncScrim();
  updatePalette();
}
function insertArg(a) { const ctx = S.pal.argCtx; if (!ctx) return; const i = $("input"); i.value = ctx.head + a.name + " "; i.focus(); i.setSelectionRange(i.value.length, i.value.length); grow(); updatePalette(); }
function paletteKeys(e) {
  if (!S.pal.open) return false;
  const n = S.pal.items.length;
  if (e.key === "ArrowDown" || e.key === "ArrowUp") { if (!n) return false; e.preventDefault(); S.pal.sel = (S.pal.sel + (e.key === "ArrowDown" ? 1 : -1) + n) % n; refreshSel(); $("palette").querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" }); return true; }
  if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closePalette(); $("input").focus(); return true; }
  if ((e.key === "Tab" || e.key === "Enter") && !e.shiftKey && !e.isComposing) {
    const typed = $("input").value;
    if (S.pal.argCtx) {
      const arr = filterArgs(S.pal.args, S.pal.argCtx.prefix).filter((a) => !a.blocked);
      if (arr.length && S.pal.argCtx.prefix !== arr[0].name && (e.key === "Tab" || S.pal.argCtx.prefix !== "")) { e.preventDefault(); insertArg(arr[0]); return true; }
      return e.key === "Tab" ? (e.preventDefault(), true) : false; // Enter on a finished argument submits the line
    }
    const c = S.pal.items[S.pal.sel];
    if (c && (S.pal.mode === "modal" || paletteActive(typed))) { e.preventDefault(); insertCommand(c); toast(L("paletteInserted")); return true; } // selecting never runs it
  }
  return false;
}

// ---------- slash command dispatch: only through the catalog, never as a guess ----------
function systemCard(cmdName, kind, ...body) {
  const card = el("div", { class: "cmdcard " + kind }, el("div", { class: "cmdcard-h" }, icon(kind === "info" ? "terminal" : "command", 16), el("code", { text: cmdName }), el("span", { class: "sp" })), el("div", { class: "cmdcard-b" }, body));
  $("messages").append(card); scrollDown(true); return card;
}
function dismissable(card) { card.querySelector(".sp").append(iconButton("close", L("dismiss"), () => card.remove())); return card; }
async function runSlash(text) {
  await ensureCatalog();
  if (!S.catalog) return void toast(L("loadFailed") + ": " + (S.catalogErr || ""), "error"); // without the catalog nothing can be judged unknown or known
  const p = parseSlash(text);
  if (!$("messages").querySelector(".msg, .turn, .cmdcard") && !S.conv) $("messages").textContent = "";
  const cmd = p && S.catalog ? S.catalog.commands.find((c) => c.name === p.name) : null;
  if (!cmd) {
    const card = systemCard(p ? p.name : text.split(/\s/)[0], "info", el("div", { text: L("unknownCommand", { cmd: p ? p.name : text.split(/\s/)[0] }) }),
      el("div", { class: "row", style: "display:flex;gap:8px" }, el("button", { type: "button", class: "btn", onclick: () => { card.remove(); send(text); } }, L("sendAsText")), el("button", { type: "button", class: "btn ghost", onclick: () => card.remove() }, L("dismiss"))));
    return;
  }
  const s = cmd.web.state;
  if (cmd.id === "model" && p.args.length) return conn.modelDialog(p.args[0]);
  if (cmd.id === "memory") return void mem.open({ sub: p.args[0] || "", q: p.args.slice(1).join(" ") });
  if (s === "host-write") return cmd.id === "secrets" ? conn.secretsDialog() : conn.addProviderDialog(loadModel);
  if (s === "ui") return uiCommand(cmd, p);
  if (s === "host-read") {
    const key = p.args.join(" ");
    if (!Object.prototype.hasOwnProperty.call(cmdReadKeys(cmd), key)) return unavailable(cmd, p);
    return hostRead(cmd, p);
  }
  return unavailable(cmd, p);
}
function cmdReadKeys(cmd) { const o = {}; for (const k of cmd.readSubcommands || []) o[k] = 1; return o; }
function unavailable(cmd, p) {
  const note = cmd.web.state === "host-read" ? cmd.web.note || "" : cmd.web.note || "";
  const card = dismissable(systemCard(cmd.name, "info", el("div", { text: L("notRunnable", { cmd: cmd.name + (p.raw ? " " + p.raw : "") }) }), note ? el("div", { class: "status-line", dir: "auto", text: note }) : null,
    el("div", { class: "status-line", text: L("runInTerminal") }), el("pre", { text: "nexdra " + cmd.name.slice(1) + (p.raw ? " " + p.raw : "") })));
  return card;
}
async function hostRead(cmd, p) {
  const card = dismissable(systemCard(cmd.name + (p.raw ? " " + p.raw : ""), "info", el("div", { class: "status-line", text: L("cmdRunning") })));
  const body = card.querySelector(".cmdcard-b");
  try {
    const j = await api("/v1/commands/execute", { id: cmd.id, args: p.args });
    body.textContent = ""; body.append(...renderOutput(j.output));
  } catch (e) { body.textContent = ""; body.append(el("div", { class: "status-line bad", text: L("cmdFailed") + ": " + e.message })); }
  scrollDown();
}
function renderOutput(o) {
  if (o && Array.isArray(o.checks)) {
    return [el("ul", { class: "checks" }, o.checks.map((c) => el("li", {}, badge(c.status === "ok" ? "ok" : c.status === "warn" || c.status === "warning" ? "warn" : c.status === "info" ? "mute" : "bad", String(c.status)), el("span", { class: "d" }, el("span", { class: "i", text: String(c.id) + " " }), redact(String(c.detail || "")))))) ];
  }
  if (o && typeof o.text === "string") return [el("pre", { text: redact(o.text).slice(0, 20000) })];
  let txt = JSON.stringify(o, null, 2) || ""; const cut = txt.length > 20000; txt = redact(txt.slice(0, 20000));
  return [el("pre", { text: txt }), cut ? el("div", { class: "status-line", text: L("outputCut") }) : null];
}
async function uiCommand(cmd, p) {
  switch (cmd.id) {
    case "help": return openPalette("modal");
    case "new": return newChat();
    case "conversations": case "resume": openDrawer(); return void $("search").focus();
    case "rename": {
      if (!S.conv) return void toast(L("needConversation"), "error");
      if (p.raw) { try { const r = await api("/v1/conversations/" + encodeURIComponent(S.conv.conversation_id) + "/rename", { title: p.raw }); S.conv.title = r.title; renderHeader(); loadList(); } catch (e) { toast(L("renameFailed") + ": " + e.message, "error"); } return; }
      return renameDialog();
    }
    case "delete": return S.conv ? deleteDialog() : void toast(L("needConversation"), "error");
    case "tools": return setInspector(true, "tools");
    case "view": {
      const v = p.args[0];
      if (!v) return void toast(L("viewShow", { v: L("detail_" + S.detail) }));
      if (!["compact", "normal", "detailed"].includes(v)) return unavailable(cmd, p);
      setDetail(v); return void toast(L("viewSet", { v: L("detail_" + v) }), "ok");
    }
    default: return unavailable(cmd, p);
  }
}
function setDetail(v) { S.detail = v; safeSet(localStorage, "nexdra_detail", v); if (S.runView) renderRun(); }

// ---------- dialogs: rename, delete, files, settings ----------
function renameDialog() {
  if (!S.conv) return;
  const inp = el("input", { class: "field", type: "text", maxlength: "200", dir: "auto", "aria-label": L("renameLabel"), value: S.conv.title || "" });
  const err = el("p", { class: "status-line bad", hidden: true });
  openDialog({ title: L("rename"), body: [inp, err], actions: [{ label: L("cancel"), onclick: (d) => d.close() }, { label: L("save"), kind: "primary", onclick: async (d) => {
    d.setBusy(true);
    try { const r = await api("/v1/conversations/" + encodeURIComponent(S.conv.conversation_id) + "/rename", { title: inp.value }); S.conv.title = r.title; d.close(); renderHeader(); loadList(); }
    catch (e) { err.hidden = false; err.textContent = L("renameFailed") + ": " + e.message; d.setBusy(false); inp.focus(); }
  } }] });
  inp.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); document.querySelector(".dlg-actions .primary").click(); } });
  inp.select();
}
async function deleteDialog() {
  if (!S.conv || S.busy) return;
  const keep = el("input", { type: "checkbox", id: "keepProj" });
  const extra = el("label", { class: "check", for: "keepProj" }, keep, L("keepProject"));
  const ok = await confirmDialog({ title: L("deleteTitle"), message: L("deleteBody"), confirmLabel: L("deleteNow"), cancelLabel: L("cancel"), danger: true, typed: L("confirmDeleteWord"), extra });
  if (!ok) return;
  try {
    await api("/v1/conversations/" + encodeURIComponent(S.conv.conversation_id) + "/delete", { confirm: "DELETE", keep_project: keep.checked });
    toast(L("deleted"), "ok"); S.conv = null; S.resume = undefined; S.run = null; S.runView = null; renderHeader(); renderWelcome(); renderInspector(); loadList();
  } catch (e) { toast(e.message, "error"); }
}
const fmtSize = (n) => (n < 1024 ? n + " B" : n < 1048576 ? (n / 1024).toFixed(1) + " KB" : (n / 1048576).toFixed(1) + " MB");
function filesDialog() {
  if (!S.conv) return;
  const id = encodeURIComponent(S.conv.conversation_id);
  const body = el("div", {});
  const zip = { label: L("exportZip"), onclick: async () => {
    try {
      const r = await fetch("/v1/conversations/" + id + "/export", { headers: { Authorization: "Bearer " + token } });
      if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error || "HTTP " + r.status);
      const a = el("a", { href: URL.createObjectURL(await r.blob()), download: "nexdra-project.zip" }); a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 4000);
    } catch (e) { toast(e.message, "error"); }
  } };
  openDialog({ title: L("files"), body, wide: true, actions: [zip, { label: L("close"), kind: "primary", onclick: (d) => d.close() }] });
  const showList = async () => {
    body.textContent = ""; body.append(el("p", { class: "note", text: L("loading") }));
    let j; try { j = await api("/v1/conversations/" + id + "/files"); } catch (e) { body.textContent = ""; body.append(el("p", { class: "status-line bad", text: e.message })); return; }
    body.textContent = "";
    if (!j.files.length) return void body.append(emptyState(L("noFiles")));
    body.append(el("div", { class: "flist" }, j.files.map((f) => el("button", { type: "button", class: "frow", onclick: () => showFile(f) }, el("span", { text: f.path }), el("span", { class: "sz", text: fmtSize(f.size) })))));
    if (j.truncated) body.append(el("p", { class: "note", text: L("filesTruncated") }));
  };
  const showFile = async (f) => {
    body.textContent = ""; body.append(el("button", { type: "button", class: "btn", onclick: showList }, "← " + L("back")), el("p", { class: "mono note", dir: "ltr", text: f.path + " · " + fmtSize(f.size) }));
    let j; try { j = await api("/v1/conversations/" + id + "/file?path=" + encodeURIComponent(f.path)); } catch (e) { body.append(el("p", { class: "status-line bad", text: e.message })); return; }
    const v = el("div", { class: "fview" }); body.append(v);
    if (j.binary) return void v.append(L("binaryFile"));
    if (j.kind === "markdown") v.innerHTML = renderMarkdown(j.text);
    else if (j.kind === "html") { const fr = el("iframe", { sandbox: "", title: f.path }); fr.srcdoc = j.text; v.append(fr); } // sandboxed, no scripts: nothing in the page can run
    else v.append(el("pre", { text: j.text }));
    if (j.truncated) body.append(el("p", { class: "status-line", text: L("cutFile") }));
    if (!j.binary) body.insertBefore(el("button", { type: "button", class: "btn", onclick: () => openText({ wm, L, toast, id: "file-" + f.path, name: f.path.split("/").pop(), kind: j.kind === "html" ? "page" : j.kind === "markdown" ? "document" : "code", text: j.text }) }, L("openWindow")), v);
  };
  showList();
}
function settingsDialog() {
  const lang = createSelect({ label: L("language"), value: S.lang, options: [{ value: "en", label: "English" }, { value: "ar", label: "العربية" }], onChange: (v) => { applyLanguage(v); } });
  const theme = createSelect({ label: L("theme"), value: S.theme, options: [{ value: "dark", label: L("dark") }, { value: "light", label: L("light") }, { value: "auto", label: L("auto") }], onChange: applyTheme });
  const detail = createSelect({ label: L("detail"), value: S.detail, options: ["compact", "normal", "detailed"].map((v) => ({ value: v, label: L("detail_" + v) })), onChange: setDetail });
  const mac = /Mac|iPhone|iPad/.test(navigator.platform || "");
  const sc = el("dl", { class: "kv" }, el("dt", { text: mac ? "⌘ K" : "Ctrl K" }), el("dd", { text: L("sc_palette") }), el("dt", { text: "/" }), el("dd", { text: L("sc_slash") }), el("dt", { text: "Enter" }), el("dd", { text: L("sc_send") }), el("dt", { text: "Esc" }), el("dd", { text: L("sc_close") }));
  const conns = el("div", { class: "dlg-section" }, el("span", { class: "lbl", text: L("connTitle") }), el("div", { style: "display:flex;gap:8px;flex-wrap:wrap" },
    el("button", { type: "button", class: "btn", onclick: () => { sd.close(); conn.providersDialog(); } }, L("connProviders")), el("button", { type: "button", class: "btn", onclick: () => { sd.close(); conn.secretsDialog(); } }, L("connSecrets"))));
  const sd = openDialog({ title: L("settingsTitle"), body: [conns, el("div", { class: "dlg-section" }, el("span", { class: "lbl", text: L("language") }), lang), el("div", { class: "dlg-section" }, el("span", { class: "lbl", text: L("theme") }), theme),
    el("div", { class: "dlg-section" }, el("span", { class: "lbl", text: L("detail") }), detail, el("p", { class: "note", text: L("detailNote") })), el("div", { class: "dlg-section" }, el("span", { class: "lbl", text: L("shortcuts") }), sc), el("div", { class: "dlg-section" }, el("button", { type: "button", class: "btn", onclick: () => { sd.close(); about.open(); } }, L("aboutBtn")))],
    actions: [{ label: L("close"), kind: "primary", onclick: (d) => d.close() }] });
}

// ---------- providers, models, secrets, attachments (connect.js) ----------
const conn = createConnect({ api, L, redact, onChange: () => loadModel() });
const wm = createWM({ host: $("wm"), bar: $("taskbar"), L });
$("taskbar").setAttribute("aria-label", L("wmBar"));
const about = createAbout({ L, version: () => S.version });
const mem = createMemory({ api, L, redact });
const perms = createPermissions({ api, L, redact });
const wos = createWorkspace({ api, L, redact });
const att = createAttachments({ api, L, onChange: () => renderAttach() });
function renderAttach() { const r = $("attachRow"); r.textContent = ""; r.append(...att.chips()); r.hidden = att.count === 0; }
$("attachBtn").onclick = () => $("fileInput").click();
$("fileInput").onchange = (e) => { const f = [...e.target.files]; e.target.value = ""; if (f.length) att.add(f); };
$("modelChip").onclick = () => conn.modelDialog("");
$("input").addEventListener("paste", (e) => {
  const f = e.clipboardData && [...e.clipboardData.files]; if (f && f.length) { e.preventDefault(); att.add(f); return; }
  const t = e.clipboardData && e.clipboardData.getData("text/plain");
  if (t && isLongText(t)) { e.preventDefault(); att.addText(t).then((n) => { if (n) toast(L("longAttached", { n: t.length.toLocaleString() })); }); }
});
const cw = document.querySelector(".composer-wrap");
cw.addEventListener("dragover", (e) => { if (e.dataTransfer && [...e.dataTransfer.types].includes("Files")) { e.preventDefault(); cw.classList.add("drop"); } });
cw.addEventListener("dragleave", () => cw.classList.remove("drop"));
cw.addEventListener("drop", (e) => { cw.classList.remove("drop"); if (e.dataTransfer && e.dataTransfer.files.length) { e.preventDefault(); att.add([...e.dataTransfer.files]); } });

// ---------- shell: drawer, composer, shortcuts, startup ----------
const openDrawer = () => { $("sidebar").classList.add("open"); syncScrim(); };
function closeDrawer() { $("sidebar").classList.remove("open"); syncScrim(); }
function grow() { const i = $("input"); i.style.height = "auto"; i.style.height = Math.min(i.scrollHeight, window.innerHeight * 0.4) + "px"; }

$("composer").onsubmit = (e) => {
  e.preventDefault();
  const v = $("input").value;
  if (v.trim() && S.busy && S.run && S.run.id !== "pending" && !v.trim().startsWith("/")) { $("input").value = ""; grow(); sayWhileBusy(S.run, v.trim()); return; }
  if (!v.trim() || S.busy) return;
  if (!v.trim().startsWith("/") && navigator.onLine === false) return void toast(L("netOffline"), "error");
  closePalette();
  if (v.trim().startsWith("/")) { $("input").value = ""; grow(); runSlash(v.trim()); return; }
  if (isLongText(v)) { // long text travels as a file, like a pasted one
    if (S.longPending) return; S.longPending = true; att.addText(v, "message").then((n) => { S.longPending = false; if (!n) return; $("input").value = ""; grow(); const a = att.take(L("longPrompt")); send(a.prompt, a.names); });
    return;
  }
  $("input").value = ""; grow(); const a = att.take(v); send(a.prompt, a.names);
};
$("input").addEventListener("input", () => { grow(); updatePalette(); });
$("input").addEventListener("keydown", (e) => {
  if (S.pal.open && S.pal.mode === "inline" && paletteKeys(e)) return;
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); $("composer").requestSubmit(); }
});
$("input").addEventListener("blur", () => setTimeout(() => { if (S.pal.open && S.pal.mode === "inline" && document.activeElement && !$("palette").contains(document.activeElement)) closePalette(); }, 150));
$("stopBtn").onclick = async () => { if (!S.run || !S.run.id || S.run.id === "pending") return; $("stopBtn").disabled = true; try { await api("/v1/requests/" + S.run.id + "/cancel", {}); toast(L("stopping")); } catch (e) { toast(e.message, "error"); $("stopBtn").disabled = false; } };
$("aboutBtn").onclick = () => about.open(); $("filesBtn").onclick = filesDialog; $("newChat").onclick = newChat; $("renameBtn").onclick = renameDialog; $("deleteBtn").onclick = deleteDialog;
$("openSide").onclick = openDrawer; $("closeSide").onclick = closeDrawer;
$("scrim").onclick = () => { closeDrawer(); if (S.pal.open && S.pal.mode === "modal") closePalette(); if (window.matchMedia("(max-width:1180px)").matches && S.inspectorOpen) setInspector(false); syncScrim(); };
$("search").addEventListener("input", renderList);
$("paletteBtn").onclick = () => { closeDrawer(); openPalette("modal"); };
$("collapseBtn").onclick = () => applyCollapse(!S.collapsed, true);
$("activityStrip").onclick = () => setInspector(true, "execution");
window.addEventListener("online", () => { setNet("online"); loadList(); }); window.addEventListener("offline", () => setNet("offline"));
setInterval(() => { if (S.net === "bridge" && token) api("/v1/conversations").then((j) => { S.convs = j.conversations || []; renderList(); }, () => {}); }, 8000);
setInterval(() => { if (document.hidden) return; for (const n of document.querySelectorAll(".elapsed")) n.textContent = dur(Date.now() - Number(n.dataset.since)); }, 1000);
$("inspectorBtn").onclick = () => setInspector(!S.inspectorOpen, S.inspectorTab);
$("closeInspector").onclick = () => setInspector(false);
$("folderBtn").onclick = () => { const p = S.conv && S.conv.project_path; if (p && navigator.clipboard) navigator.clipboard.writeText(p).then(() => toast(L("copiedPath"), "ok"), () => toast(L("loadFailed"), "error")); };
document.addEventListener("keydown", (e) => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") { e.preventDefault(); if (S.pal.open && S.pal.mode === "modal") closePalette(); else openPalette("modal"); return; }
  if (e.key === "Escape") { if (S.pal.open) { closePalette(); return; } closeDrawer(); }
});

applyTheme(safeGet(localStorage, "nexdra_theme") || "dark");
S.detail = ["compact", "normal", "detailed"].includes(safeGet(localStorage, "nexdra_detail")) ? safeGet(localStorage, "nexdra_detail") : "normal";
applyCollapse(safeGet(localStorage, "nexdra_collapsed") === "1", false); initResizer();
applyLanguage(pickLanguage(safeGet(localStorage, "nexdra_lang"), navigator.language));
renderWelcome(); grow();
if (!token) $("messages").append(el("p", { class: "status-line bad", text: L("needToken") })); else { loadList(); loadCatalog(); loadTools(); loadModel(); loadVersion(); }
void LANGS; void escapeHtml;

// copy button on code blocks; jump-to-latest when the reader has scrolled up (the view is never yanked while reading)
{
  const decorate = (root) => { for (const pre of root.querySelectorAll ? root.querySelectorAll("pre:not([data-cb])") : []) {
    if (pre.closest(".fview, .mem-report, .cmdcard-b")) { pre.dataset.cb = "0"; continue; } pre.dataset.cb = "1";
    const b = el("button", { type: "button", class: "copy-code", contenteditable: "false" }, L("copyCode"));
    b.onclick = async () => { try { await navigator.clipboard.writeText((pre.querySelector("code") || pre).textContent || ""); b.textContent = L("copied"); setTimeout(() => { b.textContent = L("copyCode"); }, 1600); } catch { toast(L("copyFail") || "Could not copy", "error"); } };
    pre.append(b); } };
  new MutationObserver((ms) => { for (const m of ms) for (const n of m.addedNodes) if (n.nodeType === 1) { if (n.matches && n.matches("pre")) n.removeAttribute("data-cb"); decorate(n.parentNode || n); } }).observe($("messages"), { childList: true, subtree: true });
  const jump = el("button", { type: "button", class: "jump", hidden: true }, icon("chevron", 14), L("jumpLatest"));
  jump.onclick = () => { const c = $("chat"); c.scrollTop = c.scrollHeight; };
  $("chat").parentNode.insertBefore(jump, $("chat").nextSibling);
  const upd = () => { const c = $("chat"); jump.hidden = c.scrollHeight - c.scrollTop - c.clientHeight < 240; jump.lastChild.textContent = L("jumpLatest"); };
  $("chat").addEventListener("scroll", upd, { passive: true }); new MutationObserver(upd).observe($("messages"), { childList: true, subtree: true, characterData: true });
}
