// Projects and files (Workspace OS) in the browser. Every call goes to the bridge's /v1/settings/wos route, which runs the host's `wos` command as
// the person: the same validated domain calls the model's `workspace` tool uses, nothing is stored by this page. Reads are free; every change
// is sent with confirm, and permanent deletes go through a previewed plan the person approves.
import { el, openDialog, confirmDialog, createSelect, toast, badge, emptyState } from "./ui.js";
import { icon } from "./icons.js";
import { ago } from "./memory.js";

/** Actions that only read. Kept equal to WOS_READ in the bridge (a test compares them). */
export const READ = ["status", "types", "get", "list", "relations", "dependents", "events", "grants", "providers", "revisions", "read_content", "check_file", "duplicates", "plan_get", "search", "collection_members", "inbox_list", "health", "portfolio", "attention", "context", "resume", "handover", "sync_status", "resolve", "check_design", "gc_blobs", "simulate", "mode_get"];
export const TABS = ["home", "projects", "storage", "inbox", "search", "collections", "activity", "sync", "settings"];
export const healthKind = (h) => (h === "ok" ? "ok" : h === "at_risk" ? "bad" : "warn");
export const bytes = (n) => (n < 1024 ? n + " B" : n < 1048576 ? (n / 1024).toFixed(1) + " KB" : (n / 1048576).toFixed(1) + " MB");

/** deps: { api, L, redact } */
export function createWorkspace(deps) {
  const { api, L, redact } = deps;
  const run = async (action, body) => { const j = await api("/v1/settings/wos", { action, ...(body || {}), ...(READ.includes(action) ? {} : { confirm: true }) }); return (j.output && j.output.output) || {}; };
  const objects = async (type, extra) => (await run("list", { type, cross_project: true, limit: 100, ...(extra || {}) })).objects || [];
  const fail = (x) => toast(L("cmdFailed") + ": " + redact(x.message), "error");
  const btn = (label, onclick, cls = "") => el("button", { type: "button", class: "btn " + cls, onclick }, label);
  const field = (ph, v = "") => el("input", { type: "text", class: "field", placeholder: ph, "aria-label": ph, value: v, dir: "auto" });
  const row = (...k) => el("div", { class: "mem-row" }, ...k);
  const card = (title, sub, ...actions) => el("div", { class: "list-card" }, el("span", { class: "nm", dir: "auto", text: redact(String(title)) }), sub ? el("span", { class: "ds", text: redact(String(sub)) }) : null, actions.length ? el("span", { class: "mem-actions" }, ...actions) : null);
  const act = (fn, done) => async (e) => { const b = e && e.currentTarget; if (b) b.disabled = true; try { await fn(); if (done) toast(done, "info"); } catch (x) { fail(x); } finally { if (b) b.disabled = false; } };

  function open(initial) {
    let tab = initial && TABS.includes(initial.sub) ? initial.sub : "home", detail = null, project = "";
    const body = el("div", { class: "mem", "aria-live": "polite" }), tabs = el("div", { class: "tabs", role: "tablist" });
    openDialog({ title: L("wsTitle"), body: [tabs, body], wide: true, actions: [{ label: L("close"), kind: "primary", onclick: (d) => d.close() }] });
    const go = (t, d) => { tab = t; detail = d || null; paint(); };
    async function paint() {
      tabs.textContent = "";
      for (const k of TABS) tabs.append(el("button", { type: "button", role: "tab", class: "tab", "aria-selected": String(tab === k), onclick: () => go(k) }, L("ws_" + k)));
      body.textContent = L("loading");
      try { const v = await (detail ? projectView(detail) : views[tab]()); body.textContent = ""; body.append(...v); } catch (x) { body.textContent = ""; body.append(el("p", { class: "status-line bad", text: L("cmdFailed") + ": " + redact(x.message) })); }
    }
    const projectSelect = async (onChange) => {
      const ps = await objects("project");
      if (!project && ps[0]) project = ps[0].id;
      return { ps, sel: createSelect({ label: L("wsProject"), value: project, options: ps.map((p) => ({ value: p.id, label: p.fields.name })), onChange: (v) => { project = v; onChange(); } }) };
    };
    const signals = (list) => list.length ? el("ul", { class: "ws-signals" }, ...list.map((s) => el("li", {}, badge(s.severity === "risk" ? "bad" : "warn", L("wsSev_" + s.severity)), " ", redact(s.message)))) : el("p", { class: "note", text: L("wsNothingNeeds") });

    const views = {
      async home() {
        const [att, port] = await Promise.all([run("attention", { limit: 10 }), run("portfolio")]);
        const cap = field(L("wsCapturePh")), out = [];
        out.push(el("div", { class: "cat-h", text: L("wsNeedsYou") }), ...((att.items || []).length ? att.items.map((i) => card(i.message, i.project || "", i.project_id ? btn(L("wsOpen"), () => go("projects", i.project_id)) : btn(L("wsOpen"), () => go("inbox")))) : [emptyState(L("wsNothingNeeds"), "")]));
        out.push(el("div", { class: "cat-h", text: L("wsQuickCapture") }), row(cap, btn(L("wsCapture"), act(async () => { if (!cap.value.trim()) return; await run("inbox_capture", { text: cap.value.trim(), source: "web" }); cap.value = ""; paint(); }, L("wsCaptured")), "primary")));
        out.push(el("div", { class: "stats" }, ...[["wsProjects", (port.projects || []).length], ["wsAtRisk", (port.projects || []).filter((p) => p.health === "at_risk").length]].map(([k, v]) => el("div", { class: "stat" }, el("b", { text: String(v) }), el("span", { text: L(k) })))));
        out.push(row(btn(L("wsRunChecks"), act(async () => { const r = await run("watch"); toast(L("wsChecked", { n: r.attention_items ?? 0 }), "info"); paint(); }))), el("p", { class: "note", text: L("wsNoDaemon") }));
        return out;
      },
      async projects() {
        const port = (await run("portfolio")).projects || [], name = field(L("wsNewName")), purpose = field(L("wsNewPurpose"));
        const out = [el("div", { class: "cat-h", text: L("wsNewProject") }), row(name, purpose, btn(L("wsCreate"), act(async () => {
          if (!name.value.trim()) return;
          const r = await run("create_project", { name: name.value.trim(), purpose: purpose.value.trim(), explicit_new_project: true });
          if (r.outcome !== "created") toast(L("wsNotCreated"), "error"); else paint();
        }), "primary")), el("div", { class: "cat-h", text: L("ws_projects") })];
        out.push(...(port.length ? port.map((p) => card(p.name, `${p.status} · ${L("wsActive", { t: ago(p.last_activity) })}`, badge(healthKind(p.health), L("wsH_" + p.health)), btn(L("wsOpen"), () => go("projects", p.id)))) : [emptyState(L("wsNoProjects"), L("wsNoProjectsHint"))]));
        return out;
      },
      async storage() {
        const { ps, sel } = await projectSelect(paint);
        if (!ps.length) return [emptyState(L("wsNoProjects"), L("wsNoProjectsHint"))];
        const files = (await objects("file_asset", { project })), grants = (await run("grants")).grants || [], p = field(L("wsPathPh"));
        const out = [sel, el("div", { class: "cat-h", text: L("wsFiles") })];
        out.push(...(files.length ? files.map((f) => card(f.fields.name, `${f.fields.storage} · ${bytes(f.fields.size)} · ${f.fields.state}${f.fields.rev > 1 ? " · r" + f.fields.rev : ""}`,
          btn(L("wsCheck"), act(async () => { const r = (await run("check_file", { id: f.id })).files[0]; toast(r.state + ": " + r.detail, r.ok ? "info" : "error"); })),
          btn(L("rename"), act(async () => { const n = await prompt2(L("wsRenameTo"), f.fields.name); if (n) { await run("rename_file", { id: f.id, name: n }); paint(); } })),
          f.fields.state === "trashed" ? btn(L("wsRestore"), act(async () => { await run("restore_file", { id: f.id }); paint(); })) : btn(L("wsTrash"), act(async () => { await run("trash_file", { id: f.id }); paint(); })),
          f.fields.state === "trashed" ? btn(L("wsDeleteForever"), () => purge(f), "danger") : null)) : [emptyState(L("wsNoFiles"), L("wsNoFilesHint"))]));
        out.push(el("div", { class: "cat-h", text: L("wsAddFile") }), p, row(btn(L("wsImport"), act(async () => { await run("import_file", { project, path: p.value.trim() }); paint(); }, L("wsImported"))), btn(L("wsReference"), act(async () => { await run("reference_file", { project, path: p.value.trim() }); paint(); }, L("wsReferenced")))), el("p", { class: "note", text: L("wsImportNote") }));
        out.push(el("div", { class: "cat-h", text: L("wsGrants") }), el("p", { class: "note", text: L("wsGrantsNote") }), ...grants.map((g) => card(g.root, g.writable ? L("wsWritable") : L("wsReadOnly"), btn(L("wsRevoke"), act(async () => { await run("grant_revoke", { id: g.id }); paint(); })))));
        const gp = field(L("wsGrantPh")), gw = el("input", { type: "checkbox" });
        out.push(row(gp, el("label", { class: "switch-row" }, gw, el("span", { text: L("wsWritable") })), btn(L("wsGrant"), act(async () => { await run("grant_add", { path: gp.value.trim(), writable: gw.checked }); paint(); }))));
        const dups = (await run("duplicates", { project })).groups || [];
        if (dups.length) out.push(el("div", { class: "cat-h", text: L("wsDuplicates") }), el("p", { class: "note", text: L("wsDupNote") }), ...dups.map((g) => card(L("wsDup_" + g.kind), g.ids.map((i) => (files.find((f) => f.id === i) || { fields: { name: i } }).fields.name).join(", "))));
        return out;
      },
      async inbox() {
        const items = (await run("inbox_list", { limit: 50 })).items || [], ps = await objects("project");
        const out = [el("p", { class: "note", text: L("wsInboxNote") })];
        out.push(...(items.length ? items.map((i) => {
          const sp = i.fields.suggested_project, name = (ps.find((p) => p.id === sp) || {}).fields;
          return card(i.fields.content, i.fields.reason ? `${i.fields.reason} (${Math.round((i.fields.confidence || 0) * 100)}%)` : "",
            btn(L("wsSuggest"), act(async () => { await run("inbox_suggest", { id: i.id }); paint(); })),
            ...(sp && name ? [btn(L("wsFileIn", { p: name.name }), act(async () => { await run("inbox_file", { id: i.id, project: sp, type: i.fields.suggested_type || "note" }); paint(); }, L("wsFiled")), "primary")] : []),
            ...ps.filter((p) => p.id !== sp).slice(0, 4).map((p) => btn(p.fields.name, act(async () => { await run("inbox_file", { id: i.id, project: p.id, type: "note" }); paint(); }, L("wsFiled")))));
        }) : [emptyState(L("wsInboxEmpty"), L("wsInboxEmptyHint"))]));
        return out;
      },
      async search() {
        const q = field(L("wsSearchPh")), inc = el("input", { type: "checkbox" }), res = el("div", { "aria-live": "polite" });
        const go1 = async () => { res.textContent = L("loading"); try { const r = await run("search", { text: q.value.trim(), cross_project: true, query: { content: inc.checked } }); res.textContent = ""; res.append(el("p", { class: "note", text: L("wsResults", { n: r.total }) + (r.truncated ? " — " + L("wsTruncated") : "") }), ...(r.hits || []).map((h) => card(h.fields.name || h.fields.title || h.fields.content || h.fields.statement || h.id, `${h.type} · ${h.why.join("; ")}`))); } catch (x) { res.textContent = ""; fail(x); } };
        q.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); go1(); } });
        return [row(q, btn(L("wsSearch"), go1, "primary")), el("label", { class: "switch-row" }, inc, el("span", { text: L("wsIncludeContent") })), res];
      },
      async collections() {
        const cs = await objects("collection"), n = field(L("wsCollName")), out = [row(n, btn(L("wsCreate"), act(async () => { if (n.value.trim()) { await run("collection_create", { name: n.value.trim() }); paint(); } }), "primary"))];
        for (const c of cs) {
          const m = (await run("collection_members", { id: c.id, cross_project: true })).members || [];
          out.push(el("div", { class: "cat-h", text: c.fields.name + (c.fields.saved_query ? " · " + L("wsSavedSearch") : "") }), ...(m.length ? m.map((x) => card(x.fields.name || x.fields.title || x.id, x.warning ? L("wsUnavailable") + ": " + x.warning : x.type, x.warning ? badge("warn", L("wsUnavailable")) : null)) : [el("p", { class: "note", text: L("wsCollEmpty") })]));
        }
        return out.length > 1 ? out : [...out, emptyState(L("wsNoCollections"), L("wsNoCollectionsHint"))];
      },
      async activity() {
        const ev = (await run("events", { cross_project: true, limit: 50 })).events || [];
        return ev.length ? ev.map((e) => card(e.operation, `${(e.actor && e.actor.kind) || ""} ${(e.actor && e.actor.id) || ""} · ${e.result} · ${ago(e.at)}`)) : [emptyState(L("wsNoActivity"), "")];
      },
      async sync() {
        const st = await run("sync_status"), out = [el("p", { class: "note", text: st.transport || "" })];
        out.push(el("div", { class: "stats" }, ...[["wsChanges", st.own_changes], ["wsConflicts", st.open_conflicts], ["wsMissing", st.missing_content]].map(([k, v]) => el("div", { class: "stat" }, el("b", { text: String(v ?? 0) }), el("span", { text: L(k) })))));
        out.push(el("div", { class: "cat-h", text: L("wsPeers") }), ...((st.peers || []).length ? st.peers.map((p) => card(p.device, p.last_error ? L("wsLastError") + ": " + p.last_error : p.last_sync ? L("wsLastSync", { t: ago(p.last_sync) }) : L("wsNeverSynced"), badge(p.last_error ? "bad" : "ok", p.last_error ? L("wsFailed") : L("wsOk")))) : [el("p", { class: "note", text: L("wsNoPeers") })]));
        for (const c of st.conflicts || []) out.push(card(L("wsConflict") + " " + c.fields.target, redact(c.fields.loser_fields).slice(0, 160), btn(L("wsKeepCurrent"), act(async () => { await run("resolve_conflict", { id: c.id, choice: "keep_current" }); paint(); })), btn(L("wsUseOther"), act(async () => { await run("resolve_conflict", { id: c.id, choice: "use_other" }); paint(); }))));
        const addr = field(L("wsAddrPh"));
        out.push(el("div", { class: "cat-h", text: L("wsSyncNow") }), row(addr, btn(L("wsSyncNow"), act(async () => { const r = await run("sync_now", { address: addr.value.trim() }); toast(L("wsSynced", { a: (r.pulled || {}).applied ?? 0, b: (r.pushed || {}).applied ?? 0 }), "info"); paint(); }), "primary")));
        out.push(el("div", { class: "cat-h", text: L("wsPairing") }), el("p", { class: "note", text: L("wsPairingNote") }), row(btn(L("wsMakeSecret"), act(async () => { const r = await run("sync_secret_create"); await confirmDialog({ title: L("wsSecretTitle"), message: r.secret, confirmLabel: L("close"), cancelLabel: L("cancel") }); })), (() => { const s = field(L("wsSecretPh")); return [s, btn(L("wsUseSecret"), act(async () => { await run("sync_secret_import", { secret: s.value.trim() }); s.value = ""; }, L("wsSecretStored")))]; })()));
        out.push(el("p", { class: "note", text: L("wsServeHow") }), el("pre", { class: "mem-report", text: "nexdra-host wos-serve --bind 0.0.0.0:7788\nNEXDRA_SYNC_SECRET=<secret> nexdra-host wos-join --address <host>:7788" }));
        return out;
      },
      async settings() {
        const st = await run("status"), bp = field(L("wsBackupPh")), out = [];
        out.push(card(L("wsWorkspaceId"), `${st.name} · ${st.workspace_id} · ${st.device_id}`), card(L("wsStoreVerified"), st.store_verified ? L("wsOk") : L("wsFailed")));
        out.push(el("div", { class: "cat-h", text: L("wsBackup") }), el("p", { class: "note", text: L("wsBackupNote") }), row(bp, btn(L("wsBackupNow"), act(async () => { const r = await run("backup_create", { path: bp.value.trim() }); toast(L("wsBackedUp", { n: r.records, m: r.blobs, k: r.references_not_included }), "info"); }), "primary")));
        const md = (await run("mode_get")).mode, sel = el("select", { "aria-label": L("wsMode") }, ...["suggest", "ask", "auto_safe"].map((m) => el("option", { value: m, text: L("wsMode_" + m), ...(m === md ? { selected: "selected" } : {}) })));
        out.push(el("div", { class: "cat-h", text: L("wsMode") }), el("p", { class: "note", text: L("wsModeNote") }), row(sel, btn(L("save"), act(async () => { await run("mode_set", { mode: sel.value }); }, L("wsModeSet"))), el("span", { class: "note", text: L("wsModeHelp_" + md) })));
        const rf = field(L("wsRestoreFromPh")), rt = field(L("wsRestoreToPh"));
        out.push(el("div", { class: "cat-h", text: L("wsRestore") }), el("p", { class: "note", text: L("wsRestoreNote") }), row(rf, rt, btn(L("wsRestoreNow"), act(async () => { const r = await run("backup_restore", { path: rf.value.trim(), dest: rt.value.trim() }); toast(L("wsRestored", { p: r.path, v: r.verified ? L("wsOk") : L("wsFailed") }), r.verified ? "info" : "error"); }))));
        out.push(el("div", { class: "cat-h", text: L("wsIntegrity") }), row(btn(L("wsCheckAll"), act(async () => { const r = (await run("check_file", {})).files || []; const bad = r.filter((x) => !x.ok); toast(bad.length ? L("wsProblems", { n: bad.length }) : L("wsAllIntact", { n: r.length }), bad.length ? "error" : "info"); }))));
        out.push(el("div", { class: "cat-h", text: L("wsTypes") }), ...((await run("types")).types || []).map((t) => card(t.name, t.fields.map((f) => f.name).join(", "))));
        return out;
      },
    };

    async function projectView(id) {
      const [h, ctx, items] = await Promise.all([run("health", { project: id }), run("resume", { project: id }), run("list", { project: id, limit: 100 })]);
      const p = (await run("get", { id, cross_project: true })), out = [btn(L("back"), () => go("projects"))];
      out.push(el("h3", { text: p.fields.name }), badge(healthKind(h.level), L("wsH_" + h.level)), el("p", { class: "note", text: p.fields.purpose || "" }), el("div", { class: "cat-h", text: L("wsWhy") }), signals(h.signals || []));
      if ((ctx.next_steps || []).length) out.push(el("div", { class: "cat-h", text: L("wsNext") }), ...ctx.next_steps.map((s) => card(s.next, s.because)));
      out.push(el("div", { class: "cat-h", text: L("wsItems") }), ...((items.objects || []).filter((o) => o.type !== "file_asset").map((o) => card(o.fields.name || o.fields.title || o.fields.statement || o.id, o.type + " · " + o.provenance.label))));
      out.push(row(btn(L("wsHandover"), act(async () => { const r = await run("handover", { project: id }); openDialog({ title: L("wsHandover"), body: [el("pre", { class: "mem-report", text: redact(r.text) })], wide: true, actions: [{ label: L("close"), kind: "primary", onclick: (d) => d.close() }] }); })), p.fields.status !== "archived" ? btn(L("wsArchive"), act(async () => { if (await confirmDialog({ title: L("wsArchiveTitle"), message: L("wsArchiveMsg"), confirmLabel: L("wsArchive"), cancelLabel: L("cancel") })) { await run("update", { id, fields: { status: "archived" }, cross_project: true }); go("projects"); } })) : null));
      return out;
    }
    const prompt2 = (q, v) => new Promise((res) => { const i = field(q, v); openDialog({ title: q, body: [i], onClose: () => res(null), actions: [{ label: L("cancel"), onclick: (d) => d.close() }, { label: L("save"), kind: "primary", onclick: (d) => { const t = i.value.trim(); d.close(); res(t || null); } }] }); });

    /** Permanent delete: a plan is built and previewed; nothing happens until the person approves exactly what is shown. */
    async function purge(f) {
      const plan = await run("plan_create", { project: f.project_id, steps: [{ op: "purge", id: f.id }] });
      const lines = [...(plan.preview || []).map((x) => x.summary), ...(plan.warnings || []), ...(plan.problems || [])];
      if ((plan.problems || []).length) return void toast(plan.problems.join("; "), "error");
      if (!(await confirmDialog({ title: L("wsDeleteForever"), message: lines.join("\n"), confirmLabel: L("wsDeleteForever"), cancelLabel: L("cancel"), danger: true, typed: "DELETE" }))) { await run("plan_cancel", { id: plan.id }); return; }
      await run("plan_approve", { id: plan.id, hash: plan.hash }); const r = await run("plan_execute", { id: plan.id });
      toast(r.status === "executed" ? L("wsDeleted") : L("wsNotDeleted"), r.status === "executed" ? "info" : "error"); paint();
    }
    paint();
  }
  return { open };
}
