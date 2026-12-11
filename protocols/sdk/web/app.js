// Nexdra web interface: plain JavaScript (ES modules), no framework, no build step. It only talks to the bridge API (/v1/...);
// it has no model, tool or permission logic of its own. The access token comes from the page address (#token=...) and stays in memory.
import { t, pickLanguage, isRtl } from "/static/i18n.js";
import { renderMarkdown, escapeHtml } from "/static/md.js";

const $ = (id) => document.getElementById(id);
const hash = new URLSearchParams(location.hash.slice(1));
const token = hash.get("token") || sessionStorage.getItem("nexdra_token") || "";
if (token) sessionStorage.setItem("nexdra_token", token);
history.replaceState(null, "", location.pathname); // the token is no longer in the address bar

const S = { lang: "en", convs: [], conv: null, resume: undefined, run: null, busy: false, lastSeq: 0, abort: null, bubble: null, text: "", activity: null };
const L = (k, v) => t(S.lang, k, v);

async function api(path, body, method) {
  const r = await fetch(path, { method: method || (body ? "POST" : "GET"), headers: { Authorization: "Bearer " + token, ...(body ? { "content-type": "application/json" } : {}) }, body: body ? JSON.stringify(body) : undefined });
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(r.status === 401 ? L("unauthorized") : j.error || "HTTP " + r.status);
  return j;
}
function toast(text) {
  const el = $("toast"); el.textContent = text; el.hidden = false;
  clearTimeout(toast.t); toast.t = setTimeout(() => (el.hidden = true), 2600);
}

// ---------- language and theme ----------
function applyLanguage(lang) {
  S.lang = lang; localStorage.setItem("nexdra_lang", lang);
  document.documentElement.lang = lang; document.documentElement.dir = isRtl(lang) ? "rtl" : "ltr";
  $("lang").value = lang;
  for (const e of document.querySelectorAll("[data-i18n]")) e.textContent = L(e.dataset.i18n);
  for (const e of document.querySelectorAll("[data-i18n-ph]")) e.placeholder = L(e.dataset.i18nPh);
  for (const e of document.querySelectorAll("[data-i18n-title]")) e.title = L(e.dataset.i18nTitle);
  renderList(); renderHeader();
  if ($("messages").querySelector(".welcome")) renderWelcome();
}
function applyTheme(v) {
  localStorage.setItem("nexdra_theme", v); $("theme").value = v;
  if (v === "auto") document.documentElement.removeAttribute("data-theme"); else document.documentElement.dataset.theme = v;
}

// ---------- conversation list ----------
async function loadList() {
  try { S.convs = (await api("/v1/conversations")).conversations || []; } catch (e) { toast(L("loadFailed") + ": " + e.message); S.convs = []; }
  renderList();
}
function renderList() {
  const q = $("search").value.trim().toLowerCase(), box = $("convList"); box.textContent = "";
  const items = S.convs.filter((c) => !q || String(c.title || "").toLowerCase().includes(q));
  if (!items.length) { const d = document.createElement("div"); d.className = "empty-list"; d.textContent = L("noConversations"); box.append(d); return; }
  for (const c of items) {
    const b = document.createElement("button"); b.className = "conv" + (S.conv && S.conv.conversation_id === c.conversation_id ? " active" : "");
    const a = document.createElement("span"); a.className = "t"; a.textContent = c.title || L("untitled"); a.dir = "auto";
    const s = document.createElement("span"); s.className = "s"; s.textContent = String(c.updated_at || "").replace("T", " ").slice(0, 16);
    b.append(a, s); b.onclick = () => openConversation(c.conversation_id); box.append(b);
  }
}
function renderHeader() {
  const c = S.conv;
  $("chatTitle").textContent = c ? c.title || L("untitled") : L("appName");
  $("chatTitle").dir = "auto";
  $("renameBtn").hidden = !c; $("deleteBtn").hidden = !c; $("filesBtn").hidden = !c;
  const f = $("folderBtn"); f.hidden = !(c && c.project_path); f.textContent = c && c.project_path ? "📁 " + c.project_path : "";
  f.title = L("copy");
}
function renderWelcome() {
  const m = $("messages"); m.textContent = "";
  const w = document.createElement("div"); w.className = "welcome";
  w.innerHTML = `<h2>${escapeHtml(L("appName"))}</h2><p>${escapeHtml(L("empty"))}</p>`; m.append(w);
}
function addMessage(role, text) {
  const w = document.createElement("div"); w.className = "msg " + role;
  const who = document.createElement("div"); who.className = "who"; who.textContent = role === "user" ? L("you") : L("assistant");
  const b = document.createElement("div"); b.className = "bubble";
  if (role === "user") { b.textContent = text; b.dir = "auto"; } else b.innerHTML = renderMarkdown(text);
  w.append(who, b); $("messages").append(w); scrollDown(); return b;
}
function scrollDown(force) { const c = $("chat"); if (force || c.scrollHeight - c.scrollTop - c.clientHeight < 160) c.scrollTop = c.scrollHeight; }

async function openConversation(id) {
  if (S.busy) return;
  try {
    const o = await api("/v1/conversations/" + encodeURIComponent(id));
    S.conv = { conversation_id: o.conversation_id || id, title: o.title, project_path: o.project_path }; S.resume = o.last_session_id;
    $("messages").textContent = "";
    for (const m of o.messages || []) addMessage(m.role === "user" ? "user" : "assistant", String(m.text || ""));
    if (!(o.messages || []).length) renderWelcome();
    scrollDown(true); closeDrawer(); renderHeader(); renderList();
  } catch (e) { toast(L("loadFailed") + ": " + e.message); }
}
function newChat() {
  if (S.busy) return;
  S.conv = null; S.resume = undefined; renderHeader(); renderList(); renderWelcome(); closeDrawer(); $("input").focus();
}

// ---------- sending and streaming ----------
async function send(text) {
  if (S.busy || !text.trim()) return;
  if (!S.conv && !$("messages").querySelector(".msg")) $("messages").textContent = "";
  addMessage("user", text); scrollDown(true);
  S.text = ""; S.bubble = addMessage("assistant", ""); S.bubble.classList.add("working");
  S.activity = null; setBusy(true);
  try {
    const j = await api("/v1/requests", { prompt: text, workspace: "auto", ...(S.resume ? { resume: S.resume } : {}) });
    S.run = j.id; S.lastSeq = 0; await follow(j.id);
  } catch (e) { status(L("errorPrefix") + ": " + e.message, true); }
  S.bubble && S.bubble.classList.remove("working"); setBusy(false); S.run = null; $("input").focus();
}
function setBusy(b) { S.busy = b; $("sendBtn").hidden = b; $("stopBtn").hidden = !b; }
function status(text, bad) {
  const d = document.createElement("div"); d.className = "status" + (bad ? " bad" : ""); d.textContent = text; $("messages").append(d); scrollDown();
}
function logActivity(text) {
  if (!S.activity) {
    const d = document.createElement("details"); d.className = "activity"; d.innerHTML = `<summary></summary><ul></ul>`;
    d.firstChild.textContent = L("activity"); S.bubble.parentElement.insertBefore(d, S.bubble); S.activity = d.querySelector("ul");
  }
  const li = document.createElement("li"); li.textContent = text; S.activity.append(li); S.activity.scrollTop = S.activity.scrollHeight;
}
async function follow(id) {
  // fetch (not EventSource) because the token travels in a header; after a dropped connection it asks only for what it missed
  for (let tries = 0; tries < 6; tries++) {
    let r;
    try { r = await fetch("/v1/requests/" + id + "/events", { headers: { Authorization: "Bearer " + token, "Last-Event-ID": String(S.lastSeq) } }); }
    catch { await new Promise((ok) => setTimeout(ok, 800)); continue; }
    if (!r.ok) throw new Error("HTTP " + r.status);
    const reader = r.body.getReader(), dec = new TextDecoder(); let buf = "";
    try {
      for (;;) {
        const { value, done } = await reader.read(); if (done) break;
        buf += dec.decode(value, { stream: true });
        let i;
        while ((i = buf.indexOf("\n\n")) >= 0) {
          const block = buf.slice(0, i); buf = buf.slice(i + 2);
          const idl = /^id: (\d+)$/m.exec(block), data = /^data: (.*)$/m.exec(block);
          if (idl) S.lastSeq = Number(idl[1]);
          if (data) { const m = JSON.parse(data[1]); handle(m); if (m.type === "request_done") return; }
        }
      }
    } catch { /* connection dropped: resume */ }
  }
}
function handle(m) {
  switch (m.type) {
    case "delta": S.text += m.text; S.bubble.innerHTML = renderMarkdown(S.text); scrollDown(); break;
    case "delta_reset": S.text = ""; S.bubble.innerHTML = ""; break;
    case "approval_request": askApproval(m); break;
    case "question_request": askQuestion(m); break;
    case "event": if (m.event_type && /^tool\.execution\.(started|completed)$/.test(m.event_type)) {
      const p = m.payload || {}; logActivity((m.event_type.endsWith("started") ? "▶ " : "✓ ") + String(p.tool || p.name || p.tool_name || "tool"));
    } break;
    case "notice": case "warning": case "notification": status(String(m.text || m.body || ""), m.type === "warning"); break;
    case "error": status(L("errorPrefix") + ": " + m.message, true); break;
    case "result": finish(m); break;
  }
}
function finish(m) {
  if (m.final_text && !S.text) { S.text = String(m.final_text); S.bubble.innerHTML = renderMarkdown(S.text); }
  S.resume = m.session_id || S.resume;
  const stateKey = "state_" + m.completion_state;
  const label = L(stateKey) !== stateKey ? L(stateKey) : String(m.outcome || "");
  status([label, m.steps != null ? m.steps + " " + L("steps") : "", m.tokens != null && typeof m.tokens !== "object" ? m.tokens + " " + L("tokens") : ""].filter(Boolean).join(" · "), /FAILED|CANCELLED/.test(String(m.completion_state)));
  S.conv = { conversation_id: m.conversation_id || (S.conv && S.conv.conversation_id), title: m.conversation_title || (S.conv && S.conv.title), project_path: m.project_path || (S.conv && S.conv.project_path) };
  renderHeader(); loadList();
}

// ---------- approvals and questions ----------
function askApproval(m) {
  const box = document.createElement("div"); box.className = "ask";
  box.innerHTML = `<b></b><div class="what"></div><div class="row"></div>`;
  box.querySelector("b").textContent = L("approvalTitle");
  box.querySelector(".what").textContent = [m.category, m.target, m.reason].filter(Boolean).join(" · ");
  const row = box.querySelector(".row");
  const reply = (approve, scope) => async () => { try { await api("/v1/requests/" + S.run + "/approval", { id: m.id, approve, ...(scope ? { scope } : {}) }); } catch (e) { toast(e.message); } box.remove(); };
  for (const [label, approve, scope, cls] of [["allowOnce", true, null, "primary"], ["allowSession", true, "session", ""], ["deny", false, null, "danger"]]) {
    const b = document.createElement("button"); b.className = "btn " + cls; b.textContent = L(label); b.onclick = reply(approve, scope); row.append(b);
  }
  $("asks").append(box); box.scrollIntoView({ block: "nearest" });
}
function askQuestion(m) {
  const box = document.createElement("div"); box.className = "ask";
  box.innerHTML = `<b></b><div class="what"></div><div class="row"></div>`;
  box.querySelector("b").textContent = L("question"); box.querySelector(".what").textContent = m.question || "";
  const row = box.querySelector(".row");
  const send1 = async (v) => { try { await api("/v1/requests/" + S.run + "/answer", { id: m.id, answers: [String(v)] }); } catch (e) { toast(e.message); } box.remove(); };
  for (const o of Array.isArray(m.options) ? m.options : []) { const b = document.createElement("button"); b.className = "btn"; b.textContent = String(o.label || o); b.onclick = () => send1(o.label || o); row.append(b); }
  const i = document.createElement("input"); i.dir = "auto"; const ok = document.createElement("button"); ok.className = "btn primary"; ok.textContent = L("answer");
  ok.onclick = () => send1(i.value); i.onkeydown = (e) => { if (e.key === "Enter") send1(i.value); }; row.append(i, ok);
  $("asks").append(box); i.focus();
}

// ---------- rename and delete ----------
function dialog(build) {
  const d = $("dialog"); d.textContent = ""; const box = document.createElement("div"); box.className = "box"; d.append(box); d.hidden = false;
  const close = () => { d.hidden = true; d.textContent = ""; }; d.onclick = (e) => { if (e.target === d) close(); }; build(box, close); return close;
}
function renameDialog() {
  if (!S.conv) return;
  dialog((box, close) => {
    box.innerHTML = `<h2></h2><input type="text" maxlength="200" dir="auto"><div class="row"><button class="btn c"></button><button class="btn primary s"></button></div>`;
    box.querySelector("h2").textContent = L("rename"); const inp = box.querySelector("input"); inp.value = S.conv.title || "";
    box.querySelector(".c").textContent = L("cancel"); box.querySelector(".s").textContent = L("save");
    const save = async () => { try { const r = await api("/v1/conversations/" + encodeURIComponent(S.conv.conversation_id) + "/rename", { title: inp.value }); S.conv.title = r.title; close(); renderHeader(); loadList(); } catch (e) { toast(L("renameFailed") + ": " + e.message); } };
    box.querySelector(".c").onclick = close; box.querySelector(".s").onclick = save; inp.onkeydown = (e) => { if (e.key === "Enter") save(); if (e.key === "Escape") close(); };
    inp.focus(); inp.select();
  });
}
function deleteDialog() {
  if (!S.conv || S.busy) return;
  dialog((box, close) => {
    box.innerHTML = `<h2></h2><p></p><label class="chk"><input type="checkbox"><span></span></label><div class="row"><button class="btn c"></button><button class="btn primary danger d"></button></div>`;
    box.querySelector("h2").textContent = L("deleteTitle"); box.querySelector("p").textContent = L("deleteBody");
    box.querySelector(".chk span").textContent = L("keepProject"); box.querySelector(".c").textContent = L("cancel"); box.querySelector(".d").textContent = L("deleteNow");
    box.querySelector(".c").onclick = close;
    box.querySelector(".d").onclick = async () => {
      try {
        await api("/v1/conversations/" + encodeURIComponent(S.conv.conversation_id) + "/delete", { confirm: "DELETE", keep_project: box.querySelector("input").checked });
        close(); toast(L("deleted")); S.conv = null; S.resume = undefined; renderHeader(); renderWelcome(); loadList();
      } catch (e) { toast(e.message); }
    };
  });
}

// ---------- project files: list, preview, ZIP export ----------
const fmtSize = (n) => (n < 1024 ? n + " B" : n < 1048576 ? (n / 1024).toFixed(1) + " KB" : (n / 1048576).toFixed(1) + " MB");
function filesDialog() {
  if (!S.conv) return;
  const id = encodeURIComponent(S.conv.conversation_id);
  dialog(async (box, close) => {
    box.classList.add("files-box");
    const head = document.createElement("h2"); head.textContent = L("files"); box.append(head);
    const body = document.createElement("div"); box.append(body);
    const row = document.createElement("div"); row.className = "row";
    const zip = document.createElement("button"); zip.className = "btn"; zip.textContent = L("exportZip");
    const x = document.createElement("button"); x.className = "btn primary"; x.textContent = L("close"); x.onclick = close; row.append(zip, x); box.append(row);
    zip.onclick = async () => {
      try {
        const r = await fetch("/v1/conversations/" + id + "/export", { headers: { Authorization: "Bearer " + token } });
        if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error || "HTTP " + r.status);
        const a = document.createElement("a"); a.href = URL.createObjectURL(await r.blob()); a.download = "nexdra-project.zip"; a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 4000);
      } catch (e) { toast(e.message); }
    };
    const showList = async () => {
      body.textContent = "";
      let j; try { j = await api("/v1/conversations/" + id + "/files"); } catch (e) { body.textContent = e.message; return; }
      if (!j.files.length) { const p = document.createElement("p"); p.textContent = L("noFiles"); body.append(p); return; }
      const list = document.createElement("div"); list.className = "flist";
      for (const f of j.files) {
        const b = document.createElement("button"); b.className = "frow";
        const n = document.createElement("span"); n.textContent = f.path; const s = document.createElement("span"); s.className = "sz"; s.textContent = fmtSize(f.size);
        b.append(n, s); b.onclick = () => showFile(f); list.append(b);
      }
      body.append(list);
      if (j.truncated) { const p = document.createElement("p"); p.textContent = L("filesTruncated"); body.append(p); }
    };
    const showFile = async (f) => {
      body.textContent = "";
      const back = document.createElement("button"); back.className = "btn"; back.textContent = "← " + L("back"); back.onclick = showList; body.append(back);
      const title = document.createElement("p"); title.dir = "ltr"; title.textContent = f.path + " · " + fmtSize(f.size); body.append(title);
      let j; try { j = await api("/v1/conversations/" + id + "/file?path=" + encodeURIComponent(f.path)); } catch (e) { title.textContent = e.message; return; }
      const v = document.createElement("div"); v.className = "fview"; body.append(v);
      if (j.binary) { v.textContent = L("binaryFile"); return; }
      if (j.kind === "markdown") v.innerHTML = renderMarkdown(j.text);
      else if (j.kind === "html") {
        // a sandboxed frame without scripts: the page's own markup and styles, nothing it contains can run
        const fr = document.createElement("iframe"); fr.setAttribute("sandbox", ""); fr.srcdoc = j.text; v.append(fr);
      } else { const pre = document.createElement("pre"); pre.textContent = j.text; v.append(pre); }
      if (j.truncated) { const p = document.createElement("p"); p.className = "status"; p.textContent = L("cutFile"); body.append(p); }
    };
    showList();
  });
}

// ---------- drawer, composer, startup ----------
const openDrawer = () => { $("sidebar").classList.add("open"); $("scrim").hidden = false; };
function closeDrawer() { $("sidebar").classList.remove("open"); $("scrim").hidden = true; }
function grow() { const i = $("input"); i.style.height = "auto"; i.style.height = Math.min(i.scrollHeight, window.innerHeight * 0.4) + "px"; }

$("composer").onsubmit = (e) => { e.preventDefault(); const v = $("input").value; if (!v.trim() || S.busy) return; $("input").value = ""; grow(); send(v); };
$("input").addEventListener("input", grow);
$("input").addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); $("composer").requestSubmit(); } });
$("stopBtn").onclick = () => S.run && api("/v1/requests/" + S.run + "/cancel", {}).catch((e) => toast(e.message));
$("filesBtn").onclick = filesDialog; $("newChat").onclick = newChat; $("renameBtn").onclick = renameDialog; $("deleteBtn").onclick = deleteDialog;
$("openSide").onclick = openDrawer; $("closeSide").onclick = closeDrawer; $("scrim").onclick = closeDrawer;
$("search").addEventListener("input", renderList);
$("lang").onchange = (e) => applyLanguage(e.target.value); $("theme").onchange = (e) => applyTheme(e.target.value);
$("folderBtn").onclick = () => { const p = S.conv && S.conv.project_path; if (p && navigator.clipboard) navigator.clipboard.writeText(p).then(() => toast(L("copied")), () => {}); };
document.addEventListener("keydown", (e) => { if (e.key === "Escape") { $("dialog").hidden = true; closeDrawer(); } });

applyTheme(localStorage.getItem("nexdra_theme") || "auto");
applyLanguage(pickLanguage(localStorage.getItem("nexdra_lang"), navigator.language));
renderWelcome();
if (!token) { status(L("needToken"), true); } else { loadList(); }
