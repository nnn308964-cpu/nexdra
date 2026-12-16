// The memory manager: what Nexdra remembers, managed from the browser. Every call goes to the bridge's /v1/settings/memory/* routes, which run the
// host's own `usermem` and `memory` commands; nothing is stored by this page. Reads are free; every change asks for confirmation, and "clear all"
// needs the word CLEAR typed.
import { el, openDialog, confirmDialog, createSelect, toast, badge, emptyState } from "./ui.js";
import { icon } from "./icons.js";

export const SCOPES = ["user", "project", "episodic"];
export const REPORTS = ["stats", "search", "recent", "retrieved", "inspect", "sources", "health"];
/** Facts matching a text filter (value, key, id or scope), newest first. */
export function filterFacts(facts, q, scope) {
  const n = (q || "").trim().toLowerCase();
  return facts.filter((f) => (!scope || f.scope === scope) && (!n || [f.value, f.key, f.id, f.scope].some((x) => String(x || "").toLowerCase().includes(n)))).sort((a, b) => (b.updated_ms || 0) - (a.updated_ms || 0));
}
export const ago = (ms, now = Date.now()) => { if (!ms) return ""; const s = Math.max(0, Math.round((now - ms) / 1000)); return s < 60 ? s + "s" : s < 3600 ? Math.round(s / 60) + "m" : s < 86400 ? Math.round(s / 3600) + "h" : Math.round(s / 86400) + "d"; };

/** deps: { api, L, redact } */
export function createMemory(deps) {
  const { api, L, redact } = deps;
  const post = (route, body) => api("/v1/settings/memory/" + route, body || {});
  const get = (route) => api("/v1/settings/memory/" + route);

  function open(initial) {
    let tab = initial && REPORTS.includes(initial.sub) ? "reports" : "facts", status = null, facts = [], q = "", scope = "", report = { sub: initial && REPORTS.includes(initial.sub) ? initial.sub : "stats", q: (initial && initial.q) || "", text: "", busy: false };
    const body = el("div", { class: "mem" });
    const tabs = el("div", { class: "tabs", role: "tablist" });
    const dlg = openDialog({ title: L("memTitle"), body: [tabs, body], wide: true, actions: [{ label: L("close"), kind: "primary", onclick: (d) => d.close() }] });
    const fail = (x) => toast(L("cmdFailed") + ": " + redact(x.message), "error");

    async function load() {
      try { status = (await get("status")); facts = ((await post("list", {})).output.facts) || []; } catch (x) { status = null; facts = []; body.textContent = ""; body.append(el("p", { class: "status-line bad", text: L("cmdFailed") + ": " + redact(x.message) })); return; }
      paint();
    }
    const st = () => (status && status.output) || {};
    function paintTabs() {
      tabs.textContent = "";
      for (const [k, key] of [["facts", "memFacts"], ["reports", "memReports"], ["data", "memData"]]) tabs.append(el("button", { type: "button", role: "tab", class: "tab", "aria-selected": String(tab === k), onclick: () => { tab = k; paint(); } }, L(key)));
    }
    function paint() { paintTabs(); body.textContent = ""; body.append(...(tab === "facts" ? factsView() : tab === "reports" ? reportsView() : dataView())); }

    // ---- saved facts: search, filter, add, edit, forget ----
    function factsView() {
      const s = st(), out = [];
      out.push(el("div", { class: "stats" }, ...[["memUser", s.user], ["memProject", s.project], ["memEpisodic", s.episodic]].map(([k, v]) => el("div", { class: "stat" }, el("b", { text: String(v ?? 0) }), el("span", { text: L(k) })))));
      out.push(el("div", { class: "mem-row" }, el("label", { class: "switch-row" }, el("input", { type: "checkbox", checked: !!s.enabled, onchange: async (e) => { const on = e.target.checked; if (!(await confirmDialog({ title: L(on ? "memOnTitle" : "memOffTitle"), message: L(on ? "memOnMsg" : "memOffMsg"), confirmLabel: L("confirm"), cancelLabel: L("cancel") }))) { e.target.checked = !on; return; } try { await post("enable", { confirm: true, on }); toast(L(on ? "memIsOn" : "memIsOff"), "info"); } catch (x) { fail(x); } load(); } }), el("span", { text: L("memEnabled") })), badge(s.enabled ? "ok" : "warn", L(s.enabled ? "memIsOn" : "memIsOff"))));
      if (s.rejected_on_load > 0) out.push(el("p", { class: "status-line bad", text: L("memRejected", { n: s.rejected_on_load }) }));
      const search = el("input", { type: "search", class: "field", placeholder: L("memSearch"), "aria-label": L("memSearch"), value: q, oninput: (e) => { q = e.target.value; paintList(); } });
      const sc = createSelect({ label: L("memScope"), value: scope, options: [{ value: "", label: L("memAllScopes") }, ...SCOPES.map((k) => ({ value: k, label: k }))], onChange: (v) => { scope = v; paintList(); } });
      out.push(el("div", { class: "mem-row" }, search, sc));
      const list = el("div", { class: "mem-list", "aria-live": "polite" });
      function paintList() {
        list.textContent = "";
        const shown = filterFacts(facts, q, scope);
        if (!shown.length) return void list.append(emptyState(facts.length ? L("memNoMatch") : L("memEmpty"), facts.length ? "" : L("memEmptyHint")));
        for (const f of shown) list.append(factCard(f));
      }
      paintList();
      const add = el("textarea", { class: "field", rows: "2", placeholder: L("memAddPh"), "aria-label": L("memAdd"), maxlength: "4000" });
      const msg = el("p", { class: "status-line", hidden: true, role: "status" });
      out.push(list, el("div", { class: "cat-h", text: L("memAdd") }), add, msg, el("button", { type: "button", class: "btn primary", onclick: async (e) => {
        const text = add.value.trim(); if (!text) return;
        e.target.disabled = true;
        try { const j = await post("add", { confirm: true, text }); const o = j.output || {}; msg.hidden = false; msg.className = "status-line" + (o.status === "SAVED" ? "" : " bad"); msg.textContent = L("memStatus_" + String(o.status).toLowerCase(), { r: o.reason || "" }) ; if (o.status === "SAVED") { add.value = ""; await load(); } }
        catch (x) { fail(x); } finally { e.target.disabled = false; }
      } }, L("memSave")));
      return out;
    }
    function factCard(f) {
      const card = el("div", { class: "list-card mem-fact" }), view = () => {
        card.textContent = "";
        card.append(el("span", { class: "nm", dir: "auto", text: redact(String(f.value)) }), el("span", { class: "ds", text: `${f.scope} · ${f.key} · ${L("memUpdated", { t: ago(f.updated_ms) })} · ${f.id}` }),
          el("span", { class: "mem-actions" }, el("button", { type: "button", class: "btn", onclick: edit }, icon("edit", 14), L("rename")), el("button", { type: "button", class: "btn danger", onclick: forget }, icon("trash", 14), L("memForget"))));
      };
      const edit = () => {
        const t = el("textarea", { class: "field", rows: "2", maxlength: "4000", "aria-label": L("memEdit") }); t.value = String(f.value);
        card.textContent = ""; card.append(t, el("span", { class: "mem-actions" }, el("button", { type: "button", class: "btn", onclick: view }, L("cancel")), el("button", { type: "button", class: "btn primary", onclick: async () => {
          const text = t.value.trim(); if (!text) return;
          try { const j = await post("update", { confirm: true, id: f.id, text }); const o = j.output || {}; if (o.status === "UPDATED" || o.status === "SAVED") { toast(L("memStatus_updated", {}), "info"); load(); } else toast(L("memStatus_rejected", { r: o.reason || o.status }), "error"); } catch (x) { fail(x); }
        } }, L("save")))); t.focus();
      };
      const forget = async () => { if (!(await confirmDialog({ title: L("memForgetTitle"), message: L("memForgetMsg"), confirmLabel: L("memForget"), cancelLabel: L("cancel"), danger: true }))) return; try { await post("forget", { confirm: true, id: f.id }); toast(L("memForgotten"), "info"); load(); } catch (x) { fail(x); } };
      view(); return card;
    }

    // ---- read-only reports from the host (no model call) ----
    function reportsView() {
      const sub = createSelect({ label: L("memReport"), value: report.sub, options: REPORTS.map((k) => ({ value: k, label: L("memRep_" + k) })), onChange: (v) => { report.sub = v; } });
      const qi = el("input", { type: "text", class: "field", placeholder: L("memReportQ"), "aria-label": L("memReportQ"), value: report.q, dir: "auto", oninput: (e) => { report.q = e.target.value; } });
      const out = el("pre", { class: "mem-report", tabindex: "0", "aria-live": "polite" });
      out.textContent = report.text;
      const run = async () => { out.textContent = L("loading"); try { const j = await post("report", { sub: report.sub, q: report.q }); report.text = redact(String((j.output && j.output.text) || "")); } catch (x) { report.text = L("cmdFailed") + ": " + redact(x.message); } out.textContent = report.text; };
      qi.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); run(); } });
      return [el("p", { class: "note", text: L("memReportsNote") }), el("div", { class: "mem-row" }, sub, qi, el("button", { type: "button", class: "btn primary", onclick: run }, L("memRun"))), out];
    }

    // ---- export, import, clear all ----
    function dataView() {
      const file = el("input", { type: "file", accept: "application/json,.json", hidden: true });
      const over = el("input", { type: "checkbox" });
      file.onchange = async () => {
        const f = file.files[0]; file.value = ""; if (!f) return;
        if (!(await confirmDialog({ title: L("memImportTitle"), message: L(over.checked ? "memImportOver" : "memImportMsg", { f: f.name }), confirmLabel: L("memImport"), cancelLabel: L("cancel"), danger: over.checked }))) return;
        try { const j = await post("import", { confirm: true, overwrite: over.checked, data: await f.text() }); const o = j.output || {}; toast(L("memImported", { a: o.added ?? 0, s: o.skipped ?? 0 }), "info"); load(); } catch (x) { fail(x); }
      };
      return [
        el("div", { class: "cat-h", text: L("memExport") }), el("p", { class: "note", text: L("memExportNote") }),
        el("button", { type: "button", class: "btn", onclick: async () => { try { const j = await post("export", {}); const blob = new Blob([String((j.output && j.output.data) || "")], { type: "application/json" }); const a = el("a", { href: URL.createObjectURL(blob), download: "nexdra-memory.json" }); document.body.append(a); a.click(); a.remove(); setTimeout(() => URL.revokeObjectURL(a.href), 4000); } catch (x) { fail(x); } } }, L("memExportBtn")),
        el("div", { class: "cat-h", text: L("memImport") }), el("p", { class: "note", text: L("memImportNote") }),
        el("label", { class: "switch-row" }, over, el("span", { text: L("memOverwrite") })), file, el("button", { type: "button", class: "btn", onclick: () => file.click() }, L("memImportBtn")),
        el("div", { class: "cat-h", text: L("memClear") }), el("p", { class: "note", text: L("memClearNote") }),
        el("button", { type: "button", class: "btn danger", onclick: async () => { if (await confirmDialog({ title: L("memClear"), message: L("memClearMsg"), confirmLabel: L("memClear"), cancelLabel: L("cancel"), danger: true, typed: "CLEAR" })) { try { await post("clear", { confirm: "CLEAR" }); toast(L("memCleared"), "info"); load(); } catch (x) { fail(x); } } } }, L("memClear")),
      ];
    }
    paintTabs(); body.append(el("p", { class: "note", text: L("loading") })); load();
    return dlg;
  }
  return { open };
}
