// The AI Permissions screen: what the AI may do, the profiles, actions waiting for your approval, recent changes and Emergency Lockdown.
// Every call goes to the bridge's /v1/settings/permissions routes, which run the host's own commands; this page stores nothing.
// Reads are free; withdrawing an action and switching Emergency Lockdown both ask for confirmation first.
import { el, openDialog, confirmDialog, toast, badge, emptyState } from "./ui.js";

/** deps: { api, L, redact } */
export function createPermissions(deps) {
  const { api, L, redact } = deps;
  const fail = (x) => toast(L("cmdFailed") + ": " + redact(x.message), "error");
  const kindOf = (e) => ({ allowed: "ok", "asks you": "wait", refused: "mute", never: "bad" }[e] || "mute");

  function open() {
    const body = el("div", { class: "perm" });
    const dlg = openDialog({ title: L("permTitle"), body, wide: true, actions: [{ label: L("close"), kind: "primary", onclick: (d) => d.close() }] });
    async function load() {
      let s;
      try { s = (await api("/v1/settings/permissions")).output; } catch (x) { body.textContent = ""; body.append(el("p", { class: "status-line bad", text: L("cmdFailed") + ": " + redact(x.message) })); return; }
      paint(s || {});
    }
    function paint(s) {
      body.textContent = "";
      const locked = !!s.emergency_lockdown;
      body.append(
        el("div", { class: "mem-row" }, badge(locked ? "bad" : "ok", L(locked ? "permLockOn" : "permLockOff")),
          el("button", { type: "button", class: "btn " + (locked ? "" : "danger"), onclick: async () => {
            if (!(await confirmDialog({ title: L(locked ? "permLiftTitle" : "permLockTitle"), message: L(locked ? "permLiftMsg" : "permLockMsg"), confirmLabel: L(locked ? "permLift" : "permLock"), danger: !locked }))) return;
            try { await api("/v1/settings/permissions/lockdown", { on: !locked, confirm: true }); toast(L(locked ? "permLockOff" : "permLockOn")); load(); } catch (x) { fail(x); }
          }, text: L(locked ? "permLift" : "permLock") })),
        el("p", { class: "dlg-text", text: L("permLockNote" ) }),
        el("div", { class: "cat-h", text: L("permWaiting") }));
      const wa = s.waiting_actions || [];
      if (!wa.length) body.append(emptyState(L("permNoWaiting"), L("permNoWaitingHint")));
      for (const w of wa) body.append(el("div", { class: "mem-card" }, el("b", { text: w.operation }), el("p", { text: redact(String(w.what || "")) }), badge("wait", String(w.state)),
        el("button", { type: "button", class: "btn danger", onclick: async () => {
          if (!(await confirmDialog({ title: L("permWithdrawTitle"), message: L("permWithdrawMsg"), confirmLabel: L("permWithdraw"), danger: true }))) return;
          try { await api("/v1/settings/permissions/cancel", { id: w.id, confirm: true }); toast(L("permWithdrawn")); load(); } catch (x) { fail(x); }
        }, text: L("permWithdraw") })));
      body.append(el("div", { class: "cat-h", text: L("permProfiles") }), el("p", { class: "dlg-text", text: L("permProfilesNote") }));
      for (const p of s.profiles || []) {
        const det = el("details", {}, el("summary", {}, el("b", { text: p.profile }), el("span", { text: " — " + p.summary })));
        det.append(el("p", { class: "dlg-text", text: p.flags }));
        for (const r of p.categories || []) det.append(el("div", { class: "mem-row" }, el("span", { text: r.category }), badge(kindOf(r.effect), r.effect), el("span", { text: r.meaning })));
        body.append(det);
      }
      body.append(el("div", { class: "cat-h", text: L("permRecent") }));
      const rc = s.recent_changes || [];
      if (!rc.length) body.append(emptyState(L("permNoRecent"), ""));
      for (const r of rc) body.append(el("div", { class: "mem-row" }, el("b", { text: String(r.action || "") }), el("span", { text: redact(String(r.subject || "")) }), el("span", { text: redact(String(r.reason || "")) })));
      if (s.live_grants) body.append(el("p", { class: "dlg-text", text: L("permLive") }));
    }
    load();
    return dlg;
  }
  return { open };
}
